"""Standalone device lifecycle for the replacement app.

The engine injects an async sdk_call(method, params) that owns the SDK bridge
and merges a successful provisionDevice private config through
Store.apply_sdk_config. This module never starts Bluetooth, reads a vendor
runtime, or touches a real device by itself. Everything here is testable with an
inline store and a fake sdk_call.

dispatch returns JSON-safe envelopes:

    {"ok": True, "action": "...", "result": {...}}
    {"ok": False, "action": "...", "error": {"code": "...", "message": "..."}}

Net keys, app keys, device keys, MAC addresses and private configuration are
never returned or logged.

Removal and local forget return sdk_reload_required=true: the parent must stop
the SDK bridge before its next call so the worker reloads the store without
the removed fixture. Otherwise a later pair can resurrect that fixture or
collide on its unicast address. Scans request one stopScan in cleanup without
stopping the SDK worker, so device_refs stay valid. Forget/removal records a
network-scoped hashed local binding tombstone and sets broadcastAll=false.
"""

from __future__ import annotations

import asyncio
import logging
import math
import re
from typing import Any, Awaitable, Callable

log = logging.getLogger("amaran.devices")

ACTIONS = (
    "network.create",
    "devices.scan",
    "devices.pair",
    "devices.rename",
    "devices.remove",
    "devices.forget",
)

CONFIRMATION_REQUIRED = frozenset(
    {"devices.pair", "devices.remove", "devices.forget"}
)

_ADDRESS_LOW = 2
_ADDRESS_HIGH = 1023
_GROUP_ALL = 0xC000
_FIXTURE_FIELDS = (
    "id",
    "key",
    "name",
    "address",
    "model",
    "capabilities",
    "state",
)
_CODE_RE = re.compile(r"[a-z][a-z0-9_]{0,48}")
_SECRET_HEX = re.compile(r"[0-9A-Fa-f]{12,}")
_MAC_TEXT = re.compile(r"(?:[0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}")
_PATH_TEXT = re.compile(
    r"(?:/Users|/home|/private|/var|/opt|/tmp)[^\s\"']*"
)


class DeviceError(ValueError):
    """A safe, typed lifecycle failure."""

    def __init__(
        self,
        code: str,
        message: str,
        details: dict[str, Any] | None = None,
    ) -> None:
        self.code = code
        self.details = details
        super().__init__(message)


_PAIR_UNKNOWN = "Pairing outcome is unknown; the local record was preserved"
_RESET_UNKNOWN = "The reset outcome is unknown; the local record was preserved"


def _outcome_error(
    code: str,
    message: str,
    address: int,
    **details: Any,
) -> DeviceError:
    return DeviceError(code, message, {"address": address, **details})


def _action_name(action: Any) -> str:
    if not isinstance(action, str):
        return "unknown"
    return action[:80]


def _json_safe(value: Any) -> Any:
    if isinstance(value, float) and not math.isfinite(value):
        return None
    if isinstance(value, dict):
        return {str(key): _json_safe(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [_json_safe(item) for item in value]
    if isinstance(value, (str, int, float, bool)) or value is None:
        return value
    return None


def _safe_message(message: Any) -> str:
    text = " ".join(str(message or "").split())
    text = _MAC_TEXT.sub("[redacted]", text)
    text = _SECRET_HEX.sub("[redacted]", text)
    text = _PATH_TEXT.sub("[path]", text)
    return text[:300]


def _error(
    action: str,
    code: str,
    message: str,
    details: dict[str, Any] | None = None,
) -> dict[str, Any]:
    payload: dict[str, Any] = {
        "ok": False,
        "action": action,
        "error": {"code": code, "message": _safe_message(message)},
    }
    if details:
        payload["error"]["details"] = details
    return _json_safe(payload)


def _public_fixture(fixture: Any) -> dict[str, Any] | None:
    if not isinstance(fixture, dict):
        return None
    return {
        key: fixture.get(key)
        for key in _FIXTURE_FIELDS
        if fixture.get(key) is not None
    }


def _public_device(device: Any) -> dict[str, Any] | None:
    if not isinstance(device, dict):
        return None
    reference = device.get("device_ref")
    if not isinstance(reference, str) or not reference.strip():
        return None
    result: dict[str, Any] = {"device_ref": reference.strip()[:128]}
    name = device.get("name")
    if isinstance(name, str) and name.strip():
        result["name"] = " ".join(name.split())[:256]
    rssi = device.get("rssi")
    if isinstance(rssi, int) and not isinstance(rssi, bool):
        result["rssi"] = rssi
    uuid_value = device.get("uuid")
    if isinstance(uuid_value, str):
        normalized_uuid = uuid_value.strip().replace("-", "")
        if re.fullmatch(r"[0-9A-Fa-f]{32}", normalized_uuid):
            result["uuid"] = normalized_uuid
    return result


class DeviceService:
    """Own the standalone network and device lifecycle actions."""

    def __init__(
        self,
        store: Any,
        sdk_call: Callable[[str, dict[str, Any]], Awaitable[dict[str, Any]]],
    ) -> None:
        if not callable(sdk_call):
            raise TypeError("sdk_call must be callable")
        self.store = store
        self._sdk_call = sdk_call
        self._lock = asyncio.Lock()

    async def dispatch(
        self, action: str, args: dict[str, Any] | None = None
    ) -> dict[str, Any]:
        name = _action_name(action)
        if action not in ACTIONS:
            return _error(name, "unknown_action", "Unknown device action")
        if args is None:
            args = {}
        if not isinstance(args, dict):
            return _error(name, "invalid_argument", "args must be an object")
        if any(not isinstance(key, str) for key in args):
            return _error(
                name, "invalid_argument", "argument names must be strings"
            )
        try:
            async with self._lock:
                handler = getattr(self, "_handle_" + action.replace(".", "_"))
                result = await handler(args)
            return _json_safe({"ok": True, "action": action, "result": result})
        except DeviceError as exc:
            log.warning("device action %s failed: %s", name, exc.code)
            return _error(name, exc.code, str(exc), exc.details)
        except TimeoutError:
            log.warning("device action %s failed: timeout", name)
            return _error(name, "timeout", "The device operation timed out")
        except ValueError as exc:
            code = getattr(exc, "code", "invalid_argument")
            if not isinstance(code, str) or _CODE_RE.fullmatch(code) is None:
                code = "invalid_argument"
            log.warning("device action %s failed: %s", name, code)
            return _error(name, code, str(exc))
        except Exception as exc:
            log.warning(
                "device action %s failed: %s", name, type(exc).__name__
            )
            return _error(
                name,
                "operation_failed",
                "The device operation failed",
            )

    # -- action handlers -------------------------------------------------

    async def _handle_network_create(
        self, args: dict[str, Any]
    ) -> dict[str, Any]:
        self._allow(args, {"name"})
        name = args.get("name")
        if name is not None:
            name = self._clean_name(name)
        try:
            network = self.store.create_network(name)
        except ValueError as exc:
            text = str(exc)
            if "refusing to" in text:
                raise DeviceError("store_not_empty", text) from None
            raise
        catalog: dict[str, Any]
        try:
            catalog = self.store.bootstrap_catalog()
        except Exception as exc:
            catalog = {
                "available": False,
                "imported": False,
                "reason": "invalid_catalog",
                "error": _safe_message(exc),
            }
        return {
            "created": True,
            "mesh": network["mesh"],
            "catalog": catalog,
        }

    async def _handle_devices_scan(
        self, args: dict[str, Any]
    ) -> dict[str, Any]:
        self._allow(args, set())
        mesh = self.store.mesh_config()
        if not isinstance(mesh, dict) or not self._has_network(mesh):
            raise DeviceError(
                "network_required", "Create a network before scanning"
            )
        stop_error: str | None = None
        stop_confirmed: bool | None = None
        try:
            try:
                response = await self._sdk_call("scanUnprovisionedDevice", {"timeout": 6})
            except TimeoutError:
                raise DeviceError(
                    "scan_unconfirmed", "The scan did not finish"
                ) from None
            except ValueError as exc:
                if getattr(exc, "code", None) == "timeout":
                    raise DeviceError(
                        "scan_unconfirmed", "The scan did not finish"
                    ) from None
                raise
            if not isinstance(response, dict):
                raise DeviceError(
                    "scan_invalid",
                    "The SDK returned an invalid scan result",
                )
            if response.get("completed") is False:
                raise DeviceError(
                    "scan_unconfirmed", "The SDK did not complete the scan"
                )
            if response.get("accepted") is False:
                raise DeviceError(
                    "scan_rejected", "The SDK rejected the scan"
                )
            raw_devices = response.get("devices")
            if not isinstance(raw_devices, list):
                raise DeviceError(
                    "scan_invalid", "The SDK returned no device list"
                )
            devices = [
                device
                for device in (
                    _public_device(item) for item in raw_devices
                )
                if device is not None
            ]
        finally:
            stop_error, stop_confirmed = await self._stop_scan()
        result: dict[str, Any] = {
            "devices": devices,
            "count": len(devices),
            "scan_cleanup": {
                "requested": True,
                "confirmed": stop_confirmed,
                "error": stop_error,
            },
        }
        if stop_error is not None:
            result["warnings"] = ["scan_stop_failed"]
        return result

    async def _handle_devices_pair(
        self, args: dict[str, Any]
    ) -> dict[str, Any]:
        self._allow(args, {"device_ref", "name", "confirm"})
        self._confirm(args)
        reference = self._require(args, "device_ref")
        if (
            not isinstance(reference, str)
            or not reference.strip()
            or len(reference) > 128
            or any(ord(char) < 32 for char in reference)
        ):
            raise DeviceError(
                "invalid_argument",
                "device_ref must come from a completed scan",
            )
        reference = reference.strip()
        name = None
        if args.get("name") is not None:
            name = self._clean_name(args["name"])

        mesh = self.store.mesh_config()
        if not isinstance(mesh, dict):
            mesh = {}
        if not self._has_network(mesh):
            if any(
                mesh.get(key)
                for key in ("netKey", "net_key", "appKey", "app_key")
            ):
                raise DeviceError(
                    "network_invalid",
                    "The stored mesh configuration is incomplete",
                )
            raise DeviceError(
                "network_required", "Create a network before pairing"
            )
        group_all = self._group_all(mesh)
        fixtures = self.store.snapshot().get("fixtures")
        if not isinstance(fixtures, list):
            fixtures = []
        address = self._free_address(mesh, fixtures)

        try:
            response = await self._pair_discovered_device(reference, address)
        except DeviceError:
            raise
        except TimeoutError:
            raise _outcome_error("pair_unconfirmed", _PAIR_UNKNOWN, address) from None
        except ValueError as exc:
            code = getattr(exc, "code", None)
            if code is None or code in {
                "timeout",
                "worker_exited",
                "persistence_failed",
                "invalid_config",
            }:
                raise _outcome_error("pair_unconfirmed", _PAIR_UNKNOWN, address) from None
            raise DeviceError(
                "pair_failed",
                _safe_message(exc) or "The SDK rejected pairing",
                {"address": address},
            ) from None
        except Exception:
            raise _outcome_error("pair_unconfirmed", _PAIR_UNKNOWN, address) from None

        if not isinstance(response, dict):
            raise _outcome_error("pair_unconfirmed", _PAIR_UNKNOWN, address)
        if response.get("completed") is False:
            raise _outcome_error(
                "pair_unconfirmed",
                "Pairing did not complete; the local record was preserved",
                address,
            )
        if response.get("success") is not True:
            if response.get("success") is False:
                if response.get("config_incomplete") is True or response.get(
                    "identity_conflict"
                ) is True:
                    raise DeviceError(
                        "pair_unconfirmed",
                        "The SDK provisioned a node but could not persist "
                        "a consistent identity; reconcile before retrying",
                        {
                            "address": address,
                            "config_incomplete": True,
                        },
                    )
                raise DeviceError(
                    "pair_failed",
                    _safe_message(response.get("message"))
                    or "The SDK did not provision the device",
                    {"address": address},
                )
            raise _outcome_error("pair_unconfirmed", _PAIR_UNKNOWN, address)

        node = response.get("node")
        reported = node.get("address") if isinstance(node, dict) else None
        if isinstance(reported, int) and not isinstance(reported, bool):
            node_address = reported
        else:
            node_address = address
        if (
            node_address < _ADDRESS_LOW
            or node_address > 0x7FFF
            or node_address != address
        ):
            raise DeviceError(
                "pair_identity_mismatch",
                "The SDK reported a different unicast address; "
                "the local record was preserved",
                {"expected": address, "reported": node_address},
            )

        configured = False
        group_error = None
        try:
            group = await self._sdk_call(
                "addNodeToGroup",
                {
                    "nodeAddress": node_address,
                    "groupAddress": group_all,
                },
            )
        except TimeoutError:
            group_error = "timeout"
        except ValueError as exc:
            group_error = _safe_message(exc) or "sdk_error"
        except Exception:
            group_error = "operation_failed"
        else:
            if isinstance(group, dict) and group.get("success") is True:
                configured = True
            elif isinstance(group, dict) and group.get(
                "accepted"
            ) is False:
                group_error = "rejected"
            else:
                group_error = "unconfirmed"
        if not configured:
            log.warning(
                "pair succeeded but All group subscription was not "
                "confirmed (address %s)",
                node_address,
            )

        fixture = self._find_fixture(node, node_address)
        name_result = None
        if name is not None:
            if fixture is not None:
                try:
                    renamed = self.store.rename_fixture(
                        str(fixture["id"]), name
                    )
                except ValueError as exc:
                    name_result = {
                        "updated": False,
                        "error": _safe_message(exc),
                    }
                else:
                    fixture = _public_fixture(renamed)
                    name_result = {"updated": True}
            else:
                name_result = {
                    "updated": False,
                    "error": "fixture_record_missing",
                }
        warnings = []
        if fixture is None:
            warnings.append("fixture_record_not_materialized")
        if name_result is not None and not name_result["updated"]:
            warnings.append("rename_not_applied")
        return {
            "paired": True,
            "configured": configured,
            "address": node_address,
            "fixture": fixture,
            "stored": fixture is not None,
            "all_group": {
                "address": group_all,
                "subscribed": configured,
                "error": group_error,
            },
            "name": name_result,
            "warnings": warnings,
        }

    async def _pair_discovered_device(self, reference: str, address: int) -> dict[str, Any]:
        # The SDK stops discovery itself and looks up the retained Device by
        # UUID. It may suppress duplicate scan callbacks, so requiring another
        # discovery event here would incorrectly expire a valid selection.
        try:
            return await self._sdk_call("provisionDevice", {
                "device_ref": reference, "meshAddress": address, "confirm": True,
            })
        finally:
            await self._stop_scan()

    async def _handle_devices_rename(
        self, args: dict[str, Any]
    ) -> dict[str, Any]:
        self._allow(args, {"id", "name"})
        fixture_id = self._require(args, "id")
        name = self._clean_name(self._require(args, "name"))
        if not isinstance(fixture_id, str):
            raise DeviceError("invalid_argument", "id must be a string")
        try:
            fixture = self.store.rename_fixture(fixture_id, name)
        except ValueError as exc:
            text = str(exc)
            if text == "unknown fixture id":
                raise DeviceError(
                    "fixture_not_found", "Unknown fixture id"
                ) from None
            if text.startswith("fixture has no private"):
                raise DeviceError("fixture_not_configured", text) from None
            raise
        return {"renamed": True, "fixture": _public_fixture(fixture)}

    async def _handle_devices_remove(
        self, args: dict[str, Any]
    ) -> dict[str, Any]:
        self._allow(args, {"id", "confirm"})
        self._confirm(args)
        fixture_id = self._require(args, "id")
        if not isinstance(fixture_id, str):
            raise DeviceError("invalid_argument", "id must be a string")
        fixture = self._snapshot_fixture(fixture_id)
        if fixture is None:
            raise DeviceError("fixture_not_found", "Unknown fixture id")
        address = fixture.get("address")
        if (
            isinstance(address, bool)
            or not isinstance(address, int)
            or not _ADDRESS_LOW <= address <= 0x7FFF
        ):
            raise DeviceError(
                "address_unknown",
                "The fixture has no unicast address to reset",
            )

        try:
            response = await self._sdk_call(
                "resetNode", {"address": address, "confirm": True}
            )
        except TimeoutError:
            raise _outcome_error("reset_unconfirmed", _RESET_UNKNOWN, address) from None
        except ValueError as exc:
            code = getattr(exc, "code", None)
            if code is None or code in {"timeout", "worker_exited"}:
                raise _outcome_error("reset_unconfirmed", _RESET_UNKNOWN, address) from None
            raise DeviceError(
                "reset_failed",
                _safe_message(exc) or "The SDK rejected the reset",
                {"address": address},
            ) from None
        except Exception:
            raise _outcome_error("reset_unconfirmed", _RESET_UNKNOWN, address) from None

        if not isinstance(response, dict):
            raise _outcome_error("reset_unconfirmed", _RESET_UNKNOWN, address)
        reset_confirmed = response.get("reset_confirmed")
        success = response.get("success")
        if success is False or response.get("accepted") is False:
            raise DeviceError(
                "reset_failed",
                "The SDK reported reset failure; the local record was preserved",
                {"address": address},
            )
        verification = {"verified": True, "source": "sdk"}
        if (response.get("completed") is False or reset_confirmed is False
                or (success is not True and reset_confirmed is not True)):
            # resetNode's string callback is informational. A fresh matching
            # unprovisioned advertisement is independent proof of removal;
            # absence of a mesh reply, or any callback wording, is not proof.
            verification = await self._verify_reset_advertisement(fixture_id)
            if verification.get("verified") is not True:
                raise DeviceError(
                    "reset_unconfirmed",
                    "The reset was not confirmed by rediscovery; the local record was preserved. "
                    "If you reset the light manually, use Forget to remove only its local record.",
                    {"address": address, "reset_confirmed": False, "verification": verification},
                )
        try:
            cleanup = self.store.forget_fixture(
                fixture_id, reason="removed", reserve_to=self._free_address(self.store.mesh_config(), [], require_available=False)
            )
        except ValueError:
            raise DeviceError(
                "remove_failed",
                "The device reset succeeded but the local record "
                "could not be removed",
                {
                    "address": address,
                    "reset_succeeded": True,
                    "sdk_reload_required": True,
                },
            ) from None
        return {
            "removed": True,
            "reset": {"success": True, "verification": verification},
            "fixture": _public_fixture(fixture),
            "references": cleanup["references"],
            "local_binding": cleanup.get("local_binding"),
            "broadcast_all": cleanup.get("broadcast_all"),
            "sdk_reload_required": True,
        }

    async def _verify_reset_advertisement(self, fixture_id: str) -> dict[str, Any]:
        mesh = self.store.mesh_config()
        light = next((item for item in mesh.get("lights", [])
                      if isinstance(item, dict) and str(item.get("id")) == fixture_id), None)
        value = (light.get("deviceUUID") or light.get("device_uuid")) if light else None
        expected = value.replace("-", "").upper() if isinstance(value, str) else ""
        if not re.fullmatch(r"[0-9A-F]{32}", expected) or expected == "0" * 32:
            return {"verified": False, "reason": "identity_unavailable"}
        try:
            scan = await self._handle_devices_scan({})
        except Exception:
            return {"verified": False, "reason": "rediscovery_failed"}
        matched = any(str(item.get("uuid", "")).replace("-", "").upper() == expected
                      for item in scan["devices"])
        return {"verified": matched, "source": "unprovisioned_advertisement",
                "reason": None if matched else "not_observed"}

    async def _handle_devices_forget(
        self, args: dict[str, Any]
    ) -> dict[str, Any]:
        self._allow(args, {"id", "confirm"})
        self._confirm(args)
        fixture_id = self._require(args, "id")
        if not isinstance(fixture_id, str):
            raise DeviceError("invalid_argument", "id must be a string")
        if self._snapshot_fixture(fixture_id) is None:
            raise DeviceError("fixture_not_found", "Unknown fixture id")
        try:
            cleanup = self.store.forget_fixture(
                fixture_id, reserve_to=self._free_address(self.store.mesh_config(), [], require_available=False)
            )
        except ValueError:
            raise DeviceError(
                "fixture_not_found", "Unknown fixture id"
            ) from None
        return {
            "forgotten": True,
            "reset": False,
            "fixture": _public_fixture(cleanup),
            "references": cleanup["references"],
            "local_binding": cleanup.get("local_binding"),
            "broadcast_all": cleanup.get("broadcast_all"),
            "sdk_reload_required": True,
        }

    # -- helpers ---------------------------------------------------------

    async def _stop_scan(self) -> tuple[str | None, bool | None]:
        """Request one SDK scan stop without replacing the primary result."""
        try:
            result = await self._sdk_call("stopScan", {})
        except Exception:
            log.warning("scan stop request failed")
            return "stop_failed", False
        if not isinstance(result, dict):
            return None, None
        if result.get("skipped") is True:
            return None, None
        if result.get("accepted") is False or result.get("success") is False:
            return "stop_rejected", False
        confirmed = (
            result.get("accepted") is True or result.get("success") is True
        )
        return None, confirmed

    @staticmethod
    def _allow(args: dict[str, Any], allowed: set[str]) -> None:
        unknown = set(args) - set(allowed)
        if unknown:
            raise DeviceError(
                "invalid_argument",
                "Unsupported argument(s): "
                + ", ".join(
                    sorted(str(key)[:64] for key in unknown)[:8]
                ),
            )

    @staticmethod
    def _require(args: dict[str, Any], key: str) -> Any:
        if key not in args:
            raise DeviceError("invalid_argument", f"{key} is required")
        return args[key]

    @staticmethod
    def _confirm(args: dict[str, Any]) -> None:
        if args.get("confirm") is not True:
            raise DeviceError(
                "confirmation_required", "confirm=true is required"
            )

    @staticmethod
    def _clean_name(value: Any) -> str:
        if not isinstance(value, str):
            raise DeviceError("invalid_argument", "name must be a string")
        text = value.strip()
        if not text:
            raise DeviceError("invalid_argument", "name must not be empty")
        if len(text) > 512 or any(ord(char) < 32 for char in text):
            raise DeviceError(
                "invalid_argument", "name contains invalid characters"
            )
        return text

    @staticmethod
    def _has_network(mesh: dict[str, Any]) -> bool:
        for primary, alternate in (
            ("netKey", "net_key"),
            ("appKey", "app_key"),
        ):
            value = mesh.get(primary)
            if value is None:
                value = mesh.get(alternate)
            if not isinstance(value, str):
                return False
            text = re.sub(r"[\s:\-]", "", value.strip())
            if re.fullmatch(r"[0-9A-Fa-f]{32}", text) is None:
                return False
        return True

    @staticmethod
    def _group_all(mesh: dict[str, Any]) -> int:
        value = mesh.get("groupAll", mesh.get("group_all", _GROUP_ALL))
        if (
            isinstance(value, bool)
            or not isinstance(value, int)
            or not 0 <= value <= 0xFFFF
        ):
            raise DeviceError(
                "network_invalid",
                "The stored group address is invalid",
            )
        return value

    @staticmethod
    def _free_address(
        mesh: dict[str, Any], fixtures: list[Any], *, require_available: bool = True
    ) -> int:
        from .sdk_worker import WorkerError, _parse_composition
        next_address = max(_ADDRESS_LOW, int(mesh.get("nextAddress") or _ADDRESS_LOW))
        accounted: set[int] = set()
        lights = mesh.get("lights")
        if isinstance(lights, list):
            for light in lights:
                if not isinstance(light, dict):
                    continue
                value = light.get("address")
                if isinstance(value, int) and not isinstance(value, bool):
                    try:
                        count = len(_parse_composition(light.get("compositionData"))["elements"])
                    except (ValueError, WorkerError):
                        raise DeviceError("address_range_unknown", "Read or import the fixture composition before pairing") from None
                    next_address = max(next_address, value + count)
                    accounted.add(value)
        for fixture in fixtures:
            if not isinstance(fixture, dict):
                continue
            value = fixture.get("address")
            if isinstance(value, int) and not isinstance(value, bool):
                if value not in accounted:
                    raise DeviceError("address_range_unknown", "A fixture has no private composition; import or reconcile it before pairing")
        if next_address <= _ADDRESS_HIGH or not require_available:
            return next_address
        raise DeviceError(
            "no_free_address",
            "No free unicast address remains in 2..1023",
        )

    def _snapshot_fixture(self, fixture_id: str) -> dict[str, Any] | None:
        fixtures = self.store.snapshot().get("fixtures")
        if not isinstance(fixtures, list):
            return None
        for fixture in fixtures:
            if isinstance(fixture, dict) and fixture.get("id") == fixture_id:
                return fixture
        return None

    def _find_fixture(
        self, node: Any, address: int
    ) -> dict[str, Any] | None:
        fixtures = self.store.snapshot().get("fixtures")
        if not isinstance(fixtures, list):
            return None
        node_id = node.get("id") if isinstance(node, dict) else None
        if isinstance(node_id, str) and node_id:
            for fixture in fixtures:
                if (
                    isinstance(fixture, dict)
                    and fixture.get("id") == node_id
                ):
                    return _public_fixture(fixture)
        for fixture in fixtures:
            if (
                isinstance(fixture, dict)
                and fixture.get("address") == address
            ):
                return _public_fixture(fixture)
        return None
