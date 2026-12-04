#!/usr/bin/env python3.11
"""Standalone worker for the vendor PyMeshSDK extension.

The worker is deliberately a separate process: the vendor library runs ObjC
CoreBluetooth callbacks on the main thread's RunLoop and has a pybind11
std::function lifetime bug at the end of mesh connection, so it must own a
fresh interpreter, its own main-thread RunLoop, and a single long-lived set of
callback objects.

Protocol: one JSON object per line on stdin/stdout.  stdout is duplicated
before the vendor module is imported and the original fd 1 is redirected to
stderr, so native logging can never corrupt the protocol stream.

No request can invoke arbitrary Python.  Only methods present in the static
catalog are callable, callbacks are installed by this worker, and private
keys never appear in a response.
"""

from __future__ import annotations

import ctypes
import ctypes.util
import hashlib
import importlib.util
import json
import math
import os
import queue
import re
import struct
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

MAX_FRAME = 4 * 1024 * 1024
INITIAL_SEQUENCE_FLOOR = 1_048_576
SEQUENCE_RESERVE = 4_096
SEQUENCE_MAX = 0xFFFFFF
SEQUENCE_MAX_EXCLUSIVE = 0x1000000
DEFAULT_TIMEOUT = 30.0
OTA_TIMEOUT = 900.0
FIRMWARE_METHODS = ("firmwareUpdate", "updateOtaBle")
FIRMWARE_STOP_METHODS = {
    "firmwareUpdateStop": "firmwareUpdate",
    "stopUpdateOtaBle": "updateOtaBle",
}

_HEX_SECRET = re.compile(r"(?i)\b[0-9a-f]{32,}\b")
_MAC_TEXT = re.compile(r"(?i)\b(?:[0-9a-f]{2}[:-]){5}[0-9a-f]{2}\b")
_MAC_PLAIN = re.compile(r"(?i)^[0-9a-f]{12}$")
_UUID_TEXT = re.compile(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
_MENU_PACKET_FIELDS: dict[int, str] | None = None

_FORBIDDEN_RESULT_FIELDS = {
    "deviceKey", "device_key", "netKey", "net_key", "appKey", "app_key",
    "macAddress", "mac_address", "mac", "nodeName", "nodeJsonName",
    "manufacturerData", "manufacturer_data", "security",
    "compositionData", "composition_data", "deviceUUID", "device_uuid",
}


class WorkerError(Exception):
    def __init__(self, code: str, message: str):
        self.code = code
        self.message = message
        super().__init__(message)


def utcnow() -> str:
    return datetime.now(timezone.utc).isoformat()


def scrub_text(value: Any) -> str:
    text = str(value)
    text = _HEX_SECRET.sub("<redacted>", text)
    text = _MAC_TEXT.sub("<redacted>", text)
    return text[:800]


def safe_display_name(value: Any) -> str:
    text = str(value or "").strip()
    if not text:
        return ""
    if _MAC_PLAIN.fullmatch(text) or _MAC_TEXT.fullmatch(text):
        return "Unprovisioned device"
    return text[:80]


def _hex_text(value: Any, field: str) -> str:
    if isinstance(value, (bytes, bytearray)):
        text = bytes(value).hex()
    else:
        text = str(value or "").strip().lower()
        text = text.replace(":", "").replace("-", "").replace(" ", "")
        if text.startswith("0x"):
            text = text[2:]
    if not text or len(text) % 2 or any(ch not in "0123456789abcdef" for ch in text):
        raise WorkerError("EINVALID", f"{field} must be hexadecimal bytes")
    return text


def _hex_bytes(value: Any, nbytes: int, field: str) -> str:
    text = _hex_text(value, field)
    if len(text) != nbytes * 2:
        raise WorkerError("EINVALID", f"{field} must be {nbytes} bytes of hex")
    return text


def _as_int(value: Any, field: str, low: int | None = None, high: int | None = None) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise WorkerError("EINVALID", f"{field} must be an integer")
    if low is not None and value < low:
        raise WorkerError("EINVALID", f"{field} must be >= {low}")
    if high is not None and value > high:
        raise WorkerError("EINVALID", f"{field} must be <= {high}")
    return value


def _as_bool(value: Any, field: str) -> bool:
    if not isinstance(value, bool):
        raise WorkerError("EINVALID", f"{field} must be a boolean")
    return value


def _mesh_uuid(config: dict[str, Any], net_key: str) -> str:
    """Return the vendor's 32-lowercase-hex mesh UUID, without dashes."""
    value = config.get("meshUUID") or config.get("mesh_uuid") or config.get("uuid")
    if value:
        text = str(value).strip().replace("-", "").lower()
        if re.fullmatch(r"[0-9a-f]{32}", text):
            return text
    return __import__("uuid").uuid5(
        __import__("uuid").NAMESPACE_OID, "amaran:" + net_key
    ).hex


def _parse_composition(value: Any, field: str = "compositionData") -> dict[str, Any]:
    raw = bytes.fromhex(_hex_text(value, field))
    candidates: list[tuple[int, int, str, dict[str, Any]]] = []
    for start in range(0, min(6, len(raw))):
        for endian in ("<", ">"):
            try:
                off = start
                cid, pid, vid, crpl, features = struct.unpack_from(endian + "HHHHH", raw, off)
                off += 10
                if features & ~0x000F:
                    continue
                elements: list[dict[str, Any]] = []
                while off < len(raw):
                    if off + 4 > len(raw):
                        raise ValueError
                    location, num_sig, num_vendor = struct.unpack_from(endian + "HBB", raw, off)
                    off += 4
                    if num_sig + num_vendor == 0 or num_sig > 64 or num_vendor > 32:
                        raise ValueError
                    models: list[dict[str, Any]] = []
                    for _ in range(num_sig):
                        if off + 2 > len(raw):
                            raise ValueError
                        model_id = struct.unpack_from(endian + "H", raw, off)[0]
                        off += 2
                        models.append({"modelId": f"{model_id:04X}", "vendor": False})
                    for _ in range(num_vendor):
                        if off + 4 > len(raw):
                            raise ValueError
                        model_id = struct.unpack_from(endian + "I", raw, off)[0]
                        off += 4
                        models.append({"modelId": f"{model_id:08X}", "vendor": True})
                    elements.append({
                        "index": len(elements),
                        "location": f"{location:04X}",
                        "models": models,
                    })
                if off != len(raw) or not elements:
                    continue
                score = (100 if start == 0 else max(0, 50 - start * 10))
                score += 20 if features else 0
                score += 10 if cid == 0x0211 else 0
                candidates.append((score, start, endian, {
                    "cid": cid, "pid": pid, "vid": vid, "crpl": crpl,
                    "features": features, "elements": elements,
                    "encoding": ("le" if endian == "<" else "be") + f"+{start}",
                }))
            except Exception:
                continue
    if not candidates:
        raise WorkerError("EINVALID", f"{field} is not a parseable composition data blob")
    candidates.sort(key=lambda item: (-item[0], item[1], item[2]))
    return candidates[0][3]


_PACKET_DECODE_GETTERS = {
    "get_intensity_decode": "decoded_intensity",
    "get_frq_decode": "decoded_frq",
}


def _decoded_packet_field(value: Any, name: str, getter: Any) -> tuple[str, int] | None:
    """Call only PyMeshSDK's two pure *Packet decode accessors.

    Some effect packets expose get_intensity_decode/get_frq_decode because the
    raw intensity/frq fields are packed.  The decoded value is added beside the
    untouched raw fields; no other callable is ever invoked.
    """
    key = _PACKET_DECODE_GETTERS.get(name)
    if key is None:
        return None
    cls = type(value)
    if getattr(cls, "__module__", None) != "PyMeshSDK" or not cls.__name__.endswith("Packet"):
        return None
    try:
        decoded = getter()
    except Exception:
        return None
    if isinstance(decoded, bool) or not isinstance(decoded, int):
        return None
    return key, decoded


def _safe_value(value: Any, enum_types: set[str], depth: int = 0, seen: set[int] | None = None) -> Any:
    if depth > 8:
        return "<depth-limit>"
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, str):
        text = value.strip()
        if _MAC_TEXT.fullmatch(text) or _HEX_SECRET.fullmatch(text):
            return "<redacted>"
        return value
    if isinstance(value, int):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else None
    if isinstance(value, (bytes, bytearray)):
        return bytes(value).hex()
    if seen is None:
        seen = set()
    oid = id(value)
    if oid in seen:
        return "<cycle>"
    if isinstance(value, (list, tuple, set)):
        seen.add(oid)
        try:
            return [_safe_value(item, enum_types, depth + 1, seen) for item in value]
        finally:
            seen.discard(oid)
    if isinstance(value, dict):
        seen.add(oid)
        try:
            return {
                str(key): _safe_value(item, enum_types, depth + 1, seen)
                for key, item in value.items()
                if str(key) not in _FORBIDDEN_RESULT_FIELDS
            }
        finally:
            seen.discard(oid)
    type_name = type(value).__name__
    if type_name == "MenuInfoPacket":
        # Only the active union member is meaningful. Walking all 114 packet
        # members wastes IPC bandwidth and can expose unrelated stale fields.
        kind = getattr(value, "type", None)
        try:
            kind_id = int(kind)
        except (TypeError, ValueError):
            return {}
        global _MENU_PACKET_FIELDS
        if _MENU_PACKET_FIELDS is None:
            try:
                from .sdk_catalog import enums
            except ImportError:
                from sdk_catalog import enums
            basics = {"CCT": "cct", "HSI": "hsi", "RGB": "rgb", "GEL": "gel", "XY": "xy"}
            _MENU_PACKET_FIELDS = {
                int(code): basics.get(name, name[0].lower() + name[1:])
                for name, code in enums().get("MenuInfoType", {}).items()
            }
        result = {"type": kind_id}
        field = _MENU_PACKET_FIELDS.get(kind_id)
        if field:
            active = getattr(value, field, None)
            if active is not None:
                result[field] = _safe_value(active, enum_types, depth + 1, seen)
        return result
    if type_name in enum_types:
        try:
            return int(value)
        except Exception:
            return scrub_text(value)
    if hasattr(value, "__iter__") and not hasattr(value, "__dict__"):
        try:
            seen.add(oid)
            return [_safe_value(item, enum_types, depth + 1, seen) for item in value]
        except Exception:
            pass
        finally:
            seen.discard(oid)
    attrs: dict[str, Any] = {}
    try:
        names = [name for name in dir(value) if not name.startswith("_")]
    except Exception:
        return scrub_text(value)
    for name in names:
        if name in _FORBIDDEN_RESULT_FIELDS:
            continue
        try:
            item = getattr(value, name)
        except Exception:
            continue
        if callable(item):
            key = _PACKET_DECODE_GETTERS.get(name)
            if key is not None and key not in attrs:
                decoded = _decoded_packet_field(value, name, item)
                if decoded is not None:
                    attrs[decoded[0]] = decoded[1]
            continue
        if isinstance(item, (int, bool, float, str, type(None))):
            attrs[name] = _safe_value(item, enum_types, depth + 1, seen)
        else:
            attrs[name] = _safe_value(item, enum_types, depth + 1, seen)
    return attrs


class RunLoop:
    """Own the process main thread's CoreFoundation RunLoop."""

    def __init__(self) -> None:
        path = "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation"
        self._cf = ctypes.CDLL(path)
        self._cf.CFRunLoopGetCurrent.restype = ctypes.c_void_p
        self._cf.CFRunLoopGetMain.restype = ctypes.c_void_p
        self._main = self._cf.CFRunLoopGetMain()
        if self._cf.CFRunLoopGetCurrent() != self._main:
            raise RuntimeError("The SDK run loop must be created on the process main thread")
        self._cf.CFRunLoopRunInMode.argtypes = [
            ctypes.c_void_p, ctypes.c_double, ctypes.c_bool,
        ]
        self._cf.CFRunLoopRunInMode.restype = ctypes.c_int32
        self._mode = ctypes.c_void_p.in_dll(self._cf, "kCFRunLoopDefaultMode").value
        if not self._mode:
            raise RuntimeError("could not create CFRunLoop default mode")

    def pump(self, seconds: float = 0.02) -> None:
        if self._cf.CFRunLoopGetCurrent() != self._main:
            raise RuntimeError("The SDK run loop must be pumped on the process main thread")
        self._cf.CFRunLoopRunInMode(self._mode, max(0.0, seconds), False)


class ObjC:
    """Small, selector-guarded ctypes bridge for the vendor ObjC internals.

    Objective-C exceptions do not cross ctypes as Python exceptions, so every
    message send is preceded by a respondsToSelector: / class_respondsToSelector:
    check. The SDK has changed SigDataSource.ivIndex between an NSString and a
    legacy SigIvIndex object; never assume which one is present.
    """

    def __init__(self) -> None:
        self._lib = None
        try:
            lib = ctypes.CDLL(ctypes.util.find_library("objc") or "/usr/lib/libobjc.A.dylib")
            lib.objc_getClass.restype = ctypes.c_void_p
            lib.objc_getClass.argtypes = [ctypes.c_char_p]
            lib.sel_registerName.restype = ctypes.c_void_p
            lib.sel_registerName.argtypes = [ctypes.c_char_p]
            if hasattr(lib, "class_respondsToSelector"):
                lib.class_respondsToSelector.restype = ctypes.c_bool
                lib.class_respondsToSelector.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
            if hasattr(lib, "class_getClassMethod"):
                lib.class_getClassMethod.restype = ctypes.c_void_p
                lib.class_getClassMethod.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
            if hasattr(lib, "object_getClassName"):
                lib.object_getClassName.restype = ctypes.c_char_p
                lib.object_getClassName.argtypes = [ctypes.c_void_p]
            self._lib = lib
        except Exception:
            self._lib = None

    def _sel(self, name: str) -> int:
        return int(self._lib.sel_registerName(name.encode("utf-8")))

    def _class(self, name: str) -> int:
        try:
            value = self._lib.objc_getClass(name.encode("utf-8"))
            return int(value) if value else 0
        except Exception:
            return 0

    def _msg(self, restype: Any, *argtypes: Any) -> Any:
        return ctypes.cast(
            self._lib.objc_msgSend,
            ctypes.CFUNCTYPE(restype, ctypes.c_void_p, ctypes.c_void_p, *argtypes),
        )

    def _responds(self, obj: int, selector: str) -> bool:
        if not self._lib or not obj:
            return False
        try:
            send = self._msg(ctypes.c_bool, ctypes.c_void_p)
            return bool(send(obj, self._sel("respondsToSelector:"), self._sel(selector)))
        except Exception:
            return False

    def _class_responds(self, cls: int, selector: str) -> bool:
        if not self._lib or not cls:
            return False
        try:
            if hasattr(self._lib, "class_getClassMethod"):
                return bool(self._lib.class_getClassMethod(cls, self._sel(selector)))
            if hasattr(self._lib, "class_respondsToSelector"):
                return bool(self._lib.class_respondsToSelector(cls, self._sel(selector)))
        except Exception:
            return False
        return False

    def _send_obj(self, obj: int, selector: str) -> int | None:
        if not self._responds(obj, selector):
            return None
        try:
            value = self._msg(ctypes.c_void_p)(obj, self._sel(selector))
            return int(value) if value else None
        except Exception:
            return None

    def _send_class_obj(self, cls: int, selector: str) -> int | None:
        if not self._class_responds(cls, selector):
            return None
        try:
            value = self._msg(ctypes.c_void_p)(cls, self._sel(selector))
            return int(value) if value else None
        except Exception:
            return None

    def _send_int(self, obj: int, selector: str) -> int | None:
        if not self._responds(obj, selector):
            return None
        try:
            return int(self._msg(ctypes.c_int32)(obj, self._sel(selector)))
        except Exception:
            return None

    def _send_uint(self, obj: int, selector: str) -> int | None:
        if not self._responds(obj, selector):
            return None
        try:
            return int(self._msg(ctypes.c_uint32)(obj, self._sel(selector)))
        except Exception:
            return None

    def _send_cstring(self, obj: int, selector: str) -> bytes | None:
        if not self._responds(obj, selector):
            return None
        try:
            value = self._msg(ctypes.c_char_p)(obj, self._sel(selector))
            return bytes(value) if value is not None else None
        except Exception:
            return None

    def _send_void_ptr(self, obj: int, selector: str, value: int | None) -> bool:
        if not self._responds(obj, selector):
            return False
        try:
            self._msg(None, ctypes.c_void_p)(obj, self._sel(selector), value)
            return True
        except Exception:
            return False

    def _send_void_int(self, obj: int, selector: str, value: int) -> bool:
        if not self._responds(obj, selector):
            return False
        try:
            self._msg(None, ctypes.c_int32)(obj, self._sel(selector), int(value))
            return True
        except Exception:
            return False

    def _send_long(self, obj: int, selector: str) -> int | None:
        if not self._responds(obj, selector):
            return None
        try:
            return int(self._msg(ctypes.c_int64)(obj, self._sel(selector)))
        except Exception:
            return None

    def _send_bool(self, obj: int, selector: str) -> bool | None:
        if not self._responds(obj, selector):
            return None
        try:
            return bool(self._msg(ctypes.c_bool)(obj, self._sel(selector)))
        except Exception:
            return None

    def _send_void(self, obj: int, selector: str) -> bool:
        if not self._responds(obj, selector):
            return False
        try:
            self._msg(None)(obj, self._sel(selector))
            return True
        except Exception:
            return False

    def _singleton(self, class_name: str, selector: str) -> int | None:
        cls = self._class(class_name)
        return self._send_class_obj(cls, selector) if cls else None

    def firmware_cancel_stop_scan(self) -> bool:
        """Stop only the GATTManager central's scan for an explicit cancel."""
        manager = self._singleton("GATTManager", "sharedManager")
        central = self._send_obj(manager, "centralManager") if manager else None
        return bool(central and self._send_void(central, "stopScan"))

    def firmware_cancel_probe(self) -> dict[str, Any]:
        """Read-only cancellation state for the proven GATT OTA engine."""
        if not self._lib:
            return {"available": False, "reason": "objc_unavailable"}
        manager = self._singleton("GATTManager", "sharedManager")
        if not manager:
            return {"available": False, "reason": "gatt_manager_unavailable",
                    "gattAvailable": False, "meshAvailable": False}
        ota = self._singleton("OTAManager", "share")
        missing: list[str] = []
        for selector in ("isCancel", "gattStep", "connecting", "peripheral",
                         "centralManager", "retryTimer", "gattTimer0"):
            if not self._responds(manager, selector):
                missing.append(selector)
        peripheral = self._send_obj(manager, "peripheral") if "peripheral" not in missing else None
        central = self._send_obj(manager, "centralManager") if "centralManager" not in missing else None
        retry_timer = self._send_obj(manager, "retryTimer") if "retryTimer" not in missing else None
        scan_timer = self._send_obj(manager, "gattTimer0") if "gattTimer0" not in missing else None
        if central is None:
            if "centralManager" not in missing:
                missing.append("centralManager.isScanning")
        elif not self._responds(central, "isScanning"):
            missing.append("centralManager.isScanning")
        if peripheral is not None and not self._responds(peripheral, "state"):
            missing.append("peripheral.state")
        if retry_timer is not None and not self._responds(retry_timer, "isValid"):
            missing.append("retryTimer.isValid")
        if scan_timer is not None and not self._responds(scan_timer, "isValid"):
            missing.append("gattTimer0.isValid")
        if not ota or not self._responds(ota, "OTAing"):
            missing.append("OTAManager.OTAing")
        is_cancel = self._send_bool(manager, "isCancel") if "isCancel" not in missing else None
        gatt_step = self._send_long(manager, "gattStep") if "gattStep" not in missing else None
        connecting = self._send_bool(manager, "connecting") if "connecting" not in missing else None
        scanning = (self._send_bool(central, "isScanning")
                    if central is not None and "centralManager.isScanning" not in missing else None)
        peripheral_state = (self._send_long(peripheral, "state")
                            if peripheral is not None and "peripheral.state" not in missing else None)
        retry_valid = (self._send_bool(retry_timer, "isValid")
                       if retry_timer is not None and "retryTimer.isValid" not in missing else False)
        scan_valid = (self._send_bool(scan_timer, "isValid")
                      if scan_timer is not None and "gattTimer0.isValid" not in missing else False)
        mesh_ota = (self._send_bool(ota, "OTAing")
                    if ota and "OTAManager.OTAing" not in missing else None)
        scan_stopped = scanning is False
        # A retry timer can restart scanning; require it gone or invalid. The
        # scan timeout is inert once scanning is stopped and no transfer step
        # has started, even if the timer object is still retained.
        retry_inactive = retry_timer is None or retry_valid is False
        scan_inactive = (
            scan_timer is None or scan_valid is False
            or (scan_stopped and gatt_step == -1)
        )
        result = {
            "available": bool(
                not missing and manager and is_cancel is not None
                and gatt_step is not None and connecting is not None
                and scanning is not None and mesh_ota is not None
            ),
            "reason": None,
            "gattAvailable": True,
            "meshAvailable": bool(ota),
            "stopApplied": is_cancel,
            "gattStep": gatt_step,
            "connecting": connecting,
            "peripheralPresent": bool(peripheral),
            "peripheralState": peripheral_state,
            "scanning": scanning,
            "scanStopped": scan_stopped,
            "retryTimer": bool(retry_timer),
            "retryTimerValid": retry_valid,
            "scanTimer": bool(scan_timer),
            "scanTimerValid": scan_valid,
            "timersInactive": bool(retry_inactive and scan_inactive),
            "meshOtaActive": mesh_ota,
            "noTransfer": (gatt_step == -1 and connecting is False),
            "linkIdle": (peripheral is None or peripheral_state == 0),
            "meshIdle": (mesh_ota is False),
        }
        if missing:
            result["available"] = False
            result["reason"] = "native_selector_missing"
            result["missingSelectors"] = missing
        elif not result["available"]:
            result["reason"] = "native_state_incomplete"
        return result

    def _data_source(self) -> int | None:
        if not self._lib:
            return None
        cls = self._class("SigDataSource")
        if not cls:
            return None
        return self._send_class_obj(cls, "share")

    def current_sequence(self) -> int | None:
        """Read SigDataSource's current provisioner sequence, best effort."""
        data_source = self._data_source()
        if not data_source:
            return None
        value = self._send_int(data_source, "getCurrentProvisionerIntSequenceNumber")
        return value if value is not None and 0 <= value <= SEQUENCE_MAX else None

    def prepare_pairing_crypto(self) -> dict[str, Any]:
        if os.environ.get("AMARAN_SDK_EPHEMERAL_KEYS") != "1":
            return {"ready": False, "reason": "native_launcher_upgrade_required"}
        try:
            ready = ctypes.CDLL(None).amaran_ephemeral_key_hook_ready
            ready.argtypes = []
            ready.restype = ctypes.c_int
            if ready() != 1:
                return {"ready": False, "reason": "sdk_ephemeral_key_hook_unavailable"}
        except (AttributeError, OSError):
            return {"ready": False, "reason": "native_launcher_upgrade_required"}
        cls = self._class("SigECCEncryptHelper")
        helper = self._send_class_obj(cls, "share") if cls else None
        if not helper or not self._responds(helper, "eccInit") or not self._responds(helper, "getPublicKeyData"):
            return {"ready": False, "reason": "sdk_crypto_unavailable"}
        self._msg(None)(helper, self._sel("eccInit"))
        public = self._send_obj(helper, "getPublicKeyData")
        size = self._send_uint(public, "length") if public else 0
        return {"ready": size == 64, "public_key_bytes": size or 0,
                "reason": None if size == 64 else "pairing_key_generation_failed"}

    def _iv_object_value(self, value: int | None) -> int | None:
        if not value:
            return None
        # The shipping SDK returns an NSString such as "0000000A" from
        # SigDataSource.ivIndex. Only the proven 8-hex mesh format is accepted.
        if self._responds(value, "UTF8String"):
            raw = self._send_cstring(value, "UTF8String")
            if raw is None:
                return None
            try:
                text = raw.decode("ascii", "strict").strip()
            except UnicodeDecodeError:
                return None
            if not re.fullmatch(r"[0-9A-Fa-f]{8}", text):
                return None
            return int(text, 16)
        # Older builds returned a SigIvIndex object with an unsigned index.
        if self._responds(value, "index"):
            index = self._send_uint(value, "index")
            return index if index is not None and 0 <= index <= 0xFFFFFFFF else None
        # Numeric wrappers are accepted only through valid numeric selectors.
        if self._responds(value, "intValue"):
            index = self._send_int(value, "intValue")
            return index if index is not None and 0 <= index <= 0xFFFFFFFF else None
        if self._responds(value, "unsignedIntValue"):
            index = self._send_uint(value, "unsignedIntValue")
            return index if index is not None and 0 <= index <= 0xFFFFFFFF else None
        return None

    def current_iv_index(self) -> int | None:
        """Read SigDataSource's current IV index without assuming its type."""
        data_source = self._data_source()
        if not data_source:
            return None
        iv_object = self._send_obj(data_source, "ivIndex")
        return self._iv_object_value(iv_object)

    def set_current_sequence(self, value: int) -> bool:
        """Align SigDataSource's provisioner sequence with our private floor."""
        if not self._lib or not (0 <= int(value) <= SEQUENCE_MAX):
            return False
        data_source = self._data_source()
        if not data_source:
            return False
        return self._send_void_int(
            data_source, "updateCurrentProvisionerIntSequenceNumber:", int(value)
        )


class Protocol:
    def __init__(self) -> None:
        fd = os.dup(1)
        # Keep native stdout/stderr away from the JSON protocol line stream.
        os.dup2(2, 1)
        self._file = os.fdopen(fd, "w", buffering=1, encoding="utf-8", errors="strict")
        self._lock = threading.Lock()

    def send(self, payload: dict[str, Any]) -> bool:
        try:
            line = json.dumps(payload, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
        except (TypeError, ValueError):
            line = json.dumps({
                "id": payload.get("id"),
                "ok": False,
                "error": {"code": "response_not_serializable", "message": "Worker response is not JSON-serializable"},
            }, separators=(",", ":"))
        if len(line.encode("utf-8")) > MAX_FRAME:
            line = json.dumps({
                "id": payload.get("id"),
                "ok": False,
                "error": {"code": "response_too_large", "message": "Worker response exceeds the frame limit"},
            }, separators=(",", ":"))
        try:
            with self._lock:
                self._file.write(line + "\n")
                self._file.flush()
            return True
        except (BrokenPipeError, OSError, ValueError):
            return False


def _stdin_reader(commands: "queue.Queue[bytes | None]") -> None:
    try:
        for line in sys.stdin.buffer:
            commands.put(line)
    except Exception:
        pass
    finally:
        commands.put(None)


class Worker:
    def __init__(self, protocol: Protocol, runloop: RunLoop, objc: ObjC, home: Path) -> None:
        self.protocol = protocol
        self.runloop = runloop
        self.objc = objc
        self.home = home
        self.module: Any = None
        self.ms: Any = None
        self.info: Any = None
        self.config: dict[str, Any] = {}
        self.summary: dict[str, Any] = {}
        self.private_lights: list[dict[str, Any]] = []
        self.lights_by_address: dict[int, dict[str, Any]] = {}
        self.lights_by_mac: dict[str, dict[str, Any]] = {}
        self.lights_by_uuid: dict[str, dict[str, Any]] = {}
        self.catalog_codes: set[str] | None = None
        self.device_refs: dict[str, Any] = {}
        self.device_ref_by_uuid: dict[str, str] = {}
        self.callback_refs: list[Any] = []
        self._main_queue: "queue.Queue[Any]" = queue.Queue()
        self.pending: dict[int, dict[str, Any]] = {}
        self.sequence = 0
        self._sequence_lock = threading.RLock()
        self._sequence_high_water = 0
        self.sequence_mesh = ""
        self.net_key = ""
        self.init_sequence_start: int | None = None
        self.init_sequence_end: int | None = None
        self.known_iv = 0
        self.sequence_path = home / "runtime" / "sdk_sequence.json"
        self.config_path = home / "runtime" / "sdk_mesh_config.json"
        self.dump_path = home / "runtime" / "dumps"
        self.running = True
        self.initialized: bool | None = None
        self.init_seen = False
        self.init_ok: bool | None = None
        self.proxy_connected: set[str] = set()
        self.proxy_tokens: set[str] = set()
        self.proxy_state = "disconnected"
        self.progress: dict[str, Any] = {
            "active": False, "method": None, "percent": None, "stage": None,
            "accepted": None, "completed": None, "success": None, "message": None,
            "cancelled": False, "cancel_reason": None, "transfer_started": None,
            "native": None, "updated_at": utcnow(),
        }
        self.ota_active: set[int] = set()
        self.ota_methods: dict[int, str] = {}
        self.ota_routes: dict[int, dict[str, Any]] = {}
        self.firmware_cancels: dict[int, dict[str, Any]] = {}
        self.cancelled_firmware: set[int] = set()
        self.exit_after_ota = False
        self.enum_types: set[str] = set()

    # ------------------------------------------------------------------
    # setup / private state
    # ------------------------------------------------------------------
    def load_module(self) -> None:
        if self.module is not None:
            return
        sdk_path = os.environ.get("AMARAN_SDK_PATH", "").strip()
        if not sdk_path:
            raise WorkerError("ESDK", "AMARAN_SDK_PATH is not set")
        path = Path(sdk_path)
        if not path.is_file():
            raise WorkerError("ESDK", "AMARAN_SDK_PATH is not a readable vendor library")
        spec = importlib.util.spec_from_file_location("PyMeshSDK", str(path))
        if spec is None or spec.loader is None:
            raise WorkerError("ESDK", "The vendor library could not be loaded")
        module = importlib.util.module_from_spec(spec)
        sys.modules["PyMeshSDK"] = module
        spec.loader.exec_module(module)
        self.module = module
        self.enum_types = {
            name for name in dir(module)
            if isinstance(getattr(module, name), type) and hasattr(getattr(module, name), "__members__")
        }

    def _mesh_fingerprint(self, net_key: str) -> str:
        return hashlib.sha256(("amaran-sdk-sequence:" + net_key).encode("utf-8")).hexdigest()[:16]

    def _read_sequence(self, net_key: str) -> int:
        try:
            data = json.loads(self.sequence_path.read_text(encoding="utf-8"))
            if data.get("mesh") != self._mesh_fingerprint(net_key):
                return 0
            value = int(data.get("sequenceNumber", 0))
            return value if 0 <= value <= SEQUENCE_MAX else 0
        except Exception:
            return 0

    def _write_sequence(self, value: int) -> None:
        # Native terminal callbacks can overlap the main RunLoop. Serialize
        # persistence and retain a separate high-water value so a stale caller
        # cannot lower the ledger or race another caller's temporary filename.
        with self._sequence_lock:
            value = max(self._sequence_high_water, self.sequence,
                        max(0, min(int(value), SEQUENCE_MAX)))
            self.sequence_path.parent.mkdir(parents=True, exist_ok=True)
            payload = json.dumps({
                "schema": "amaran-sdk-sequence-v1",
                "mesh": self.sequence_mesh,
                "sequenceNumber": value,
                "updated_at": utcnow(),
            }, separators=(",", ":"))
            fd, name = tempfile.mkstemp(prefix=".sdk-sequence-", suffix=".tmp",
                                        dir=self.sequence_path.parent)
            tmp = Path(name)
            try:
                with os.fdopen(fd, "wb") as stream:
                    stream.write(payload.encode("utf-8"))
                    stream.flush()
                    os.fsync(stream.fileno())
                os.replace(tmp, self.sequence_path)
            finally:
                tmp.unlink(missing_ok=True)
            self._sequence_high_water = value
            self.sequence = value

    def _reserve_sequence(self, net_key: str, config_sequence: Any) -> int:
        self.sequence_mesh = self._mesh_fingerprint(net_key)
        try:
            supplied = int(config_sequence) if config_sequence is not None else 0
        except (TypeError, ValueError):
            supplied = 0
        supplied = max(0, min(supplied, SEQUENCE_MAX))
        base = max(INITIAL_SEQUENCE_FLOOR, supplied, self._read_sequence(net_key))
        if base > SEQUENCE_MAX - SEQUENCE_RESERVE:
            raise WorkerError("ESEQUENCE", "Mesh sequence space is exhausted; an IV update is required")
        reserved = base + SEQUENCE_RESERVE
        self._write_sequence(reserved)
        return reserved

    def _sync_sequence(self) -> None:
        if not self.ms:
            return
        reported = self.objc.current_sequence()
        if reported is None:
            return
        target = max(self.sequence, reported + 256)
        if target > self.sequence and target <= SEQUENCE_MAX:
            self._write_sequence(target)


    def _align_sequence_block(self, start: int, end: int, *, strict: bool = True,
                              unknown_setter: bool = True) -> None:
        """Move the SDK onto a shared reservation without ever rewinding it.

        The parent reserves [start, end) before this request. If the SDK has
        already advanced inside that range, use its current value. If it has
        advanced past the range, write a high-water mirror and (for a normal
        call) fail before any send rather than reusing a nonce.
        """
        actual = self.objc.current_sequence()
        if actual is None:
            if not unknown_setter:
                # After init, an unavailable getter means we cannot prove a
                # rewind is safe; leave the SDK at the sequence SigMeshInfo
                # supplied and mirror the reservation end instead.
                self.sequence = max(self.sequence, end)
                self._write_sequence(self.sequence)
                return
            aligned = self.objc.set_current_sequence(start)
            after = self.objc.current_sequence()
            if after is not None and after < start:
                aligned = False
            if not aligned:
                if strict:
                    raise WorkerError("ESEQUENCE", "Could not align the SDK to the shared sequence reservation")
                self.sequence = max(self.sequence, end)
                self._write_sequence(self.sequence)
                return
        elif actual >= end:
            high = min(SEQUENCE_MAX, max(actual + 256, end))
            self.sequence = max(self.sequence, high)
            self._write_sequence(self.sequence)
            if strict:
                raise WorkerError("ESEQUENCE_CONFLICT", "SDK sequence advanced beyond the shared reservation")
            return
        elif actual < start:
            if not self.objc.set_current_sequence(start):
                if strict:
                    raise WorkerError("ESEQUENCE", "Could not align the SDK to the shared sequence reservation")
                self.sequence = max(self.sequence, end)
                self._write_sequence(self.sequence)
                return
            after = self.objc.current_sequence()
            if after is not None and after < start:
                if strict:
                    raise WorkerError("ESEQUENCE", "The SDK did not accept the shared sequence floor")
                self.sequence = max(self.sequence, end)
                self._write_sequence(self.sequence)
                return
        self.sequence = max(self.sequence, end)
        self._write_sequence(self.sequence)

    def _advance_sequence(self, units: int = 16) -> None:
        if self.sequence and self.sequence + units <= SEQUENCE_MAX:
            self._write_sequence(self.sequence + units)
        self._sync_sequence()

    def _safe_name_key(self, name: str, address: int) -> str:
        text = re.sub(r"[^a-z0-9]+", "-", (name or "").lower()).strip("-")
        return text[:40] or f"light-{address}"

    def _write_private_config(self) -> str:
        payload = {
            "schema": "amaran-sdk-mesh-v1",
            "updated_at": utcnow(),
            "meshName": self.config.get("meshName") or self.config.get("mesh_name") or "amaran",
            "meshUUID": self.config.get("meshUUID") or self.config.get("mesh_uuid"),
            "ivIndex": int(self.config.get("ivIndex") or self.config.get("iv_index") or 0),
            "sequenceNumber": self.sequence,
            "netKey": self.config.get("netKey") or self.config.get("net_key"),
            "appKey": self.config.get("appKey") or self.config.get("app_key"),
            "groupAll": int(self.config.get("groupAll") or self.config.get("group_all") or 0xC000),
            "lights": self.private_lights,
        }
        if not self.config:
            return ""
        self.config_path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.config_path.with_suffix(".tmp")
        fd = os.open(str(tmp), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        try:
            os.write(fd, json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))
            os.fsync(fd)
        finally:
            os.close(fd)
        os.replace(tmp, self.config_path)
        try:
            os.chmod(self.config_path, 0o600)
        except OSError:
            pass
        return str(self.config_path)

    def _public_light(self, light: dict[str, Any]) -> dict[str, Any]:
        return {
            "id": light.get("id"),
            "key": light.get("key"),
            "name": safe_display_name(light.get("name")),
            "address": light.get("address"),
        }

    # ------------------------------------------------------------------
    # mesh info construction
    # ------------------------------------------------------------------
    def build_mesh_info(self, config: dict[str, Any]) -> tuple[Any, dict[str, Any]]:
        if not isinstance(config, dict):
            raise WorkerError("EINVALID", "config must be an object")
        net_key = _hex_bytes(config.get("netKey") or config.get("net_key"), 16, "netKey")
        app_key = _hex_bytes(config.get("appKey") or config.get("app_key"), 16, "appKey")
        group_all = _as_int(config.get("groupAll") or config.get("group_all") or 0xC000, "groupAll", 0, 0xFFFF)
        self.config = config
        self.net_key = net_key
        self.sequence_mesh = self._mesh_fingerprint(net_key)
        self.private_lights = []
        self.lights_by_address = {}
        self.lights_by_mac = {}
        self.lights_by_uuid = {}
        warnings: list[str] = []

        info = self.module.SigMeshInfo()
        info.meshName = "mesh"
        info.meshUUID = _mesh_uuid(config, net_key)
        info.ivIndex = _as_int(config.get("ivIndex", config.get("iv_index", 0)), "ivIndex", 0, 0xFFFFFFFF)
        self.known_iv = int(info.ivIndex)
        shared_start = config.get("sequenceStart")
        if shared_start is not None:
            sequence = _as_int(shared_start, "sequenceStart", 0, SEQUENCE_MAX)
            shared_end = config.get("sequenceEnd")
            end = _as_int(shared_end, "sequenceEnd", sequence, SEQUENCE_MAX + 1) if shared_end is not None else sequence
            self.init_sequence_start = sequence
            self.init_sequence_end = end
            self.sequence = sequence
            self._write_sequence(end)
        else:
            self.init_sequence_start = None
            self.init_sequence_end = None
            sequence = self._reserve_sequence(
                net_key, config.get("sequenceNumber", config.get("sequence_number"))
            )
        info.sequenceNumber = sequence

        netkey = self.module.SigNetkeyModel()
        netkey.index = 0
        netkey.key = net_key
        netkey.name = "Net Key"
        info.netKeys.append(netkey)

        appkey = self.module.SigAppkeyModel()
        appkey.index = 0
        appkey.key = app_key
        appkey.name = "App Key"
        appkey.boundNetKey = 0
        info.appKeys.append(appkey)

        lights = config.get("lights") or []
        if not isinstance(lights, list):
            raise WorkerError("EINVALID", "lights must be a list")
        for light in lights:
            if not isinstance(light, dict):
                raise WorkerError("EINVALID", "each light must be an object")
            address = _as_int(light.get("address"), "light address", 2, 0x7FFF)
            mac = _hex_bytes(light.get("mac") or light.get("macAddress") or light.get("mac_address"), 6, "light MAC").upper()
            device_key = _hex_bytes(light.get("deviceKey") or light.get("device_key"), 16, "light deviceKey")
            device_uuid = _hex_bytes(light.get("deviceUUID") or light.get("device_uuid"), 16, "light deviceUUID")
            composition = light.get("compositionData") or light.get("composition_data")
            if not composition:
                raise WorkerError("EINVALID", f"light at address {address} has no compositionData")
            comp = _parse_composition(composition, f"light {address} compositionData")
            raw_node_name = light.get("nodeName")
            if raw_node_name is None:
                raw_node_name = light.get("node_name")
            node_name = str(raw_node_name).strip() if raw_node_name is not None else ""
            if not node_name:
                node_name = mac
            node = self.module.SigNodeModel()
            node.name = node_name
            node.macAddress = mac
            node.meshAddress = address
            node.deviceKey = device_key
            node.deviceUUID = device_uuid
            node.cid = int(comp["cid"])
            node.pid = int(comp["pid"])
            node.vid = int(comp["vid"])
            node.crpl = int(comp["crpl"])
            node.defaultTTL = 7
            node.security = "high"
            features = self.module.SigNodeFeatures()
            feature_bits = int(comp["features"])
            features.relay = 1 if feature_bits & 0x1 else 0
            features.proxy = 1 if feature_bits & 0x2 else 0
            features.friend = 1 if feature_bits & 0x4 else 0
            features.lowPower = 1 if feature_bits & 0x8 else 0
            node.features = features
            transmit = self.module.SigTransmitModel()
            transmit.count = 5
            transmit.interval = 50
            node.networkTransmit = transmit
            node_net = self.module.SigNodeKeyModel()
            node_net.key = 0
            node_net.phase = False
            node.netKeys.append(node_net)
            node_app = self.module.SigNodeKeyModel()
            node_app.key = 0
            node_app.phase = False
            node.appKeys.append(node_app)
            for element_data in comp["elements"]:
                element = self.module.SigElementModel()
                element.index = int(element_data["index"])
                element.location = str(element_data["location"])
                element.name = "Primary Element" if element.index == 0 else f"Element {element.index}"
                for model_data in element_data["models"]:
                    model = self.module.SigModelIDModel()
                    model.modelId = str(model_data["modelId"])
                    model.bind.append(0)
                    model.subscribe.append(f"{group_all:04X}")
                    element.models.append(model)
                node.elements.append(element)
            info.nodes.append(node)

            name = safe_display_name(light.get("name")) or f"Light {address}"
            private = {
                "key": str(light.get("key") or self._safe_name_key(name, address)),
                "id": str(light.get("id") or f"sdk-{address}"),
                "name": name,
                "mac": mac,
                "address": address,
                "code": str(light.get("code") or ""),
                "deviceKey": device_key,
                "deviceUUID": device_uuid,
                "compositionData": _hex_text(composition, "compositionData"),
            }
            for optional in (
                "fastProvisionSupported", "controlHwVersion", "controlSoftwareVersion",
                "driverHardwareVersion", "driverSoftwareVersion", "bleSoftwareVersion",
                "bleHardwareVersion", "model", "capabilities",
            ):
                if optional in light and light[optional] is not None:
                    private[optional] = light[optional]
            self.private_lights.append(private)
            self.lights_by_address[address] = private
            self.lights_by_mac[mac] = private
            self.lights_by_uuid[device_uuid] = private
            warnings.extend([])

        provisioner = self.module.SigProvisionerModel()
        provisioner_config = config.get("provisioner") if isinstance(config.get("provisioner"), dict) else {}
        configured_uuid = (
            config.get("provisionerUUID") or config.get("provisioner_uuid")
            or provisioner_config.get("UUID")
        )
        provisioner.UUID = (
            _hex_bytes(configured_uuid, 16, "provisionerUUID").upper()
            if configured_uuid
            else hashlib.sha256(("amaran-provisioner:" + net_key).encode("utf-8")).hexdigest()[:32].upper()
        )
        provisioner.provisionerName = "Provisioner"
        own_range = self.module.SigRangeModel()
        own_range.lowAddress = 1
        own_range.highAddress = 1023
        provisioner.allocatedUnicastRange.append(own_range)
        info.provisioner = provisioner

        group = self.module.SigGroupModel()
        group.name = "All"
        group.address = group_all
        group.parentAddress = 0
        info.groups.append(group)
        for extra in config.get("groups") or []:
            if not isinstance(extra, dict):
                continue
            try:
                group_address = _as_int(extra.get("address"), "group address", 0, 0xFFFF)
            except WorkerError:
                continue
            if group_address == group_all:
                continue
            item = self.module.SigGroupModel()
            item.name = str(extra.get("name") or f"Group {group_address:04X}")[:64]
            item.address = group_address
            item.parentAddress = int(extra.get("parentAddress") or 0)
            info.groups.append(item)

        summary = {
            "configured": True,
            "nodeCount": len(self.private_lights),
            "nodes": [self._public_light(light) for light in self.private_lights],
            "groupAll": group_all,
            "meshName": info.meshName,
            "meshUUIDPresent": bool(config.get("meshUUID") or config.get("mesh_uuid")),
            "sequence": self.sequence,
            "warnings": warnings,
        }
        self.summary = summary
        return info, summary

    def prepare(self, config: dict[str, Any]) -> dict[str, Any]:
        self.load_module()
        info, summary = self.build_mesh_info(config)
        self.info = info
        return summary

    # ------------------------------------------------------------------
    # callbacks / state
    # ------------------------------------------------------------------
    def _retain(self, callback: Any) -> None:
        self.callback_refs.append(callback)

    def _emit_state(self) -> None:
        self.protocol.send({
            "event": "state",
            "data": {
                "initialized": self.initialized,
                "initCallback": self.init_ok,
                "proxy": self.proxy_state,
                "connectedCount": len(self.proxy_tokens),
                "updated_at": utcnow(),
            },
        })


    def _report_iv(self) -> None:
        iv = self.objc.current_iv_index()
        if iv is None or iv <= self.known_iv:
            return
        self.known_iv = iv
        self.protocol.send({"event": "iv_index", "data": {"ivIndex": iv}})

    def _set_progress(self, method: str, **values: Any) -> None:
        update = {
            "active": values.get("active", self.progress.get("active")),
            "method": method,
            "percent": values.get("percent", self.progress.get("percent")),
            "stage": values.get("stage", self.progress.get("stage")),
            "accepted": values.get("accepted", self.progress.get("accepted")),
            "completed": values.get("completed", self.progress.get("completed")),
            "success": values.get("success", self.progress.get("success")),
            "message": values.get("message", self.progress.get("message")),
            "cancelled": values.get("cancelled", self.progress.get("cancelled")),
            "cancel_reason": values.get("cancel_reason", self.progress.get("cancel_reason")),
            "transfer_started": values.get("transfer_started", self.progress.get("transfer_started")),
            "native": values.get("native", self.progress.get("native")),
            "updated_at": utcnow(),
        }
        self.progress = update
        self.protocol.send({"event": "progress", "data": dict(update)})

    def _on_proxy(self, address: Any, connected: bool) -> None:
        raw = str(address or "")
        normalized = raw.replace(":", "").replace("-", "").upper()
        light = self.lights_by_mac.get(normalized) if _MAC_PLAIN.fullmatch(normalized) else None
        ref = light.get("id") if light else None
        token = str(ref) if ref else hashlib.sha256(raw.encode("utf-8")).hexdigest()[:12]
        if connected:
            self.proxy_state = "connected"
            self.proxy_tokens.add(token)
            if ref:
                self.proxy_connected.add(str(ref))
            self._report_iv()
        else:
            self.proxy_tokens.discard(token)
            if ref:
                self.proxy_connected.discard(str(ref))
            if not self.proxy_tokens:
                self.proxy_state = "disconnected"
        event = {
            "connected": connected,
            "fixture_id": ref,
            "address": light.get("address") if light else None,
            "updated_at": utcnow(),
        }
        self.protocol.send({"event": "proxy", "data": event})
        self._emit_state()
        if connected:
            pending = [
                (ident, ctx) for ident, ctx in self.pending.items()
                if ctx.get("kind") == "connect"
            ]
            for ident, ctx in pending:
                payload = {
                    "accepted": ctx.get("accepted"),
                    "completed": True,
                    "connected": True,
                    "fixture_ids": sorted(self.proxy_connected),
                }
                ctx["early"] = payload
                self._resolve_pending(ident, payload)

    def _init_callback(self, ok: Any) -> None:
        self.init_seen = True
        self.init_ok = bool(ok)
        if self.init_ok:
            self.initialized = True
        self._emit_state()

    def _wait_init(self, timeout: float) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.runloop.pump(0.05)
            self._drain_main_queue()
            try:
                ble_init = bool(self.ms.isBLEInit()) if self.ms else False
            except Exception:
                ble_init = False
            if ble_init:
                self.initialized = True
            if self.init_seen or ble_init:
                return
            time.sleep(0.01)

    # ------------------------------------------------------------------
    # init / stop
    # ------------------------------------------------------------------
    def init_sdk(self, config: dict[str, Any]) -> dict[str, Any]:
        if self.ms is not None:
            return {"initialized": self.initialized, "initCallback": self.init_ok, "already": True}
        self.load_module()
        info, summary = self.build_mesh_info(config)
        self.info = info
        self.dump_path.mkdir(parents=True, exist_ok=True)
        try:
            os.chmod(self.dump_path, 0o700)
        except OSError:
            pass
        ms = self.module.MeshSDK()
        self.ms = ms
        try:
            ms.setLogLevel(self.module.LogLevel.Error)
        except Exception:
            pass
        try:
            ms.setDumpPath(str(self.dump_path))
        except Exception:
            pass
        init_callback = self._make_callback(self._init_callback)
        proxy_callback = self._make_callback(lambda address: self._on_proxy(address, True))
        disconnected_callback = self._make_callback(lambda address: self._on_proxy(address, False))
        try:
            accepted = bool(ms.init(info, init_callback))
        except Exception as exc:
            raise WorkerError("EINIT", "SDK init failed: " + scrub_text(exc))
        self._retain(init_callback)
        self._retain(proxy_callback)
        self._retain(disconnected_callback)
        try:
            ms.set_proxy_connected_callback(proxy_callback)
            ms.set_proxy_disconnected_callback(disconnected_callback)
        except Exception as exc:
            raise WorkerError("EINIT", "SDK connection callback setup failed: " + scrub_text(exc))
        if not accepted:
            raise WorkerError("EINIT", "SDK refused to initialize with the supplied mesh configuration")
        self._wait_init(6.0)
        try:
            ble_init = bool(ms.isBLEInit())
        except Exception:
            ble_init = False
        if self.init_ok is False:
            raise WorkerError("EINIT", "SDK reported Bluetooth initialization failure")
        self.initialized = True if (ble_init or self.init_ok) else None
        warning = None
        if self.initialized is None:
            warning = "The SDK init callback and isBLEInit() were not observed yet; connection will determine readiness"
        shared_start = self.init_sequence_start
        if shared_start is not None:
            end = self.init_sequence_end if self.init_sequence_end is not None else shared_start
            try:
                self._align_sequence_block(shared_start, end, strict=False, unknown_setter=False)
            except WorkerError as exc:
                warning = (warning + "; " if warning else "") + exc.message
        # Without a shared reservation, SigMeshInfo.sequenceNumber was already
        # supplied to init(); never rewind it after init has possibly sent.
        self._report_iv()
        self._emit_state()
        self._sync_sequence()
        return {
            "initialized": self.initialized,
            "initCallback": self.init_ok,
            "bleInit": ble_init,
            "warning": warning,
            **summary,
        }

    def stop_sdk(self, force: bool = False) -> dict[str, Any]:
        if self.ota_active and not force:
            raise WorkerError("EBUSY", "A firmware operation is still running; do not stop the SDK")
        if force and self.ota_active:
            for method in ("firmwareUpdateStop", "stopUpdateOtaBle"):
                try:
                    getattr(self.ms, method)()
                except Exception:
                    pass
        if self.ms is not None:
            try:
                self._sync_sequence()
            except Exception:
                pass
            try:
                self._report_iv()
            except Exception:
                pass
            try:
                self.ms.disconnectNetwork()
            except Exception:
                pass
            try:
                self.ms.exit()
            except Exception:
                pass
            self.ms = None
        self.initialized = False
        self.proxy_state = "disconnected"
        self.proxy_connected.clear()
        self.proxy_tokens.clear()
        try:
            self._write_private_config()
        except Exception:
            pass
        try:
            self._sync_sequence()
        except Exception:
            pass
        self._emit_state()
        return {"stopped": True, "sequence": self.sequence}

    # ------------------------------------------------------------------
    # parameter conversion
    # ------------------------------------------------------------------
    def _enum(self, type_name: str, value: Any, field: str) -> Any:
        enum_type = getattr(self.module, type_name, None)
        if enum_type is None:
            raise WorkerError("EINVALID", f"{field} references an unknown enum")
        if isinstance(value, bool):
            raise WorkerError("EINVALID", f"{field} must be an enum name or integer")
        if isinstance(value, str):
            member = enum_type.__members__.get(value)
            if member is None:
                raise WorkerError("EINVALID", f"{field} is not a member of {type_name}")
            return member
        if isinstance(value, int):
            try:
                return enum_type(value)
            except Exception:
                raise WorkerError("EINVALID", f"{field} is not a value of {type_name}")
        raise WorkerError("EINVALID", f"{field} must be an enum name or integer")

    def _device_from_ref(self, ref: Any, field: str) -> Any:
        if not isinstance(ref, str) or ref not in self.device_refs:
            raise WorkerError("EDEVICE_REF", f"{field} must be a device_ref returned by scanUnprovisionedDevice")
        return self.device_refs[ref]

    def _firmware(self, value: Any, field: str) -> Any:
        if not isinstance(value, dict):
            raise WorkerError("EINVALID", f"{field} must be an object with path and type")
        path = value.get("path")
        if not isinstance(path, str) or not path.strip():
            raise WorkerError("EINVALID", f"{field}.path must be a file path")
        firmware_path = Path(path)
        if not firmware_path.is_file():
            raise WorkerError("EFIRMWARE", f"{field}.path does not exist")
        fw = self.module.FirmwareInfo()
        fw.path = str(firmware_path)
        fw.type = _as_int(value.get("type"), f"{field}.type", 0, 0x7FFFFFFF)
        return fw

    def _convert_param(self, name: str, kind: str, value: Any, params: dict[str, Any]) -> Any:
        if kind == "int":
            high = 0xFFFF if name in ("address", "meshAddress", "nodeAddress", "groupAddress") else None
            low = 1 if name in ("meshAddress", "nodeAddress") else (0 if name in ("address", "groupAddress") else None)
            return _as_int(value, name, low, high)
        if kind == "bool":
            return _as_bool(value, name)
        if kind == "str":
            if not isinstance(value, str):
                raise WorkerError("EINVALID", f"{name} must be a string")
            return value
        if kind == "float":
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise WorkerError("EINVALID", f"{name} must be a number")
            return float(value)
        if kind == "enum":
            return self._enum(kind.split(":", 1)[1], value, name)
        if kind == "device":
            if isinstance(value, dict) and isinstance(value.get("device_ref"), str):
                ref = value["device_ref"]
            elif isinstance(value, str):
                ref = value
            else:
                ref = params.get("device_ref")
            return self._device_from_ref(ref, name)
        if kind == "firmware":
            return self._firmware(value, name)
        if kind == "list":
            if not isinstance(value, list):
                raise WorkerError("EINVALID", f"{name} must be a list")
            return value
        if kind == "device_list":
            if not isinstance(value, list):
                raise WorkerError("EINVALID", f"{name} must be a list")
            return [self._device_from_ref(ref, name) for ref in value]
        raise WorkerError("EINVALID", f"Unsupported parameter type for {name}: {kind}")

    # ------------------------------------------------------------------
    # callbacks
    # ------------------------------------------------------------------
    def _make_callback(self, func: Any) -> Any:
        def callback(*args: Any) -> None:
            self._main_queue.put_nowait(lambda: func(*args))
        self._retain(callback)
        return callback

    def _drain_main_queue(self, limit: int = 64) -> None:
        for _ in range(limit):
            try:
                func = self._main_queue.get_nowait()
            except queue.Empty:
                return
            try:
                func()
            except Exception as exc:
                self.protocol.send({
                    "event": "callback_error",
                    "data": {"message": scrub_text(exc)},
                })

    def _make_call_callback(self, method: str, entry: dict[str, Any], name: str,
                            kind: str | None, req_id: int, ctx: dict[str, Any]) -> Any:
        is_progress = kind == "progress"

        def callback(*args: Any) -> None:
            if entry.get("resultKind") == "scan":
                if ctx.get("scan_closed"):
                    return
                found = ctx.setdefault("scan_devices", {})
                for device in self._register_devices(args[0] if args else []):
                    found[device["device_ref"]] = device
                return
            if method in FIRMWARE_METHODS and (
                req_id in self.firmware_cancels or req_id in self.cancelled_firmware
            ):
                # A stop is pending or verified. Neither progress nor a late
                # terminal callback may revive or complete the cancelled job.
                return
            if is_progress:
                raw = args[0] if args else None
                percent = None
                if isinstance(raw, (int, float)) and not isinstance(raw, bool):
                    if method in FIRMWARE_METHODS:
                        ctx["native_started"] = True
                        if req_id in self.ota_routes:
                            self.ota_routes[req_id]["native_started"] = True
                    percent = float(raw)
                    if 0.0 <= percent <= 1.0:
                        percent *= 100.0
                    percent = max(0.0, min(100.0, percent))
                self._set_progress(method, active=True, percent=percent, stage="progress")
                pending = self.pending.get(req_id)
                if pending is not None:
                    pending["last_progress"] = percent
                return
            if ctx.get("used"):
                return
            ctx["used"] = True
            try:
                payload = self._callback_payload(method, entry, args, ctx)
            except WorkerError as exc:
                ctx["early_error"] = exc
                payload = None
            except Exception as exc:
                ctx["early_error"] = WorkerError("ECALLBACK", "Callback processing failed: " + scrub_text(exc))
                payload = None
            ctx["early"] = payload
            if req_id in self.pending:
                if "early_error" in ctx:
                    self._fail_pending(req_id, ctx["early_error"].code, ctx["early_error"].message)
                elif payload is not None:
                    self._resolve_pending(req_id, payload)
            elif payload is not None and method in ("firmwareUpdate", "updateOtaBle"):
                # The caller may have timed out or been detached; still deliver the
                # real terminal result so .progress and busy state clear correctly.
                self.protocol.send({"event": "ota_result", "method": method, "data": payload})

        if entry.get("resultKind") == "scan":
            return self._make_callback(callback)
        self._retain(callback)
        return callback

    def _callback_payload(self, method: str, entry: dict[str, Any], args: tuple[Any, ...],
                          ctx: dict[str, Any]) -> dict[str, Any]:
        accepted = ctx.get("accepted")
        kind = entry.get("resultKind")
        if kind == "scan":
            devices = self._register_devices(args[0] if args else [])
            payload = {
                "accepted": accepted,
                "completed": True,
                "devices": devices,
                "count": len(devices),
            }
            self._advance_sequence(8)
            return payload
        if kind == "query":
            if len(args) == 2 and isinstance(args[0], int) and not isinstance(args[0], bool):
                readback = {"address": int(args[0]), "packet": _safe_value(args[1], self.enum_types)}
            elif len(args) == 3 and isinstance(args[0], int) and not isinstance(args[0], bool):
                readback = {
                    "address": int(args[0]),
                    "values": [_safe_value(item, self.enum_types) for item in args[1:]],
                }
            else:
                readback = _safe_value(args, self.enum_types)
            payload = {
                "accepted": accepted,
                "completed": True,
                "readback": readback,
                "verified": True,
            }
            self._advance_sequence(8)
            return payload
        if kind == "fast_provision":
            nodes = list(args[0]) if args and args[0] is not None else []
            message = args[1] if len(args) > 1 else ""
            plan = ctx.get("provisioning_plan")
            if plan is not None and len(nodes) > plan["count"]:
                raise WorkerError("ECONFLICT", "SDK returned more nodes than the reserved fast-provision range")
            seen_addresses: set[int] = set()
            # Validate every returned identity before mutating the private map.
            for node in nodes:
                node_address, _mac, _key, _uuid, _existing = self._validate_mesh_node_identity(node)
                _hex_text(getattr(node, "compositionData", ""), "provisioned node compositionData")
                if plan is not None and not (plan["start"] <= node_address < plan["end"]):
                    raise WorkerError("EOVERFLOW", "SDK returned a node outside the reserved fast-provision range")
                if node_address in seen_addresses:
                    raise WorkerError("ECONFLICT", "SDK returned duplicate unicast addresses")
                seen_addresses.add(node_address)
            added: list[dict[str, Any]] = []
            for node in nodes:
                added.append(self._public_light(self._ingest_mesh_node(node)))
            if added:
                self._write_private_config()
            self._advance_sequence(64)
            return {
                "accepted": accepted,
                "completed": True,
                "success": bool(added),
                "message": scrub_text(message),
                "nodes": added,
                "node_count": len(added),
                "config_updated": bool(added),
                "private_config_path": str(self.config_path) if added else None,
                "config_incomplete": False,
                "config_errors": [],
            }
        if kind == "provision":
            node = args[0] if args else None
            message = args[1] if len(args) > 1 else ""
            success = bool(args[2]) if len(args) > 2 else False
            result = {
                "accepted": accepted,
                "completed": True,
                "success": success,
                "message": scrub_text(message),
                "node": None,
                "config_updated": False,
                "private_config_path": None,
            }
            if success and node is not None:
                plan = ctx.get("provisioning_plan")
                if plan is not None:
                    node_address = _as_int(
                        getattr(node, "address", None),
                        "provisioned node address", 2, 0x7FFF,
                    )
                    if node_address != plan["start"]:
                        raise WorkerError(
                            "EIDENTITY",
                            "SDK returned a node address different from the reserved unicast address",
                        )
                try:
                    private = self._ingest_mesh_node(node)
                    self._write_private_config()
                    result["node"] = self._public_light(private)
                    result["config_updated"] = True
                    result["private_config_path"] = str(self.config_path)
                except WorkerError as exc:
                    result["success"] = False
                    result["message"] = exc.message
                    result["config_incomplete"] = True
                    result["identity_conflict"] = exc.code == "EIDENTITY"
            self._advance_sequence(64)
            return result
        if kind == "provision_connect":
            success = bool(args[0]) if args else False
            payload = {"accepted": accepted, "completed": True, "success": success}
            self._advance_sequence(8)
            return payload
        if kind == "group":
            success = bool(args[0]) if args else False
            payload = {"accepted": accepted, "completed": True, "success": success}
            self._advance_sequence(8)
            return payload
        if kind == "reset":
            message = args[0] if args else ""
            text = str(message or "")
            self._advance_sequence(32)
            return {
                "accepted": accepted,
                "completed": True,
                # The original client only logs this informational string.
                # It is not a success code, regardless of its language/text.
                "success": None,
                "reset_confirmed": False,
                "message": scrub_text(text),
                "private_config_stale": True,
            }
        if kind == "firmware":
            success = bool(args[0]) if args else False
            message = args[1] if len(args) > 1 else ""
            for pending_id in list(self.ota_active):
                pending = self.pending.get(pending_id)
                percent = pending.get("last_progress") if pending else None
                self._set_progress(method, active=False, percent=percent, stage="result",
                                   accepted=accepted, completed=True, success=success,
                                   message=scrub_text(message))
                self.ota_active.discard(pending_id)
            payload = {
                "accepted": accepted,
                "completed": True,
                "success": success,
                "message": scrub_text(message),
                "progress": dict(self.progress),
            }
            self._advance_sequence(4096)
            if self.exit_after_ota and not self.ota_active:
                self.exit_after_ota = False
            return payload
        return {"accepted": accepted, "completed": True, "value": _safe_value(args, self.enum_types)}

    def _register_devices(self, vector: Any) -> list[dict[str, Any]]:
        devices: list[dict[str, Any]] = []
        try:
            items = list(vector)
        except Exception:
            items = []
        for device in items:
            uuid = str(getattr(device, "uuid", "") or "")
            if _MAC_PLAIN.fullmatch(uuid) or _MAC_TEXT.fullmatch(uuid):
                uuid = ""
            ref = self.device_ref_by_uuid.get(uuid) if uuid else None
            if not ref:
                ref = f"dev-{len(self.device_refs) + 1}"
                if uuid:
                    self.device_ref_by_uuid[uuid] = ref
            self.device_refs[ref] = device
            name = safe_display_name(getattr(device, "name", ""))
            try:
                rssi = int(getattr(device, "rssi", 0) or 0)
            except Exception:
                rssi = None
            devices.append({
                "device_ref": ref,
                "name": name or "Unprovisioned device",
                "rssi": rssi,
                "uuid": uuid or None,
            })
        return devices


    def _catalog_code_set(self) -> set[str]:
        if self.catalog_codes is not None:
            return self.catalog_codes
        codes: set[str] = set()
        candidates: list[Path] = []
        configured = os.environ.get("AMARAN_CATALOG_PATH", "").strip()
        if configured:
            path = Path(configured).expanduser()
            candidates.append(path if path.is_dir() else path.parent)
        candidates.extend([
            self.home / "runtime" / "catalog",
            self.home / "catalog",
            Path(__file__).resolve().parents[2] / ".runtime" / "catalog",
        ])
        seen: set[str] = set()
        for directory in candidates:
            key = str(directory)
            if key in seen:
                continue
            seen.add(key)
            for name in ("product.json", "fixture_config.json"):
                path = directory / name
                try:
                    data = json.loads(path.read_text(encoding="utf-8"))
                except (OSError, ValueError):
                    continue
                if name == "product.json" and isinstance(data, list):
                    for item in data:
                        if not isinstance(item, dict):
                            continue
                        for field in ("hex", "code"):
                            value = item.get(field)
                            if isinstance(value, str) and re.fullmatch(r"[0-9A-Za-z]{5}", value.strip()):
                                codes.add(value.strip().upper())
                elif name == "fixture_config.json" and isinstance(data, dict):
                    for fixture_key in data:
                        match = re.match(r"(?i)^fixture_([0-9a-z]{5})_", str(fixture_key))
                        if match:
                            codes.add(match.group(1).upper())
        self.catalog_codes = codes
        return codes

    def _derive_node_code(self, node: Any) -> str:
        codes: set[str] = set()
        catalog = self._catalog_code_set()
        if not catalog:
            return "unknown"
        pattern = re.compile(r"(?i)(?<![0-9a-z])([0-9a-z]{5})(?![0-9a-z])")
        for field in ("nodeJsonName", "nodeName"):
            value = getattr(node, field, None)
            if not isinstance(value, str):
                continue
            for match in pattern.finditer(value):
                candidate = match.group(1).upper()
                if candidate in catalog:
                    codes.add(candidate)
        return next(iter(codes)) if len(codes) == 1 else "unknown"

    @staticmethod
    def _device_mac(device: Any) -> str | None:
        value = str(getattr(device, "name", "") or "")
        text = value.strip().replace(":", "").replace("-", "").upper()
        return text if re.fullmatch(r"[0-9A-F]{12}", text) else None

    def _provisioning_device_ref(self, params: dict[str, Any], field: str) -> str:
        value = params.get(field)
        if value is None and field == "device":
            value = params.get("device_ref")
        if isinstance(value, dict):
            value = value.get("device_ref")
        if not isinstance(value, str):
            raise WorkerError("EDEVICE_REF", f"{field} must be a device_ref from scanUnprovisionedDevice")
        return value

    def _validate_provisioning(self, method: str, params: dict[str, Any]) -> dict[str, Any] | None:
        if method not in ("provisionDevice", "fastProvisionDevice"):
            return None
        raw_address = params.get("meshAddress")
        if isinstance(raw_address, bool) or not isinstance(raw_address, int):
            raise WorkerError("EINVALID", "meshAddress must be an integer")
        if raw_address == 0x0001:
            raise WorkerError("ECONFLICT", "meshAddress 0x0001 is the provisioner controller address and cannot be assigned to a fixture")
        if raw_address < 2:
            raise WorkerError("EINVALID", "meshAddress must be a unicast address >= 2")
        if raw_address >= 0x8000:
            raise WorkerError("ECONFLICT", "meshAddress is a group/broadcast address; fixtures require unicast 2..32767")
        if raw_address in self.lights_by_address:
            raise WorkerError("ECONFLICT", "meshAddress is already assigned to an existing fixture")

        if method == "provisionDevice":
            ref = self._provisioning_device_ref(params, "device")
            device = self._device_from_ref(ref, "device")
            mac = self._device_mac(device)
            if mac and mac in self.lights_by_mac:
                raise WorkerError("ECONFLICT", "selected device is already provisioned")
            selected_uuid = _hex_bytes(getattr(device, "uuid", ""), 16, "discovered device UUID")
            if selected_uuid in self.lights_by_uuid:
                raise WorkerError("ECONFLICT", "selected device UUID is already provisioned")
            crypto = self.objc.prepare_pairing_crypto()
            if not crypto.get("ready"):
                raise WorkerError("ECRYPTO", "Pairing key preparation failed before provisioning: " + crypto["reason"])
            return {
                "method": method, "start": raw_address, "end": raw_address + 1,
                "count": 1, "device_refs": [ref],
            }

        raw_devices = params.get("devices")
        if raw_devices is None:
            raw_devices = params.get("device_refs")
        if not isinstance(raw_devices, list) or not raw_devices:
            raise WorkerError("EINVALID", "fastProvisionDevice requires a non-empty devices list")
        refs: list[str] = []
        selected_macs: set[str] = set()
        for item in raw_devices:
            if isinstance(item, str):
                ref = item
            elif isinstance(item, dict):
                ref = item.get("device_ref")
            else:
                ref = None
            if not isinstance(ref, str):
                raise WorkerError("EDEVICE_REF", "devices must contain device_ref values")
            if ref in refs:
                raise WorkerError("ECONFLICT", "fast provisioning selected the same device more than once")
            device = self._device_from_ref(ref, "devices")
            mac = self._device_mac(device)
            if mac and mac in self.lights_by_mac:
                raise WorkerError("ECONFLICT", "a selected device is already provisioned")
            if mac and mac in selected_macs:
                raise WorkerError("ECONFLICT", "fast provisioning selected the same physical device more than once")
            if mac:
                selected_macs.add(mac)
            refs.append(ref)
        count = len(refs)
        end = raw_address + count
        if end > 0x8000:
            raise WorkerError("EOVERFLOW", "fast provisioning range exceeds the unicast address space 2..32767")
        for address in range(raw_address, end):
            if address in self.lights_by_address:
                raise WorkerError("ECONFLICT", "fast provisioning range collides with an existing fixture address")
        return {
            "method": method, "start": raw_address, "end": end,
            "count": count, "device_refs": refs,
        }


    def _validate_mesh_node_identity(self, node: Any) -> tuple[int, str, str, str, dict[str, Any] | None]:
        address = _as_int(getattr(node, "address", None), "provisioned node address", 2, 0x7FFF)
        mac = _hex_bytes(getattr(node, "macAddress", None), 6, "provisioned node MAC").upper()
        device_key = _hex_bytes(getattr(node, "deviceKey", None), 16, "provisioned node deviceKey")
        device_uuid = _hex_bytes(getattr(node, "deviceUUID", None), 16, "provisioned node deviceUUID")
        existing_by_address = self.lights_by_address.get(address)
        existing_by_mac = self.lights_by_mac.get(mac)
        existing_by_uuid = self.lights_by_uuid.get(device_uuid)
        if existing_by_mac is not None and existing_by_mac.get("address") != address:
            raise WorkerError("EIDENTITY", "provisioned MAC already belongs to a different fixture address")
        if existing_by_uuid is not None and existing_by_uuid.get("address") != address:
            raise WorkerError("EIDENTITY", "provisioned deviceUUID already belongs to a different fixture address")
        existing = existing_by_address or existing_by_mac or existing_by_uuid
        if existing is not None:
            if existing.get("address") != address:
                raise WorkerError("EIDENTITY", "provisioned identity belongs to a different fixture address")
            known_mac = str(existing.get("mac") or "").upper()
            known_uuid = str(existing.get("deviceUUID") or "").lower()
            known_key = str(existing.get("deviceKey") or "").lower()
            if known_mac and known_mac != mac:
                raise WorkerError("EIDENTITY", "provisioned MAC does not match the existing unicast identity")
            if known_uuid and known_uuid != device_uuid:
                raise WorkerError("EIDENTITY", "provisioned deviceUUID does not match the existing unicast identity")
            if known_key and known_key != device_key:
                raise WorkerError("EIDENTITY", "provisioned deviceKey does not match the existing unicast identity")
        return address, mac, device_key, device_uuid, existing

    def _ingest_mesh_node(self, node: Any) -> dict[str, Any]:
        address, mac, device_key, device_uuid, existing = self._validate_mesh_node_identity(node)
        composition = _hex_text(getattr(node, "compositionData", ""), "provisioned node compositionData")
        name = safe_display_name(getattr(node, "displayName", ""))
        if not name and existing is not None:
            name = safe_display_name(existing.get("name"))
        if not name:
            name = f"Light {address}"
        private = dict(existing) if existing is not None else {}
        private.update({
            "key": existing.get("key") if existing and existing.get("key") else self._safe_name_key(name, address),
            "id": existing.get("id") if existing and existing.get("id") else f"sdk-{address}",
            "name": name,
            "mac": mac,
            "address": address,
            "deviceKey": device_key,
            "deviceUUID": device_uuid,
            "compositionData": composition,
            "source": "sdk-provision",
        })
        if existing is not None:
            # Preserve known metadata, especially the vendor code/model and
            # capability/version fields copied by the Store importer.
            if "code" in existing:
                private["code"] = str(existing.get("code") or "")
            if existing.get("model"):
                private["model"] = existing["model"]
        else:
            private["code"] = self._derive_node_code(node)

        if existing is not None:
            self.private_lights[self.private_lights.index(existing)] = private
        else:
            self.private_lights.append(private)
        self.lights_by_address[address] = private
        self.lights_by_mac[mac] = private
        self.lights_by_uuid[device_uuid] = private
        return private

    def _resolve_pending(self, req_id: int, payload: dict[str, Any]) -> None:
        pending = self.pending.pop(req_id, None)
        if pending is None:
            return
        if pending.get("kind") == "firmware":
            self.ota_active.discard(req_id)
            self.ota_methods.pop(req_id, None)
            self.ota_routes.pop(req_id, None)
        payload = dict(payload)
        payload.setdefault("method", pending.get("method"))
        try:
            self._sync_sequence()
        except Exception:
            pass
        self.protocol.send({"id": req_id, "ok": True, "result": payload})
        if pending.get("kind") == "firmware" and self.exit_after_ota:
            self.running = False

    def _fail_pending(self, req_id: int, code: str, message: str) -> None:
        pending = self.pending.pop(req_id, None)
        if pending is None:
            return
        if pending.get("kind") == "firmware":
            self.ota_active.discard(req_id)
            self.ota_methods.pop(req_id, None)
            self.ota_routes.pop(req_id, None)
        try:
            self._sync_sequence()
        except Exception:
            pass
        self.protocol.send({
            "id": req_id,
            "ok": False,
            "error": {"code": code, "message": scrub_text(message)},
        })

    # ------------------------------------------------------------------
    # calls
    # ------------------------------------------------------------------
    def _apply_call(self, req_id: int, method: str, params: dict[str, Any], entry: dict[str, Any]) -> None:
        if not entry.get("callable", False):
            reason = entry.get("unsupportedReason")
            raise WorkerError("EUNSUPPORTED", str(reason) if reason else f"{method} is not directly callable")
        if entry.get("managed"):
            raise WorkerError("EMANAGED", f"{method} is managed by the bridge and is not directly callable")
        if entry.get("destructive") and params.get("confirm") is not True:
            raise WorkerError("ECONFIRM", f"{method} requires params.confirm=true")
        if self.ms is None:
            raise WorkerError("ENOTREADY", "SDK is not initialized")
        allowed = {spec["name"] for spec in entry["params"]} | {
            "confirm", "timeout", "device_ref", "device_refs", "fixture_ids", "macs", "firmware",
            "sequenceStart", "sequenceEnd",
        }
        unknown = set(params) - allowed
        if unknown:
            raise WorkerError("EINVALID", "Unsupported parameter(s): " + ", ".join(sorted(unknown)[:8]))
        for spec in entry["params"]:
            if spec["kind"] == "callback" and spec["name"] in params:
                raise WorkerError("EINVALID", "Callback parameters are installed by the bridge")
        provisioning_plan = self._validate_provisioning(method, params)
        timeout = params.get("timeout", entry.get("timeout", DEFAULT_TIMEOUT))
        if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or timeout <= 0:
            raise WorkerError("EINVALID", "timeout must be a positive number of seconds")
        limit = OTA_TIMEOUT if method in ("firmwareUpdate", "updateOtaBle") else 300.0
        timeout = min(float(timeout), limit)
        sequence_start = params.get("sequenceStart")
        sequence_end = None
        if sequence_start is not None:
            sequence_start = _as_int(sequence_start, "sequenceStart", 0, SEQUENCE_MAX)
            raw_end = params.get("sequenceEnd")
            sequence_end = (
                _as_int(raw_end, "sequenceEnd", sequence_start + 1, SEQUENCE_MAX_EXCLUSIVE)
                if raw_end is not None else min(SEQUENCE_MAX_EXCLUSIVE, sequence_start + 1)
            )
            self._align_sequence_block(sequence_start, sequence_end, strict=True)
        ctx: dict[str, Any] = {
            "accepted": None, "used": False, "req_id": req_id,
            "provisioning_plan": provisioning_plan,
        }
        args: list[Any] = []
        callbacks: list[Any] = []
        for spec in entry["params"]:
            name = spec["name"]
            kind = spec["kind"]
            if kind == "callback":
                callback = self._make_call_callback(method, entry, name, spec.get("callback"), req_id, ctx)
                callbacks.append(callback)
                args.append(callback)
                continue
            if name in params:
                value = params[name]
            elif name == "device" and params.get("device_ref"):
                value = params["device_ref"]
            elif name == "devices" and params.get("device_refs"):
                value = params["device_refs"]
            elif name == "macAddresss" and params.get("device_refs"):
                value = [self._device_from_ref(ref, "device_refs").name for ref in params["device_refs"]]
            elif name == "macAddresss" and params.get("fixture_ids"):
                value = []
                for fixture_id in params["fixture_ids"]:
                    light = next((l for l in self.private_lights if l.get("id") == fixture_id), None)
                    if not light:
                        raise WorkerError("ENOTFOUND", "Unknown fixture id for reconnect")
                    value.append(str(light["mac"]).upper())
            elif name == "macAddresss" and params.get("macs"):
                value = params["macs"]
            elif name == "firmInfo" and params.get("firmware"):
                value = params["firmware"]
            else:
                raise WorkerError("EINVALID", f"Missing SDK parameter: {name}")
            converted = self._convert_param(name, kind, value, params)
            if name == "devices":
                if not isinstance(converted, list):
                    raise WorkerError("EINVALID", "devices must be a list")
                resolved = []
                for item in converted:
                    if isinstance(item, str):
                        resolved.append(self._device_from_ref(item, "devices"))
                    elif isinstance(item, dict) and isinstance(item.get("device_ref"), str):
                        resolved.append(self._device_from_ref(item["device_ref"], "devices"))
                    else:
                        raise WorkerError("EDEVICE_REF", "devices must contain device_ref values from scanUnprovisionedDevice")
                converted = resolved
            args.append(converted)

        if method == "reConnectMeshNetwork":
            raise WorkerError(
                "EUNSUPPORTED",
                "Native reConnectMeshNetwork is unsafe; use connectProvisionDevice with an explicit callback",
            )

        if method == "connectProvisionDevice":
            if not args or not isinstance(args[0], list) or not all(isinstance(item, str) for item in args[0]):
                raise WorkerError("EINVALID", "connectProvisionDevice requires a list of MAC strings")
            macs = [re.sub(r"[^0-9A-Fa-f]", "", item).upper() for item in args[0]]
            if not macs or any(len(mac) != 12 for mac in macs):
                raise WorkerError("EINVALID", "each connectProvisionDevice address must be a 12-character MAC")
            args[0] = macs

        if method == "disconnectNetwork":
            try:
                accepted = bool(self.ms.disconnectNetwork())
            except Exception as exc:
                raise WorkerError("EDISCONNECT", "SDK disconnect failed: " + scrub_text(exc))
            self.proxy_state = "disconnected"
            self.proxy_connected.clear()
            self.proxy_tokens.clear()
            self._emit_state()
            self.protocol.send({"id": req_id, "ok": True, "result": {
                "accepted": accepted, "completed": None, "connected": False, "readback": None,
            }})
            return

        is_firmware = method in ("firmwareUpdate", "updateOtaBle")
        if is_firmware:
            if sequence_end is None:
                self._advance_sequence(100_000)
            self._set_progress(method, active=True, percent=0.0, stage="starting",
                               accepted=None, completed=False, success=None, message=None,
                               cancelled=False, cancel_reason=None, transfer_started=None,
                               native=None)

        try:
            result = getattr(self.ms, method)(*args)
        except WorkerError:
            if is_firmware:
                self._set_progress(method, active=False, stage="error", completed=False,
                                   success=False, message="The SDK rejected the firmware request")
            raise
        except Exception as exc:
            if is_firmware:
                self._set_progress(method, active=False, stage="error", completed=False,
                                   success=False, message="The SDK rejected the firmware request")
            raise WorkerError("ECALL", f"{method} failed: " + scrub_text(exc))

        accepted = result if isinstance(result, bool) else None
        ctx["accepted"] = accepted
        if method in FIRMWARE_STOP_METHODS and accepted is True:
            self._register_firmware_cancel(method)
        if sequence_end is None:
            if method.startswith(("send", "get")) or method in ("setFanSpeed", "factoryReset"):
                self._advance_sequence(16)
            else:
                self._sync_sequence()
        else:
            self._sync_sequence()

        if callbacks and accepted is False:
            ctx["scan_closed"] = True
            if is_firmware:
                self._set_progress(method, active=False, stage="rejected", completed=False,
                                   success=False, message="The SDK did not accept the firmware request")
            self.protocol.send({"id": req_id, "ok": True, "result": {
                "accepted": False, "completed": False, "success": None,
                "message": "The SDK did not accept the operation",
            }})
            return

        if callbacks:
            if ctx.get("early_error"):
                exc = ctx["early_error"]
                raise WorkerError(exc.code, exc.message)
            if ctx.get("early") is not None:
                payload = dict(ctx["early"])
                payload["accepted"] = accepted
                if is_firmware:
                    self._set_progress(method, active=False, stage="result", completed=True)
                self.protocol.send({"id": req_id, "ok": True, "result": payload})
                return
            kind = "firmware" if is_firmware else "scan" if entry.get("resultKind") == "scan" else "callback"
            self.pending[req_id] = {
                "kind": kind, "method": method, "accepted": accepted,
                "deadline": time.monotonic() + timeout, "last_progress": None,
                **({"scan_ctx": ctx} if kind == "scan" else {}),
            }
            if kind == "firmware":
                self.ota_active.add(req_id)
                self.ota_methods[req_id] = method
                self.ota_routes[req_id] = {
                    "method": method,
                    "upgrade_type": params.get("upgrade_type"),
                    "gatt_ver": params.get("gatt_ver"),
                    "native_started": ctx.get("native_started", False),
                }
            return

        if isinstance(result, bool):
            payload: dict[str, Any] = {"accepted": result}
            if method == "isBLEInit":
                payload.update({"value": result, "completed": True})
            elif method.startswith("send") or method == "setFanSpeed":
                payload.update({"sent": result, "readback": None, "verified": False, "physical": "unknown"})
            elif method == "factoryReset":
                payload.update({"completed": None, "readback": None, "private_config_stale": True})
            else:
                payload.update({"completed": None})
            self.protocol.send({"id": req_id, "ok": True, "result": payload})
            return
        if result is None:
            self.protocol.send({"id": req_id, "ok": True, "result": {"accepted": None, "started": True}})
            return
        if method == "getMenuInfoByHexCmd":
            self.protocol.send({"id": req_id, "ok": True, "result": {
                "accepted": True, "completed": True, "verified": True,
                "readback": _safe_value(result, self.enum_types),
            }})
            return
        self.protocol.send({"id": req_id, "ok": True, "result": {
            "accepted": True, "completed": True,
            "value": _safe_value(result, self.enum_types),
        }})

    # ------------------------------------------------------------------
    # command dispatch / loop
    # ------------------------------------------------------------------
    def handle(self, raw: bytes) -> None:
        req_id: Any = None
        try:
            if len(raw) > MAX_FRAME:
                raise WorkerError("frame_too_large", "Request exceeds the frame limit")
            request = json.loads(raw.decode("utf-8"))
            if not isinstance(request, dict):
                raise WorkerError("EINVALID", "Request must be a JSON object")
            req_id = request.get("id")
            op = request.get("op")
            if op == "ping":
                result = {"pong": True, "pid": os.getpid(), "version": 1}
            elif op == "prepare":
                result = self.prepare(request.get("config") or {})
            elif op == "init":
                result = self.init_sdk(request.get("config") or {})
            elif op == "call":
                method = request.get("method")
                params = request.get("params") or {}
                if not isinstance(method, str) or not isinstance(params, dict):
                    raise WorkerError("EINVALID", "method must be a string and params an object")
                entry = self._catalog_entry(method)
                self._apply_call(int(req_id) if isinstance(req_id, int) else id(request), method, params, entry)
                return
            elif op == "snapshot":
                result = {
                    "initialized": self.initialized,
                    "initCallback": self.init_ok,
                    "proxy": self.proxy_state,
                    "connectedCount": len(self.proxy_tokens),
                    "pending": [
                        {"id": ident, "method": ctx.get("method"), "kind": ctx.get("kind"),
                         "age": round(time.monotonic() - ctx.get("started", time.monotonic()), 3)}
                        for ident, ctx in self.pending.items()
                    ],
                    "progress": dict(self.progress),
                    "sequence": self.sequence,
                    "otaActive": bool(self.ota_active),
                    "nodes": len(self.private_lights),
                }
            elif op == "stop":
                result = self.stop_sdk(bool(request.get("force")))
                self.protocol.send({"id": req_id, "ok": True, "result": result})
                self.running = False
                return
            else:
                raise WorkerError("EUNKNOWN_OP", f"Unknown worker operation: {op}")
            self.protocol.send({"id": req_id, "ok": True, "result": result})
        except WorkerError as exc:
            self.protocol.send({"id": req_id, "ok": False, "error": {"code": exc.code, "message": scrub_text(exc.message)}})
        except Exception as exc:
            self.protocol.send({
                "id": req_id, "ok": False,
                "error": {"code": "EINVALID", "message": "Worker request failed: " + scrub_text(exc)},
            })

    def _catalog_entry(self, method: str) -> dict[str, Any]:
        try:
            from sdk_catalog import method as catalog_method
        except ImportError:
            sys.path.insert(0, str(Path(__file__).resolve().parent))
            from sdk_catalog import method as catalog_method
        entry = catalog_method(method)
        if entry is None:
            raise WorkerError("EUNKNOWN", f"Unknown SDK method: {method[:80]}")
        return entry

    def _register_firmware_cancel(self, stop_method: str) -> None:
        target = FIRMWARE_STOP_METHODS[stop_method]
        active = [ident for ident in self.ota_active
                  if self.ota_methods.get(ident, target) == target]
        if not active:
            return
        supported: list[int] = []
        unsupported_reason: str | None = None
        for ident in active:
            route = self.ota_routes.get(ident)
            # Only firmwareUpdate with the original upgrade_type=True was
            # proven to use GATTManager. Other routes (notably
            # upgrade_type=False and updateOtaBle) use different engines and
            # must not be declared idle from GATTManager state.
            if (target == "firmwareUpdate" and route is not None
                    and route.get("method") == "firmwareUpdate"
                    and route.get("upgrade_type") is True):
                # A queued start can still be behind the previous operation's
                # idle singleton state. Require this request's own progress
                # callback before treating a later native cancel flag as proof.
                if route.get("native_started") is True:
                    supported.append(ident)
                else:
                    unsupported_reason = "native_request_not_observed"
            elif target == "updateOtaBle":
                unsupported_reason = "unsupported_route_update_ota_ble"
            elif route is None:
                unsupported_reason = "unsupported_route_metadata_missing"
            elif route.get("method") != "firmwareUpdate":
                unsupported_reason = "unsupported_route_method_mismatch"
            else:
                unsupported_reason = "unsupported_route_upgrade_type_false"
        if supported and len(supported) != len(active):
            # Mixed routes need separate proof engines; do not clear any of
            # them from GATTManager state.
            supported = []
            unsupported_reason = "unsupported_route_mixed"
        now = time.monotonic()
        for ident in supported:
            self.firmware_cancels.setdefault(ident, {
                "id": ident, "method": "firmwareUpdate", "started": now,
                "scan_stop_requested": False, "last_reason": "cancellation_accepted",
                "probe": None,
            })
        if supported:
            self._set_progress(
                target, active=True, stage="cancelling", completed=False, success=None,
                cancelled=False, cancel_reason="cancellation_accepted",
                message="Cancellation accepted; waiting for native idle proof",
            )
        elif unsupported_reason is not None:
            self._set_progress(
                target, active=True, stage="cancelling", completed=False, success=None,
                cancelled=False, cancel_reason=unsupported_reason,
                message="Cancellation accepted; no exact native idle proof is implemented for this firmware route",
            )

    def _cancel_reason(self, target: str, probe: dict[str, Any],
                       record: dict[str, Any]) -> str:
        if target != "firmwareUpdate":
            return "unsupported_route"
        if not probe.get("available"):
            return str(probe.get("reason") or "native_state_unavailable")
        if probe.get("stopApplied") is not True:
            return "stop_not_applied"
        if probe.get("gattStep") != -1:
            return "transfer_progressed"
        if probe.get("connecting") is not False:
            return "connection_in_progress"
        if not probe.get("linkIdle"):
            return "peripheral_connected"
        if probe.get("meshOtaActive") is not False:
            return "mesh_ota_active"
        if probe.get("scanning") is True:
            if record.get("scan_stop_requested"):
                return "scan_stop_unconfirmed"
            # Explicit cancellation intent allows stopping only the GATT
            # manager's own central scan. No other native state is written.
            if self.objc.firmware_cancel_stop_scan():
                record["scan_stop_requested"] = True
                return "scan_stop_requested"
            return "scan_stop_unavailable"
        if probe.get("scanning") is not False:
            return "scan_state_unavailable"
        if not probe.get("timersInactive"):
            return "timers_active"
        return "ready"

    def _tick_firmware_cancellations(self) -> None:
        for req_id, record in list(self.firmware_cancels.items()):
            probe = self.objc.firmware_cancel_probe()
            record["probe"] = probe
            reason = self._cancel_reason(record["method"], probe, record)
            if reason == "ready":
                self._finish_firmware_cancel(req_id, record, probe)
                continue
            if reason != record.get("last_reason"):
                record["last_reason"] = reason
                self._set_progress(
                    record["method"], active=True, stage="cancelling",
                    completed=False, success=None, cancelled=False,
                    cancel_reason=reason, native=probe,
                    message="Cancellation pending: " + reason.replace("_", " "),
                )

    def _finish_firmware_cancel(self, req_id: int, record: dict[str, Any],
                                probe: dict[str, Any]) -> None:
        self.firmware_cancels.pop(req_id, None)
        self.ota_active.discard(req_id)
        self.ota_methods.pop(req_id, None)
        self.ota_routes.pop(req_id, None)
        self.cancelled_firmware.add(req_id)
        method = record["method"]
        pending = self.pending.get(req_id)
        accepted = pending.get("accepted") if pending else None
        self._set_progress(
            method, active=False, stage="cancelled", accepted=accepted,
            completed=True, success=None, cancelled=True,
            cancel_reason="native_idle_proven", transfer_started=False,
            native=probe,
            message="Firmware update cancelled; native OTA engine is idle.",
        )
        if pending is not None:
            self._resolve_pending(req_id, {
                "accepted": accepted, "completed": True, "cancelled": True,
                "success": None, "transfer_started": False,
                "cancel_reason": "native_idle_proven", "native": probe,
                "message": "Firmware update cancelled; native OTA engine is idle.",
                "progress": dict(self.progress),
            })
        else:
            self.protocol.send({"event": "ota_result", "method": method, "data": {
                "id": req_id, "accepted": None, "completed": True,
                "cancelled": True, "success": None, "transfer_started": False,
                "cancel_reason": "native_idle_proven", "native": probe,
                "message": "Firmware update cancelled; native OTA engine is idle.",
                "progress": dict(self.progress),
            }})

    def tick(self) -> None:
        self._tick_firmware_cancellations()
        now = time.monotonic()
        for req_id, pending in list(self.pending.items()):
            deadline = float(pending.get("deadline", now + 1))
            if now < deadline:
                continue
            if pending.get("kind") == "scan":
                ctx = pending["scan_ctx"]
                ctx["scan_closed"] = True
                devices = list(ctx.get("scan_devices", {}).values())
                self._resolve_pending(req_id, {
                    "accepted": pending.get("accepted"), "completed": True,
                    "devices": devices, "count": len(devices), "scan_window_complete": True,
                })
            elif pending.get("kind") == "firmware":
                self._set_progress(pending.get("method"), active=True, stage="timeout",
                                   completed=False, success=None,
                                   message="Firmware result callback did not arrive before the deadline")
                # Do not forget the active OTA; the operation may still be running.
                self.pending.pop(req_id, None)
                try:
                    self._sync_sequence()
                except Exception:
                    pass
                self.protocol.send({
                    "id": req_id, "ok": False,
                    "error": {"code": "ETIMEDOUT", "message": "Firmware result callback did not arrive before the deadline"},
                })
            else:
                self._fail_pending(req_id, "ETIMEDOUT", "The SDK operation did not complete before its deadline")
        if self.initialized:
            self._sync_sequence()
            self._report_iv()

    def run(self) -> None:
        commands: "queue.Queue[bytes | None]" = queue.Queue()
        reader = threading.Thread(target=_stdin_reader, args=(commands,), daemon=True)
        reader.start()
        last_tick = time.monotonic()
        while self.running:
            handled = 0
            while handled < 8:
                try:
                    raw = commands.get_nowait()
                except queue.Empty:
                    break
                handled += 1
                if raw is None:
                    if self.ota_active:
                        self.exit_after_ota = True
                    else:
                        self.running = False
                    break
                self.handle(raw)
            self._drain_main_queue()
            self.runloop.pump(0.005 if handled else 0.02)
            if time.monotonic() - last_tick >= 0.25:
                self.tick()
                last_tick = time.monotonic()
        try:
            self.stop_sdk(force=True)
        except Exception:
            pass


def main() -> int:
    home = Path(os.environ.get("AMARAN_HOME") or os.getcwd())
    try:
        protocol = Protocol()
    except Exception:
        return 1
    try:
        runloop = RunLoop()
        objc = ObjC()
        worker = Worker(protocol, runloop, objc, home)
        protocol.send({"event": "ready", "data": {"pid": os.getpid(), "home": str(home)}})
        worker.run()
        os._exit(0)
    except Exception as exc:
        protocol.send({"event": "fatal", "data": {"message": scrub_text(exc)}})
        os._exit(1)


if __name__ == "__main__":
    main()
