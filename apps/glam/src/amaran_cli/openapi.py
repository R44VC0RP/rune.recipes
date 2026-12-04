"""Local WebSocket compatibility adapter for the amaran Desktop OpenAPI.

The desktop application serves its local OpenAPI on

    ws://127.0.0.1:33782/ws

and the Stream Deck plugin / Bitfocus Companion connect there without an
external API key.  This module re-implements that internal loopback protocol
for the standalone Rune engine.

It is deliberately a compatibility surface, not a second control engine:

* requests are translated into engine dispatch/snapshot calls;
* reads return only values the engine actually knows (state is null or a field
  is missing -> explicit protocol error, never a made-up value);
* writes await the engine's real control result.  The desktop's set replies
  carry the accepted target value; when the engine supplies no readback the
  adapter echoes that target in the same shape, but code 0 means the engine
  accepted the command, not that a fixture was observed to change;
* RGB public arguments stay 0..255 and are converted to the SDK's 0..1000
  channels exactly once at the dispatch boundary; RGB readback is normalized
  back to public 0..255, never treated as raw SDK values;
* state-change events are derived from engine.snapshot() changes.  The native
  transport has no push state feed in this contract, so events are best-effort
  and depend on the engine's stored state changing.

Only loopback binding is supported.  External OpenAPI authentication (the AES
GCM token validator) is intentionally not implemented: the internal endpoint
does not require it, and exposing this adapter beyond loopback would be a
different security boundary.
"""

from __future__ import annotations

import asyncio
import contextlib
import inspect
import json
import logging
from dataclasses import dataclass, field
from typing import Any, Awaitable, Callable

from .api_schema import (
    DEFAULT_HOST,
    DEFAULT_PORT,
    MAX_MESSAGE_BYTES,
    PROTOCOL_VERSIONS,
    V0_ACTIONS,
    V2_ACTIONS,
    WS_PATH,
    ErrorCode,
    ProtocolError,
    ProtocolRequest,
    as_bool,
    as_int,
    as_number,
    bare_error,
    normalize_effect_type,
    parse_color,
    parse_v0,
    parse_v2,
    percent_to_protocol_intensity,
    protocol_intensity_to_percent,
    v0_response,
    v2_error,
    v2_event,
    v2_response,
    validate_cct,
    validate_channel,
    validate_gm,
    validate_hue,
    validate_saturation,
)
from .effects import (
    SUPPORTED_EFFECT_TYPES,
    EffectError,
    resolve_effect_commands,
    supported_effect_types,
)

log = logging.getLogger("amaran.openapi")

_LOOPBACK_HOSTS = frozenset({"127.0.0.1", "::1", "localhost"})
_RGB_PARAMETER_FIELDS = frozenset({"r", "g", "b", "rgb", "color", "rgb_raw", "rgb_scale"})
_DEFAULT_POLL_INTERVAL = 0.75
_DEFAULT_REQUEST_TIMEOUT = 60.0


@dataclass
class _Client:
    version: int | None = None
    client_id: str = ""


@dataclass(frozen=True)
class _Node:
    node_id: str
    kind: str
    item: dict[str, Any]
    fixture_ids: tuple[str, ...] = field(default_factory=tuple)


class OpenApiServer:
    """A started local OpenAPI WebSocket server.

    Create it with serve(); the returned object is already listening.
    close() is synchronous (matching the daemon shutdown path) and
    wait_closed() is asynchronous.
    """

    def __init__(
        self,
        engine: Any,
        host: str = DEFAULT_HOST,
        port: int = DEFAULT_PORT,
        *,
        poll_interval: float = _DEFAULT_POLL_INTERVAL,
        request_timeout: float = _DEFAULT_REQUEST_TIMEOUT,
    ):
        if host not in _LOOPBACK_HOSTS:
            raise ValueError("the internal OpenAPI adapter binds loopback only")
        if isinstance(port, bool) or not isinstance(port, int) or not (0 <= port <= 65535):
            raise ValueError("port must be an integer between 0 and 65535")
        self.engine = engine
        self.host = host
        self.port = port
        self.poll_interval = max(0.05, float(poll_interval))
        self.request_timeout = max(1.0, float(request_timeout))

        self._server: Any = None
        self._poll_task: asyncio.Task | None = None
        self._poll_lock = asyncio.Lock()
        self._clients: dict[Any, _Client] = {}
        self._baseline: dict[str, dict[str, Any]] | None = None
        self._last_cause: dict[str, str] = {}
        self._needs_poll = False
        self._poll_pending = False
        self._closed = False
        self._started = False

    # -- lifecycle ---------------------------------------------------------

    async def start(self) -> "OpenApiServer":
        if self._started:
            return self
        ws_serve = _load_websockets_serve()
        kwargs: dict[str, Any] = {
            "ping_interval": 20,
            "ping_timeout": 20,
            "max_size": MAX_MESSAGE_BYTES,
            "max_queue": 32,
            "compression": None,
        }
        try:
            self._server = await ws_serve(self._handler, self.host, self.port, **kwargs)
        except TypeError:
            # Older websockets releases do not accept every keyword.
            kwargs.pop("max_queue", None)
            kwargs.pop("compression", None)
            self._server = await ws_serve(self._handler, self.host, self.port, **kwargs)
        sockets = getattr(self._server, "sockets", None)
        if sockets:
            try:
                self.port = int(sockets[0].getsockname()[1])
            except Exception:
                pass
        with contextlib.suppress(Exception):
            await self._poll_once()
        self._poll_task = asyncio.create_task(self._poll_loop(), name="amaran-openapi-events")
        self._started = True
        return self

    def close(self) -> None:
        """Stop accepting connections and close the event poller."""

        if self._closed:
            return
        self._closed = True
        if self._poll_task is not None:
            self._poll_task.cancel()
        if self._server is not None:
            with contextlib.suppress(Exception):
                self._server.close()

    async def wait_closed(self) -> None:
        if self._server is not None:
            with contextlib.suppress(Exception):
                await self._server.wait_closed()
        if self._poll_task is not None:
            with contextlib.suppress(asyncio.CancelledError):
                await self._poll_task

    async def __aenter__(self) -> "OpenApiServer":
        return await self.start()

    async def __aexit__(self, exc_type, exc, tb) -> None:
        self.close()
        await self.wait_closed()

    @property
    def url(self) -> str:
        host = f"[{self.host}]" if ":" in self.host and not self.host.startswith("[") else self.host
        return f"ws://{host}:{self.port}{WS_PATH}"

    # -- client loop -------------------------------------------------------

    async def _handler(self, websocket: Any, path: Any = None) -> None:
        client = _Client()
        first_client = not self._clients
        self._clients[websocket] = client
        if first_client:
            # Do not replay changes that happened while nobody was connected.
            self._baseline = None
            with contextlib.suppress(Exception):
                await self._poll_once()
        try:
            async for raw in websocket:
                await self._handle_message(websocket, client, raw)
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # connection closed, protocol error, etc.
            log.debug("OpenAPI client loop ended: %s", type(exc).__name__)
        finally:
            self._clients.pop(websocket, None)

    async def _handle_message(self, websocket: Any, client: _Client, raw: Any) -> None:
        if isinstance(raw, bytes):
            try:
                text = raw.decode("utf-8")
            except UnicodeDecodeError:
                await self._send(websocket, bare_error(ErrorCode.INVALID_REQUEST, "invalid utf-8"))
                return
        elif isinstance(raw, str):
            text = raw
        else:
            await self._send(websocket, bare_error(ErrorCode.INVALID_TYPE, "message must be text"))
            return

        if len(text.encode("utf-8")) > MAX_MESSAGE_BYTES:
            await self._send(websocket, bare_error(ErrorCode.INVALID_REQUEST, "message too large"))
            return

        try:
            message = json.loads(text)
        except json.JSONDecodeError:
            await self._send(websocket, bare_error(ErrorCode.INVALID_REQUEST, "invalid json"))
            return
        if not isinstance(message, dict):
            await self._send(websocket, bare_error(ErrorCode.INVALID_TYPE, "message must be a JSON object"))
            return

        raw_version = message.get("version")
        if raw_version is None:
            await self._send(websocket, bare_error(ErrorCode.INVALID_REQUEST, "missing version"))
            return
        if isinstance(raw_version, str) and raw_version.strip().isdigit():
            raw_version = int(raw_version.strip())
        if isinstance(raw_version, bool) or not isinstance(raw_version, int) or raw_version < 0 or raw_version > 0xFFFF:
            await self._send(websocket, bare_error(ErrorCode.INVALID_TYPE, "version must be an integer"))
            return

        if self._baseline is None:
            # Establish a pre-request baseline so a write made by the first
            # request can produce a real change event instead of being folded
            # into the initial snapshot.
            with contextlib.suppress(Exception):
                await self._poll_once()

        if raw_version >= 2:
            await self._handle_v2(websocket, client, message, raw_version)
        else:
            await self._handle_v0(websocket, client, message, raw_version)

    async def _handle_v0(self, websocket: Any, client: _Client, message: dict[str, Any], version: int) -> None:
        request: ProtocolRequest | None = None
        try:
            request = parse_v0(message, version)
            client.version = version
            client.client_id = request.client_id
            if request.action not in V0_ACTIONS:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, f"unknown action: {request.action}")
            data = await asyncio.wait_for(self._execute(request), timeout=self.request_timeout)
            payload = v0_response(request, data)
        except ProtocolError as exc:
            payload = (
                v0_response(request, None, code=exc.code, message=exc.message)
                if request is not None
                else bare_error(exc.code, exc.message)
            )
        except asyncio.TimeoutError:
            code, msg = ErrorCode.UNKNOWN_ERROR, "request timed out"
            payload = v0_response(request, None, code=code, message=msg) if request else bare_error(code, msg)
        except Exception as exc:
            code, msg = self._engine_error(exc, request.action if request else "")
            payload = v0_response(request, None, code=code, message=msg) if request else bare_error(code, msg)
        await self._send(websocket, payload)
        if self._needs_poll:
            self._needs_poll = False
            self._schedule_poll()

    async def _handle_v2(self, websocket: Any, client: _Client, message: dict[str, Any], version: int) -> None:
        request: ProtocolRequest | None = None
        try:
            request = parse_v2(message)
            client.version = version
            client.client_id = request.client_id
            if request.action not in V2_ACTIONS:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, f"unknown action: {request.action}")
            data = await asyncio.wait_for(self._execute(request), timeout=self.request_timeout)
            payload = v2_response(request, data)
        except ProtocolError as exc:
            payload = v2_error(request, exc.code, exc.message) if request is not None else bare_error(exc.code, exc.message)
        except asyncio.TimeoutError:
            code, msg = ErrorCode.UNKNOWN_ERROR, "request timed out"
            payload = v2_error(request, code, msg) if request else bare_error(code, msg)
        except Exception as exc:
            code, msg = self._engine_error(exc, request.action if request else "")
            payload = v2_error(request, code, msg) if request else bare_error(code, msg)
        await self._send(websocket, payload)
        if self._needs_poll:
            self._needs_poll = False
            self._schedule_poll()

    # -- engine bridge -----------------------------------------------------

    async def _snapshot(self) -> dict[str, Any]:
        snapshot = self.engine.snapshot()
        if inspect.isawaitable(snapshot):
            snapshot = await snapshot
        if not isinstance(snapshot, dict):
            raise ProtocolError(ErrorCode.UNKNOWN_ERROR, "engine snapshot is not an object")
        return snapshot

    async def _call_engine(self, action: str, args: dict[str, Any]) -> Any:
        dispatch = getattr(self.engine, "dispatch", None)
        if not callable(dispatch):
            raise ProtocolError(ErrorCode.UNKNOWN_ERROR, "engine does not expose dispatch")
        result = dispatch(action, args)
        if inspect.isawaitable(result):
            result = await result
        return result

    def _engine_error(self, exc: Exception, action: str) -> tuple[int, str]:
        if isinstance(exc, ProtocolError):
            return exc.code, exc.message
        code = getattr(exc, "code", None)
        message = str(exc) or "operation failed"
        if code == "not_found":
            lowered = message.lower()
            if "preset" in lowered:
                return int(ErrorCode.PRESET_NOT_FOUND), message
            if "quickshot" in lowered or "quick action" in lowered or "shortcut" in lowered:
                return int(ErrorCode.QUICKSHOT_NOT_FOUND), message
            return int(ErrorCode.NODE_NOT_FOUND), message
        if code in {"invalid_argument", "invalid_type", "unknown_action", "frame_too_large"}:
            return int(ErrorCode.INVALID_REQUEST), message
        if code == "timeout":
            return int(ErrorCode.UNKNOWN_ERROR), "operation timed out"
        if code == "unsupported_format":
            return int(ErrorCode.UNKNOWN_ERROR), message
        return int(ErrorCode.UNKNOWN_ERROR), "operation failed"

    # -- request execution -------------------------------------------------

    async def _execute(self, request: ProtocolRequest) -> Any:
        action = request.action
        if action == "get_protocol_versions":
            return list(PROTOCOL_VERSIONS)
        if action == "get_protocol_info":
            return {
                "versions": list(PROTOCOL_VERSIONS),
                "current_version": 2,
                "name": "amaran",
            }
        if action == "active_window":
            result = await self._call_engine("app.activate", {})
            self._check_engine_result(result)
            return result

        snapshot = await self._snapshot()

        if action == "get_fixture_list":
            return self._device_list(snapshot, include_groups=False)
        if action == "get_device_list":
            return self._device_list(snapshot, include_groups=True)
        if action == "get_scene_list":
            return self._scene_list(snapshot)
        if action == "get_group_list":
            return self._group_list(snapshot)
        if action in {"get_quickshot_list", "get_shortcut_list"}:
            return self._quickshot_list(snapshot)
        if action == "get_preset_list":
            return self._preset_list(snapshot)

        node = self._find_node(snapshot, request.node_id) if request.node_id else None

        if action == "get_system_effect_list":
            return self._system_effect_list(snapshot, node)
        if action == "get_node_config":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return self._node_config(snapshot, node, v2=request.version >= 2)
        if action == "is_support_hsi_advance":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            config = self._node_config(snapshot, node, v2=True)
            value = config.get("advanced_hsi_support")
            if value is None:
                raise ProtocolError(ErrorCode.UNKNOWN_ERROR, "advanced HSI support is not known")
            return bool(value)
        if action == "get_sleep":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return self._get_sleep(snapshot, node)
        if action == "toggle_sleep":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._toggle_sleep(snapshot, node, request)
        if action == "set_sleep":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._set_sleep(snapshot, node, request)
        if action == "get_intensity":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return self._get_intensity(snapshot, node)
        if action == "set_intensity":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._set_intensity(snapshot, node, request)
        if action in {"increase_intensity", "increment_intensity"}:
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._increase_intensity(snapshot, node, request)
        if action == "get_cct":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return self._get_cct(snapshot, node)
        if action == "set_cct":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._set_cct(snapshot, node, request)
        if action in {"increase_cct", "increment_cct"}:
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._increase_cct(snapshot, node, request)
        if action == "get_hsi":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return self._get_hsi(snapshot, node)
        if action == "set_hsi":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._set_hsi(snapshot, node, request)
        if action == "get_rgb":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return self._get_rgb(snapshot, node)
        if action == "set_rgb":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._set_rgb(snapshot, node, request)
        if action == "set_color":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._set_color(snapshot, node, request)
        if action == "set_system_effect":
            if node is None:
                raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
            return await self._set_system_effect(snapshot, node, request)
        if action in {"set_quickshot", "set_shortcut"}:
            return await self._set_quickshot(snapshot, request)
        if action == "set_preset":
            return await self._set_preset(snapshot, request)
        raise ProtocolError(ErrorCode.INVALID_REQUEST, f"unknown action: {action}")

    # -- node / snapshot helpers ------------------------------------------

    @staticmethod
    def _fixture_map(snapshot: dict[str, Any]) -> dict[str, dict[str, Any]]:
        result: dict[str, dict[str, Any]] = {}
        fixtures = snapshot.get("fixtures")
        if isinstance(fixtures, list):
            for fixture in fixtures:
                if isinstance(fixture, dict) and isinstance(fixture.get("id"), str):
                    result[fixture["id"]] = fixture
        return result

    def _find_node(self, snapshot: dict[str, Any], node_id: str | None) -> _Node:
        if not node_id:
            raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")
        target = node_id.strip()
        if not target:
            raise ProtocolError(ErrorCode.INVALID_REQUEST, "node_id is required")

        fixtures = snapshot.get("fixtures") if isinstance(snapshot.get("fixtures"), list) else []
        for fixture in fixtures:
            if not isinstance(fixture, dict):
                continue
            values = {str(fixture.get("id") or ""), str(fixture.get("key") or ""), str(fixture.get("name") or "")}
            if target in values:
                return _Node(
                    node_id=str(fixture.get("key") or fixture.get("id")),
                    kind="fixture",
                    item=fixture,
                    fixture_ids=(str(fixture.get("id")),),
                )
        for fixture in fixtures:
            if not isinstance(fixture, dict):
                continue
            name = str(fixture.get("name") or "")
            key = str(fixture.get("key") or "")
            if name and target.casefold() == name.casefold():
                return _Node(
                    node_id=key or str(fixture.get("id")),
                    kind="fixture",
                    item=fixture,
                    fixture_ids=(str(fixture.get("id")),),
                )
            if key and target.casefold() == key.casefold():
                return _Node(
                    node_id=key,
                    kind="fixture",
                    item=fixture,
                    fixture_ids=(str(fixture.get("id")),),
                )

        for kind in ("groups", "scenes"):
            items = snapshot.get(kind) if isinstance(snapshot.get(kind), list) else []
            for item in items:
                if not isinstance(item, dict):
                    continue
                values = {str(item.get("id") or ""), str(item.get("key") or ""), str(item.get("name") or "")}
                if target in values:
                    return self._collection_node(kind, item)
            for item in items:
                if not isinstance(item, dict):
                    continue
                name = str(item.get("name") or "")
                if name and target.casefold() == name.casefold():
                    return self._collection_node(kind, item)

        raise ProtocolError(ErrorCode.NODE_NOT_FOUND, f"node_id not found {target!r}")

    @staticmethod
    def _collection_node(kind: str, item: dict[str, Any]) -> _Node:
        fixture_ids = item.get("fixture_ids")
        ids: tuple[str, ...] = ()
        if isinstance(fixture_ids, list):
            ids = tuple(str(value) for value in fixture_ids if isinstance(value, (str, int)))
        node_id = str(item.get("id") or item.get("key") or item.get("name") or "")
        return _Node(node_id=node_id, kind=kind.rstrip("s"), item=item, fixture_ids=ids)

    def _state_value(self, snapshot: dict[str, Any], node: _Node, field_name: str, *, optional: bool = False) -> Any:
        keys: tuple[str, ...]
        if field_name == "sat":
            keys = ("saturation", "sat")
        elif field_name == "effect":
            keys = ("effect", "effect_type")
        else:
            keys = (field_name,)

        fixtures = self._fixture_map(snapshot)
        values: list[Any] = []
        for fixture_id in node.fixture_ids:
            fixture = fixtures.get(fixture_id)
            if fixture is None:
                raise ProtocolError(ErrorCode.NODE_NOT_FOUND, f"node_id not found {node.node_id!r}")
            state = fixture.get("state")
            if not isinstance(state, dict):
                if optional:
                    return None
                raise ProtocolError(
                    ErrorCode.UNKNOWN_ERROR,
                    f"state is not available for node {node.node_id!r}",
                )
            value = None
            for key in keys:
                if key in state and state[key] is not None:
                    value = state[key]
                    break
            if value is None and field_name in _RGB_PARAMETER_FIELDS:
                # Store.STATE_KEYS keeps RGB telemetry under state.parameters
                # instead of the state root.  A legacy root RGB set is preferred
                # as a unit: if any root RGB field exists, do not mix in a
                # parameters fallback for the other channels.
                if not any(key in state for key in _RGB_PARAMETER_FIELDS):
                    parameters = state.get("parameters")
                    if isinstance(parameters, dict):
                        for key in keys:
                            if key in parameters and parameters[key] is not None:
                                value = parameters[key]
                                break
            if value is None:
                if optional:
                    return None
                raise ProtocolError(
                    ErrorCode.UNKNOWN_ERROR,
                    f"state field {field_name!r} is not available for node {node.node_id!r}",
                )
            values.append(value)

        if not values:
            raise ProtocolError(ErrorCode.NODE_NOT_FOUND, f"node_id not found {node.node_id!r}")
        first = values[0]
        for value in values[1:]:
            if value != first:
                if optional:
                    return None
                raise ProtocolError(
                    ErrorCode.INVALID_REQUEST,
                    f"state field {field_name!r} differs across fixtures in node {node.node_id!r}",
                )
        return first

    def _current_on(self, snapshot: dict[str, Any], node: _Node) -> bool:
        return as_bool(self._state_value(snapshot, node, "on"), "on")

    def _current_brightness(self, snapshot: dict[str, Any], node: _Node) -> float:
        return as_number(self._state_value(snapshot, node, "brightness"), "brightness", minimum=0.0, maximum=100.0)

    # -- lists -------------------------------------------------------------

    @staticmethod
    def _fixture_node_id(fixture: dict[str, Any]) -> str:
        return str(fixture.get("key") or fixture.get("id") or "")

    def _device_list(self, snapshot: dict[str, Any], *, include_groups: bool) -> list[dict[str, Any]]:
        result: list[dict[str, Any]] = []
        fixtures = snapshot.get("fixtures") if isinstance(snapshot.get("fixtures"), list) else []
        for fixture in fixtures:
            if not isinstance(fixture, dict):
                continue
            node_id = self._fixture_node_id(fixture)
            if not node_id:
                continue
            item: dict[str, Any] = {
                "node_id": node_id,
                "name": str(fixture.get("name") or node_id),
                "node_type": "fixture",
            }
            if fixture.get("address") is not None:
                item["address"] = fixture["address"]
            if fixture.get("model"):
                item["model"] = fixture["model"]
            state = fixture.get("state")
            if isinstance(state, dict) and isinstance(state.get("online"), bool):
                item["online"] = state["online"]
            result.append(item)
        if include_groups:
            groups = snapshot.get("groups") if isinstance(snapshot.get("groups"), list) else []
            for group in groups:
                if not isinstance(group, dict):
                    continue
                group_id = str(group.get("id") or group.get("key") or "")
                if not group_id:
                    continue
                result.append(
                    {
                        "node_id": group_id,
                        "name": str(group.get("name") or group_id),
                        "node_type": "group",
                    }
                )
        return result

    def _scene_list(self, snapshot: dict[str, Any]) -> list[dict[str, Any]]:
        result: list[dict[str, Any]] = []
        scenes = snapshot.get("scenes") if isinstance(snapshot.get("scenes"), list) else []
        for scene in scenes:
            if not isinstance(scene, dict):
                continue
            scene_id = str(scene.get("id") or scene.get("key") or "")
            if not scene_id:
                continue
            result.append(
                {
                    "node_id": scene_id,
                    "name": str(scene.get("name") or scene_id),
                    "node_type": "scene",
                }
            )
        return result

    def _group_list(self, snapshot: dict[str, Any]) -> list[dict[str, Any]]:
        result: list[dict[str, Any]] = []
        groups = snapshot.get("groups") if isinstance(snapshot.get("groups"), list) else []
        for group in groups:
            if not isinstance(group, dict):
                continue
            group_id = str(group.get("id") or group.get("key") or "")
            if not group_id:
                continue
            result.append(
                {
                    "node_id": group_id,
                    "name": str(group.get("name") or group_id),
                    "node_type": "group",
                }
            )
        return result

    @staticmethod
    def _collection_list(items: Any, alias: str | None = None) -> list[dict[str, Any]]:
        result: list[dict[str, Any]] = []
        if not isinstance(items, list):
            return result
        for item in items:
            if not isinstance(item, dict):
                continue
            item_id = item.get("id")
            if not isinstance(item_id, str) or not item_id:
                continue
            entry: dict[str, Any] = {
                "id": item_id,
                "name": str(item.get("name") or item_id),
            }
            if alias is not None:
                entry[alias] = item_id
            if item.get("category") is not None:
                entry["category"] = item["category"]
            result.append(entry)
        return result

    def _quickshot_list(self, snapshot: dict[str, Any]) -> list[dict[str, Any]]:
        return self._collection_list(snapshot.get("quick_actions"), "quickshot_id")

    def _preset_list(self, snapshot: dict[str, Any]) -> list[dict[str, Any]]:
        return self._collection_list(snapshot.get("presets"), "preset_id")

    # -- capabilities / node config ---------------------------------------

    @staticmethod
    def _cap_bool(caps: dict[str, Any], key: str) -> bool | None:
        value = caps.get(key)
        if isinstance(value, bool):
            return value
        if isinstance(value, (int, float)) and not isinstance(value, bool):
            return bool(value)
        if isinstance(value, str):
            lowered = value.strip().lower()
            if lowered in {"1", "true", "yes", "on"}:
                return True
            if lowered in {"0", "false", "no", "off", ""}:
                return False
        # Store.normalized capability object.
        if key == "cct_support":
            cct = caps.get("cct")
            if isinstance(cct, dict) and cct.get("min") is not None and cct.get("max") is not None:
                return True
            modes = caps.get("modes")
            if isinstance(modes, list) and "cct" in modes:
                return True
        elif key == "hsi_support":
            hsi = caps.get("hsi")
            if isinstance(hsi, bool):
                return hsi
            modes = caps.get("modes")
            if isinstance(modes, list) and "hsi" in modes:
                return True
        elif key == "gm_support":
            gm = caps.get("gm")
            if isinstance(gm, dict) and gm.get("min") is not None and gm.get("max") is not None:
                return True
        elif key == "rgb_support":
            rgb = caps.get("rgb")
            if isinstance(rgb, bool):
                return rgb
        return None

    @staticmethod
    def _cap_int(caps: dict[str, Any], key: str) -> int | None:
        value = caps.get(key)
        if not (isinstance(value, bool) or value is None):
            if isinstance(value, int):
                return value
            if isinstance(value, float) and value.is_integer():
                return int(value)
            if isinstance(value, str) and value.strip().lstrip("-").isdigit():
                return int(value.strip())
        if key in {"product_cct_min", "product_cct_max", "cct_min", "cct_max"}:
            normalized = caps.get("cct")
        elif key in {"gm_min", "gm_max"}:
            normalized = caps.get("gm")
        else:
            normalized = None
        if isinstance(normalized, dict):
            child = "min" if key.endswith("min") else "max"
            nested = normalized.get(child)
            if isinstance(nested, int) and not isinstance(nested, bool):
                return nested
        if key == "pixel_num" and isinstance(caps.get("pixels"), int):
            return int(caps["pixels"])
        return None

    def _caps_for_node(self, snapshot: dict[str, Any], node: _Node) -> dict[str, Any]:
        fixtures = self._fixture_map(snapshot)
        capabilities = snapshot.get("capabilities")
        snapshot_caps = capabilities.get("fixtures", {}) if isinstance(capabilities, dict) else {}
        caps_list: list[dict[str, Any]] = []
        for fixture_id in node.fixture_ids:
            fixture = fixtures.get(fixture_id)
            if fixture is None:
                continue
            caps: dict[str, Any] = {}
            if isinstance(snapshot_caps, dict) and isinstance(snapshot_caps.get(fixture_id), dict):
                caps.update(snapshot_caps[fixture_id])
            if isinstance(fixture.get("capabilities"), dict):
                caps.update(fixture["capabilities"])
            caps_list.append(caps)
        if node.kind == "fixture" and caps_list:
            return caps_list[0]
        if not caps_list:
            raise ProtocolError(ErrorCode.UNKNOWN_ERROR, f"capabilities are not available for node {node.node_id!r}")
        return self._intersect_caps(caps_list)

    def _intersect_caps(self, caps_list: list[dict[str, Any]]) -> dict[str, Any]:
        support_keys = (
            "cct_support",
            "gm_support",
            "hsi_support",
            "rgb_support",
            "cct_extension_support",
            "gm_v2_support",
            "advanced_hsi_support",
            "adv_hsi_support",
        )
        min_keys = ("cct_min", "product_cct_min", "cct_extension_min", "gm_min")
        max_keys = ("cct_max", "product_cct_max", "cct_extension_max", "gm_max")
        result: dict[str, Any] = {}
        for key in support_keys:
            values = [self._cap_bool(caps, key) for caps in caps_list]
            if any(value is False for value in values):
                result[key] = False
            elif values and all(value is True for value in values):
                result[key] = True
            else:
                result[key] = None
        for key in min_keys:
            values = [self._cap_int(caps, key) for caps in caps_list]
            result[key] = max(values) if values and all(value is not None for value in values) else None
        for key in max_keys:
            values = [self._cap_int(caps, key) for caps in caps_list]
            result[key] = min(values) if values and all(value is not None for value in values) else None

        # Normalized capability objects (Store.snapshot) use cct/gm dicts and
        # hsi/rgb booleans.  Preserve those through a group intersection and
        # derive the raw-style aliases used by node config.
        cct_values = [caps.get("cct") for caps in caps_list]
        if cct_values and all(isinstance(value, dict) for value in cct_values):
            mins = [value.get("min") for value in cct_values]
            maxs = [value.get("max") for value in cct_values]
            if all(isinstance(value, int) for value in mins + maxs):
                result["cct"] = {"min": max(mins), "max": min(maxs)}
                result["product_cct_min"] = result["cct"]["min"]
                result["product_cct_max"] = result["cct"]["max"]
                result["cct_support"] = True
        gm_values = [caps.get("gm") for caps in caps_list]
        if gm_values and all(isinstance(value, dict) for value in gm_values):
            mins = [value.get("min") for value in gm_values]
            maxs = [value.get("max") for value in gm_values]
            if all(isinstance(value, int) for value in mins + maxs):
                result["gm"] = {"min": max(mins), "max": min(maxs)}
                result["gm_min"] = result["gm"]["min"]
                result["gm_max"] = result["gm"]["max"]
                result["gm_support"] = True
        for key in ("hsi_support", "rgb_support"):
            values = [self._cap_bool(caps, key) for caps in caps_list]
            if values and all(value is True for value in values):
                result[key] = True
            elif any(value is False for value in values):
                result[key] = False
        effects_sets = [set(supported_effect_types(caps)) for caps in caps_list]
        if effects_sets:
            shared = set.intersection(*effects_sets)
            result["effects"] = sorted(shared)
        return result

    def _node_config(self, snapshot: dict[str, Any], node: _Node, *, v2: bool) -> dict[str, Any]:
        caps = self._caps_for_node(snapshot, node)
        product_min = self._cap_int(caps, "product_cct_min")
        product_max = self._cap_int(caps, "product_cct_max")
        if product_min is None:
            product_min = self._cap_int(caps, "cct_min")
        if product_max is None:
            product_max = self._cap_int(caps, "cct_max")
        if (
            product_min is not None
            and product_max is not None
            and 0 < product_min < product_max < 1000
        ):
            # Raw fixture_config descriptors store CCT in hundreds of Kelvin.
            product_min *= 100
            product_max *= 100

        settings = snapshot.get("settings") if isinstance(snapshot.get("settings"), dict) else {}
        extension_enabled = settings.get("cct_extension_enabled")
        if not isinstance(extension_enabled, bool):
            extension_enabled = self._cap_bool(caps, "cct_extension_enabled")
        if extension_enabled is None:
            extension_enabled = False

        cct_support = self._cap_bool(caps, "cct_support")
        gm_support = self._cap_bool(caps, "gm_support")
        hsi_support = self._cap_bool(caps, "hsi_support")
        rgb_support = self._cap_bool(caps, "rgb_support")
        gm_v2_support = self._cap_bool(caps, "gm_v2_support")
        if gm_v2_support is None:
            gm_v2_version = self._cap_int(caps, "gm_v2_version")
            if gm_v2_version is not None:
                gm_v2_support = bool(gm_v2_version)
        advanced_hsi = self._cap_bool(caps, "advanced_hsi_support")
        if advanced_hsi is None:
            advanced_hsi = self._cap_bool(caps, "adv_hsi_support")

        extension_min = self._cap_int(caps, "cct_extension_min")
        extension_max = self._cap_int(caps, "cct_extension_max")
        if (
            extension_min is not None
            and extension_max is not None
            and 0 < extension_min < extension_max < 1000
        ):
            extension_min *= 100
            extension_max *= 100
        effective_min = extension_min if extension_enabled and extension_min is not None else product_min
        effective_max = extension_max if extension_enabled and extension_max is not None else product_max

        if v2:
            return {
                "cct_support": cct_support,
                "cct_min": effective_min,
                "cct_max": effective_max,
                "cct_extension_support": self._cap_bool(caps, "cct_extension_support"),
                "cct_extension_min": extension_min,
                "cct_extension_max": extension_max,
                "cct_extension_enabled": bool(extension_enabled),
                "gm_support": gm_support,
                "gm_min": self._cap_int(caps, "gm_min"),
                "gm_max": self._cap_int(caps, "gm_max"),
                "gm_v2_support": gm_v2_support,
                "hsi_support": hsi_support,
                "rgb_support": rgb_support,
                "advanced_hsi_support": advanced_hsi,
            }
        return {
            "cct_support": cct_support,
            "product_cct_min": product_min,
            "product_cct_max": product_max,
            "gm_support": gm_support,
            "gm_min": self._cap_int(caps, "gm_min"),
            "gm_max": self._cap_int(caps, "gm_max"),
            "hsi_support": hsi_support,
            "rgb_support": rgb_support,
        }

    def _check_cct_range(self, snapshot: dict[str, Any], node: _Node, cct: int) -> None:
        try:
            config = self._node_config(snapshot, node, v2=True)
        except ProtocolError:
            return
        minimum = config.get("cct_min")
        maximum = config.get("cct_max")
        if isinstance(minimum, int) and cct < minimum:
            raise ProtocolError(
                ErrorCode.INVALID_REQUEST,
                f"cct {cct} is outside the supported range {minimum}..{maximum}",
            )
        if isinstance(maximum, int) and cct > maximum:
            raise ProtocolError(
                ErrorCode.INVALID_REQUEST,
                f"cct {cct} is outside the supported range {minimum}..{maximum}",
            )

    # -- read actions ------------------------------------------------------

    def _observed_effect_state(self, snapshot: dict[str, Any], node: _Node) -> dict[str, Any]:
        """Return state fields for effect resolution, or an explicit conflict."""

        fixtures = self._fixture_map(snapshot)
        if node.kind == "fixture":
            fixture = fixtures.get(node.fixture_ids[0]) if node.fixture_ids else None
            state = fixture.get("state") if isinstance(fixture, dict) else None
            return dict(state) if isinstance(state, dict) else {}

        states: list[dict[str, Any]] = []
        for fixture_id in node.fixture_ids:
            fixture = fixtures.get(fixture_id)
            if not isinstance(fixture, dict) or not isinstance(fixture.get("state"), dict):
                continue
            states.append(fixture["state"])
        if not states:
            return {}
        result: dict[str, Any] = {}
        for field_name in ("brightness", "cct", "hue", "saturation", "gm", "gm_flag", "mode"):
            values = [state[field_name] for state in states if field_name in state and state[field_name] is not None]
            if not values:
                continue
            if len(values) != len(states):
                continue
            first = values[0]
            if any(value != first for value in values[1:]):
                raise ProtocolError(
                    ErrorCode.INVALID_REQUEST,
                    f"state field {field_name!r} differs across fixtures in node {node.node_id!r}; "
                    "apply the effect to one fixture or align the state first",
                )
            result[field_name] = first
        return result

    def _get_sleep(self, snapshot: dict[str, Any], node: _Node) -> bool:
        return not self._current_on(snapshot, node)

    def _get_intensity(self, snapshot: dict[str, Any], node: _Node) -> int:
        return percent_to_protocol_intensity(self._current_brightness(snapshot, node))

    def _get_cct(self, snapshot: dict[str, Any], node: _Node) -> dict[str, Any]:
        cct = validate_cct(self._state_value(snapshot, node, "cct"))
        intensity = percent_to_protocol_intensity(self._current_brightness(snapshot, node))
        return {"cct": cct, "intensity": intensity}

    def _get_hsi(self, snapshot: dict[str, Any], node: _Node) -> dict[str, Any]:
        hue = validate_hue(self._state_value(snapshot, node, "hue"))
        sat = validate_saturation(self._state_value(snapshot, node, "sat"))
        intensity = percent_to_protocol_intensity(self._current_brightness(snapshot, node))
        result: dict[str, Any] = {"hue": hue, "sat": sat, "intensity": intensity}
        cct = self._state_value(snapshot, node, "cct", optional=True)
        if cct is not None:
            result["cct"] = validate_cct(cct)
        gm = self._state_value(snapshot, node, "gm", optional=True)
        if gm is not None:
            result["gm"] = validate_gm(gm)
        return result

    def _rgb_readback(self, snapshot: dict[str, Any], node: _Node) -> tuple[str | None, int | None, int | None, int | None]:
        """Return public 0..255 RGB readback and a public hex colour.

        Engine readback may carry SDK-native 0..1000 channels or already-public
        0..255 channels.  Never treat an SDK-native value as a public 255-scale
        value: raw values are detected by range or an explicit rgb_raw/rgb_scale
        marker and converted exactly once.
        """

        color_value = self._state_value(snapshot, node, "color", optional=True)
        red = self._state_value(snapshot, node, "r", optional=True)
        green = self._state_value(snapshot, node, "g", optional=True)
        blue = self._state_value(snapshot, node, "b", optional=True)
        rgb_value = self._state_value(snapshot, node, "rgb", optional=True)
        if isinstance(rgb_value, (list, tuple)) and len(rgb_value) == 3 and red is None and green is None and blue is None:
            red, green, blue = rgb_value

        channels: list[int] | None = None
        if red is not None and green is not None and blue is not None:
            channels = []
            for value in (red, green, blue):
                if isinstance(value, bool) or not isinstance(value, (int, float)):
                    raise ProtocolError(ErrorCode.UNKNOWN_ERROR, "rgb readback channels are not numeric")
                if isinstance(value, float):
                    if not value.is_integer():
                        raise ProtocolError(ErrorCode.UNKNOWN_ERROR, "rgb readback channels are not integers")
                    value = int(value)
                channels.append(int(value))

        raw_value = self._state_value(snapshot, node, "rgb_raw", optional=True)
        scale_value = self._state_value(snapshot, node, "rgb_scale", optional=True)
        scale_text = scale_value.strip().lower() if isinstance(scale_value, str) else ""
        public_marker = raw_value is False or scale_text in {"public", "255"}
        raw_marker = raw_value is True or scale_text in {"sdk", "raw", "1000"}

        if channels is not None:
            # Engine RGB channels are SDK-native 0..1000 by convention unless a
            # caller/engine explicitly marks them public.  Do not assume a raw
            # SDK channel value is already a public 0..255 value.
            raw = False if public_marker else True
            if raw_marker:
                raw = True
            limit = 1000 if raw else 255
            for value in channels:
                if value < 0 or value > limit:
                    raise ProtocolError(
                        ErrorCode.UNKNOWN_ERROR,
                        f"rgb readback channel {value} is outside 0..{limit}",
                    )
            if raw:
                channels = [_rgb_from_sdk(value) for value in channels]

        color: str | None = None
        if isinstance(color_value, str) and color_value.strip():
            try:
                color, _r, _g, _b = parse_color(color_value)
            except ProtocolError as exc:
                raise ProtocolError(ErrorCode.UNKNOWN_ERROR, "rgb readback colour is not #RRGGBB") from exc
        elif channels is not None:
            color = f"#{channels[0]:02X}{channels[1]:02X}{channels[2]:02X}"

        if color is None and channels is None:
            raise ProtocolError(ErrorCode.UNKNOWN_ERROR, f"rgb state is not available for node {node.node_id!r}")
        if channels is None:
            return color, None, None, None
        return color, channels[0], channels[1], channels[2]

    def _get_rgb(self, snapshot: dict[str, Any], node: _Node) -> dict[str, Any]:
        intensity = percent_to_protocol_intensity(self._current_brightness(snapshot, node))
        color, red, green, blue = self._rgb_readback(snapshot, node)
        result: dict[str, Any] = {"color": color, "intensity": intensity}
        if red is not None:
            result["r"] = red
        if green is not None:
            result["g"] = green
        if blue is not None:
            result["b"] = blue
        return result

    def _system_effect_list(self, snapshot: dict[str, Any], node: _Node | None) -> list[str]:
        if node is None:
            return list(SUPPORTED_EFFECT_TYPES)
        try:
            caps = self._caps_for_node(snapshot, node)
        except ProtocolError:
            return list(SUPPORTED_EFFECT_TYPES)
        candidates = supported_effect_types(caps)
        declared = caps.get("effects") or caps.get("effect_types") or caps.get("system_effects")
        if not isinstance(declared, list):
            return list(candidates)
        result: list[str] = []
        for value in declared:
            try:
                effect = normalize_effect_type(value)
            except ProtocolError:
                continue
            if effect in candidates and effect not in result:
                result.append(effect)
        return result

    # -- write actions -----------------------------------------------------

    def _control_target(self, node: _Node) -> str:
        item_id = node.item.get("id")
        if isinstance(item_id, str) and item_id:
            return item_id
        return node.node_id

    @staticmethod
    def _check_engine_result(result: Any) -> None:
        if not isinstance(result, dict):
            return
        if result.get("ok") is False:
            raise ProtocolError(ErrorCode.UNKNOWN_ERROR, "engine rejected the operation")
        if result.get("acknowledged") is False:
            raise ProtocolError(ErrorCode.UNKNOWN_ERROR, "command was not acknowledged")

    async def _control(
        self,
        snapshot: dict[str, Any],
        node: _Node,
        request: ProtocolRequest,
        args: dict[str, Any],
    ) -> Any:
        target = self._control_target(node)
        result = await self._call_engine("control", {"target": target, **args})
        self._check_engine_result(result)
        for fixture_id in node.fixture_ids:
            self._last_cause[fixture_id] = request.client_id
        self._needs_poll = True
        return result

    async def _set_sleep(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        sleep = as_bool(request.args.get("sleep"), "sleep")
        await self._control(snapshot, node, request, {"mode": "power", "on": not sleep})
        # The desktop's set_sleep response carries the accepted sleep value.
        # This is the command target, not a readback; the engine result remains
        # the only acceptance evidence.
        return sleep

    async def _toggle_sleep(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        on = self._current_on(snapshot, node)
        await self._control(snapshot, node, request, {"mode": "power", "on": not on})
        return on

    async def _set_intensity(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        target = as_int(request.args.get("intensity"), "intensity", minimum=0, maximum=1000)
        brightness = target / 10.0
        await self._control(snapshot, node, request, {"mode": "brightness", "brightness": brightness})
        return target

    async def _increase_intensity(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        delta = as_int(request.args.get("delta"), "delta", minimum=-1000, maximum=1000) / 10.0
        current = self._current_brightness(snapshot, node)
        target = current + delta
        if target < 0 or target > 100:
            raise ProtocolError(
                ErrorCode.INVALID_REQUEST,
                f"intensity delta would leave the 0..100 range (current {current:g}, delta {delta:g})",
            )
        await self._control(snapshot, node, request, {"mode": "brightness", "brightness": target})
        return percent_to_protocol_intensity(target)

    async def _set_cct(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        cct = validate_cct(request.args.get("cct"))
        self._check_cct_range(snapshot, node, cct)
        control_args: dict[str, Any] = {"mode": "cct", "cct": cct}
        target_intensity: int | None = None
        if request.args.get("intensity") is not None:
            target_intensity = as_int(request.args["intensity"], "intensity", minimum=0, maximum=1000)
            control_args["brightness"] = target_intensity / 10.0
        if request.args.get("gm") is not None:
            control_args["gm"] = validate_gm(request.args["gm"])
        await self._control(snapshot, node, request, control_args)
        result: dict[str, Any] = {"cct": cct}
        if target_intensity is None:
            with contextlib.suppress(ProtocolError):
                target_intensity = percent_to_protocol_intensity(self._current_brightness(snapshot, node))
        if target_intensity is not None:
            result["intensity"] = target_intensity
        return result

    async def _increase_cct(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        delta = as_int(request.args.get("delta"), "delta", minimum=-10000, maximum=10000)
        current = validate_cct(self._state_value(snapshot, node, "cct"))
        target = current + delta
        self._check_cct_range(snapshot, node, target)
        control_args: dict[str, Any] = {"mode": "cct", "cct": target}
        target_intensity: int | None = None
        if request.args.get("intensity") is not None:
            target_intensity = as_int(request.args["intensity"], "intensity", minimum=0, maximum=1000)
            control_args["brightness"] = target_intensity / 10.0
        await self._control(snapshot, node, request, control_args)
        result: dict[str, Any] = {"cct": target}
        if target_intensity is None:
            with contextlib.suppress(ProtocolError):
                target_intensity = percent_to_protocol_intensity(self._current_brightness(snapshot, node))
        if target_intensity is not None:
            result["intensity"] = target_intensity
        return result

    async def _set_hsi(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        hue = validate_hue(request.args.get("hue"))
        sat = validate_saturation(request.args.get("sat"))
        if request.args.get("intensity") is not None:
            target_intensity = as_int(request.args["intensity"], "intensity", minimum=0, maximum=1000)
            brightness = target_intensity / 10.0
        else:
            brightness = self._current_brightness(snapshot, node)
            target_intensity = percent_to_protocol_intensity(brightness)
        control_args: dict[str, Any] = {
            "mode": "hsi",
            "hue": hue,
            "saturation": sat,
            "brightness": brightness,
        }
        result: dict[str, Any] = {"hue": hue, "sat": sat, "intensity": target_intensity}
        if request.args.get("cct") is not None:
            cct = validate_cct(request.args["cct"])
            self._check_cct_range(snapshot, node, cct)
            control_args["cct"] = cct
            result["cct"] = cct
        if request.args.get("gm") is not None:
            gm = validate_gm(request.args["gm"])
            control_args["gm"] = gm
            result["gm"] = gm
        await self._control(snapshot, node, request, control_args)
        return result

    async def _set_rgb(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        red = validate_channel(request.args.get("r"), "r")
        green = validate_channel(request.args.get("g"), "g")
        blue = validate_channel(request.args.get("b"), "b")
        color = f"#{red:02X}{green:02X}{blue:02X}"
        return await self._set_rgb_channels(snapshot, node, request, color, red, green, blue)

    async def _set_color(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        color, red, green, blue = parse_color(request.args.get("color"))
        return await self._set_rgb_channels(snapshot, node, request, color, red, green, blue)

    async def _set_rgb_channels(
        self,
        snapshot: dict[str, Any],
        node: _Node,
        request: ProtocolRequest,
        color: str,
        red: int,
        green: int,
        blue: int,
    ) -> Any:
        if request.args.get("intensity") is not None:
            target_intensity = as_int(request.args["intensity"], "intensity", minimum=0, maximum=1000)
        else:
            target_intensity = percent_to_protocol_intensity(self._current_brightness(snapshot, node))
        parameters = {
            "cw": 0,
            "ww": 0,
            # Public API is 0..255; sendRGBCommand expects 0..1000.  Convert
            # exactly once at this SDK boundary, never in the caller helpers.
            "red": _rgb_to_sdk(red),
            "green": _rgb_to_sdk(green),
            "blue": _rgb_to_sdk(blue),
            "intensity": target_intensity,
        }
        await self._control(snapshot, node, request, {"mode": "rgb", "parameters": parameters})
        return {"color": color, "intensity": target_intensity}

    async def _set_system_effect(self, snapshot: dict[str, Any], node: _Node, request: ProtocolRequest) -> Any:
        effect_type = request.args.get("effect_type")
        if not isinstance(effect_type, str) or not effect_type.strip():
            raise ProtocolError(ErrorCode.INVALID_TYPE, "effect_type must be a non-empty string")
        try:
            caps = self._caps_for_node(snapshot, node)
            state = self._observed_effect_state(snapshot, node)
            overrides = {key: value for key, value in request.args.items() if key != "effect_type"}
            resolve_effect_commands(effect_type, caps, state, overrides)
        except EffectError as exc:
            if exc.code in {
                "unsupported_effect",
                "unsupported_generation",
                "unsupported_mode",
                "unknown_capability",
            }:
                code = ErrorCode.EFFECT_NOT_SUPPORTED
            elif exc.code == "unsupported_method":
                code = ErrorCode.UNKNOWN_ERROR
            else:
                code = ErrorCode.INVALID_REQUEST
            raise ProtocolError(code, exc.message) from exc
        return await self._control(
            snapshot,
            node,
            request,
            {
                "mode": "effect",
                "effect": effect_type,
                "parameters": overrides,
            },
        )

    async def _set_quickshot(self, snapshot: dict[str, Any], request: ProtocolRequest) -> Any:
        quickshot_id = request.args.get("quickshot_id")
        if not isinstance(quickshot_id, str) or not quickshot_id:
            raise ProtocolError(ErrorCode.INVALID_REQUEST, "quickshot_id is required")
        items = snapshot.get("quick_actions") if isinstance(snapshot.get("quick_actions"), list) else []
        if not any(isinstance(item, dict) and item.get("id") == quickshot_id for item in items):
            raise ProtocolError(ErrorCode.QUICKSHOT_NOT_FOUND, f"quickshot_id not found: {quickshot_id!r}")
        result = await self._call_engine("collection.apply", {"kind": "quick_actions", "id": quickshot_id})
        self._check_engine_result(result)
        self._needs_poll = True
        return result

    async def _set_preset(self, snapshot: dict[str, Any], request: ProtocolRequest) -> Any:
        preset_id = request.args.get("preset_id")
        if not isinstance(preset_id, str) or not preset_id:
            raise ProtocolError(ErrorCode.INVALID_REQUEST, "preset_id is required")
        items = snapshot.get("presets") if isinstance(snapshot.get("presets"), list) else []
        if not any(isinstance(item, dict) and item.get("id") == preset_id for item in items):
            raise ProtocolError(ErrorCode.PRESET_NOT_FOUND, f"preset_id not found: {preset_id!r}")
        args: dict[str, Any] = {"kind": "presets", "id": preset_id}
        if request.node_id:
            node = self._find_node(snapshot, request.node_id)
            args["target"] = self._control_target(node)
        result = await self._call_engine("collection.apply", args)
        self._check_engine_result(result)
        self._needs_poll = True
        return result

    # -- events ------------------------------------------------------------

    def _schedule_poll(self) -> None:
        if self._closed or self._poll_pending:
            return
        self._poll_pending = True

        async def run_once() -> None:
            try:
                # Let the response leave first; a burst of dial events then
                # coalesces into one snapshot diff.
                await asyncio.sleep(0.01)
                await self._poll_once()
            finally:
                self._poll_pending = False

        try:
            asyncio.get_running_loop().create_task(run_once())
        except RuntimeError:
            self._poll_pending = False

    async def _poll_loop(self) -> None:
        while not self._closed:
            try:
                await asyncio.sleep(self.poll_interval)
            except asyncio.CancelledError:
                return
            if not self._clients:
                continue
            await self._poll_once()

    @staticmethod
    def _normalize_state(state: dict[str, Any]) -> dict[str, Any]:
        keys = (
            "on",
            "brightness",
            "cct",
            "hue",
            "saturation",
            "gm",
            "mode",
            "effect",
            "effect_type",
            "color",
            "r",
            "g",
            "b",
            "online",
        )
        result: dict[str, Any] = {}
        for key in keys:
            if key in state and state[key] is not None:
                result[key] = state[key]
        return result

    async def _poll_once(self) -> None:
        if self._closed:
            return
        async with self._poll_lock:
            if self._closed:
                return
            try:
                snapshot = await self._snapshot()
            except Exception:
                return
            fixtures = snapshot.get("fixtures") if isinstance(snapshot.get("fixtures"), list) else []
            current: dict[str, dict[str, Any]] = {}
            node_ids: dict[str, str] = {}
            for fixture in fixtures:
                if not isinstance(fixture, dict):
                    continue
                fixture_id = fixture.get("id")
                state = fixture.get("state")
                if not isinstance(fixture_id, str) or not isinstance(state, dict):
                    continue
                current[fixture_id] = self._normalize_state(state)
                node_ids[fixture_id] = self._fixture_node_id(fixture)
            if self._baseline is None:
                self._baseline = current
                return
            events: list[dict[str, Any]] = []
            for fixture_id, state in current.items():
                previous = self._baseline.get(fixture_id)
                if previous is None:
                    continue
                events.extend(self._diff_state(node_ids.get(fixture_id, fixture_id), fixture_id, previous, state))
            self._baseline = current
            for event in events:
                await self._broadcast(event)

    def _diff_state(
        self,
        node_id: str,
        fixture_id: str,
        previous: dict[str, Any],
        current: dict[str, Any],
    ) -> list[dict[str, Any]]:
        events: list[dict[str, Any]] = []
        cause = self._last_cause.pop(fixture_id, None)

        def add(event: str, data: Any) -> None:
            events.append(v2_event(event, node_id, data, cause_by=cause))

        if "on" in previous and "on" in current and bool(previous["on"]) != bool(current["on"]):
            add("sleep_changed", not bool(current["on"]))

        brightness = current.get("brightness")
        protocol_intensity: int | None = None
        try:
            protocol_intensity = percent_to_protocol_intensity(brightness)
        except ProtocolError:
            protocol_intensity = None

        if (
            protocol_intensity is not None
            and "brightness" in previous
            and previous.get("brightness") != brightness
        ):
            add("intensity_changed", protocol_intensity)

        if "cct" in previous and "cct" in current and previous.get("cct") != current.get("cct"):
            try:
                cct = validate_cct(current["cct"])
            except ProtocolError:
                cct = None
            if cct is not None and protocol_intensity is not None:
                add("cct_changed", {"cct": cct, "intensity": protocol_intensity})

        if ("hue" in current and previous.get("hue") != current.get("hue")) or (
            "saturation" in current and previous.get("saturation") != current.get("saturation")
        ):
            try:
                hue = validate_hue(current.get("hue"))
                sat = validate_saturation(current.get("saturation"))
            except ProtocolError:
                hue = sat = None
            if hue is not None and sat is not None:
                data = {"hue": hue, "sat": sat}
                if protocol_intensity is not None:
                    data["intensity"] = protocol_intensity
                add("hsi_changed", data)

        if "color" in previous and "color" in current and previous.get("color") != current.get("color"):
            if protocol_intensity is not None:
                add("rgb_changed", {"color": current["color"], "intensity": protocol_intensity})

        current_effect = current.get("effect") or current.get("effect_type")
        previous_effect = previous.get("effect") or previous.get("effect_type")
        if current_effect and current_effect != previous_effect and protocol_intensity is not None:
            add("effect_changed", {"effect_type": current_effect, "intensity": protocol_intensity})

        return events

    async def _broadcast(self, payload: dict[str, Any]) -> None:
        if not self._clients:
            return
        try:
            encoded = _json_dumps(payload)
        except (TypeError, ValueError):
            return
        for websocket in list(self._clients):
            try:
                await websocket.send(encoded)
            except Exception:
                self._clients.pop(websocket, None)

    # -- output ------------------------------------------------------------

    async def _send(self, websocket: Any, payload: dict[str, Any]) -> None:
        try:
            encoded = _json_dumps(payload)
        except (TypeError, ValueError):
            encoded = _json_dumps(bare_error(ErrorCode.UNKNOWN_ERROR, "response is not JSON serializable"))
        try:
            await websocket.send(encoded)
        except Exception:
            self._clients.pop(websocket, None)


def _rgb_to_sdk(value: int) -> int:
    """Public 0..255 RGB channel to SDK sendRGBCommand 0..1000."""

    return int(round(value * 1000 / 255))


def _rgb_from_sdk(value: int) -> int:
    """SDK-native 0..1000 RGB channel to public 0..255."""

    return int(round(value * 255 / 1000))


def _json_dumps(payload: Any) -> str:
    return json.dumps(payload, ensure_ascii=False, allow_nan=False, separators=(",", ":"))


def _load_websockets_serve() -> Callable[..., Awaitable[Any]]:
    try:
        from websockets.asyncio.server import serve as ws_serve  # websockets >= 13
    except ImportError:
        try:
            from websockets.server import serve as ws_serve  # pragma: no cover - old fallback
        except ImportError as exc:  # pragma: no cover - dependency is declared
            raise RuntimeError(
                "the websockets package is required for the local OpenAPI adapter"
            ) from exc
    return ws_serve


async def serve(
    engine: Any,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    *,
    poll_interval: float = _DEFAULT_POLL_INTERVAL,
    request_timeout: float = _DEFAULT_REQUEST_TIMEOUT,
) -> OpenApiServer:
    """Start the local OpenAPI adapter and return its server handle."""

    server = OpenApiServer(
        engine,
        host=host,
        port=port,
        poll_interval=poll_interval,
        request_timeout=request_timeout,
    )
    await server.start()
    return server
