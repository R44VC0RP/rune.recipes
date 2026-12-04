"""Normalize a PyMeshSDK MenuInfoPacket readback into canonical fixture state.

The SDK's getCurrentMenu terminal callback returns a MenuInfoPacket: a container
with one packet per lighting mode (cct, hsi, gel, rgb, xy and the effect
packets).  Only the packet selected by MenuInfoPacket.type is active.  The
other packets are stale and are never merged into state.

Proven units
------------
Probe: Halo, 4300 K, 10 %, on returns
{cct: 430, cct_flag: 0, gm: 10, gm_flag: 0, gm_high: 0, intensity: 100,
sleep_mode: 1}.

* CCT: `normalized_cct10(raw, flag) = raw * 10 + flag * 10000` (430 -> 4300 K),
  used by the CCT menu packet and first-generation effect CCT fields.
  `normalized_cct50(raw, flag) = raw * 50 + flag * 10000`, used by the HSI
  base-CCT field and generation-2 effect CCT fields.
* GM: the CCT packet `gm` field is 0..20 with 10 neutral, so canonical gm is
  `gm - 10` (raw 10/flag 0 -> native GM 0).  Nonzero gm_flag/gm_high values are
  not proven and leave gm unknown; their raw fields stay in parameters.
* Intensity: 0..1000, canonical brightness is `intensity / 10` (100 -> 10 %).
  When the worker serialized the SDK's pure `get_intensity_decode` accessor
  it is used instead of the packed raw field; both values stay in parameters.
* RGB: SDK channels are 0..1000; canonical public channels are
  `round(channel * 255 / 1000)` and live in parameters as
  {r, g, b, rgb_scale: "public", color: "#RRGGBB"}.

Deliberately omitted rather than guessed:

* new-generation packet units: generation-3 and pixel effect packets carry
  `brightness`/`state` instead of sleep_mode/intensity, and their units and
  state enum are not proven;
* generation-3 and pixel effect CCT fields (only generation 1 is 10K and
  generation 2 is 50K), effect colour semantics, and GEL/XY colour semantics.

Power: first-generation packets carry `sleep_mode`; 1 is the verified
awake/on value (probe).  0 is reported as off with the
`power_from_sleep_mode_zero` flag because the inverse was not probed.  A
missing or unexpected value leaves `on` unknown.

Effect packets keep every raw field under `parameters["sdk"]["raw"]`, plus
explicit `decoded_intensity`/`decoded_frq` values when the worker serialized
the SDK's decode accessors.  A decoded value is an addition, never an
overwrite of the raw field.

``online`` is claimed only when the caller passes the completed+verified
getCurrentMenu worker result, or explicitly passes ``online=True`` after such
a callback.  When ``address`` is supplied the readback address must match.

Integration hook: after ``SDKBridge.call("getCurrentMenu", {"address": ...})``
returns its result::

    state = normalize_menu(result, address=fixture_address)
    if state is not None:
        store.update_fixture_state(fixture_id, state)

Nothing here imports PyMeshSDK, starts the worker or touches a radio.
"""

from __future__ import annotations

from typing import Any, Mapping

from .sdk_catalog import enums as _catalog_enums

_MENU_TYPES = _catalog_enums().get("MenuInfoType", {})
_MENU_TYPE_IDS = {name: int(value) for name, value in _MENU_TYPES.items()}
_MENU_TYPE_NAMES = {int(value): name for name, value in _MENU_TYPES.items()}
_DECODED_FIELDS = ("decoded_intensity", "decoded_frq")
_CCT_FLAG_OFFSET = 10000

# Canonical effect names that have a proven SDK counterpart (api_schema
# EFFECT_TYPES).  Keys are MenuInfoType names after "Effect" with one CCT/HSI/
# GEL variant suffix removed.  Generation-3 names are intentionally absent.
_EFFECT_FAMILIES = {
    "Paparazzi": "paparazzi",
    "Fireworks": "fireworks",
    "FaultBulb": "fault_bulb",
    "Lightning": "lightning",
    "TV": "tv",
    "Pulsing": "pulsing",
    "Strobe": "strobe",
    "Explosion": "explosion",
    "ClubLights": "club_lights",
    "Candle": "candle",
    "Fire": "fire",
    "Welding": "welding",
    "CopCar": "cop_car",
    "ColorChase": "color_chase",
    "PartyLights": "party_lights",
    "Paparazzi2": "paparazzi_2",
    "Fireworks2": "fireworks_2",
    "FaultBulb2": "fault_bulb_2",
    "Lightning2": "lightning_2",
    "TV2": "tv_2",
    "Pulsing2": "pulsing_2",
    "Strobe2": "strobe_2",
    "Explosion2": "explosion_2",
    "Fire2": "fire_2",
    "Welding2": "welding_2",
    "CopCar2": "cop_car_2",
    "PartyLight2": "party_lights_2",
}

_PIXEL_FAMILIES = (
    ("OneColorChase", "one_pixel_chase"),
    ("TwoColorChase", "two_pixel_chase"),
    ("ThreeColorChase", "three_pixel_chase"),
    ("ColorFade", "color_fade"),
    ("ColorCycle", "color_cycle"),
    ("ColorRainbow", "rainbow"),
    ("Fire", "pixel_fire"),
)

_BASE_PACKET_ATTRS = {"CCT": "cct", "HSI": "hsi", "GEL": "gel", "RGB": "rgb", "XY": "xy"}


def _int(value: Any) -> int | None:
    if isinstance(value, bool) or not isinstance(value, int):
        return None
    return value


def _menu_type_id(value: Any) -> int | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, str):
        text = value.strip()
        if text.isdigit():
            return int(text)
        return _MENU_TYPE_IDS.get(text.rsplit(".", 1)[-1])
    return None


def _packet_attr(type_name: str) -> str:
    # MenuInfoPacket properties are the MenuInfoType names with a lowercase
    # first letter (verified against the installed extension:
    # EffectPaparazzi2CCT -> effectPaparazzi2CCT).  The five base modes are
    # fully lowercase properties (CCT -> cct, XY -> xy).
    base = _BASE_PACKET_ATTRS.get(type_name)
    if base is not None:
        return base
    return type_name[:1].lower() + type_name[1:]


def _effect_variant(type_name: str) -> tuple[str, str | None]:
    rest = type_name[len("Effect"):]
    for suffix in ("CCT", "HSI", "GEL"):
        if rest.endswith(suffix):
            return rest[: -len(suffix)], suffix
    return rest, None


def _effect_generation(type_name: str) -> int | None:
    rest = type_name[len("Effect"):]
    if rest.startswith("Pixel"):
        return None
    base, _variant = _effect_variant(type_name)
    if base.endswith("3"):
        return 3
    if base.endswith("2"):
        return 2
    return 1


def _effect_name(type_name: str) -> str | None:
    if not type_name.startswith("Effect"):
        return None
    rest = type_name[len("Effect"):]
    if rest.startswith("Pixel"):
        rest = rest[len("Pixel"):]
        for prefix, effect in _PIXEL_FAMILIES:
            if rest.startswith(prefix):
                return effect
        return None
    base, _variant = _effect_variant(type_name)
    return _EFFECT_FAMILIES.get(base)


def _split(result: Any) -> tuple[Mapping[str, Any] | None, int | None, bool]:
    """Return (serialized MenuInfoPacket, readback address, callback proof)."""
    if not isinstance(result, Mapping):
        return None, None, False
    proof = result.get("completed") is True and result.get("verified") is True
    inner = result.get("readback")
    if isinstance(inner, Mapping):
        packet = inner.get("packet")
        if isinstance(packet, Mapping):
            address = _int(inner.get("address"))
            return packet, address, proof and isinstance(address, int)
        if "type" in inner:
            # getMenuInfoByHexCmd returns the parsed packet directly; it is not
            # a device callback, so it never proves online.
            return inner, None, False
        return None, None, False
    packet = result.get("packet")
    if isinstance(packet, Mapping):
        return packet, _int(result.get("address")), False
    if "type" in result:
        return result, None, False
    return None, None, False


def _power(raw: Mapping[str, Any], flags: list[str]) -> bool | None:
    sleep_mode = _int(raw.get("sleep_mode"))
    if sleep_mode == 1:
        return True
    if sleep_mode == 0:
        flags.append("power_from_sleep_mode_zero")
        return False
    flags.append("sleep_mode_unusable")
    return None


def _brightness(raw: Mapping[str, Any], flags: list[str]) -> tuple[float | None, str | None]:
    if "decoded_intensity" in raw:
        value = _int(raw.get("decoded_intensity"))
        if value is None or not 0 <= value <= 1000:
            flags.append("decoded_intensity_out_of_range")
            return None, None
        return round(value / 10.0, 1), "decoded_intensity"
    value = _int(raw.get("intensity"))
    if value is None or not 0 <= value <= 1000:
        flags.append("intensity_missing_or_out_of_range")
        return None, None
    return round(value / 10.0, 1), "intensity"


def _normalized_cct(raw: Mapping[str, Any], base: int) -> tuple[int | None, str | None]:
    """Apply the compiled helper: raw * base + flag * 10000."""
    raw_value = _int(raw.get("cct"))
    if raw_value is None:
        return None, None
    if "cct_flag" in raw:
        flag = _int(raw.get("cct_flag"))
        if flag not in (0, 1):
            return None, "cct_flag_invalid"
    else:
        flag = 0
    kelvin = raw_value * base + flag * _CCT_FLAG_OFFSET
    if kelvin < 1000:
        # A zeroed packet has no active CCT; that is unknown, not an error.
        return None, None
    if kelvin > 20000:
        return None, "cct_out_of_range"
    return kelvin, None


def _gm_offset(raw: Mapping[str, Any], flags: list[str]) -> int | None:
    if not any(key in raw for key in ("gm", "gm_flag", "gm_high")):
        return None
    gm = _int(raw.get("gm"))
    gm_flag = _int(raw.get("gm_flag"))
    gm_high = _int(raw.get("gm_high"))
    if gm is None or gm_flag is None or gm_high is None:
        flags.append("gm_unusable")
        return None
    if gm_flag != 0:
        flags.append("gm_flag_nonzero")
        return None
    if gm_high != 0:
        flags.append("gm_high_nonzero")
        return None
    if not 0 <= gm <= 20:
        flags.append("gm_out_of_range")
        return None
    return gm - 10


def _rgb_channels(raw: Mapping[str, Any], parameters: dict[str, Any], flags: list[str]) -> None:
    channels = []
    for key in ("red", "green", "blue"):
        value = _int(raw.get(key))
        if value is None or not 0 <= value <= 1000:
            flags.append("rgb_components_out_of_range")
            return
        channels.append(int(round(value * 255 / 1000)))
    red, green, blue = channels
    parameters.update({
        "r": red,
        "g": green,
        "b": blue,
        "rgb_scale": "public",
        "color": f"#{red:02X}{green:02X}{blue:02X}",
    })


def normalize_menu(
    result: Any,
    *,
    address: int | None = None,
    online: bool | None = None,
) -> dict[str, Any] | None:
    """Return canonical store state for a getCurrentMenu callback, or None.

    ``result`` may be the full worker result
    ({"completed": true, "verified": true, "readback": {"address", "packet"}}),
    the bare readback ({"address", "packet"}) or a serialized MenuInfoPacket
    from getMenuInfoByHexCmd.  Unknown menu types, manual/custom effect control
    packets, a missing selected packet and an address mismatch return None -
    they never fall back to a CCT default.

    ``online``: None derives it from the worker's completed+verified flags
    (getCurrentMenu only).  True claims it after a callback the caller verified;
    False suppresses it.  Nothing else ever sets online=True.

    The returned dict uses the Store's fixture state keys (on, brightness, cct,
    hue, saturation, gm, mode, effect, online) plus parameters with the
    normalized RGB channels and a safe "sdk" block holding the selected
    packet's raw fields and uncertain flags.  observed_at is left for the
    caller/Store.
    """
    packet, readback_address, proven = _split(result)
    if packet is None:
        return None
    if address is not None:
        if readback_address is None or readback_address != address:
            return None
    type_id = _menu_type_id(packet.get("type"))
    type_name = _MENU_TYPE_NAMES.get(type_id) if type_id is not None else None
    if type_name is None:
        return None
    if type_name.startswith(("ManualEffect", "CustomEffectControl")):
        return None
    selected = packet.get(_packet_attr(type_name))
    if not isinstance(selected, Mapping):
        return None

    flags: list[str] = []
    raw = dict(selected)
    state: dict[str, Any] = {}
    parameters: dict[str, Any] = {}
    if online is True or (online is None and proven):
        state["online"] = True

    if type_name in ("CCT", "HSI", "RGB"):
        state["mode"] = type_name.lower()
    elif type_name.startswith("Effect"):
        state["mode"] = "effect"
        effect = _effect_name(type_name)
        if effect is None:
            flags.append("effect_name_unmapped")
        else:
            state["effect"] = effect
    elif type_name == "GEL":
        flags.append("gel_mode_unmapped")
    else:
        flags.append("xy_mode_unmapped")

    first_gen = "sleep_mode" in raw and "intensity" in raw
    source = None
    if first_gen:
        power = _power(raw, flags)
        if power is not None:
            state["on"] = power
        brightness, source = _brightness(raw, flags)
        if brightness is not None:
            state["brightness"] = brightness
    else:
        flags.append("new_generation_packet_units_unverified")

    sdk_units: int | None = None
    if type_name == "CCT":
        kelvin, reason = _normalized_cct(raw, 10)
        if kelvin is not None:
            state["cct"] = kelvin
            sdk_units = 10
            gm = _gm_offset(raw, flags)
            if gm is not None:
                state["gm"] = gm
        elif reason:
            flags.append(reason)
    elif type_name == "HSI":
        hue = _int(raw.get("hue"))
        sat = _int(raw.get("sat"))
        if hue is not None and 0 <= hue <= 360:
            state["hue"] = hue
        else:
            flags.append("hue_out_of_range")
        if sat is not None and 0 <= sat <= 100:
            state["saturation"] = sat
        else:
            flags.append("saturation_out_of_range")
        base_cct, reason = _normalized_cct(raw, 50)
        if base_cct is not None:
            parameters["base_cct"] = base_cct
        elif reason:
            flags.append(reason)
    elif type_name == "RGB":
        _rgb_channels(raw, parameters, flags)
    elif type_name == "GEL":
        flags.append("gel_color_unmapped")
    elif type_name == "XY":
        flags.append("xy_coordinates_unverified")
    elif type_name.startswith("Effect"):
        generation = _effect_generation(type_name)
        _base, variant = _effect_variant(type_name)
        if "cct" in raw:
            if generation in (1, 2):
                kelvin, reason = _normalized_cct(raw, 10 if generation == 1 else 50)
                if kelvin is None:
                    if reason:
                        flags.append(reason)
                elif variant in (None, "CCT"):
                    state["cct"] = kelvin
                    sdk_units = 10 if generation == 1 else 50
                    gm = _gm_offset(raw, flags)
                    if gm is not None:
                        state["gm"] = gm
                else:
                    # HSI/GEL effect variants carry a base CCT, not the active
                    # output CCT.
                    parameters["base_cct"] = kelvin
            elif _int(raw.get("cct")) not in (None, 0):
                flags.append("effect_cct_units_unverified")
        if _int(raw.get("color")) not in (None, 0) or _int(raw.get("origin")) not in (None, 0):
            flags.append("effect_color_units_unverified")

    sdk: dict[str, Any] = {
        "menu_type": type_name,
        "menu_type_id": type_id,
        "raw": {key: value for key, value in raw.items() if key not in _DECODED_FIELDS},
        "uncertain": list(flags),
    }
    if sdk_units is not None:
        sdk["cct_field_base"] = sdk_units
    if first_gen and source is not None:
        sdk["brightness_source"] = source
    for key in _DECODED_FIELDS:
        if key not in raw:
            continue
        value = _int(raw.get(key))
        if value is None:
            sdk["uncertain"].append(key + "_invalid")
        else:
            sdk[key] = value
    sdk["uncertain"] = sorted(set(sdk["uncertain"]))
    parameters["sdk"] = sdk
    state["parameters"] = parameters
    return state
