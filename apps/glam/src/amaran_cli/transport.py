"""Persistent native BLE Mesh transport for the standalone Amaran app.

Public interface from the shared contract:

    Transport(config: dict, home: Path)
    async connect() -> dict
    async disconnect()
    async scan() -> list[dict]
    async status(target: str = "all") -> list[dict]
    async control(args: dict) -> dict
    connected: bool

Semantics worth knowing at the call site:

  - Construction validates configuration and opens/creates the private durable
    state file, but never touches the radio. Only connect/scan/status/control
    use Bluetooth.
  - connect() establishes one persistent Bleak link and configures the mesh
    proxy whitelist. Unexpected disconnects are detected through Bleak's
    callback; the next status/control/connect call reconnects once. There is no
    background reconnect loop and no retry of a physical command.
  - status() returns {id, key, state} for each requested fixture. state is null
    when no valid status reply arrived; nothing is synthesized or marked online.
  - control() returns sent (one write per destination completed), acknowledged
    (null unless readback was requested and complete) and readback (null unless
    requested) as separate fields. acknowledged is true only when a fresh status
    readback from every target matches the requested setting. Readback keeps
    observing for a bounded settle window (status requests only, never a second
    control write) so a reply sent before the new setting took effect does not
    turn a successful command into acknowledged=false.
  - Supported proven modes are power, brightness, cct and hsi. rgb, effect, fan,
    boost and identify are rejected with an explicit unsupported_mode error
    rather than guessed at.
  - Invalid input is rejected before any radio connection is attempted. Values
    are never silently clamped.
"""

from __future__ import annotations

import asyncio
import hashlib
import hmac
import logging
import math
import os
import re
import time
from dataclasses import dataclass
from pathlib import Path

from . import telink
from .mesh import (
    CONNECT_TIMEOUT,
    GROUP_ALL,
    LOCAL_ADDRESS,
    MAX_CONNECT_CANDIDATES,
    MeshController,
    MeshError,
    MeshStateError,
    MeshStateStore,
    SCAN_TIMEOUT,
    STATUS_REQUEST_GAP,
    STATUS_TIMEOUT,
    adv_mac,
    adv_network_id,
    network_id_from_net_key,
    normalize_mac,
)

log = logging.getLogger("amaran.transport")

MAX_FIXTURES = 512
CONNECT_BUDGET = 25.0
SUPPORTED_MODES = ("power", "brightness", "cct", "hsi")
_MAC_NAME_RE = re.compile(r"^(?:[0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}$")
MIN_CCT_KELVIN = 1000
MAX_CCT_KELVIN = 20000
BRIGHTNESS_TOLERANCE = 1.0
CCT_TOLERANCE = 10
HUE_TOLERANCE = 2.0
SATURATION_TOLERANCE = 2.0
GM_TOLERANCE = 1

# Settled readback policy for control(). A fixture can answer a status request
# before it has applied a new physical setting: a T2c switching CCT -> HSI
# reported the previous CCT state to the first status request after the write,
# while an independent status call moments later reported the new HSI values.
# Readback therefore keeps observing (status requests only; the control is
# never resent) until the requested setting is seen. Every attempt, including
# the first, draws from one budget measured from the start of readback: one
# initial group's required request spacing plus the fixed settle allowance.
# Retries never extend it, and a cut-off attempt never claims completeness.
READBACK_SETTLE_TOTAL = 4.0
READBACK_SETTLE_ATTEMPTS = 3
READBACK_SETTLE_GAP = 0.25
READBACK_SETTLE_WINDOW = 0.8
READBACK_SETTLE_MIN_WINDOW = 0.35


class TransportError(MeshError, ValueError):
    """Transport failure with a stable code for the JSON wire layer.

    Codes currently used: config_error, state_error, scan_failed,
    connection_failed, connection_lost, send_failed, status_failed,
    invalid_argument, unsupported_mode, unsupported_capability.

    ValueError is in the bases so the coordinator's existing JSON error handler
    forwards .code and the safe message instead of collapsing it to
    operation_failed.
    """

    def __init__(self, code: str, message: str, *, partial: dict | None = None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.partial = partial


def _utc_now_iso() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


@dataclass(frozen=True)
class _Capabilities:
    """Capability facts imported from the vendor catalog.

    known=False means no usable catalog entry. That is never treated as proof
    of support; it only means this transport falls back to a best-effort attempt
    and reports the gap to the caller.
    """

    known: bool
    reason: str | None
    hsi: bool | None
    cct: bool | None
    cct_min: int | None
    cct_max: int | None
    gm: bool | None
    gm_min: int | None
    gm_max: int | None


@dataclass(frozen=True)
class _Fixture:
    id: str
    key: str
    name: str
    address: int
    mac: str | None
    capabilities: _Capabilities


@dataclass(frozen=True)
class _ControlPlan:
    target: str
    mode: str
    payload: bytes
    values: dict
    readback: bool


class Transport:
    """Native persistent BLE transport. See the module docstring."""

    def __init__(self, config: dict, home: Path):
        self._home = Path(home).expanduser()
        self._op_lock = asyncio.Lock()
        self._fallback_scan_salt = os.urandom(16)
        self._last_connect_error: str | None = None

        net_key, app_key, fixtures, group_all = self._parse_config(config)
        self._fixtures = fixtures
        self._group_all = group_all
        broadcast_all = config.get("broadcastAll", True)
        if not isinstance(broadcast_all, bool):
            raise TransportError("config_error", "broadcastAll must be a boolean")
        self._broadcast_all = broadcast_all

        try:
            network_id = network_id_from_net_key(net_key)
            self._state = MeshStateStore(
                self._home,
                fixture_addresses=[fixture.address for fixture in fixtures],
                network_id=network_id,
                # Telink fixtures address status replies to the provisioner at
                # 0x0001. A random provisioner source was not answered on real
                # hardware even with 0x0001 whitelisted.
                source_address=LOCAL_ADDRESS,
            )
            self._mesh = MeshController(net_key.hex(), app_key.hex(), state=self._state)
        except MeshStateError as exc:
            raise TransportError("state_error", str(exc)) from exc

    # ── safe public properties ──────────────────────────────────────────────

    @property
    def connected(self) -> bool:
        return self._mesh.is_connected

    @property
    def connection_error(self) -> str | None:
        return self._last_connect_error

    # ── configuration parsing ───────────────────────────────────────────────

    @staticmethod
    def _parse_key(value, field: str) -> bytes:
        if isinstance(value, (bytes, bytearray)):
            if len(value) != 16:
                raise TransportError("config_error", f"{field} must be 16 bytes")
            return bytes(value)
        if isinstance(value, str):
            text = value.strip()
            if not re.fullmatch(r"[0-9A-Fa-f]{32}", text):
                raise TransportError(
                    "config_error", f"{field} must be a 32-character hexadecimal string"
                )
            return bytes.fromhex(text)
        raise TransportError("config_error", f"{field} is missing or has the wrong type")

    @staticmethod
    def _cap_bool(value) -> bool | None:
        if isinstance(value, bool):
            return value
        if isinstance(value, (int, float)) and not isinstance(value, bool):
            return bool(value)
        if isinstance(value, str):
            lowered = value.strip().lower()
            if lowered in ("1", "true", "yes", "on"):
                return True
            if lowered in ("0", "false", "no", "off"):
                return False
        return None

    @staticmethod
    def _cap_int(value) -> int | None:
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            return None
        return int(value)

    @classmethod
    def _parse_capabilities(cls, value) -> _Capabilities:
        if not isinstance(value, dict):
            return _Capabilities(False, "missing", None, None, None, None, None, None, None)

        modes_raw = value.get("modes")
        modes = (
            {str(mode).strip().lower() for mode in modes_raw}
            if isinstance(modes_raw, list)
            else None
        )
        known_raw = value.get("known")
        if isinstance(known_raw, bool):
            known = known_raw
        elif modes is not None:
            known = True
        else:
            known = any(
                key in value
                for key in (
                    "power",
                    "brightness",
                    "hsi",
                    "cct",
                    "cct_min",
                    "cct_max",
                    "gm",
                    "gm_min",
                    "gm_max",
                )
            )

        if not known:
            reason = value.get("reason")
            return _Capabilities(
                False,
                str(reason) if isinstance(reason, str) and reason else "unknown",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )

        hsi = cls._cap_bool(value.get("hsi"))
        if modes is not None:
            hsi = "hsi" in modes

        cct_raw = value.get("cct")
        cct_min = cls._cap_int(value.get("cct_min"))
        cct_max = cls._cap_int(value.get("cct_max"))
        if isinstance(cct_raw, dict):
            nested_min = cls._cap_int(cct_raw.get("min"))
            nested_max = cls._cap_int(cct_raw.get("max"))
            if nested_min is not None:
                cct_min = nested_min
            if nested_max is not None:
                cct_max = nested_max
        if cct_min is not None and cct_max is not None and cct_max <= cct_min:
            cct_min = None
            cct_max = None

        if modes is not None:
            cct = "cct" in modes
        elif isinstance(cct_raw, bool):
            cct = cct_raw
        elif cct_min is not None and cct_max is not None:
            cct = True
        else:
            cct = None

        gm_raw = value.get("gm")
        gm_min = cls._cap_int(value.get("gm_min"))
        gm_max = cls._cap_int(value.get("gm_max"))
        if isinstance(gm_raw, dict):
            nested_min = cls._cap_int(gm_raw.get("min"))
            nested_max = cls._cap_int(gm_raw.get("max"))
            if nested_min is not None:
                gm_min = nested_min
            if nested_max is not None:
                gm_max = nested_max
        if gm_min is not None and gm_max is not None and gm_max <= gm_min:
            gm_min = None
            gm_max = None

        if isinstance(gm_raw, bool):
            gm = gm_raw
        elif isinstance(gm_raw, dict):
            gm = True
        elif gm_min is not None and gm_max is not None:
            gm = True
        else:
            gm = None

        return _Capabilities(
            True,
            None,
            hsi,
            cct,
            cct_min,
            cct_max,
            gm,
            gm_min,
            gm_max,
        )

    @classmethod
    def _parse_config(cls, config: dict):
        if not isinstance(config, dict):
            raise TransportError("config_error", "mesh configuration must be an object")

        net_key = cls._parse_key(config.get("netKey"), "netKey")
        app_key = cls._parse_key(config.get("appKey"), "appKey")

        group_all = config.get("groupAll", GROUP_ALL)
        if isinstance(group_all, bool) or not isinstance(group_all, int):
            raise TransportError("config_error", "groupAll must be an integer mesh address")
        if not 0x8000 <= group_all <= 0xFFFF:
            raise TransportError("config_error", "groupAll must be a group address (0x8000-0xFFFF)")

        raw_lights = config.get("lights", [])
        if raw_lights is None:
            raw_lights = []
        if not isinstance(raw_lights, list):
            raise TransportError("config_error", "lights must be a list")
        if len(raw_lights) > MAX_FIXTURES:
            raise TransportError(
                "config_error", f"at most {MAX_FIXTURES} fixtures are supported"
            )

        fixtures: list[_Fixture] = []
        seen_ids: set[str] = set()
        seen_addresses: set[int] = set()
        for index, item in enumerate(raw_lights):
            if not isinstance(item, dict):
                raise TransportError("config_error", f"light {index} must be an object")

            address = item.get("address")
            if isinstance(address, bool) or not isinstance(address, int):
                raise TransportError(
                    "config_error", f"light {index} address must be an integer"
                )
            if not 0x0001 <= address <= 0x7FFF:
                raise TransportError(
                    "config_error",
                    f"light {index} address must be a unicast mesh address (0x0001-0x7FFF)",
                )
            if address in seen_addresses:
                raise TransportError("config_error", "two fixtures share a mesh address")
            seen_addresses.add(address)

            raw_id = item.get("id")
            raw_key = item.get("key")
            fixture_id = str(raw_id).strip() if raw_id is not None else ""
            fixture_key = str(raw_key).strip() if raw_key is not None else ""
            if not fixture_id:
                fixture_id = fixture_key
            if not fixture_key:
                fixture_key = fixture_id
            if not fixture_id:
                raise TransportError(
                    "config_error", f"light {index} must have an id or key"
                )
            if fixture_id in seen_ids:
                raise TransportError("config_error", "two fixtures share an id")
            seen_ids.add(fixture_id)

            raw_name = item.get("name")
            name = str(raw_name).strip() if raw_name is not None else ""
            if not name:
                name = fixture_key

            mac = normalize_mac(item.get("mac"))
            fixtures.append(
                _Fixture(
                    id=fixture_id,
                    key=fixture_key,
                    name=name,
                    address=address,
                    mac=mac,
                    capabilities=cls._parse_capabilities(item.get("capabilities")),
                )
            )

        return net_key, app_key, fixtures, group_all

    # ── radio lifecycle ─────────────────────────────────────────────────────

    async def connect(self) -> dict:
        async with self._op_lock:
            if not self._mesh.is_connected:
                await self._connect_locked()
            return self._connection_metadata()

    async def disconnect(self) -> None:
        async with self._op_lock:
            await self._mesh.disconnect()
            self._last_connect_error = None

    async def close(self) -> None:
        await self.disconnect()

    async def scan(self) -> list[dict]:
        try:
            devices = await MeshController.scan(
                timeout=SCAN_TIMEOUT, network_id=self._mesh.network_id
            )
        except Exception as exc:
            log.warning("bluetooth scan failed (%s)", type(exc).__name__)
            raise TransportError(
                "scan_failed", "Bluetooth scan failed. Ensure Bluetooth is on and try again."
            ) from exc

        preferred_macs = {fixture.mac for fixture in self._fixtures if fixture.mac}
        records: list[dict] = []
        seen: set[str] = set()
        for device, advertisement in devices:
            address = getattr(device, "address", None)
            if not isinstance(address, str) or not address or address in seen:
                continue
            seen.add(address)

            advertised_network = adv_network_id(advertisement)
            network_match = (
                None
                if advertised_network is None
                else advertised_network == self._mesh.network_id
            )
            mac = normalize_mac(adv_mac(advertisement))
            name = self._safe_proxy_name(
                advertisement.local_name or getattr(device, "name", None),
                address,
            )
            rssi = getattr(advertisement, "rssi", None)
            if isinstance(rssi, bool) or not isinstance(rssi, (int, float)):
                rssi = None

            records.append(
                {
                    "id": self._scan_id(address),
                    "name": str(name),
                    "rssi": int(rssi) if rssi is not None else None,
                    "mesh_proxy": True,
                    "network_match": network_match,
                    "known_fixture": bool(mac and mac in preferred_macs),
                }
            )

        records.sort(
            key=lambda record: (
                record["network_match"] is True,
                record["known_fixture"],
                record["rssi"] if record["rssi"] is not None else -999,
            ),
            reverse=True,
        )
        return records

    async def _connect_locked(self) -> None:
        last_error: Exception | None = None
        deadline = time.monotonic() + CONNECT_BUDGET
        for attempt in range(2):
            remaining = deadline - time.monotonic()
            if remaining <= 2.0:
                break
            network_id = self._mesh.network_id if attempt == 0 else None
            try:
                devices = await MeshController.scan(
                    timeout=min(SCAN_TIMEOUT, remaining), network_id=network_id
                )
            except Exception as exc:
                last_error = exc
                log.info("connect scan %d failed (%s)", attempt + 1, type(exc).__name__)
                continue

            if not devices:
                log.info("connect scan %d found no mesh proxies", attempt + 1)
                continue

            try:
                await self._mesh.connect(
                    devices,
                    preferred_macs=[fixture.mac for fixture in self._fixtures if fixture.mac],
                    connect_timeout=CONNECT_TIMEOUT,
                    max_candidates=MAX_CONNECT_CANDIDATES,
                    deadline=deadline,
                )
                await self._mesh.add_filter_addresses(self._filter_addresses())
                self._last_connect_error = None
                log.info(
                    "native transport connected (iv=%d, fixtures=%d)",
                    self._mesh.iv_index,
                    len(self._fixtures),
                )
                return
            except MeshStateError as exc:
                await self._mesh.disconnect()
                raise TransportError("state_error", str(exc)) from exc
            except MeshError as exc:
                last_error = exc
                log.info(
                    "connect attempt %d failed (%s)", attempt + 1, type(exc).__name__
                )
                await self._mesh.disconnect()
            except Exception as exc:
                last_error = exc
                log.info(
                    "connect attempt %d failed (%s)", attempt + 1, type(exc).__name__
                )
                await self._mesh.disconnect()

        self._last_connect_error = "mesh proxy connection failed"
        log.warning(
            "native transport could not connect (%s)",
            type(last_error).__name__ if last_error is not None else "no proxy found",
        )
        raise TransportError(
            "connection_failed",
            "Could not connect to a mesh proxy. Ensure Bluetooth is on and the "
            "amaran Desktop app is quit.",
        )

    async def _ensure_connected_locked(self) -> None:
        if not self._mesh.is_connected:
            await self._connect_locked()

    def _connection_metadata(self) -> dict:
        address = self._mesh.connected_address
        name = self._safe_proxy_name(self._mesh.connected_name, address)
        return {
            "state": "connected",
            "proxy": {
                "id": self._scan_id(address) if address else None,
                "name": name,
                "network_match": self._mesh.connected_network_match,
            },
            "iv_index": self._mesh.iv_index,
            "fixtures": len(self._fixtures),
        }

    @staticmethod
    def _safe_proxy_name(name, address: str | None) -> str:
        text = str(name).strip() if name is not None else ""
        if not text or (address and text == address) or _MAC_NAME_RE.fullmatch(text):
            return "mesh proxy"
        return text

    def _filter_addresses(self) -> list[int]:
        addresses = [fixture.address for fixture in self._fixtures]
        addresses.append(self._group_all)
        return addresses

    def _scan_id(self, address: str) -> str:
        try:
            return self._state.scan_id(address)
        except MeshStateError:
            log.warning("using ephemeral scan identity because transport state is unavailable")
            return hmac.new(
                self._fallback_scan_salt,
                address.encode("utf-8"),
                hashlib.sha256,
            ).hexdigest()[:12]

    # ── status ──────────────────────────────────────────────────────────────

    async def status(self, target: str = "all") -> list[dict]:
        fixtures = self._resolve_target(target, allow_all=True, default_all=True)
        if not fixtures:
            return []
        async with self._op_lock:
            await self._ensure_connected_locked()
            states = await self._read_states_locked(fixtures)

        results = []
        for fixture in fixtures:
            results.append(
                {
                    "id": fixture.id,
                    "key": fixture.key,
                    "state": self._state_dict(states.get(fixture.address)),
                }
            )
        return results

    async def _read_states_locked(
        self, fixtures: list[_Fixture], *, timeout: float = STATUS_TIMEOUT
    ) -> dict:
        if not fixtures:
            return {}
        addresses = [fixture.address for fixture in fixtures]
        try:
            states = await self._mesh.collect_status(addresses, timeout=timeout)
        except MeshStateError as exc:
            raise TransportError(
                "state_error",
                "Mesh sequence or IV state could not be persisted; refusing to continue.",
            ) from exc
        except MeshError as exc:
            if not self._mesh.is_connected:
                self._last_connect_error = "mesh proxy connection lost"
                raise TransportError(
                    "connection_lost",
                    "The mesh proxy disconnected while reading status.",
                ) from exc
            log.info("status read failed (%s)", type(exc).__name__)
            raise TransportError(
                "status_failed", "Status could not be requested from the mesh proxy."
            ) from exc
        except Exception as exc:
            log.info("status read failed (%s)", type(exc).__name__)
            raise TransportError(
                "status_failed", "Status could not be requested from the mesh proxy."
            ) from exc

        if not states and not self._mesh.is_connected:
            self._last_connect_error = "mesh proxy connection lost"
            raise TransportError(
                "connection_lost", "The mesh proxy disconnected while reading status."
            )
        return states

    async def _read_settled_states_locked(
        self, plan: _ControlPlan, fixtures: list[_Fixture]
    ) -> tuple[dict, bool]:
        """Observe status until the setting is seen or the settle budget ends.

        The first reply after a control can still describe the previous mode
        (the fixture answers before it has applied the write), so a mismatch is
        re-observed instead of being reported as a failed command. Only status
        requests are repeated; the control itself is never resent. Every
        attempt shares one deadline that starts before the first request, and
        the whole attempt is capped by it, so neither group request spacing nor
        a slow write can extend the total.

        Returns the latest state seen for each fixture and whether the final
        observation attempt accounted for every fixture still outstanding. A
        fixture seen earlier but silent to the final attempt keeps its last
        known state, without the readback being reported complete.
        """
        states: dict = {}
        pending = list(fixtures)
        # Preserve an initial observation for large groups: their mandatory
        # request cadence alone can exceed the single-fixture settle allowance.
        initial_cadence = max(0, len(fixtures) - 1) * STATUS_REQUEST_GAP
        deadline = time.monotonic() + initial_cadence + READBACK_SETTLE_TOTAL
        complete = False
        attempt = 0
        while pending and attempt < READBACK_SETTLE_ATTEMPTS:
            if attempt:
                pause = min(READBACK_SETTLE_GAP, max(0.0, deadline - time.monotonic()))
                if pause:
                    await asyncio.sleep(pause)

            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break

            # collect_status spends STATUS_REQUEST_GAP between requests before
            # its listening window starts. Reserve that from the one budget for
            # the first attempt too; only the listening window is shortened.
            gap_budget = max(0, len(pending) - 1) * STATUS_REQUEST_GAP
            base = STATUS_TIMEOUT if attempt == 0 else READBACK_SETTLE_WINDOW
            window = min(base, remaining - gap_budget)
            # The first attempt only needs whatever listen time is left after
            # the request cadence; a retry needs a usable window to be worth
            # sending another request.
            floor = READBACK_SETTLE_MIN_WINDOW if attempt else 0.0
            if window <= floor:
                break

            try:
                observed = await asyncio.wait_for(
                    self._read_states_locked(pending, timeout=window),
                    timeout=remaining,
                )
            except asyncio.TimeoutError:
                # The shared budget ran out with requests or replies still in
                # flight. Keep the states already observed, but never present
                # this cut-off final attempt as complete.
                complete = False
                break

            states.update(observed)
            pending = [
                fixture
                for fixture in pending
                if fixture.address not in observed
                or not self._matches(plan, observed[fixture.address])
            ]
            complete = all(fixture.address in observed for fixture in pending)
            attempt += 1
        return states, complete

    @staticmethod
    def _state_dict(status) -> dict | None:
        """Map a real Telink status reply to the public state object.

        Only mode-relevant fields are included. The store deliberately rejects
        a CCT of 0, so an HSI reply must not pretend cct=0, and CCT replies
        must not pretend hue/saturation=0. Missing fields stay unknown.
        """
        if status is None:
            return None
        state = {
            "on": bool(status.on),
            "brightness": round(status.intensity / 10.0, 1),
            "mode": "hsi" if status.is_hs else "cct",
            "online": True,
            "observed_at": _utc_now_iso(),
        }
        if status.is_hs:
            state["hue"] = int(status.hue)
            state["saturation"] = int(status.sat)
        else:
            cct_kelvin = int(status.cct_kelvin)
            if 1000 <= cct_kelvin <= 20000:
                state["cct"] = cct_kelvin
            state["gm"] = int(status.gm)
        return state

    # ── control ─────────────────────────────────────────────────────────────

    async def control(self, args: dict) -> dict:
        plan = self._validate_control(args)
        fixtures = self._resolve_target(plan.target, allow_all=True, default_all=False)
        if not fixtures:
            raise TransportError("invalid_argument", "no fixtures are configured")
        capability_warnings = self._check_capabilities(plan, fixtures)
        if self._broadcast_all and plan.target.strip().lower() in ("all", "*"):
            destinations = [self._group_all]
        else:
            destinations = [fixture.address for fixture in fixtures]

        async with self._op_lock:
            await self._ensure_connected_locked()
            sent_count = 0
            try:
                for destination in destinations:
                    await self._mesh.send(
                        destination,
                        telink.OP_TELINK_CMD,
                        plan.payload,
                        retries=1,
                    )
                    sent_count += 1
            except MeshStateError as exc:
                raise TransportError(
                    "state_error",
                    "Mesh sequence or IV state could not be persisted; refusing to continue.",
                    partial={
                        "sent_count": sent_count,
                        "destination_count": len(destinations),
                    },
                ) from exc
            except MeshError as exc:
                if not self._mesh.is_connected:
                    self._last_connect_error = "mesh proxy connection lost"
                log.info("control send failed (%s)", type(exc).__name__)
                raise TransportError(
                    "send_failed",
                    f"Command was sent to {sent_count} of {len(destinations)} "
                    "destination(s) and was not retried.",
                    partial={
                        "sent_count": sent_count,
                        "destination_count": len(destinations),
                    },
                ) from exc
            except Exception as exc:
                if not self._mesh.is_connected:
                    self._last_connect_error = "mesh proxy connection lost"
                log.info("control send failed (%s)", type(exc).__name__)
                raise TransportError(
                    "send_failed",
                    f"Command was sent to {sent_count} of {len(destinations)} "
                    "destination(s) and was not retried.",
                    partial={
                        "sent_count": sent_count,
                        "destination_count": len(destinations),
                    },
                ) from exc

            # Keep the operation lock through readback so a concurrent control
            # cannot be mistaken for an acknowledgement of this one.
            readback_states: dict | None = None
            readback_observed_complete = False
            readback_error: str | None = None
            if plan.readback:
                try:
                    readback_states, readback_observed_complete = (
                        await self._read_settled_states_locked(plan, fixtures)
                    )
                except TransportError as exc:
                    readback_error = exc.message

        result = {
            "target": plan.target,
            "mode": plan.mode,
            "targets": [{"id": fixture.id, "key": fixture.key} for fixture in fixtures],
            "sent": True,
            "sent_count": sent_count,
            "acknowledged": None,
            "readback": None,
            "readback_attempted": False,
            "readback_complete": False,
        }
        if plan.mode in ("cct", "hsi"):
            result["capability_known"] = not capability_warnings
            if capability_warnings:
                result["capability_warnings"] = capability_warnings

        if plan.readback:
            result["readback_attempted"] = True
            if readback_error is not None:
                result["readback_error"] = readback_error
                return result

            states = readback_states or {}
            items = []
            complete = readback_observed_complete
            all_match = True
            for fixture in fixtures:
                status = states.get(fixture.address)
                match = self._matches(plan, status) if status is not None else None
                if status is None:
                    complete = False
                all_match = all_match and (match is True)
                items.append(
                    {
                        "id": fixture.id,
                        "key": fixture.key,
                        "state": self._state_dict(status),
                        "matches": match,
                    }
                )
            result["readback"] = items
            result["readback_complete"] = complete
            result["acknowledged"] = all_match if complete else None

        return result

    @classmethod
    def _check_capabilities(
        cls, plan: _ControlPlan, fixtures: list[_Fixture]
    ) -> list[dict]:
        """Reject known-unsupported CCT/HSI before connecting or writing.

        Imported catalog data is authoritative when it says a fixture lacks a
        mode or when a requested CCT/gm value is outside its documented range.
        Unknown capability data is never promoted to "supported": the command
        remains best-effort and the result carries an explicit warning instead
        of a fabricated capability claim.
        """
        if plan.mode not in ("cct", "hsi"):
            return []

        warnings: list[dict] = []
        for fixture in fixtures:
            caps = fixture.capabilities
            if not caps.known:
                warnings.append(
                    {
                        "id": fixture.id,
                        "key": fixture.key,
                        "reason": caps.reason or "capabilities unknown",
                    }
                )
                continue

            if plan.mode == "hsi":
                if caps.hsi is False:
                    raise TransportError(
                        "unsupported_capability",
                        f"fixture {fixture.key!r} does not support HSI color",
                    )
                if caps.hsi is None:
                    warnings.append(
                        {
                            "id": fixture.id,
                            "key": fixture.key,
                            "reason": "HSI support is not specified",
                        }
                    )
                continue

            if caps.cct is False:
                raise TransportError(
                    "unsupported_capability",
                    f"fixture {fixture.key!r} does not support CCT",
                )
            if caps.cct is None:
                warnings.append(
                    {
                        "id": fixture.id,
                        "key": fixture.key,
                        "reason": "CCT support is not specified",
                    }
                )

            kelvin = plan.values["cct"]
            if (
                caps.cct_min is not None
                and caps.cct_max is not None
                and not caps.cct_min <= kelvin <= caps.cct_max
            ):
                raise TransportError(
                    "unsupported_capability",
                    f"fixture {fixture.key!r} supports CCT "
                    f"{caps.cct_min}-{caps.cct_max} K",
                )

            gm = plan.values["gm"]
            if gm:
                if caps.gm is False:
                    raise TransportError(
                        "unsupported_capability",
                        f"fixture {fixture.key!r} does not support green/magenta shift",
                    )
                if (
                    caps.gm_min is not None
                    and caps.gm_max is not None
                    and not caps.gm_min <= gm <= caps.gm_max
                ):
                    raise TransportError(
                        "unsupported_capability",
                        f"fixture {fixture.key!r} supports gm "
                        f"{caps.gm_min}..{caps.gm_max}",
                    )
        return warnings

    @classmethod
    def validation_fixture(cls, fixture: dict) -> _Fixture:
        """Build a pure validation fact from a public fixture snapshot.

        This deliberately avoids constructing Transport: the daemon needs to
        validate an SDK-routed command without opening the private mesh state
        file or touching Bluetooth. Configuration shape is checked here; the
        control value ranges still come from _validate_control.
        """
        if not isinstance(fixture, dict):
            raise TransportError("config_error", "fixture must be an object")
        address = fixture.get("address")
        if isinstance(address, bool) or not isinstance(address, int):
            raise TransportError("config_error", "fixture address must be an integer")
        # Address 1 is reserved for the provisioner in the stored mesh
        # configuration; match that existing limit instead of the wider native
        # parser allowance.
        if not 0x0002 <= address <= 0x7FFF:
            raise TransportError(
                "config_error", "fixture address must be 2..32767"
            )
        raw_id = fixture.get("id")
        raw_key = fixture.get("key")
        fixture_id = str(raw_id).strip() if raw_id is not None else ""
        fixture_key = str(raw_key).strip() if raw_key is not None else ""
        if not fixture_id:
            fixture_id = fixture_key
        if not fixture_key:
            fixture_key = fixture_id
        if not fixture_id:
            raise TransportError("config_error", "fixture must have an id or key")
        name = str(fixture.get("name") or fixture_key).strip() or fixture_key
        return _Fixture(
            id=fixture_id,
            key=fixture_key,
            name=name,
            address=address,
            mac=normalize_mac(fixture.get("mac")),
            capabilities=cls._parse_capabilities(fixture.get("capabilities")),
        )

    @classmethod
    def prepare_control(
        cls, args: dict, fixtures: list[dict]
    ) -> tuple[list[tuple[_Fixture, _ControlPlan, list[dict]]], list[dict]]:
        """Validate one basic control for every selected fixture before a send.

        The same pure validator and capability policy as Transport.control()
        are used, but no Transport instance is created. A failure for any
        fixture aborts the whole group before the caller sends anything.
        """
        prepared: list[tuple[_Fixture, _ControlPlan, list[dict]]] = []
        all_warnings: list[dict] = []
        for fixture in fixtures:
            fact = cls.validation_fixture(fixture)
            plan = cls._validate_control(dict(args, target=fact.key))
            warnings = cls._check_capabilities(plan, [fact])
            prepared.append((fact, plan, warnings))
            all_warnings.extend(warnings)
        return prepared, all_warnings

    @classmethod
    def _validate_control(cls, args: dict) -> _ControlPlan:
        if not isinstance(args, dict):
            raise TransportError("invalid_argument", "control arguments must be an object")

        raw_mode = args.get("mode")
        if not isinstance(raw_mode, str) or not raw_mode.strip():
            raise TransportError("invalid_argument", "mode is required")
        mode = raw_mode.strip().lower()
        if mode not in SUPPORTED_MODES:
            raise TransportError(
                "unsupported_mode",
                f"mode {raw_mode!r} is not implemented by the native transport; "
                f"supported modes: {', '.join(SUPPORTED_MODES)}",
            )

        raw_target = args.get("target")
        if not isinstance(raw_target, str) or not raw_target.strip():
            raise TransportError("invalid_argument", "target is required")
        target = raw_target.strip()

        readback = args.get("readback", False)
        if readback is None:
            readback = False
        if not isinstance(readback, bool):
            raise TransportError("invalid_argument", "readback must be a boolean")

        allowed = {"target", "mode", "readback"}
        values: dict = {}

        if mode == "power":
            allowed.add("on")
            on = args.get("on")
            if not isinstance(on, bool):
                raise TransportError("invalid_argument", "on must be a boolean")
            values["on"] = on
            payload = telink.onoff(on)

        elif mode == "brightness":
            allowed.add("brightness")
            brightness = cls._number(
                args.get("brightness"), "brightness", 0, 100
            )
            intensity = int(round(brightness * 10))
            values["brightness"] = brightness
            values["intensity"] = intensity
            payload = telink.brightness(intensity)

        elif mode == "cct":
            allowed.update({"brightness", "cct", "gm"})
            brightness = cls._number(
                args.get("brightness"), "brightness", 0, 100
            )
            cct_value = cls._number(
                args.get("cct"), "cct", MIN_CCT_KELVIN, MAX_CCT_KELVIN, integer=True
            )
            cct_kelvin = int(cct_value)
            gm_raw = args.get("gm", 0)
            if gm_raw is None:
                gm_raw = 0
            gm = int(cls._number(gm_raw, "gm", -10, 10, integer=True))
            intensity = int(round(brightness * 10))
            values.update(
                {
                    "brightness": brightness,
                    "intensity": intensity,
                    "cct": cct_kelvin,
                    "gm": gm,
                }
            )
            payload = telink.cct(cct_kelvin, intensity, gm)

        else:  # hsi
            allowed.update({"brightness", "hue", "saturation"})
            brightness = cls._number(
                args.get("brightness"), "brightness", 0, 100
            )
            hue = cls._number(args.get("hue"), "hue", 0, 360)
            saturation = cls._number(args.get("saturation"), "saturation", 0, 100)
            intensity = int(round(brightness * 10))
            values.update(
                {
                    "brightness": brightness,
                    "intensity": intensity,
                    "hue": hue,
                    "saturation": saturation,
                }
            )
            payload = telink.hsi(hue, saturation, intensity)

        for key, value in args.items():
            if key not in allowed and value is not None:
                raise TransportError(
                    "invalid_argument",
                    f"field {key!r} is not valid for mode {mode!r}",
                )

        return _ControlPlan(
            target=target,
            mode=mode,
            payload=payload,
            values=values,
            readback=bool(readback),
        )

    @staticmethod
    def _number(value, field: str, minimum: float, maximum: float, *, integer: bool = False) -> float:
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise TransportError("invalid_argument", f"{field} must be a number")
        number = float(value)
        if not math.isfinite(number):
            raise TransportError("invalid_argument", f"{field} must be finite")
        if number < minimum or number > maximum:
            raise TransportError(
                "invalid_argument",
                f"{field} must be between {minimum:g} and {maximum:g}",
            )
        if integer and not number.is_integer():
            raise TransportError("invalid_argument", f"{field} must be an integer")
        return number

    @staticmethod
    def _matches(plan: _ControlPlan, status) -> bool:
        values = plan.values
        if plan.mode == "power":
            return bool(status.on) == bool(values["on"])

        brightness_matches = (
            abs((status.intensity / 10.0) - values["brightness"])
            <= BRIGHTNESS_TOLERANCE
        )
        if plan.mode == "brightness":
            return brightness_matches

        if plan.mode == "cct":
            return (
                not status.is_hs
                and brightness_matches
                and abs(status.cct_kelvin - values["cct"]) <= CCT_TOLERANCE
                and abs(status.gm - values["gm"]) <= GM_TOLERANCE
            )

        if plan.mode == "hsi":
            hue_delta = abs((status.hue - values["hue"] + 180) % 360 - 180)
            return (
                status.is_hs
                and brightness_matches
                and hue_delta <= HUE_TOLERANCE
                and abs(status.sat - values["saturation"]) <= SATURATION_TOLERANCE
            )

        return False

    @classmethod
    def _status_from_menu(cls, plan: _ControlPlan, state) -> telink.TelinkStatus | None:
        """Normalize a public getCurrentMenu state for the native comparison."""
        if not isinstance(state, dict):
            return None
        on = state.get("on")
        if not isinstance(on, bool):
            return None
        brightness = state.get("brightness")
        has_brightness = (
            not isinstance(brightness, bool)
            and isinstance(brightness, (int, float))
        )
        if not has_brightness and plan.mode != "power":
            return None
        intensity = int(round(float(brightness) * 10)) if has_brightness else 0
        mode = state.get("mode")
        is_hs = mode == "hsi"
        if plan.mode in ("power", "brightness"):
            return telink.TelinkStatus(on, is_hs, intensity, 0, 0, 0, 0, 0)
        if plan.mode == "cct":
            if mode is None:
                return None
            if mode == "cct":
                cct = state.get("cct")
                gm = state.get("gm")
                if isinstance(cct, bool) or not isinstance(cct, (int, float)):
                    return None
                if isinstance(gm, bool) or not isinstance(gm, (int, float)):
                    return None
                return telink.TelinkStatus(
                    on, False, intensity, int(cct), int(gm), 0, 0, 0
                )
            return telink.TelinkStatus(on, is_hs, intensity, 0, 0, 0, 0, 0)
        if plan.mode == "hsi":
            if mode is None:
                return None
            if mode == "hsi":
                hue = state.get("hue")
                sat = state.get("saturation")
                if isinstance(hue, bool) or not isinstance(hue, (int, float)):
                    return None
                if isinstance(sat, bool) or not isinstance(sat, (int, float)):
                    return None
                return telink.TelinkStatus(
                    on, True, intensity, 0, 0, int(hue), int(sat), 0
                )
            return telink.TelinkStatus(on, False, intensity, 0, 0, 0, 0, 0)
        return None

    @classmethod
    def matches_menu(cls, plan: _ControlPlan, state) -> bool | None:
        """Compare expected units with a fresh public menu state.

        None means the state did not contain enough information to judge it;
        a state that is known to be in another mode is a real mismatch.
        """
        status = cls._status_from_menu(plan, state)
        if status is None:
            return None
        return cls._matches(plan, status)

    @staticmethod
    def readback_state(state: dict | None) -> dict | None:
        """Project a public SDK state onto the native readback state shape."""
        if not isinstance(state, dict):
            return None
        result = {}
        for key in (
            "on",
            "brightness",
            "mode",
            "online",
            "cct",
            "gm",
            "hue",
            "saturation",
        ):
            value = state.get(key)
            if value is not None:
                result[key] = value
        result.setdefault("online", True)
        observed = state.get("observed_at")
        result["observed_at"] = (
            observed if isinstance(observed, str) and observed else _utc_now_iso()
        )
        return result

    # ── target matching ─────────────────────────────────────────────────────

    def _resolve_target(
        self, target, *, allow_all: bool, default_all: bool
    ) -> list[_Fixture]:
        if target is None or (isinstance(target, str) and not target.strip()):
            if default_all:
                target = "all"
            else:
                raise TransportError("invalid_argument", "target is required")
        if not isinstance(target, str):
            raise TransportError("invalid_argument", "target must be a string")

        text = target.strip()
        lowered = text.lower()
        if lowered in ("all", "*"):
            if not allow_all:
                raise TransportError("invalid_argument", "target is required")
            return list(self._fixtures)

        # Exact ids/keys/names win over substring matches. The daemon asks for
        # one fixture by key; without this, a key that is a prefix of another
        # would return both rows.
        exact = [
            fixture
            for fixture in self._fixtures
            if lowered == fixture.id.lower()
            or lowered == fixture.key.lower()
            or lowered == fixture.name.lower()
        ]
        if exact:
            return exact

        hits = [
            fixture
            for fixture in self._fixtures
            if lowered in fixture.id.lower()
            or lowered in fixture.key.lower()
            or lowered in fixture.name.lower()
        ]
        if not hits:
            raise TransportError("invalid_argument", f"no fixture matches target {text!r}")
        return hits
