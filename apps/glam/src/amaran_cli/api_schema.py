"""Wire schema for the amaran Desktop local OpenAPI/WebSocket protocol.

This module is transport-free.  It describes the two protocol generations that
the installed amaran Desktop application serves on its internal loopback
WebSocket endpoint (default ws://127.0.0.1:33782/ws):

* version 0 (and its version 1 additive revision) - the original
  {version, client_id, type, node_id, args} request and
  {version, client_id, type, node_id, data, code, message, request} response.
* version 2 - the pydantic RequestV2/ResponseV2/EventV2 envelope with
  request_id, action, args and push events.

The names and values below were taken from the installed binary's Nuitka
constants segment (modules openapi.common, openapi.request, openapi.response,
openapi.schema2, openapi.action.* and openapi.ws_api) and cross-checked against
the public MIT Bitfocus Companion module
(bitfocus/companion-module-amaran-desktop) and the public zsprackett WebSocket
client gist.  Nothing here invents fixture state; the server layer must return
an explicit error when the engine has no real value.

The schema intentionally ignores authentication.  The desktop's internal
loopback endpoint accepts local clients without the external OpenAPI key; the
external endpoint and its AES-GCM token validator are a different surface and
are not implemented here.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from enum import IntEnum
from typing import Any, Mapping

PROTOCOL_VERSIONS = (0, 1, 2)
DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 33782
WS_PATH = "/ws"
MAX_MESSAGE_BYTES = 1024 * 1024
MAX_FIELD_LENGTH = 512

# ---------------------------------------------------------------------------
# Error codes
# ---------------------------------------------------------------------------
# openapi.common.ErrorCode and openapi.common.ErrorCodeV2.  ErrorCodeV2 adds
# token errors; non-token failures reuse the legacy numeric values.  The
# numeric values are not guesses: they are the literal IntEnum members in the
# installed binary.
#
#   ErrorCode.OK = 0
#   InvalidRequest = 1001, InvalidType = 1003
#   NodeNotFound = 3001, PresetNotFound = 3002,
#   QuickshotNotFound = 3003, EffectNotSupported = 3004
#   UnknownError = 9001
#   ErrorCodeV2.InvalidToken = 2001, ExpiredToken = 2002


class ErrorCode(IntEnum):
    """Legacy (v0/v1) protocol error codes from openapi.common."""

    OK = 0
    INVALID_REQUEST = 1001
    INVALID_TYPE = 1003
    NODE_NOT_FOUND = 3001
    PRESET_NOT_FOUND = 3002
    QUICKSHOT_NOT_FOUND = 3003
    EFFECT_NOT_SUPPORTED = 3004
    UNKNOWN_ERROR = 9001


class ErrorCodeV2(IntEnum):
    """Version 2 error codes.

    The installed desktop's ``ErrorCodeV2`` is a separate IntEnum whose only
    declared members are the two token errors; the server reuses the legacy
    numeric values for request/node/preset/effect failures.  Mirror that
    behaviour without trying to subclass an already-created IntEnum (Python
    3.11 forbids it).
    """

    OK = 0
    INVALID_REQUEST = 1001
    INVALID_TYPE = 1003
    INVALID_TOKEN = 2001
    EXPIRED_TOKEN = 2002
    NODE_NOT_FOUND = 3001
    PRESET_NOT_FOUND = 3002
    QUICKSHOT_NOT_FOUND = 3003
    EFFECT_NOT_SUPPORTED = 3004
    UNKNOWN_ERROR = 9001


class ProtocolError(Exception):
    """A protocol-level failure that should become an error response."""

    def __init__(self, code: int | ErrorCode, message: str, *, data: Any = None):
        self.code = int(code)
        self.message = _clean_message(message)
        self.data = data
        super().__init__(self.message)


# ---------------------------------------------------------------------------
# Operation names
# ---------------------------------------------------------------------------
# openapi.common.OperationType (legacy) and openapi.common.OperationTypeV2.
# get_group_list/get_shortcut_list are additive compatibility aliases used by
# this standalone adapter; the installed desktop exposes groups through
# get_device_list and shortcuts through get_quickshot_list.

V0_ACTIONS = frozenset(
    {
        "get_protocol_info",
        "get_protocol_versions",
        "get_fixture_list",
        "get_device_list",
        "get_scene_list",
        "get_group_list",
        "get_node_config",
        "is_support_hsi_advance",
        "get_sleep",
        "set_sleep",
        "toggle_sleep",
        "get_intensity",
        "set_intensity",
        "increment_intensity",
        "increase_intensity",
        "get_hsi",
        "set_hsi",
        "set_rgb",
        "get_rgb",
        "set_color",
        "increment_cct",
        "increase_cct",
        "get_cct",
        "set_cct",
        "get_system_effect_list",
        "set_system_effect",
        "get_quickshot_list",
        "get_shortcut_list",
        "set_quickshot",
        "set_shortcut",
        "get_preset_list",
        "set_preset",
        "active_window",
    }
)

V2_ACTIONS = frozenset(
    {
        "get_protocol_versions",
        "get_fixture_list",
        "get_device_list",
        "get_scene_list",
        "get_group_list",
        "get_node_config",
        "get_sleep",
        "set_sleep",
        "toggle_sleep",
        "get_intensity",
        "set_intensity",
        "increase_intensity",
        "get_cct",
        "set_cct",
        "increase_cct",
        "get_hsi",
        "set_hsi",
        "get_rgb",
        "set_rgb",
        "set_color",
        "get_system_effect_list",
        "set_system_effect",
        "get_quickshot_list",
        "get_shortcut_list",
        "set_quickshot",
        "set_shortcut",
        "get_preset_list",
        "set_preset",
        "active_window",
    }
)

CONTROL_ACTIONS = frozenset(
    {
        "set_sleep",
        "toggle_sleep",
        "set_intensity",
        "increase_intensity",
        "increment_intensity",
        "set_cct",
        "increase_cct",
        "increment_cct",
        "set_hsi",
        "set_rgb",
        "set_color",
        "set_system_effect",
        "set_quickshot",
        "set_shortcut",
        "set_preset",
    }
)

# openapi.schema2.EventTypeV2
EVENT_TYPES = (
    "sleep_changed",
    "intensity_changed",
    "cct_changed",
    "hsi_changed",
    "rgb_changed",
    "effect_changed",
)

# SystemEffectType identifiers exposed by get_system_effect_list.  These are
# protocol effect identifiers, not fixture state.
EFFECT_TYPES = (
    "paparazzi",
    "fireworks",
    "fault_bulb",
    "lightning",
    "tv",
    "pulsing",
    "strobe",
    "explosion",
    "club_lights",
    "candle",
    "fire",
    "welding",
    "cop_car",
    "color_chase",
    "party_lights",
    "paparazzi_2",
    "fireworks_2",
    "fault_bulb_2",
    "lightning_2",
    "tv_2",
    "pulsing_2",
    "strobe_2",
    "explosion_2",
    "fire_2",
    "welding_2",
    "cop_car_2",
    "party_lights_2",
    "cop_car_3",
    "fault_bulb_3",
    "fire_3",
    "lightning_3",
    "pulsing_3",
    "tv_3",
    "one_pixel_chase",
    "two_pixel_chase",
    "three_pixel_chase",
    "pixel_fire",
    "color_cycle",
    "color_fade",
    "rainbow",
)

_EFFECT_ALIASES = {
    "faulty_bulb": "fault_bulb",
    "faulty_bulb_2": "fault_bulb_2",
    "lighting": "lightning",
    "lighting_2": "lightning_2",
    "club_light": "club_lights",
    "party_light": "party_lights",
    "party_light_2": "party_lights_2",
    "pixel_color_cycle": "color_cycle",
    "pixel_color_fade": "color_fade",
    "pixel_rainbow": "rainbow",
    "pixel_one_chase": "one_pixel_chase",
    "pixel_two_chase": "two_pixel_chase",
    "pixel_three_chase": "three_pixel_chase",
    "paparazzi2": "paparazzi_2",
    "fireworks2": "fireworks_2",
    "fault_bulb2": "fault_bulb_2",
    "lightning2": "lightning_2",
    "tv2": "tv_2",
    "pulsing2": "pulsing_2",
    "strobe2": "strobe_2",
    "explosion2": "explosion_2",
    "fire2": "fire_2",
    "welding2": "welding_2",
    "cop_car2": "cop_car_2",
    "party_lights2": "party_lights_2",
    "cop_car3": "cop_car_3",
    "fault_bulb3": "fault_bulb_3",
    "faulty_bulb_3": "fault_bulb_3",
    "faulty_bulb3": "fault_bulb_3",
    "lightning3": "lightning_3",
    "lighting_3": "lightning_3",
    "lighting3": "lightning_3",
    "fire3": "fire_3",
    "pulsing3": "pulsing_3",
    "tv3": "tv_3",
}

_COLOR_RE = re.compile(r"^#?([0-9a-fA-F]{6})$")
_SAFE_CONTROL_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]")


def _clean_message(message: Any) -> str:
    text = str(message) if message is not None else ""
    text = _SAFE_CONTROL_RE.sub("", text).strip()
    return text[:MAX_FIELD_LENGTH]


def normalize_effect_type(value: Any) -> str:
    """Return the canonical protocol effect identifier or raise."""

    if not isinstance(value, str) or not value.strip():
        raise ProtocolError(ErrorCode.INVALID_TYPE, "effect_type must be a non-empty string")
    text = value.strip()
    if text.startswith("send"):
        return text
    key = text.lower().replace("-", "_").replace(" ", "_")
    key = _EFFECT_ALIASES.get(key, key)
    if key not in EFFECT_TYPES:
        raise ProtocolError(ErrorCode.EFFECT_NOT_SUPPORTED, f"effect_type not supported in current node: {text!r}")
    return key


# ---------------------------------------------------------------------------
# Request/response dataclasses
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class ProtocolRequest:
    version: int
    action: str
    client_id: str = ""
    request_id: str = ""
    node_id: str | None = None
    args: dict[str, Any] = field(default_factory=dict)
    user_data: Any = None
    token: str | None = None
    legacy_type: str | None = None

    def echo(self) -> dict[str, Any]:
        """Request object safe to put in a response (never contains token)."""

        if self.version >= 2:
            result: dict[str, Any] = {
                "version": self.version,
                "type": "request",
                "client_id": self.client_id,
                "request_id": self.request_id,
                "action": self.action,
                "args": self.args,
            }
            if self.node_id is not None:
                result["node_id"] = self.node_id
            if self.user_data is not None:
                result["user_data"] = self.user_data
            return result
        return {
            "version": self.version,
            "client_id": self.client_id,
            "type": self.legacy_type or self.action,
            "node_id": self.node_id,
            "args": self.args,
        }


def _require_dict(value: Any, name: str) -> dict[str, Any]:
    if value is None:
        return {}
    if not isinstance(value, dict):
        raise ProtocolError(ErrorCode.INVALID_TYPE, f"{name} must be an object")
    return value


def _optional_string(value: Any, name: str) -> str | None:
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, (str, int)):
        raise ProtocolError(ErrorCode.INVALID_TYPE, f"{name} must be a string")
    text = str(value)
    if len(text) > MAX_FIELD_LENGTH:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, f"{name} is too long")
    return text


def _required_string(value: Any, name: str) -> str:
    text = _optional_string(value, name)
    if not text:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, f"{name} is required")
    return text


def _as_protocol_version(value: Any) -> int:
    if isinstance(value, str) and value.strip().isdigit():
        value = int(value.strip())
    if isinstance(value, bool) or not isinstance(value, int):
        raise ProtocolError(ErrorCode.INVALID_TYPE, "version must be an integer")
    if value < 0 or value > 0xFFFF:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "version is out of range")
    return value


def parse_v0(message: Mapping[str, Any], version: int) -> ProtocolRequest:
    """Parse the legacy envelope.  Versions 0 and 1 share this shape."""

    version = _as_protocol_version(version)
    if version >= 2:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "version 0 or 1 required")
    legacy_type = message.get("type")
    action = message.get("action")
    if action is None and legacy_type is None:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "type is required")
    if action is not None and not isinstance(action, str):
        raise ProtocolError(ErrorCode.INVALID_TYPE, "action must be a string")
    if legacy_type is not None and not isinstance(legacy_type, str):
        raise ProtocolError(ErrorCode.INVALID_TYPE, "type must be a string")
    action = action or legacy_type
    assert action is not None
    action = action.strip()
    if not action:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "type is required")
    if len(action) > 64:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "type is too long")
    client_id = _optional_string(message.get("client_id"), "client_id") or ""
    node_id = _optional_string(message.get("node_id"), "node_id")
    args = _require_dict(message.get("args"), "args")
    return ProtocolRequest(
        version=version,
        action=action,
        client_id=client_id,
        node_id=node_id,
        args=dict(args),
        legacy_type=legacy_type or action,
    )


def parse_v2(message: Mapping[str, Any]) -> ProtocolRequest:
    """Parse the pydantic RequestV2 shape."""

    version = _as_protocol_version(message.get("version", 2))
    if version < 2:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "version 2 required")
    msg_type = message.get("type", "request")
    if msg_type is not None and msg_type != "request":
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "type must be 'request'")
    action = _required_string(message.get("action"), "action")
    if len(action) > 64:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "action is too long")
    client_id = _optional_string(message.get("client_id"), "client_id") or ""
    request_id = _optional_string(message.get("request_id"), "request_id") or ""
    node_id = _optional_string(message.get("node_id"), "node_id")
    args = _require_dict(message.get("args"), "args")
    token = message.get("token")
    if token is not None and not isinstance(token, str):
        raise ProtocolError(ErrorCode.INVALID_TYPE, "token must be a string")
    return ProtocolRequest(
        version=version,
        action=action,
        client_id=client_id,
        request_id=request_id,
        node_id=node_id,
        args=dict(args),
        user_data=message.get("user_data"),
        token=token,
    )


# ---------------------------------------------------------------------------
# Response/event builders
# ---------------------------------------------------------------------------


def v0_response(
    request: ProtocolRequest | None,
    data: Any,
    *,
    code: int | ErrorCode = ErrorCode.OK,
    message: str = "OK",
) -> dict[str, Any]:
    """Build the legacy ResponseV0 JSON object."""

    result: dict[str, Any] = {
        "version": request.version if request is not None else 0,
        "client_id": request.client_id if request is not None else "",
        "type": request.action if request is not None else "",
        "data": data,
        "code": int(code),
        "message": _clean_message(message),
        "request": request.echo() if request is not None else None,
    }
    if request is not None and request.node_id is not None:
        result["node_id"] = request.node_id
    return result


def v2_response(
    request: ProtocolRequest | None,
    data: Any,
    *,
    code: int | ErrorCode = ErrorCode.OK,
    message: str = "OK",
) -> dict[str, Any]:
    """Build a successful ResponseV2 JSON object."""

    result: dict[str, Any] = {
        "version": request.version if request is not None else 2,
        "type": "response",
        "client_id": request.client_id if request is not None else "",
        "request_id": request.request_id if request is not None else "",
        "action": request.action if request is not None else "",
        "code": int(code),
        "message": _clean_message(message),
        "data": data,
    }
    if request is not None and request.node_id is not None:
        result["node_id"] = request.node_id
    if request is not None and request.user_data is not None:
        result["user_data"] = request.user_data
    return result


def v2_error(
    request: ProtocolRequest | None,
    code: int | ErrorCode,
    message: str,
) -> dict[str, Any]:
    """Build ResponseErrorV2: code, message and the original request."""

    result: dict[str, Any] = {
        "version": request.version if request is not None else 2,
        "type": "response",
        "client_id": request.client_id if request is not None else "",
        "request_id": request.request_id if request is not None else "",
        "action": request.action if request is not None else "",
        "code": int(code),
        "message": _clean_message(message),
        "request": request.echo() if request is not None else None,
    }
    if request is not None and request.node_id is not None:
        result["node_id"] = request.node_id
    if request is not None and request.user_data is not None:
        result["user_data"] = request.user_data
    return result


def v2_event(
    event: str,
    node_id: str,
    data: Any,
    *,
    cause_by: str | None = None,
) -> dict[str, Any]:
    """Build EventV2.  Event names are exactly EventTypeV2 members."""

    if event not in EVENT_TYPES:
        raise ValueError(f"unknown event type: {event!r}")
    result: dict[str, Any] = {
        "version": 2,
        "type": "event",
        "event": event,
        "node_id": node_id,
        "data": data,
    }
    if cause_by is not None:
        result["cause_by"] = cause_by
    return result


def bare_error(code: int | ErrorCode, message: str) -> dict[str, Any]:
    """Error object used before a request can be parsed (invalid JSON, etc.)."""

    return {"code": int(code), "message": _clean_message(message)}


# ---------------------------------------------------------------------------
# Argument validation
# ---------------------------------------------------------------------------


def as_bool(value: Any, name: str) -> bool:
    if isinstance(value, bool):
        return value
    if isinstance(value, int) and value in (0, 1):
        return bool(value)
    raise ProtocolError(ErrorCode.INVALID_TYPE, f"{name} must be a boolean")


def as_int(value: Any, name: str, *, minimum: int | None = None, maximum: int | None = None) -> int:
    if isinstance(value, bool):
        raise ProtocolError(ErrorCode.INVALID_TYPE, f"{name} must be an integer")
    if isinstance(value, float):
        if not value.is_integer():
            raise ProtocolError(ErrorCode.INVALID_TYPE, f"{name} must be an integer")
        value = int(value)
    elif isinstance(value, str):
        text = value.strip()
        if not re.fullmatch(r"-?[0-9]+", text):
            raise ProtocolError(ErrorCode.INVALID_TYPE, f"{name} must be an integer")
        value = int(text)
    elif not isinstance(value, int):
        raise ProtocolError(ErrorCode.INVALID_TYPE, f"{name} must be an integer")
    if minimum is not None and value < minimum:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, f"{name} must be >= {minimum}")
    if maximum is not None and value > maximum:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, f"{name} must be <= {maximum}")
    return value


def as_number(value: Any, name: str, *, minimum: float | None = None, maximum: float | None = None) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ProtocolError(ErrorCode.INVALID_TYPE, f"{name} must be a number")
    number = float(value)
    if number != number or number in (float("inf"), float("-inf")):
        raise ProtocolError(ErrorCode.INVALID_REQUEST, f"{name} must be finite")
    if minimum is not None and number < minimum:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, f"{name} must be >= {minimum:g}")
    if maximum is not None and number > maximum:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, f"{name} must be <= {maximum:g}")
    return number


def protocol_intensity_to_percent(value: Any, name: str = "intensity") -> float:
    """Protocol brightness is 0..1000; the engine contract is 0..100."""

    raw = as_int(value, name, minimum=0, maximum=1000)
    return raw / 10.0


def percent_to_protocol_intensity(value: Any, name: str = "brightness") -> int:
    percent = as_number(value, name, minimum=0.0, maximum=100.0)
    return int(round(percent * 10))


def validate_cct(value: Any, name: str = "cct") -> int:
    return as_int(value, name, minimum=1000, maximum=20000)


def validate_hue(value: Any, name: str = "hue") -> int:
    return as_int(value, name, minimum=0, maximum=360)


def validate_saturation(value: Any, name: str = "sat") -> int:
    return as_int(value, name, minimum=0, maximum=100)


def validate_gm(value: Any, name: str = "gm") -> int:
    return as_int(value, name, minimum=-100, maximum=100)


def validate_channel(value: Any, name: str) -> int:
    return as_int(value, name, minimum=0, maximum=255)


def parse_color(value: Any) -> tuple[str, int, int, int]:
    if not isinstance(value, str):
        raise ProtocolError(ErrorCode.INVALID_TYPE, "color must be a hex string")
    match = _COLOR_RE.fullmatch(value.strip())
    if not match:
        raise ProtocolError(ErrorCode.INVALID_REQUEST, "color must be #RRGGBB")
    hex_value = match.group(1)
    red = int(hex_value[0:2], 16)
    green = int(hex_value[2:4], 16)
    blue = int(hex_value[4:6], 16)
    return f"#{hex_value.upper()}", red, green, blue
