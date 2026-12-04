"""High-level, hardware-safe firmware workflow for the standalone engine.

Ownership: this module has no radio, SDK lifecycle, job queue, device lock, CLI
or UI.  The parent injects an async `sdk_call(method, params)` (the serialized
`SDKBridge.call` path), owns locking/jobs/UI, and executes returned install
plans itself, one at a time.

`FirmwareService(store, sdk_call)`

* `await check(args)`         -> safe JSON; never flashes or downloads.
* `await download(args)`      -> safe JSON; private atomic vendor packages only.
* `await prepare_update(args)` -> exact SDK plans; never starts an update.

`prepare_update` requires literal `confirm: true`, validates product,
component, version, local package and SHA-256, rejects remote URLs, and is
all-or-nothing.  The parent must not treat a plan as a completed flash.

Proven units from the installed application's compiled VersionInfo
-------------------------------------------------------------------
`getProductInfo` fields `control_hw_ver`, `control_sw_ver`,
`driver_hw_ver` and `driver_sw_ver` are tenths: divide by 10 and format one
decimal (12 -> "1.2", 11 -> "1.1", 0 -> "0.0").  `gatt_ver` and
`upgrade_type` are copied integers.

`getCurrentBleVersion` is `(address, ble_software_version, module_type)`.
The third string is NOT a hardware version.  The 1.0.41 wrapper supplied
`ModuleType.Nil` for every tested response; Nil=0, CY=1, RK=2, TELINK=3,
AmaranTelink=4 -> "0.0".."4.0".  This module reproduces the proven behavior:
BLE hardware "0.0" (Nil) with `ble_module_type_source="vendor-wrapper-nil"`;
the raw third value is kept only as `ble_module_type_reported`.  It never
uses that string as hardware.  Only the BLE software string is persisted.

A driver hardware "0.0" from a successful fresh read is legitimate (the
fixture has no driver component).  A stored "0.0" is not proof; it is marked
`default` and re-queried.  A failed metadata query never becomes "up to date".

SDK transport mapping (proven)
------------------------------
* Driver/Control/BLE -> `firmwareUpdate(address, FirmwareInfo(path=package,
  type=HardwareUpgradeType.Driver|Control|Ble), gatt_version, upgrade_type,
  callbacks)`.  The normal BLE plan is `firmwareUpdate` with
  `firmInfo.type=2`, exactly like the other components.
* `updateOtaBle` is only an explicit caller override: it requires
  `transport="updateOtaBle"` plus a caller-supplied `ble_ota_type`.  Its
  independent `type` argument is that exact value, not an assumed 2;
  `FirmwareInfo.type` is the proven 2 in that path.  It is never selected
  automatically from the component or a version string.
* HardwareUpgradeType: Driver=0, Control=1, Ble=2.

Default normal `firmwareUpdate` plans refresh the current SDK version and are
guarded: a known newer target is allowed; the same target is refused unless
`allow_reinstall=true`; an older target is refused unless
`allow_downgrade=true`; an unconfirmed or non-comparable current version is
refused as `version_unconfirmed`/`version_unknown`, never described as an
upgrade.  Plans carry safe `component`, `version`, `sha256`, current version,
relation and the comparison method used.  Explicit `updateOtaBle` remains an
explicit legacy path; it records the same comparison metadata but does not
apply the normal-path reinstall/downgrade gate.

Post-flash, the parent can call
`await verify_expected_version(fixture_id, component, plan["version"])` for a
fresh read-only SDK readback; `verified` is true only for a fresh same-version
relation.  The parent still owns the job runner and final policy.

Safety: results never contain net/app/device keys, MACs, tokens or raw private
mesh config.  Verified versions are persisted through
`Store.apply_sdk_config` on a private config copy.  The vendor client already
accepts the string "0.0"; no vendor edit is needed.
"""

from __future__ import annotations

import asyncio
import copy
import hashlib
import hmac
import inspect
import math
import re
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .vendor import (
    FirmwareInfo,
    VendorClient,
    VendorError,
    compare_versions,
    resolve_firmware_url,
)

__all__ = ["FirmwareError", "FirmwareService", "safeJSON", "safe_json"]

_INSTALL_ORDER = ("ble", "dr", "ctr")
_INSTALLABLE = frozenset(_INSTALL_ORDER)
_DOWNLOADABLE = frozenset(("ctr", "dr", "ble", "bt", "rf"))
_DEFAULT_CHECK = ("ctr", "dr", "ble")
_HARDWARE_TYPE = {"dr": 0, "ctr": 1, "ble": 2}
_FIELDS = (
    "control_hardware",
    "control_software",
    "driver_hardware",
    "driver_software",
    "ble_hardware",
    "ble_software",
)
_PRODUCT_FIELDS = _FIELDS[:4]
_BLE_FIELDS = _FIELDS[4:]
_HW_FIELD = {"ctr": "control_hardware", "dr": "driver_hardware", "ble": "ble_hardware"}
_SW_FIELD = {"ctr": "control_software", "dr": "driver_software", "ble": "ble_software"}
_STORE_FIELDS = {
    "control_hardware": ("controlHwVersion", "control_hw_version"),
    "control_software": ("controlSoftwareVersion", "control_software_version"),
    "driver_hardware": ("driverHardwareVersion", "driver_hardware_version"),
    "driver_software": ("driverSoftwareVersion", "driver_software_version"),
    "ble_hardware": ("bleHardwareVersion", "ble_hardware_version"),
    "ble_software": ("bleSoftwareVersion", "ble_software_version"),
}
_PACKET_FIELDS = {
    "control_hardware": (
        "control_hw_ver", "controlHwVer", "control_hardware_version", "controlHwVersion"
    ),
    "control_software": (
        "control_sw_ver", "controlSwVer", "control_software_version", "controlSoftwareVersion"
    ),
    "driver_hardware": (
        "driver_hw_ver", "driverHwVer", "driver_hardware_version", "driverHardwareVersion"
    ),
    "driver_software": (
        "driver_sw_ver", "driverSwVer", "driver_software_version", "driverSoftwareVersion"
    ),
}
_GATT = ("gatt_ver", "gatt_version")
_UPGRADE = ("upgrade_type", "upgradeType")
_MODULE_HW = {0: "0.0", 1: "1.0", 2: "2.0", 3: "3.0", 4: "4.0"}
_MODULE_NAME = {0: "Nil", 1: "CY", 2: "RK", 3: "TELINK", 4: "AmaranTelink"}
_WRAPPER_MODULE = 0
_NUMBER = re.compile(r"^[+-]?\d+(?:\.\d+)?$")
_HASH = re.compile(r"^[0-9a-fA-F]{64}$")
_CONTROL = re.compile(r"[\x00-\x1f\x7f]")
_VERSION_GUARD_CODES = frozenset(
    {
        "version_unconfirmed",
        "version_unknown",
        "downgrade_not_allowed",
        "reinstall_not_allowed",
    }
)

_SECRET_KEYS = frozenset(
    {
        "raw",
        "source_rows",
        "netkey",
        "net_key",
        "appkey",
        "app_key",
        "devicekey",
        "device_key",
        "deviceuuid",
        "device_uuid",
        "mac",
        "macaddress",
        "mac_address",
        "composition",
        "compositiondata",
        "composition_data",
        "token",
        "access_token",
        "refresh_token",
        "password",
        "secret",
        "private_config_path",
    }
)


def _now() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat()


def _text(value: Any, limit: int = 800) -> str:
    text = re.sub(r"\s+", " ", str(value)).strip()
    text = re.sub(r"(?i)\b[0-9a-f]{32,}\b", "<redacted>", text)
    return text[:limit]


def _msg(exc: BaseException) -> str:
    return _text(exc) or type(exc).__name__


def safe_json(value: Any, depth: int = 0) -> Any:
    """Return a JSON-safe copy and withhold private identity/material fields."""

    if depth > 14:
        return "<depth-limit>"
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, str):
        return value
    if isinstance(value, int):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else None
    if isinstance(value, Path):
        return str(value)
    if isinstance(value, (bytes, bytearray)):
        return bytes(value).hex()
    if isinstance(value, dict):
        return {
            str(key): safe_json(item, depth + 1)
            for key, item in value.items()
            if str(key).strip().casefold() not in _SECRET_KEYS
        }
    if isinstance(value, (list, tuple, set, frozenset)):
        return [safe_json(item, depth + 1) for item in value]
    to_dict = getattr(value, "to_dict", None)
    if callable(to_dict):
        try:
            return safe_json(to_dict(), depth + 1)
        except Exception:
            return _text(value)
    return _text(value)


safeJSON = safe_json


class FirmwareError(ValueError):
    """A stable, user-actionable firmware failure."""

    def __init__(
        self, code: str, message: str, *, details: dict[str, Any] | None = None
    ):
        self.code = str(code)
        self.message = _text(message)
        self.details = safe_json(details) if details else None
        super().__init__(self.message)

    def to_dict(self) -> dict[str, Any]:
        result: dict[str, Any] = {"code": self.code, "message": self.message}
        if self.details:
            result["details"] = self.details
        return result


def _first(mapping: Any, keys: tuple[str, ...]) -> Any:
    if not isinstance(mapping, dict):
        return None
    for key in keys:
        value = mapping.get(key)
        if value is None:
            continue
        if isinstance(value, str) and not value.strip():
            continue
        return value
    return None


def _number(value: Any) -> float | None:
    if value is None or isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        number = float(value)
    elif isinstance(value, str) and _NUMBER.fullmatch(value.strip()):
        number = float(value.strip())
    else:
        return None
    return number if math.isfinite(number) and number >= 0 else None


def _packet_version(value: Any) -> str | None:
    if value is None or isinstance(value, bool):
        return None
    if isinstance(value, str):
        text = value.strip()
        if not text or not _NUMBER.fullmatch(text):
            return None
        number = _number(text)
        return f"{number / 10.0:.1f}" if "." not in text and number is not None else (
            f"{number:.1f}" if number is not None else None
        )
    number = _number(value)
    return f"{number / 10.0:.1f}" if number is not None else None


def _display_version(value: Any) -> str | None:
    if value is None or isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        number = _number(value)
        return f"{number:.1f}" if number is not None else None
    if not isinstance(value, str):
        return None
    text = value.strip()
    if not text or len(text) > 64 or _CONTROL.search(text):
        return None
    if _NUMBER.fullmatch(text):
        number = _number(text)
        return f"{number:.1f}" if number is not None else None
    return text


def _copied_int(value: Any) -> int | None:
    if value is None or isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value if 0 <= value <= 0xFFFF else None
    if isinstance(value, float) and value.is_integer():
        value = int(value)
        return value if 0 <= value <= 0xFFFF else None
    if isinstance(value, str) and re.fullmatch(r"[0-9]{1,5}", value.strip()):
        value = int(value.strip())
        return value if 0 <= value <= 0xFFFF else None
    return None


def _is_zero(value: Any) -> bool:
    number = _number(value)
    return number is not None and number == 0.0


def _cache(light: dict[str, Any], field: str) -> str | None:
    for source in (light, light.get("versions")):
        if isinstance(source, dict):
            for key in _STORE_FIELDS[field]:
                value = _first(source, (key,))
                if value is not None:
                    return _display_version(value)
    return None


def _cache_int(light: dict[str, Any], field: str) -> int | None:
    return _copied_int(_first(light, _GATT if field == "gatt_version" else _UPGRADE))


def _version_arg(value: Any, label: str) -> str:
    if not isinstance(value, str):
        raise FirmwareError("invalid_argument", f"{label} must be a version string")
    text = value.strip()
    if not text or len(text) > 64 or _CONTROL.search(text):
        raise FirmwareError("invalid_argument", f"{label} is invalid")
    return text


def _hash_arg(value: Any, label: str = "sha256") -> str:
    if not isinstance(value, str) or not _HASH.fullmatch(value.strip()):
        raise FirmwareError("invalid_argument", f"{label} must be 64 hex characters")
    return value.strip().lower()


def _compare(expected_current: str, target: str) -> tuple[str, str]:
    """Return (relation, comparison_used) for current vs target.

    Exact strings are checked first so non-numeric versions can be recognized
    as identical.  Otherwise the vendor client's advisory compare_versions is
    used; if it cannot produce a known numeric relation the result is unknown
    and the caller must not describe it as an upgrade.
    """

    current = expected_current.strip()
    wanted = target.strip()
    if not current or not wanted:
        return "unknown", "unknown"
    if current == wanted:
        return "same", "exact_string"
    relation = compare_versions(current, wanted)
    if relation in ("newer", "same", "older"):
        return relation, "compare_versions"
    return "unknown", "unknown"


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _inside(path: Path, root: Path) -> bool:
    try:
        return path.is_relative_to(root)
    except (OSError, ValueError):
        return False


def _args(value: Any) -> dict[str, Any]:
    if value is None:
        return {}
    if not isinstance(value, dict):
        raise FirmwareError("invalid_argument", "args must be an object")
    return value


def _component(value: Any) -> str:
    if not isinstance(value, str):
        raise FirmwareError("invalid_argument", "component must be a string")
    text = value.strip().casefold()
    text = {"control": "ctr", "driver": "dr", "bluetooth": "ble"}.get(text, text)
    if text not in _DOWNLOADABLE:
        raise FirmwareError(
            "invalid_argument", "component must be one of " + ", ".join(sorted(_DOWNLOADABLE))
        )
    return text


def _language(args: dict[str, Any]) -> str | None:
    value = args.get("language")
    if value is None:
        return None
    if not isinstance(value, str) or not value.strip():
        raise FirmwareError("invalid_argument", "language must be a string")
    return value.strip()


class FirmwareService:
    """Coordinates metadata, vendor packages and exact SDK install plans."""

    def __init__(self, store: Any, sdk_call: Any, *, vendor_client: Any | None = None):
        if not callable(sdk_call):
            raise ValueError("sdk_call must be an async callable")
        self.store = store
        self._sdk_call = sdk_call
        self._vendor_client = vendor_client
        self._sdk_metadata: dict[str, dict[str, Any]] = {}
        self._artifacts: dict[tuple[str, str], dict[str, Any]] = {}

    def invalidate(self, fixture_id: str | None = None) -> None:
        if fixture_id is None:
            self._sdk_metadata.clear()
            self._artifacts.clear()
            return
        fixture_id = str(fixture_id)
        self._sdk_metadata.pop(fixture_id, None)
        for key in [key for key in self._artifacts if key[0] == fixture_id]:
            self._artifacts.pop(key, None)

    def _vendor(self, language: str | None) -> Any:
        if self._vendor_client is not None:
            return self._vendor_client
        try:
            return VendorClient(language=language or "en")
        except VendorError:
            raise
        except Exception as exc:
            raise FirmwareError("vendor_client_failed", _msg(exc)) from None

    def _home(self) -> Path:
        home = getattr(self.store, "home", None)
        if home is None:
            raise FirmwareError("store_unavailable", "The store has no private home")
        return Path(home).expanduser().resolve()

    def _root(self) -> Path:
        root = self._home() / "firmware"
        try:
            root.mkdir(parents=True, exist_ok=True, mode=0o700)
        except OSError as exc:
            raise FirmwareError("download_directory_failed", _msg(exc)) from None
        return root.resolve()

    def _snapshot(self) -> dict[str, Any]:
        try:
            snapshot = self.store.snapshot()
        except Exception as exc:
            raise FirmwareError("store_unavailable", _msg(exc)) from None
        if not isinstance(snapshot, dict):
            raise FirmwareError("store_unavailable", "The store snapshot is invalid")
        return snapshot

    def _config(self) -> dict[str, Any]:
        try:
            config = self.store.mesh_config()
        except Exception as exc:
            raise FirmwareError("mesh_config_unavailable", _msg(exc)) from None
        if not isinstance(config, dict) or not isinstance(config.get("lights"), list):
            raise FirmwareError(
                "mesh_config_unavailable", "No private mesh configuration with lights is available"
            )
        return config

    def _fixtures(self, args: dict[str, Any]) -> list[dict[str, Any]]:
        snapshot = self._snapshot()
        fixtures = [
            fixture
            for fixture in snapshot.get("fixtures", [])
            if isinstance(fixture, dict) and isinstance(fixture.get("id"), str)
        ]
        if not fixtures:
            return []
        requested = args.get("fixture_ids")
        if requested is None and "fixture_id" in args:
            requested = [args["fixture_id"]]
        if requested is not None:
            if isinstance(requested, str):
                requested = [requested]
            if not isinstance(requested, (list, tuple)):
                raise FirmwareError("invalid_argument", "fixture_ids must be a list")
            ids = []
            for value in requested:
                if not isinstance(value, str) or not value:
                    raise FirmwareError("invalid_argument", "fixture_ids must contain ids")
                ids.append(value)
            by_id = {fixture["id"]: fixture for fixture in fixtures}
            missing = [value for value in ids if value not in by_id]
            if missing:
                raise FirmwareError(
                    "not_found", "No fixture matches one of the requested fixture_ids",
                    details={"missing": missing},
                )
            ordered: list[dict[str, Any]] = []
            seen: set[str] = set()
            for value in ids:
                if value not in seen:
                    seen.add(value)
                    ordered.append(by_id[value])
            return ordered
        target = args.get("target", "all")
        if target is None:
            target = "all"
        if not isinstance(target, str):
            raise FirmwareError("invalid_argument", "target must be a string")
        target = target.strip()
        if target.lower() in {"all", "*", ""}:
            return fixtures
        for group in list(snapshot.get("groups", [])) + list(snapshot.get("scenes", [])):
            if isinstance(group, dict) and target in (group.get("id"), group.get("name")):
                ids = {value for value in group.get("fixture_ids", []) if isinstance(value, str)}
                return [fixture for fixture in fixtures if fixture["id"] in ids]
        exact = [
            fixture
            for fixture in fixtures
            if target in (fixture.get("id"), fixture.get("key"), fixture.get("name"))
        ]
        if exact:
            return exact
        lowered = target.casefold()
        matches = [
            fixture
            for fixture in fixtures
            if lowered in str(fixture.get("name") or "").casefold()
            or lowered in str(fixture.get("key") or "").casefold()
        ]
        if not matches:
            raise FirmwareError("not_found", "No fixture or group matches that target")
        return matches

    def _components(
        self,
        args: dict[str, Any],
        default: tuple[str, ...] | None = None,
        install_only: bool = False,
    ) -> list[str]:
        raw = args.get("components")
        if raw is None and "component" in args:
            raw = [args["component"]]
        values = list(default or ()) if raw is None else (
            [raw] if isinstance(raw, str) else list(raw) if isinstance(raw, (list, tuple)) else None
        )
        if values is None:
            raise FirmwareError("invalid_argument", "components must be a list or a string")
        result: list[str] = []
        for value in values:
            component = _component(value)
            if install_only and component not in _INSTALLABLE:
                raise FirmwareError(
                    "component_unsupported",
                    f"{component} packages are not installed by the proven update paths",
                )
            if component not in result:
                result.append(component)
        return result

    def _light(self, fixture: dict[str, Any], config: dict[str, Any]) -> dict[str, Any]:
        lights = [item for item in config.get("lights", []) if isinstance(item, dict)]
        fixture_id = str(fixture.get("id") or "")
        by_id = [item for item in lights if fixture_id and str(item.get("id") or "") == fixture_id]
        if len(by_id) > 1:
            raise FirmwareError("fixture_ambiguous", "Multiple private lights have this id")
        if by_id:
            return by_id[0]
        address = fixture.get("address")
        by_address = [
            item for item in lights
            if isinstance(address, int) and not isinstance(address, bool)
            and item.get("address") == address
        ]
        if len(by_address) > 1:
            raise FirmwareError("fixture_ambiguous", "Multiple private lights have this address")
        if not by_address:
            raise FirmwareError(
                "fixture_not_in_mesh_config", "The fixture has no private mesh configuration"
            )
        return by_address[0]

    async def _sdk(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        try:
            result = self._sdk_call(method, params)
            if inspect.isawaitable(result):
                result = await result
        except FirmwareError:
            raise
        except Exception as exc:
            raise FirmwareError(
                "sdk_query_failed", f"{method} failed: {_msg(exc)}",
                details={"query": method, "sdk_code": str(getattr(exc, "code", "") or "")},
            ) from None
        if not isinstance(result, dict):
            raise FirmwareError("sdk_response_invalid", f"{method} returned a non-object")
        return result

    @staticmethod
    def _readback(result: dict[str, Any], address: int, method: str) -> dict[str, Any]:
        if result.get("accepted") is False:
            raise FirmwareError("sdk_query_rejected", f"The SDK rejected {method}")
        if result.get("completed") is not True or result.get("verified") is not True:
            raise FirmwareError(
                "sdk_query_unverified", f"{method} did not return a completed verified readback"
            )
        readback = result.get("readback")
        if not isinstance(readback, dict):
            raise FirmwareError("sdk_query_unverified", f"{method} returned no readback")
        reported = readback.get("address")
        if isinstance(reported, bool) or not isinstance(reported, int):
            raise FirmwareError("sdk_query_unverified", f"{method} returned no readback address")
        if reported != address:
            raise FirmwareError(
                "sdk_query_address_mismatch", f"{method} answered for another mesh address"
            )
        return readback

    async def _product(self, address: int) -> dict[str, Any]:
        readback = self._readback(
            await self._sdk("getProductInfo", {"address": address}), address, "getProductInfo"
        )
        packet = readback.get("packet")
        if not isinstance(packet, dict):
            raise FirmwareError("sdk_query_unverified", "getProductInfo returned no packet")
        values: dict[str, Any] = {
            field: _packet_version(_first(packet, keys))
            for field, keys in _PACKET_FIELDS.items()
        }
        values["gatt_version"] = _copied_int(_first(packet, _GATT))
        values["upgrade_type"] = _copied_int(_first(packet, _UPGRADE))
        if not any(value is not None for value in values.values()):
            raise FirmwareError("sdk_metadata_empty", "getProductInfo returned no usable fields")
        return values

    async def _ble(self, address: int) -> dict[str, Any]:
        readback = self._readback(
            await self._sdk("getCurrentBleVersion", {"address": address}),
            address,
            "getCurrentBleVersion",
        )
        raw = readback.get("values")
        software = None
        reported: Any = None
        if isinstance(raw, (list, tuple)) and raw:
            software = _display_version(raw[0])
            reported = raw[1] if len(raw) > 1 else None
        if software is None:
            packet = readback.get("packet")
            source = packet if isinstance(packet, dict) else readback
            software = _display_version(_first(source, ("software_version", "softwareVersion", "software")))
        if software is None:
            raise FirmwareError("sdk_metadata_empty", "getCurrentBleVersion returned no BLE software")
        module = _WRAPPER_MODULE
        return {
            "ble_software": software,
            "ble_hardware": _MODULE_HW[module],
            "ble_module_type": module,
            "ble_module_type_name": _MODULE_NAME[module],
            "ble_module_type_reported": _text(reported, 64) if reported is not None else None,
            "ble_module_type_source": "vendor-wrapper-nil",
        }

    def _sync(self, fixture_id: str, values: dict[str, Any]) -> None:
        record = self._sdk_metadata.setdefault(
            fixture_id, {"versions": {}, "gatt_version": None, "upgrade_type": None}
        )
        for field in _FIELDS:
            if field in values:
                if values[field] is None:
                    record["versions"].pop(field, None)
                else:
                    record["versions"][field] = values[field]
        for field in ("gatt_version", "upgrade_type"):
            if field in values:
                record[field] = values[field]
        for field in (
            "ble_module_type",
            "ble_module_type_name",
            "ble_module_type_reported",
            "ble_module_type_source",
        ):
            if field in values:
                record[field] = values[field]

    def _persist(self, fixture: dict[str, Any], fresh: dict[str, str]) -> dict[str, Any]:
        updates = {
            field: value for field, value in fresh.items()
            if field in _STORE_FIELDS and value is not None
        }
        if not updates:
            return {"persisted": False, "persistence_error": None}
        try:
            config = copy.deepcopy(self.store.mesh_config())
            light = self._light(fixture, config)
            for field, value in updates.items():
                for key in _STORE_FIELDS[field]:
                    light[key] = value
            self.store.apply_sdk_config(config)
        except Exception as exc:
            return {
                "persisted": False,
                "persistence_error": {"code": "persistence_failed", "message": _msg(exc)},
            }
        return {"persisted": True, "persistence_error": None}

    async def _metadata(
        self,
        fixture: dict[str, Any],
        light: dict[str, Any],
        required: set[str],
        force_product: bool = False,
        force_ble: bool = False,
    ) -> dict[str, Any]:
        fixture_id = str(fixture["id"])
        verified = self._sdk_metadata.get(fixture_id, {})
        known = verified.get("versions", {})
        values: dict[str, Any] = {}
        sources: dict[str, str | None] = {}
        for field in _FIELDS:
            if field in known and known[field] is not None:
                values[field] = known[field]
                sources[field] = "module_type" if field == "ble_hardware" else "sdk"
            else:
                values[field] = _cache(light, field)
                if values[field] is None:
                    sources[field] = None
                elif _is_zero(values[field]):
                    sources[field] = "default"
                else:
                    sources[field] = "store"
        for field in ("gatt_version", "upgrade_type"):
            values[field] = _copied_int(
                verified.get(field, _cache_int(light, field))
            )
            sources[field] = (
                "sdk" if verified.get(field) is not None
                else "store" if values[field] is not None else None
            )

        def needs(field: str) -> bool:
            return values.get(field) is None or sources.get(field) in (None, "default")

        product_needed = force_product or any(
            needs(field) for field in _PRODUCT_FIELDS if field in required
        )
        if any(field in required for field in ("gatt_version", "upgrade_type")):
            product_needed = product_needed or needs("gatt_version") or needs("upgrade_type")
        ble_needed = force_ble or any(needs(field) for field in _BLE_FIELDS if field in required)

        errors: list[dict[str, Any]] = []
        queries: list[str] = []
        fresh: dict[str, str] = {}
        fresh_any = False
        if product_needed:
            queries.append("getProductInfo")
            try:
                product = await self._product(int(fixture["address"]))
            except FirmwareError as exc:
                errors.append({"query": "getProductInfo", "code": exc.code, "message": exc.message})
                if force_product:
                    # A forced refresh failed: do not let cached gatt flags
                    # masquerade as current install metadata.
                    for field in ("gatt_version", "upgrade_type"):
                        values[field] = None
                        sources[field] = None
            else:
                fresh_any = True
                self._sync(fixture_id, product)
                for field in _PRODUCT_FIELDS:
                    values[field] = product.get(field)
                    sources[field] = "sdk" if values[field] is not None else None
                    if values[field] is not None:
                        fresh[field] = values[field]
                for field in ("gatt_version", "upgrade_type"):
                    values[field] = product.get(field)
                    sources[field] = "sdk" if values[field] is not None else None
        if ble_needed:
            queries.append("getCurrentBleVersion")
            try:
                ble = await self._ble(int(fixture["address"]))
            except FirmwareError as exc:
                errors.append(
                    {"query": "getCurrentBleVersion", "code": exc.code, "message": exc.message}
                )
            else:
                fresh_any = True
                self._sync(fixture_id, ble)
                for field in _BLE_FIELDS:
                    values[field] = ble.get(field)
                    if values[field] is None:
                        sources[field] = None
                    elif field == "ble_hardware":
                        sources[field] = "module_type"
                    else:
                        sources[field] = "sdk"
                        fresh[field] = values[field]

        persistence = self._persist(fixture, fresh) if fresh else {
            "persisted": False, "persistence_error": None
        }
        now = self._sdk_metadata.get(fixture_id, {})
        unknown = [
            field for field in (*_FIELDS, "gatt_version", "upgrade_type")
            if values.get(field) is None or sources.get(field) in (None, "default")
        ]
        complete = all(
            values.get(field) is not None and sources.get(field) not in (None, "default")
            for field in _FIELDS
        )
        return {
            "product_code": _text(light.get("code") or "", 64) or None,
            "versions": {field: values.get(field) for field in _FIELDS},
            "gatt_version": values.get("gatt_version"),
            "upgrade_type": values.get("upgrade_type"),
            "ble_module_type": now.get("ble_module_type"),
            "ble_module_type_name": now.get("ble_module_type_name"),
            "ble_module_type_reported": now.get("ble_module_type_reported"),
            "ble_module_type_source": now.get("ble_module_type_source"),
            "sources": sources,
            "unknown": unknown,
            "complete": complete,
            "install_ready": complete and values.get("gatt_version") is not None
            and values.get("upgrade_type") is not None,
            "fresh": fresh_any,
            "queries": queries,
            "query_errors": errors,
            "persisted": persistence["persisted"],
            "persistence_error": persistence["persistence_error"],
        }

    @staticmethod
    def _current_version(
        metadata: dict[str, Any], component: str
    ) -> tuple[str | None, dict[str, Any] | None]:
        field = _SW_FIELD.get(component)
        if field is None:
            return None, {"reason": "unsupported_component"}
        query = "getCurrentBleVersion" if component == "ble" else "getProductInfo"
        current = metadata.get("versions", {}).get(field)
        source = metadata.get("sources", {}).get(field)
        queries = metadata.get("queries", [])
        query_error = next(
            (
                item
                for item in metadata.get("query_errors", [])
                if item.get("query") == query
            ),
            None,
        )
        if current is None or source != "sdk" or query not in queries or query_error is not None:
            return None, {
                "reason": "version_unconfirmed",
                "current_version": current,
                "source": source,
                "query": query,
                "query_error": query_error,
            }
        return current, None

    @staticmethod
    def _version_check(
        metadata: dict[str, Any],
        component: str,
        target: str,
        *,
        fixture_id: str,
        allow_reinstall: bool,
        allow_downgrade: bool,
        enforce: bool = True,
    ) -> dict[str, Any]:
        current, reason = FirmwareService._current_version(metadata, component)
        details: dict[str, Any] = {
            "fixture_id": fixture_id,
            "component": component,
            "target_version": target,
        }
        if reason is not None:
            details.update(reason)
        if current is None:
            if not enforce:
                return {
                    "current_version": None,
                    "version_relation": "unknown",
                    "version_comparison": "unknown",
                }
            raise FirmwareError(
                "version_unconfirmed",
                "A fresh SDK read did not confirm the current firmware version; "
                "refusing to describe the package as an upgrade.",
                details=details,
            )
        relation, comparison = _compare(current, target)
        details.update(
            {
                "current_version": current,
                "version_relation": relation,
                "version_comparison": comparison,
            }
        )
        if relation == "unknown":
            if not enforce:
                return {
                    "current_version": current,
                    "version_relation": relation,
                    "version_comparison": comparison,
                }
            raise FirmwareError(
                "version_unknown",
                "The current and target firmware versions cannot be compared safely; "
                "refusing to guess an upgrade.",
                details=details,
            )
        if enforce and relation == "older" and not allow_downgrade:
            raise FirmwareError(
                "downgrade_not_allowed",
                "The downloaded target is older than the light's current firmware; "
                "pass allow_downgrade=true only for a deliberate downgrade.",
                details=details,
            )
        if enforce and relation == "same" and not allow_reinstall:
            raise FirmwareError(
                "reinstall_not_allowed",
                "The downloaded target is already installed; pass allow_reinstall=true "
                "only for a deliberate reinstall.",
                details=details,
            )
        return {
            "current_version": current,
            "version_relation": relation,
            "version_comparison": comparison,
        }

    async def verify_expected_version(
        self, fixture_id: str, component: str, expected_version: str
    ) -> dict[str, Any]:
        """Fresh read-only SDK readback for a post-flash expected version.

        The parent job runner calls this after the terminal callback; it never
        writes to a light.  A successful result requires a fresh SDK read and an
        exact/known same-version relation, otherwise `verified` stays false.
        `version_relation` describes expected relative to observed, matching the
        direction used by prepare plans.
        """

        if not isinstance(fixture_id, str) or not fixture_id:
            raise FirmwareError("invalid_argument", "fixture_id must be a non-empty string")
        component = _component(component)
        if component not in _INSTALLABLE:
            raise FirmwareError(
                "component_unsupported", f"{component} has no proven version readback"
            )
        expected = _version_arg(expected_version, "expected_version")
        fixtures = self._fixtures({"fixture_ids": [fixture_id]})
        if not fixtures:
            raise FirmwareError("not_found", "No fixture matches that fixture_id")
        fixture = fixtures[0]
        config = self._config()
        light = self._light(fixture, config)
        metadata = await self._metadata(
            fixture,
            light,
            set(),
            force_product=component in ("ctr", "dr"),
            force_ble=component == "ble",
        )
        current, reason = self._current_version(metadata, component)
        field = _SW_FIELD[component]
        if current is None:
            return safe_json(
                {
                    "ok": False,
                    "verified": False,
                    "fixture_id": fixture["id"],
                    "component": component,
                    "expected_version": expected,
                    "observed_version": None,
                    "matches": None,
                    "version_relation": "unknown",
                    "version_comparison": "unknown",
                    "source": metadata.get("sources", {}).get(field),
                    "query_errors": metadata.get("query_errors", []),
                    "error": {
                        "code": "version_unconfirmed",
                        "message": "A fresh SDK read did not confirm the observed version.",
                        "details": reason or {},
                    },
                }
            )
        relation, comparison = _compare(current, expected)
        matches = None if relation == "unknown" else relation == "same"
        error: dict[str, Any] | None = None
        if relation == "unknown":
            error = {
                "code": "version_unknown",
                "message": "Observed and expected versions cannot be compared safely.",
            }
        elif not matches:
            error = {
                "code": "version_mismatch",
                "message": f"Observed {current}, expected {expected}.",
            }
        return safe_json(
            {
                "ok": matches is True,
                "verified": matches is True,
                "fixture_id": fixture["id"],
                "component": component,
                "expected_version": expected,
                "observed_version": current,
                "matches": matches,
                "version_relation": relation,
                "version_comparison": comparison,
                "source": "sdk",
                "query_errors": metadata.get("query_errors", []),
                "error": error,
            }
        )

    @staticmethod
    def _entry(fixture: dict[str, Any]) -> dict[str, Any]:
        return {
            "id": fixture["id"],
            "fixture_id": fixture["id"],
            "key": fixture.get("key"),
            "name": fixture.get("name"),
            "model": fixture.get("model"),
            "address": fixture.get("address"),
        }

    @staticmethod
    def _vendor_error(exc: VendorError) -> dict[str, Any]:
        return {"code": type(exc).__name__, "message": _msg(exc)}

    @staticmethod
    def _check_result(result: Any, requested: list[str]) -> dict[str, Any]:
        data = result.to_dict()
        checks = [
            check for check in data.get("checks", [])
            if isinstance(check, dict) and check.get("kind") in requested
        ]
        info = data.get("info")
        if isinstance(info, dict) and isinstance(info.get("components"), dict):
            info["components"] = {
                key: value for key, value in info["components"].items()
                if key in requested
            }
        data["checks"] = checks
        newer = any(bool(check.get("update_available")) for check in checks)
        conclusive = bool(checks) and all(
            check.get("version_relation") in ("same", "older")
            and bool(check.get("package_available"))
            and bool(check.get("current_version"))
            for check in checks
        )
        data["any_package_available"] = any(
            bool(check.get("package_available")) for check in checks
        )
        data["any_update_available"] = True if newer else (False if conclusive else None)
        data["newer_versions_available"] = data["any_update_available"]
        return data

    @staticmethod
    def _check_state(entry: dict[str, Any], metadata: dict[str, Any]) -> None:
        checks = [
            check for check in entry.get("result", {}).get("checks", [])
            if isinstance(check, dict)
        ]
        if any(
            check.get("version_relation") == "newer"
            and bool(check.get("package_available"))
            for check in checks
        ):
            update, current, state = True, False, "update_available"
        elif metadata.get("query_errors"):
            update = current = None
            state = "unknown"
        elif checks and metadata.get("complete") and all(
            check.get("version_relation") == "same" for check in checks
        ):
            update, current, state = False, True, "up_to_date"
        elif checks and metadata.get("complete") and all(
            check.get("version_relation") in ("same", "older") for check in checks
        ):
            update, current, state = False, False, "ahead"
        else:
            update = current = None
            state = "unknown"
        entry["update_available"] = update
        entry["up_to_date"] = current
        entry["state"] = state
        if isinstance(entry.get("result"), dict):
            entry["result"]["any_update_available"] = update
            entry["result"]["newer_versions_available"] = update

    async def check(self, args: dict[str, Any] | None = None) -> dict[str, Any]:
        """Look up vendor firmware; never flashes or downloads."""

        args = _args(args)
        fixtures = self._fixtures(args)
        requested = self._components(args, _DEFAULT_CHECK)
        language = _language(args)
        if fixtures:
            try:
                client = self._vendor(language)
            except VendorError as exc:
                raise FirmwareError("vendor_client_failed", _msg(exc)) from None
            config = self._config()
        else:
            client, config = None, {}
        entries: list[dict[str, Any]] = []
        for fixture in fixtures:
            entry = self._entry(fixture)
            metadata: dict[str, Any] | None = None
            try:
                light = self._light(fixture, config)
                metadata = await self._metadata(
                    fixture, light, set(_FIELDS), force_product=True, force_ble=True
                )
                entry["metadata"] = metadata
                missing = [
                    field for field in (
                        "control_hardware", "driver_hardware", "ble_hardware"
                    )
                    if metadata["versions"].get(field) is None
                    or field in metadata.get("unknown", [])
                ]
                if missing:
                    raise FirmwareError(
                        "metadata_incomplete",
                        "Firmware hardware metadata is missing or unverified: " + ", ".join(missing),
                        details={"unknown": metadata.get("unknown", [])},
                    )
                code = metadata.get("product_code")
                if not code:
                    raise FirmwareError(
                        "product_code_missing", "The fixture has no vendor product code"
                    )
                hardware = {
                    "ctr": metadata["versions"]["control_hardware"],
                    "dr": metadata["versions"]["driver_hardware"],
                    "ble": metadata["versions"]["ble_hardware"],
                }
                current = {
                    component: metadata["versions"][field]
                    for component in requested
                    for field in (_SW_FIELD.get(component),)
                    if field and metadata["versions"].get(field) is not None
                    and field not in metadata.get("unknown", [])
                }
                try:
                    result = await client.check_firmware(
                        code,
                        ctr_hardware_version=hardware["ctr"],
                        dr_hardware_version=hardware["dr"],
                        ble_hardware_version=hardware["ble"],
                        current_versions=current,
                        language=language,
                    )
                except VendorError as exc:
                    entry.update(
                        error=self._vendor_error(exc),
                        update_available=None,
                        up_to_date=None,
                        state="error",
                    )
                else:
                    entry["result"] = self._check_result(result, requested)
                    self._check_state(entry, metadata)
            except FirmwareError as exc:
                entry.setdefault("metadata", metadata)
                entry["error"] = exc.to_dict()
                entry.setdefault("update_available", None)
                entry.setdefault("up_to_date", None)
                entry.setdefault("state", "error")
            except Exception as exc:
                entry.setdefault("metadata", metadata)
                entry["error"] = {"code": "firmware_error", "message": _msg(exc)}
                entry.setdefault("update_available", None)
                entry.setdefault("up_to_date", None)
                entry.setdefault("state", "error")
            entries.append(entry)
        errors = sum(1 for entry in entries if entry.get("error"))
        return safe_json({
            "fixtures": entries,
            "flashed": False,
            "ok": errors == 0,
            "message": "Firmware was checked only; nothing was installed.",
            "summary": {
                "fixtures": len(entries),
                "errors": errors,
                "updates_available": sum(
                    1 for entry in entries if entry.get("update_available") is True
                ),
                "unknown": sum(
                    1 for entry in entries
                    if entry.get("update_available") is None and not entry.get("error")
                ),
                "checked_at": _now(),
            },
        })

    async def _download_one(
        self,
        client: Any,
        fixture: dict[str, Any],
        metadata: dict[str, Any],
        info: FirmwareInfo,
        component: str,
        root: Path,
        cache: dict[tuple[str, str, str], dict[str, Any]],
    ) -> dict[str, Any]:
        code = metadata["product_code"]
        if info.uuid_ascii_code.casefold() != code.casefold():
            raise FirmwareError(
                "vendor_product_mismatch", "The vendor record does not match this product"
            )
        try:
            remote = info.component(component)
        except VendorError as exc:
            raise FirmwareError("vendor_component_missing", _msg(exc)) from None
        if not remote.version:
            raise FirmwareError(
                "no_remote_version", f"The vendor returned no {component.upper()} version"
            )
        if not remote.available:
            raise FirmwareError(
                "no_package",
                f"The vendor returned no downloadable {component.upper()} package: "
                + _text(remote.url_error or "no URL"),
            )
        key = (code, component, remote.version)
        if key in cache:
            record = copy.deepcopy(cache[key])
            record["fixture_id"] = fixture["id"]
            self._artifacts[(fixture["id"], component)] = record
            return record
        artifact = await client.download_firmware(info, component, root)
        try:
            path = Path(str(artifact.primary))
            package_hash = _hash_arg(str(artifact.sha256), "package sha256")
            package_size = int(artifact.size)
            source_url = str(artifact.source_url)
            kind = str(artifact.kind)
            version = str(artifact.version)
            product = str(artifact.uuid_ascii_code)
            content_type = str(getattr(artifact, "content_type", "") or "")
        except FirmwareError:
            raise
        except (AttributeError, TypeError, ValueError, OSError) as exc:
            raise FirmwareError("download_result_invalid", _msg(exc)) from None
        if not path.is_absolute():
            raise FirmwareError("download_path_invalid", "The package path must be absolute")
        try:
            path = path.resolve(strict=True)
        except OSError as exc:
            raise FirmwareError("download_missing", _msg(exc)) from None
        if not _inside(path, root) or path.is_symlink() or not path.is_file():
            raise FirmwareError(
                "download_path_invalid", "The package is not a regular private file"
            )
        size = path.stat().st_size
        if size <= 0:
            raise FirmwareError("download_empty", "The firmware package is empty")
        if kind.casefold() != component or version != remote.version or product.casefold() != code.casefold():
            raise FirmwareError(
                "download_identity_mismatch",
                "The downloaded package does not match the requested product/component/version",
            )
        primary_hash = await asyncio.to_thread(_sha256, path)
        archive = getattr(artifact, "archive", None)
        archive_text = None
        if archive is not None:
            try:
                archive_path = Path(str(archive)).resolve(strict=True)
                if _inside(archive_path, root) and archive_path.is_file():
                    archive_text = str(archive_path)
            except OSError:
                pass
        files: list[str] = []
        for item in getattr(artifact, "files", ()) or ():
            try:
                file_path = Path(str(item)).resolve(strict=True)
                if _inside(file_path, root) and file_path.is_file():
                    files.append(str(file_path))
            except OSError:
                continue
        if not files:
            files = [str(path)]
        record = {
            "fixture_id": fixture["id"],
            "product_code": code,
            "component": component,
            "kind": component,
            "uuid_ascii_code": code,
            "version": remote.version,
            "primary": str(path),
            "primary_sha256": primary_hash,
            "primary_size": size,
            "archive": archive_text,
            "files": files,
            "sha256": package_hash,
            "package_sha256": package_hash,
            "size": package_size,
            "package_size": package_size,
            "content_type": content_type,
            "source_url": source_url,
            "installable": component in _INSTALLABLE,
            "downloaded_at": _now(),
        }
        cache[key] = copy.deepcopy(record)
        self._artifacts[(fixture["id"], component)] = record
        return record

    @staticmethod
    def _public(record: dict[str, Any]) -> dict[str, Any]:
        return {
            "primary": record["primary"],
            "files": record["files"],
            "archive": record["archive"],
            "sha256": record["package_sha256"],
            "size": record["package_size"],
            "content_type": record["content_type"],
            "source_url": record["source_url"],
            "kind": record["component"],
            "version": record["version"],
            "uuid_ascii_code": record["product_code"],
            "primary_sha256": record["primary_sha256"],
            "primary_size": record["primary_size"],
            "product_code": record["product_code"],
            "component": record["component"],
            "fixture_id": record["fixture_id"],
            "installable": record["installable"],
        }

    async def download(self, args: dict[str, Any] | None = None) -> dict[str, Any]:
        """Download authentic vendor packages into private storage; never flashes."""

        args = _args(args)
        fixtures = self._fixtures(args)
        components = self._components(args, None)
        if not components:
            raise FirmwareError("component_required", "Select a firmware component")
        language = _language(args)
        if not fixtures:
            return safe_json({
                "fixtures": [], "flashed": False, "ok": True,
                "message": "No fixtures are configured.",
                "summary": {"fixtures": 0, "downloads": 0, "errors": 0},
            })
        try:
            client = self._vendor(language)
        except VendorError as exc:
            raise FirmwareError("vendor_client_failed", _msg(exc)) from None
        config, root = self._config(), self._root()
        cache: dict[tuple[str, str, str], dict[str, Any]] = {}
        entries: list[dict[str, Any]] = []
        for fixture in fixtures:
            entry = self._entry(fixture)
            metadata: dict[str, Any] | None = None
            try:
                light = self._light(fixture, config)
                metadata = await self._metadata(
                    fixture, light, set(_FIELDS), force_product=True, force_ble=True
                )
                entry["metadata"] = metadata
                missing = [
                    field for field in (
                        "control_hardware", "driver_hardware", "ble_hardware"
                    )
                    if metadata["versions"].get(field) is None
                    or field in metadata.get("unknown", [])
                ]
                if missing:
                    raise FirmwareError(
                        "metadata_incomplete",
                        "Firmware hardware metadata is missing or unverified: " + ", ".join(missing),
                        details={"unknown": metadata.get("unknown", [])},
                    )
                code = metadata.get("product_code")
                if not code:
                    raise FirmwareError(
                        "product_code_missing", "The fixture has no vendor product code"
                    )
                try:
                    info = await client.get_firmware_info(
                        code,
                        ctr_hardware_version=metadata["versions"]["control_hardware"],
                        dr_hardware_version=metadata["versions"]["driver_hardware"],
                        ble_hardware_version=metadata["versions"]["ble_hardware"],
                        language=language,
                    )
                except VendorError as exc:
                    entry.update(error=self._vendor_error(exc))
                    entries.append(entry)
                    continue
                for component in components:
                    item = dict(entry)
                    item["component"] = component
                    try:
                        record = await self._download_one(
                            client, fixture, metadata, info, component, root, cache
                        )
                        public = self._public(record)
                        item["result"] = public
                        item["artifact"] = public
                    except (FirmwareError, VendorError) as exc:
                        item["error"] = (
                            exc.to_dict() if isinstance(exc, FirmwareError)
                            else self._vendor_error(exc)
                        )
                    entries.append(item)
            except FirmwareError as exc:
                entry.setdefault("metadata", metadata)
                entry["error"] = exc.to_dict()
                entries.append(entry)
            except Exception as exc:
                entry.setdefault("metadata", metadata)
                entry["error"] = {"code": "firmware_error", "message": _msg(exc)}
                entries.append(entry)
        errors = sum(1 for entry in entries if entry.get("error"))
        return safe_json({
            "fixtures": entries,
            "flashed": False,
            "ok": errors == 0,
            "message": "Firmware packages were downloaded only; nothing was installed.",
            "summary": {
                "fixtures": len(fixtures),
                "downloads": sum(1 for entry in entries if entry.get("result")),
                "errors": errors,
                "downloaded_at": _now(),
            },
        })

    @staticmethod
    def _artifact_values(value: Any) -> list[dict[str, Any]]:
        if value is None:
            return []
        if isinstance(value, dict):
            if isinstance(value.get("fixtures"), list):
                return [item for item in value["fixtures"] if isinstance(item, dict)]
            return [value]
        if isinstance(value, list):
            return [item for item in value if isinstance(item, dict)]
        raise FirmwareError("invalid_argument", "artifacts must be an object or list")

    def _supplied(self, args: dict[str, Any]) -> list[dict[str, Any]]:
        if args.get("url") or args.get("remote_url") or args.get("download_url"):
            raise FirmwareError(
                "remote_url_rejected",
                "prepare_update accepts only private downloaded artifacts, not remote URLs",
            )
        if "path" in args:
            raise FirmwareError(
                "invalid_argument", "Pass download() results as artifacts; arbitrary paths are not accepted"
            )
        supplied: list[dict[str, Any]] = []
        for key in ("artifacts", "downloads", "artifact", "download"):
            if args.get(key) is not None:
                supplied.extend(self._artifact_values(args[key]))
        result: list[dict[str, Any]] = []
        for item in supplied:
            parent_id = item.get("fixture_id") or item.get("id")
            inner = (
                item["result"] if isinstance(item.get("result"), dict)
                else item["artifact"] if isinstance(item.get("artifact"), dict)
                else item
            )
            record = dict(inner)
            if parent_id and not record.get("fixture_id"):
                record["fixture_id"] = str(parent_id)
            record["component"] = record.get("component") or record.get("kind")
            record["primary"] = record.get("primary") or record.get("path")
            record["primary_sha256"] = record.get("primary_sha256") or record.get("sha256")
            record["primary_size"] = record.get("primary_size") or record.get("size")
            record["product_code"] = record.get("product_code") or record.get("uuid_ascii_code")
            for key in ("url", "remote_url", "download_url"):
                if record.get(key):
                    raise FirmwareError(
                        "remote_url_rejected",
                        "An artifact contains a remote URL; only local downloaded files are accepted",
                    )
            result.append(record)
        return result

    def _record(
        self, fixture_id: str, component: str, supplied: list[dict[str, Any]], single: bool
    ) -> dict[str, Any]:
        candidates = [
            record for record in supplied
            if str(record.get("fixture_id") if record.get("fixture_id") is not None
                   else fixture_id if single else "") == fixture_id
            and str(record.get("component") or record.get("kind") or "") == component
        ]
        if len(candidates) > 1:
            raise FirmwareError("artifact_ambiguous", "Multiple artifacts match this fixture/component")
        if candidates:
            return candidates[0]
        record = self._artifacts.get((fixture_id, component))
        if record is not None:
            return dict(record)
        raise FirmwareError(
            "download_required",
            f"No verified {component.upper()} package has been downloaded for this fixture",
        )

    async def _validate(
        self,
        fixture: dict[str, Any],
        metadata: dict[str, Any],
        component: str,
        record: dict[str, Any],
        root: Path,
        expected_version: str | None,
        expected_hash: str | None,
    ) -> dict[str, Any]:
        fixture_id = str(fixture["id"])
        code = metadata.get("product_code")
        if not code:
            raise FirmwareError("product_code_missing", "The fixture has no vendor product code")
        if record.get("fixture_id") is not None and str(record["fixture_id"]) != fixture_id:
            raise FirmwareError("artifact_fixture_mismatch", "Artifact belongs to another fixture")
        if str(record.get("component") or record.get("kind") or "") != component:
            raise FirmwareError("artifact_component_mismatch", "Artifact belongs to another component")
        if str(record.get("product_code") or record.get("uuid_ascii_code") or "") != code:
            raise FirmwareError("artifact_product_mismatch", "Artifact belongs to another product")
        version = _version_arg(record.get("version"), "artifact version")
        if expected_version is not None and version != expected_version:
            raise FirmwareError(
                "artifact_version_mismatch", f"Artifact version {version} != {expected_version}"
            )
        if record.get("kind") is not None and str(record["kind"]) != component:
            raise FirmwareError("artifact_component_mismatch", "Artifact kind is different")
        if record.get("uuid_ascii_code") is not None and str(record["uuid_ascii_code"]) != code:
            raise FirmwareError("artifact_product_mismatch", "Artifact product code is different")
        path_value = record.get("primary") or record.get("path")
        if not isinstance(path_value, str) or not path_value.strip():
            raise FirmwareError("artifact_path_missing", "Artifact has no local package path")
        if path_value.strip().casefold().startswith(("http://", "https://", "ftp://", "file://")):
            raise FirmwareError("remote_url_rejected", "Artifact path is a remote URL")
        path = Path(path_value)
        if not path.is_absolute():
            raise FirmwareError("artifact_path_invalid", "Artifact path must be absolute")
        try:
            path = path.resolve(strict=True)
        except OSError as exc:
            raise FirmwareError("artifact_missing", _msg(exc)) from None
        if not _inside(path, root) or path.is_symlink() or not path.is_file():
            raise FirmwareError("artifact_path_invalid", "Artifact is not a regular private file")
        size = path.stat().st_size
        if size <= 0:
            raise FirmwareError("artifact_empty", "Artifact is empty")
        if record.get("primary_size") is not None:
            try:
                expected_size = int(record["primary_size"])
            except (TypeError, ValueError):
                raise FirmwareError("artifact_size_invalid", "Recorded artifact size is invalid") from None
            if expected_size != size:
                raise FirmwareError("artifact_size_mismatch", "Artifact size does not match download")
        recorded = record.get("primary_sha256") or record.get("sha256")
        if recorded is None:
            raise FirmwareError("artifact_hash_missing", "Artifact has no verified SHA-256")
        recorded = _hash_arg(str(recorded), "artifact sha256")
        actual = await asyncio.to_thread(_sha256, path)
        if not hmac.compare_digest(actual, recorded):
            raise FirmwareError("artifact_hash_mismatch", "Artifact SHA-256 does not match download")
        if expected_hash is not None and expected_hash not in {
            recorded,
            str(record.get("package_sha256") or "").lower(),
            str(record.get("sha256") or "").lower(),
        }:
            raise FirmwareError("artifact_hash_mismatch", "Artifact does not match requested SHA-256")
        source = record.get("source_url")
        if source is not None:
            if not isinstance(source, str):
                raise FirmwareError("remote_url_rejected", "Artifact source URL is invalid")
            try:
                resolve_firmware_url(source)
            except VendorError as exc:
                raise FirmwareError(
                    "remote_url_rejected", "Artifact source URL is not allowlisted: " + _msg(exc)
                ) from None
        return {"path": str(path), "sha256": actual, "size": size, "version": version}

    async def prepare_update(self, args: dict[str, Any] | None = None) -> list[dict[str, Any]]:
        """Validate downloads and return exact SDK plans; never start an update."""

        args = _args(args)
        if args.get("confirm") is not True:
            raise FirmwareError("confirmation_required", "prepare_update requires confirm=true")
        transport = args.get("transport")
        if transport is not None and transport not in ("firmwareUpdate", "updateOtaBle"):
            raise FirmwareError(
                "invalid_argument",
                "transport must be 'firmwareUpdate' or 'updateOtaBle'",
            )
        legacy_ota = transport == "updateOtaBle"
        ble_ota_type = args.get("ble_ota_type")
        if ble_ota_type is not None and (
            isinstance(ble_ota_type, bool)
            or not isinstance(ble_ota_type, int)
            or not 0 <= ble_ota_type <= 0x7FFFFFFF
        ):
            raise FirmwareError(
                "invalid_argument", "ble_ota_type must be an explicit non-negative integer"
            )
        for name in ("allow_reinstall", "allow_downgrade"):
            value = args.get(name)
            if value is not None and not isinstance(value, bool):
                raise FirmwareError("invalid_argument", f"{name} must be a boolean")
        allow_reinstall = args.get("allow_reinstall") is True
        allow_downgrade = args.get("allow_downgrade") is True
        supplied = self._supplied(args)
        fixtures = self._fixtures(args)
        expected_version = (
            _version_arg(args["version"], "version") if args.get("version") is not None else None
        )
        expected_hash = (
            _hash_arg(args["sha256"], "sha256") if args.get("sha256") is not None else None
        )
        components = self._components(args, None, install_only=True)
        if not components:
            for record in supplied:
                value = record.get("component") or record.get("kind")
                if value is None:
                    continue
                component = _component(value)
                if component not in _INSTALLABLE:
                    raise FirmwareError(
                        "component_unsupported",
                        f"{component} packages are not installed by the proven update paths",
                    )
                if component not in components:
                    components.append(component)
        if not components:
            for fixture in fixtures:
                for (fixture_id, component) in self._artifacts:
                    if fixture_id == fixture["id"] and component not in components:
                        components.append(component)
        components = [component for component in _INSTALL_ORDER if component in components]
        if not components:
            raise FirmwareError(
                "component_required", "Select a component or pass a verified download artifact"
            )
        if legacy_ota:
            if components != ["ble"]:
                raise FirmwareError(
                    "transport_unsupported",
                    "updateOtaBle is an explicit BLE-only transport override",
                )
            if ble_ota_type is None:
                raise FirmwareError(
                    "ble_ota_type_required",
                    "updateOtaBle requires the caller's explicit ble_ota_type",
                )
        elif ble_ota_type is not None:
            raise FirmwareError(
                "invalid_argument",
                "ble_ota_type requires transport='updateOtaBle'",
            )
        config = self._config() if fixtures else {}
        root = self._root()
        plans: list[dict[str, Any]] = []
        errors: list[dict[str, Any]] = []
        single = len(fixtures) == 1
        for fixture in fixtures:
            fixture_id = str(fixture["id"])
            try:
                light = self._light(fixture, config)
            except FirmwareError as exc:
                errors.append({"fixture_id": fixture_id, **exc.to_dict()})
                continue
            try:
                # Control/Driver always send SDK upgrade_type=False, so their
                # VersionInfo.upgrade_type metadata is not a prerequisite.
                # BLE keeps the existing metadata requirement. gatt_version
                # remains required for every firmwareUpdate component.
                required_metadata = set() if legacy_ota else {"gatt_version"}
                if not legacy_ota and "ble" in components:
                    required_metadata.add("upgrade_type")
                metadata = await self._metadata(
                    fixture,
                    light,
                    required_metadata,
                    force_product=not legacy_ota,
                    force_ble="ble" in components,
                )
            except FirmwareError as exc:
                errors.append({"fixture_id": fixture_id, **exc.to_dict()})
                continue
            for component in components:
                try:
                    record = self._record(fixture_id, component, supplied, single)
                    validated = await self._validate(
                        fixture, metadata, component, record, root,
                        expected_version, expected_hash,
                    )
                    address = fixture.get("address")
                    if isinstance(address, bool) or not isinstance(address, int) or not 2 <= address <= 0x7FFF:
                        raise FirmwareError("invalid_address", "Fixture mesh address is outside 2..32767")
                    version_check = self._version_check(
                        metadata,
                        component,
                        validated["version"],
                        fixture_id=fixture_id,
                        allow_reinstall=allow_reinstall,
                        allow_downgrade=allow_downgrade,
                        enforce=not legacy_ota,
                    )
                    if legacy_ota:
                        params = {
                            "meshAddress": address,
                            "type": ble_ota_type,
                            "firmInfo": {"path": validated["path"], "type": 2},
                            "confirm": True,
                        }
                        method = "updateOtaBle"
                    else:
                        gatt = metadata.get("gatt_version")
                        upgrade = metadata.get("upgrade_type")
                        if gatt is None:
                            raise FirmwareError(
                                "metadata_missing",
                                "Verified gatt_version is required",
                                details={"gatt_version": gatt, "upgrade_type": upgrade},
                            )
                        if component == "ble" and upgrade is None:
                            raise FirmwareError(
                                "metadata_missing",
                                "Verified gatt_version and upgrade_type are required for BLE",
                                details={"gatt_version": gatt, "upgrade_type": upgrade},
                            )
                        # VersionInfo.upgrade_type is product metadata
                        # (observed as 1 on Halo). It is NOT the SDK
                        # firmwareUpdate upgrade_type flag: the compiled
                        # 1.0.41 apply_update_single passes literal False
                        # for Control/Driver, while both still receive
                        # gatt_version from VersionInfo. Preserve the
                        # existing BLE routing/flag behavior.
                        upgrade_flag = (
                            False if component in ("ctr", "dr") else bool(upgrade)
                        )
                        params = {
                            "meshAddress": address,
                            "firmInfo": {
                                "path": validated["path"],
                                "type": _HARDWARE_TYPE[component],
                            },
                            "gatt_ver": bool(gatt),
                            "upgrade_type": upgrade_flag,
                            "confirm": True,
                        }
                        method = "firmwareUpdate"
                    plans.append(
                        {
                            "fixture_id": fixture_id,
                            "component": component,
                            "version": validated["version"],
                            "sha256": validated["sha256"],
                            "product_code": metadata.get("product_code"),
                            "current_version": version_check["current_version"],
                            "version_relation": version_check["version_relation"],
                            "version_comparison": version_check["version_comparison"],
                            "version_enforced": not legacy_ota,
                            "method": method,
                            "params": params,
                        }
                    )
                except FirmwareError as exc:
                    if exc.code in _VERSION_GUARD_CODES:
                        raise
                    errors.append(
                        {"fixture_id": fixture_id, "component": component, **exc.to_dict()}
                    )
        if errors:
            raise FirmwareError(
                "update_plan_invalid",
                "Update plan validation failed; nothing was started.",
                details={"errors": errors[:40]},
            )
        return safe_json(plans)
