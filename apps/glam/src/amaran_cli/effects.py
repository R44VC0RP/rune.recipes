"""Pure resolver from amaran protocol effect names to PyMeshSDK methods.

The amaran Desktop application exposes protocol effect identifiers such as
paparazzi, fault_bulb and paparazzi_2.  It does not ask callers for PyMeshSDK
method names.  The installed application's infra.light_control module contains
the mapping from each protocol effect to a concrete SDK method, plus CCT/HSI
variants where both exist.  This module reproduces that mapping without
importing PyMeshSDK, starting a worker, connecting Bluetooth, or touching a
fixture.

Inputs:

* effect_type: protocol name (aliases from api_schema are accepted).
* fixture_capabilities: the imported fixture catalog metadata, including
  systemfx_* generation flags, cct/hsi/gm support and pixel/partition data.
* observed_state: the engine's current fixture state.  Brightness, CCT, hue,
  saturation and G/M are preserved when present.
* overrides: optional caller values (intensity, frequency, speed, cct, gm,
  hue, saturation, trigger_mode, ...).  Unknown keys, wrong types and
  out-of-range values are rejected; nothing is silently clamped.  Overrides
  always use public units: cct is Kelvin and intensity is 0..1000.  There is
  no caller-facing SDK-native CCT override; /10 conversion for the first
  generation is internal and happens exactly once.

Return value is exactly {"method": str, "params": dict}.  The params never
include the mesh address; the engine's control path adds that from the target
fixture.

Default policy
--------------
Values marked VENDOR_DEFAULT are recovered from the installed application's
constant table (notably constants.light_control.LightDefaultValue).  Values
marked APP_DEFAULT are deliberate replacement-application defaults, chosen
inside the SDK's accepted integer ranges and not claimed to be identical to
vendor UI defaults.  The distinction is intentional: the adapter must be
honest about which values were proven and which were chosen.

Pixel-effect families use ordered vendor commands.  The installed
application sends one color packet per palette entry with EffectState2.
Continue (3), then the plain animation packet with EffectState2.RunLoop (2).
resolve_effect_commands() returns the full ordered list; resolve_effect()
keeps its existing {method, params} contract and returns the final animation
packet for callers that only need that single command.  Palette entries use
the CCT/HSI/black variants advertised by the fixture descriptor; there is no
RGB prerequisite for the plain animation packet.  Default palettes are the
vendor PixelEffectColorsFactory palettes, with every implicit color intensity
replaced by the observed or caller top-level brightness so a previous
hardware palette cannot silently run at its old brightness.  An optional
validated `colors` array overrides the palette for explicit CCT/HSI/black
entries; see _validate_palette_colors for the exact public shape.

PixelFire's min/max envelope is an absolute 0..1000 packet field in the
vendor manager (it is not scaled by the base color or top-level intensity).
Its implicit vendor 180/500 envelope is therefore scaled to the observed or
caller top-level intensity; explicit min_intensity/max_intensity remain
caller intent and are only range/order validated.  Pixel CCT packets use the
vendor's raw internal gm scale 0..200 with 100 neutral.  Public colors.gm=0
maps to that proven neutral.  Public colors.gm_percent in -100..100 maps to
raw 100+percent, matching formatted_gm_v2(raw) == raw-100 percent; non-zero
legacy gm and mixing gm with gm_percent are rejected rather than guessed.

Third-generation canonical names (`cop_car_3`, `fault_bulb_3`, `fire_3`,
`lightning_3`, `pulsing_3`, `tv_3`) are new API names; the installed app has
no Gen3 effect routing and *_2 is never remapped to *_3.  Only the proven
plain Gen3 packet methods are exposed.  The Gen3 CCT/HSI/GEL variants have
raw 9-bit CCT packet fields and no app wrapper proving the public Kelvin
conversion, so they are gated out rather than guessed.  Pulsing3 has no plain
method at all and is therefore advertised-but-blocked until its CCT/HSI unit
mapping is proven.

Paparazzi2 and Welding2 Colorful are the vendor's base packets and use
EffectState2.Continue (3).  Their CCT/HSI variants are two ordered commands in
resolve_effect_commands(): the Colorful base packet first (brightness/min
brightness, gaps or frequency), then the CCT/HSI packet with EffectState2.Run
(1).  resolve_effect() returns the final CCT/HSI packet for backwards
compatibility.

Capability inputs may be either a raw fixture_config descriptor (systemfx_*
flags, product_cct_min/max in hundreds of Kelvin) or the Store-normalized
capability object (cct/gm dicts in user units, hsi/rgb booleans, effects list).
The Store now retains flat raw systemfx_*/pixelfx_ flags, so generation-2
support can be proven when those flags are present.  If only a normalized
effects list is available, generation suffixes are gone and the resolver
returns an explicit unsupported_generation error rather than guessing.

SDK unit boundary
-----------------
Public effect arguments remain Kelvin and 0..1000 intensity.  First-generation
CCT methods receive public_kevin/10; this is the recorded vendor conversion
(4300 K -> SDK 430).  RGB public 0..255 conversion is performed in openapi.py
at the sendRGBCommand boundary, not here.  Every second-generation CCT/HSI cct
field is divided by 50 at this SDK boundary; Fire2/TV2 min_cct/max_cct use the
same /50 conversion.  Public GM is canonical -10..10: telemetry reports the
first-generation packet field 0..20 minus 10, the Store capability range is
-10..10, and 0 is neutral.  First-generation CCT methods receive that canonical
GM encoded as (gm + 10) * 10 on the SDK's 0..200 scale with 100 neutral, because
every mapped wrapper divides the SDK argument by 10 when gm_flag is 0; a
missing GM therefore defaults to SDK 100/flag 0.  gm_flag=1 selects a separate
7-bit encoding whose public units are not proven and is rejected rather than
guessed.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Mapping

from .api_schema import EFFECT_TYPES, normalize_effect_type

# ---------------------------------------------------------------------------
# Proven enum values (PyMeshSDK, inspected from the installed extension)
# ---------------------------------------------------------------------------

TRIGGER_MODE_NONE = 0
TRIGGER_MODE_MANUAL = 1
TRIGGER_MODE_AUTO = 2
TRIGGER_MODE_RANGE = (TRIGGER_MODE_NONE, TRIGGER_MODE_AUTO)
TRIGGER_MODE_VALUES = (TRIGGER_MODE_NONE, TRIGGER_MODE_MANUAL, TRIGGER_MODE_AUTO)

# ---------------------------------------------------------------------------
# Defaults
# ---------------------------------------------------------------------------

# VENDOR_DEFAULT: constants.light_control.LightDefaultValue.cct in the
# installed application.
DEFAULT_CCT = 5600

# APP_DEFAULT: the desktop-compatible replacement UI and public clients use 5;
# the SDK accepts 1..10.  The vendor default was not independently recovered.
DEFAULT_FREQUENCY = 5

# APP_DEFAULT: effect animation speed is a separate field; 0 is the
# replacement UI default and the SDK accepts 0..10.
DEFAULT_SPEED = 0

# APP_DEFAULT: colour effects default to full saturation unless the observed
# state or a caller override supplies another value.
DEFAULT_SATURATION = 100

# APP_DEFAULT: TriggerMode.Auto (2) starts a continuous effect.  The SDK enum
# is proven; this particular choice is a replacement default.  Lightning and
# Explosion HSI accept a trigger_mode override; Pulsing/Strobe/FaultBulb/
# Welding HSI always use Auto and reject an override explicitly.
DEFAULT_TRIGGER_MODE = TRIGGER_MODE_AUTO

# APP_DEFAULT: Fireworks2's int mode argument is a palette selector.  0 is a
# valid value; the vendor UI default was not recovered.
DEFAULT_EFFECT_MODE = 0

# VENDOR_DEFAULT/APP_DEFAULT: constants.light_control exposes min/max gap
# fields; 60..1000 is the replacement range used here.  Both bounds are
# validated before use.
DEFAULT_MIN_GAP_TIME = 60
DEFAULT_MAX_GAP_TIME = 1000

# VENDOR_DEFAULT: constants.light_control LightDefaultValue bounds.
DEFAULT_MIN_CCT = 2000
DEFAULT_MAX_CCT = 10000
DEFAULT_MIN_HUE = 0
DEFAULT_MAX_HUE = 360

# APP_DEFAULT: second-generation CCT methods take a duv field.  On that path
# an explicit gm or duv override is passed unchanged (including negative
# values); when neither is present the documented legacy default 0 is used.
DEFAULT_DUV = 0

# APP_DEFAULT: welding's min and welding2's min_brightness are 0 unless a
# caller supplies a value.
DEFAULT_MIN = 0
DEFAULT_MIN_BRIGHTNESS = 0

# APP_DEFAULT: Explosion2 decay is 0 unless a caller supplies a value.
DEFAULT_DECAY = 0

# Proven PyMeshSDK EffectState2 values from the installed application.
# Color/base packets use Continue; the final animation packet uses RunLoop
# for pixel effects and Run for the second-generation system effects.
EFFECT_STATE_STOP = 0
EFFECT_STATE_RUN = 1
EFFECT_STATE_RUN_LOOP = 2
EFFECT_STATE_CONTINUE = 3

# APP_DEFAULT: state=1 starts the effect.  state=0 would stop it.
DEFAULT_STATE = EFFECT_STATE_RUN

# APP_DEFAULT: palette/type/color selectors default to 0.
DEFAULT_PALETTE = 0

# VENDOR_DEFAULT: pixel-effect model defaults recovered from
# models.light_control.system_effect.pixel_effects and
# constants.light_control.LightDefaultValue.
DEFAULT_PIXEL_GROUP = 0
DEFAULT_PIXEL_DIRECTION = 1
DEFAULT_PIXEL_LENGTH = 1
DEFAULT_PIXEL_CHASE_SPEED = 100
DEFAULT_PIXEL_FIRE_FREQUENCY = 20
DEFAULT_PIXEL_FIRE_DIRECTION = 0
DEFAULT_PIXEL_COLOR_NUMBER = 2
DEFAULT_PIXEL_CYCLE_SPEED = 20
DEFAULT_PIXEL_FADE_SPEED = 100
DEFAULT_PIXEL_RAINBOW_SPEED = 100
DEFAULT_PIXEL_COLOR_CHANGE_WAY = 0

# Valid integer ranges from the SDK signatures and the public Desktop/BLE
# effect definitions.
RANGE_INTENSITY = (0, 1000)
RANGE_BRIGHTNESS = (0, 1000)
RANGE_FREQUENCY = (1, 10)
RANGE_SPEED = (0, 10)
RANGE_GM = (-100, 100)
# First-generation CCT GM is canonical -10..10 (raw packet 0..20 minus 10).
# Every mapped wrapper divides the SDK gm argument by 10 for gm_flag=0, so the
# SDK value is (canonical + 10) * 10: -10 -> 0, 0 -> 100, 2 -> 120, 10 -> 200.
RANGE_FIRST_GEN_GM = (-10, 10)
RANGE_HUE = (0, 360)
RANGE_SATURATION = (0, 100)
RANGE_PALETTE = (0, 2)
RANGE_DUV = (-100, 100)
RANGE_MIN = (0, 1000)
RANGE_MIN_BRIGHTNESS = (0, 1000)
RANGE_DECAY = (0, 100)
RANGE_GAP = (0, 1000)
RANGE_STATE = (0, 1)
RANGE_CCT = (1000, 20000)

# Pixel-effect ranges recovered from the installed application's effect
# widgets and LightDefaultValue table.  The length slider is created with a
# 1..640 placeholder and narrowed per fixture; the resolver cannot know the
# fixture's physical pixel count here, so 1..640 is the proven UI bound.
RANGE_PIXEL_GROUP = (0, 2)
RANGE_PIXEL_DIRECTION = (0, 2)
RANGE_PIXEL_BINARY_DIRECTION = (0, 1)
RANGE_PIXEL_LENGTH = (1, 640)
RANGE_PIXEL_SPEED = (0, 100)
RANGE_PIXEL_FIRE_FREQUENCY = (1, 100)
RANGE_PIXEL_COLOR_NUMBER = (2, 10)
RANGE_PIXEL_COLOR_CHANGE_WAY = (0, 1)

# Gen3 packet fields: 9-bit gaps, 10-bit brightness, 4/8-bit frequency and
# 3-bit CopCar color.  Public ranges stay inside those proven packet widths.
RANGE_GEN3_GAP = (0, 511)
RANGE_GEN3_COLOR = (0, 7)
DEFAULT_GEN3_MIN_GAP = 20
DEFAULT_GEN3_MAX_GAP = 60
DEFAULT_GEN3_FREQUENCY = 5
DEFAULT_GEN3_COLOR = 0


class EffectError(ValueError):
    """Actionable resolution failure.

    code is used by the OpenAPI adapter to choose a protocol error code:
    unsupported_* -> EffectNotSupported (3004); invalid_* / missing_state ->
    InvalidRequest (1001); unsupported_method -> UnknownError (9001).
    """

    def __init__(self, code: str, message: str):
        self.code = code
        self.message = message
        super().__init__(message)


@dataclass(frozen=True)
class _Spec:
    family: str
    generation: int
    variants: tuple[str, ...]
    flag: str


# The app's SystemEffectType names use faulty_bulb while the SDK uses
# FaultBulb.  Keep the protocol spelling and map only the catalog flag.
_FLAG_BASE = {
    "fault_bulb": "faulty_bulb",
    "fault_bulb_2": "faulty_bulb_2",
    "fault_bulb_3": "faulty_bulb_3",
}

_PIXEL_EFFECTS = frozenset(
    {
        "one_pixel_chase",
        "two_pixel_chase",
        "three_pixel_chase",
        "pixel_fire",
        "color_cycle",
        "color_fade",
        "rainbow",
    }
)


def _flag_for(effect: str) -> str:
    if effect in _PIXEL_EFFECTS:
        return "pixelfx_" + effect
    return "systemfx_" + _FLAG_BASE.get(effect, effect)


_SPECS: dict[str, _Spec] = {}


def _add(effect: str, family: str, generation: int, variants: tuple[str, ...]) -> None:
    _SPECS[effect] = _Spec(family=family, generation=generation, variants=variants, flag=_flag_for(effect))


# First generation: individual SDK methods used by the installed app.
_add("paparazzi", "paparazzi", 1, ("cct",))
_add("fireworks", "fireworks", 1, ("plain",))
_add("fault_bulb", "fault_bulb", 1, ("cct", "hsi"))
_add("lightning", "lightning", 1, ("cct",))
_add("tv", "tv", 1, ("plain",))
_add("pulsing", "pulsing", 1, ("cct", "hsi"))
_add("strobe", "strobe", 1, ("cct", "hsi"))
_add("explosion", "explosion", 1, ("cct", "hsi"))
_add("club_lights", "club_lights", 1, ("plain",))
_add("candle", "candle", 1, ("plain",))
_add("fire", "fire", 1, ("plain",))
_add("welding", "welding", 1, ("cct", "hsi"))
_add("cop_car", "cop_car", 1, ("plain",))
_add("color_chase", "color_chase", 1, ("plain",))
_add("party_lights", "party_lights", 1, ("plain",))

# Second generation: the app chooses CCT/HSI where both exist; Paparazzi2 and
# Welding2 also have a plain Colorful method.
_add("paparazzi_2", "paparazzi_2", 2, ("cct", "hsi", "colorful"))
_add("fireworks_2", "fireworks_2", 2, ("plain",))
_add("fault_bulb_2", "fault_bulb_2", 2, ("cct", "hsi"))
_add("lightning_2", "lightning_2", 2, ("cct", "hsi"))
_add("tv_2", "tv_2", 2, ("cct", "hsi"))
_add("pulsing_2", "pulsing_2", 2, ("cct", "hsi"))
_add("strobe_2", "strobe_2", 2, ("cct", "hsi"))
_add("explosion_2", "explosion_2", 2, ("cct", "hsi"))
_add("fire_2", "fire_2", 2, ("cct", "hsi"))
_add("welding_2", "welding_2", 2, ("cct", "hsi", "colorful"))
_add("cop_car_2", "cop_car_2", 2, ("plain",))
_add("party_lights_2", "party_lights_2", 2, ("plain",))

# Third generation: new canonical names; the installed app has no *_3
# effect routing, so *_2 is never silently remapped.  Only the proven plain
# packet variants are exposed here; Gen3 CCT/HSI/GEL public units are not
# proven and those variants are gated out rather than guessed.
_add("cop_car_3", "cop_car_3", 3, ("plain",))
_add("fault_bulb_3", "fault_bulb_3", 3, ("plain",))
_add("fire_3", "fire_3", 3, ("plain",))
_add("lightning_3", "lightning_3", 3, ("plain",))
_add("pulsing_3", "pulsing_3", 3, ("plain",))
_add("tv_3", "tv_3", 3, ("plain",))

# Pixel effects: the installed application sends color packets first and then
# the plain animation packet.  This resolver keeps the single-command
# contract and emits the plain animation packet; see the module docstring.
_add("one_pixel_chase", "one_pixel_chase", 0, ("plain",))
_add("two_pixel_chase", "two_pixel_chase", 0, ("plain",))
_add("three_pixel_chase", "three_pixel_chase", 0, ("plain",))
_add("pixel_fire", "pixel_fire", 0, ("plain",))
_add("color_cycle", "color_cycle", 0, ("plain",))
_add("color_fade", "color_fade", 0, ("plain",))
_add("rainbow", "rainbow", 0, ("plain",))

SUPPORTED_EFFECT_TYPES = tuple(effect for effect in EFFECT_TYPES if effect in _SPECS)

# Effect methods confirmed against sdk_catalog.  Keeping the table here makes
# the resolver independent of a live SDK worker; _require_catalog_method still
# checks every generated call against the real catalog signature.
_FIRST_METHODS: dict[str, dict[str, str]] = {
    "paparazzi": {"cct": "sendPaparazziColorfulEffect"},
    "fireworks": {"plain": "sendFireworksColorfulEffect"},
    "fault_bulb": {"cct": "sendFaultBulbCCTColorfulEffect", "hsi": "sendFaultBulbHSIColorfulEffect"},
    "lightning": {"cct": "sendLightningColorfulEffect"},
    "tv": {"plain": "sendTVColorfulEffect"},
    "pulsing": {"cct": "sendPulsingCCTColorfulEffect", "hsi": "sendPulsingHSIColorfulEffect"},
    "strobe": {"cct": "sendStrobeCCTColorfulEffect", "hsi": "sendStrobeHSIColorfulEffect"},
    "explosion": {"cct": "sendExplosionCCTColorfulEffect", "hsi": "sendExplosionHSIColorfulEffect"},
    "club_lights": {"plain": "sendClubLightColorfulEffect"},
    "candle": {"plain": "sendCandleColorfulEffect"},
    "fire": {"plain": "sendFireColorfulEffect"},
    "welding": {"cct": "sendWeldingCCTColorfulEffect", "hsi": "sendWeldingHSIColorfulEffect"},
    "cop_car": {"plain": "sendCopCarColorfulEffect"},
    "color_chase": {"plain": "sendColorChaseColorfulEffect"},
    "party_lights": {"plain": "sendPartyLightsColorfulEffect"},
}

_PIXEL_METHODS: dict[str, str] = {
    "one_pixel_chase": "sendPixelColorChaseEffect",
    "two_pixel_chase": "sendPixelColorChaseEffect",
    "three_pixel_chase": "sendPixelColorChaseEffect",
    "pixel_fire": "sendPixelFireEffect",
    "color_cycle": "sendPixelColorCycleEffect",
    "color_fade": "sendPixelColorFadeEffect",
    "rainbow": "sendPixelColorRainbowEffect",
}

_GEN3_METHODS: dict[str, str] = {
    "cop_car_3": "sendCopCar3ColorfulEffect",
    "fault_bulb_3": "sendFaultBulb3ColorfulEffect",
    "fire_3": "sendFire3ColorfulEffect",
    "lightning_3": "sendLightning3ColorfulEffect",
    "tv_3": "sendTV3ColorfulEffect",
}

_PIXEL_CHASE_NUMBER = {
    "one_pixel_chase": 1,
    "two_pixel_chase": 2,
    "three_pixel_chase": 3,
}


def _palette_entry(
    mode: int,
    *,
    hue: int = 0,
    sat: int = 100,
    cct: int = 5600,
    gm: int = 100,
    hsi_cct: int = 5600,
    intensity: int = 180,
) -> dict[str, int]:
    return {
        "effect_mode": mode,
        "intensity": intensity,
        "hue": hue,
        "sat": sat,
        "cct": cct,
        "gm": gm,
        "hsi_cct": hsi_cct,
    }


# Exact PixelEffectColorsFactory defaults from the installed application.
# Only the first N+1 (chase) or N (cycle/fade) entries are used by the
# vendor's manager for the current group; the remaining entries are extra
# group colors.
_VENDOR_PIXEL_PALETTES: dict[str, list[dict[str, int]]] = {
    "one_pixel_chase": [
        _palette_entry(1, hue=120),
        _palette_entry(1, hue=120),
        _palette_entry(1, hue=30),
    ],
    "two_pixel_chase": [
        _palette_entry(2, hue=1),
        _palette_entry(1, hue=120),
        _palette_entry(1, hue=240),
        _palette_entry(1, hue=30),
        _palette_entry(1, hue=30),
    ],
    "three_pixel_chase": [
        _palette_entry(2, hue=1),
        _palette_entry(1, hue=120),
        _palette_entry(1, hue=240),
        _palette_entry(1, hue=360),
        _palette_entry(1, hue=30),
        _palette_entry(1, hue=240),
        _palette_entry(1, hue=30),
    ],
    "pixel_fire": [
        _palette_entry(1, hue=360),
        _palette_entry(0, hue=360, cct=2500),
    ],
    "color_cycle": [
        _palette_entry(0, hue=1),
        _palette_entry(1, hue=120),
        _palette_entry(1, hue=360),
        *[_palette_entry(1, hue=360) for _ in range(7)],
    ],
    "color_fade": [
        _palette_entry(0, hue=1),
        _palette_entry(1, hue=120),
        _palette_entry(1, hue=360),
        *[_palette_entry(1, hue=360) for _ in range(7)],
    ],
}

_PIXEL_COLOR_FIELDS = frozenset({"effect_mode", "intensity", "hue", "sat", "cct", "gm", "gm_percent", "hsi_cct"})
DEFAULT_PIXEL_FIRE_MIN = 180
DEFAULT_PIXEL_FIRE_MAX = 500

# The pixel CCT packet's gm field is the vendor's raw internal 0..200 scale
# with 100 neutral, not the public -100..100 scale.  formatted_gm(100) == "0"
# and PixelEffectColorsFactory defaults every CCT color to gm=100.
PIXEL_CCT_GM_NEUTRAL = 100

_SECOND_METHODS: dict[str, dict[str, str]] = {
    "paparazzi_2": {
        "cct": "sendPaparzzi2CCTColorfulEffect",
        "hsi": "sendPaparzzi2HSIColorfulEffect",
        "colorful": "sendPaparzzi2ColorfulEffect",
    },
    "fireworks_2": {"plain": "sendFireworks2ColorfulEffect"},
    "fault_bulb_2": {"cct": "sendFaultBulb2CCTColorfulEffect", "hsi": "sendFaultBulb2HSIColorfulEffect"},
    "lightning_2": {"cct": "sendLightning2CCTColorfulEffect", "hsi": "sendLightning2HSIColorfulEffect"},
    "tv_2": {"cct": "sendTV2CCTColorfulEffect", "hsi": "sendTV2HSIColorfulEffect"},
    "pulsing_2": {"cct": "sendPulsing2CCTColorfulEffect", "hsi": "sendPulsing2HSIColorfulEffect"},
    "strobe_2": {"cct": "sendStrobe2CCTColorfulEffect", "hsi": "sendStrobe2HSIColorfulEffect"},
    "explosion_2": {"cct": "sendExplosion2CCTColorfulEffect", "hsi": "sendExplosion2HSIColorfulEffect"},
    "fire_2": {"cct": "sendFire2CCTColorfulEffect", "hsi": "sendFire2HSIColorfulEffect"},
    "welding_2": {
        "cct": "sendWelding2CCTColorfulEffect",
        "hsi": "sendWelding2HSIColorfulEffect",
        "colorful": "sendWelding2ColorfulEffect",
    },
    "cop_car_2": {"plain": "sendCopCar2ColorfulEffect"},
    "party_lights_2": {"plain": "sendPartyLights2ColorfulEffect"},
}

_ALLOWED_OVERRIDES = frozenset(
    {
        "intensity",
        "max_intensity",
        "min_intensity",
        "frequency",
        "speed",
        "cct",
        "gm",
        "hue",
        "sat",
        "saturation",
        "trigger_mode",
        "effect_mode",
        "state",
        "cct_type",
        "type",
        "color",
        "palette",
        "decay",
        "min",
        "min_brightness",
        "min_gap_time",
        "max_gap_time",
        "min_cct",
        "max_cct",
        "min_hue",
        "max_hue",
        "duv",
        "group",
        "direction",
        "length",
        "color_number",
        "color_change_way",
        "colors",
    }
)

_CATALOG_METHODS: dict[str, dict[str, Any]] | None = None


def _catalog_methods() -> dict[str, dict[str, Any]]:
    global _CATALOG_METHODS
    if _CATALOG_METHODS is None:
        try:
            from .sdk_catalog import catalog
            payload = catalog()
            methods = payload.get("methods", {}) if isinstance(payload, dict) else {}
            _CATALOG_METHODS = methods if isinstance(methods, dict) else {}
        except Exception as exc:
            raise EffectError("unsupported_method", "SDK catalog is unavailable") from exc
    return _CATALOG_METHODS


def _cap_bool(caps: Mapping[str, Any], key: str) -> bool | None:
    value = caps.get(key)
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return bool(value)
    if isinstance(value, str):
        text = value.strip().lower()
        if text in {"1", "true", "yes", "on"}:
            return True
        if text in {"0", "false", "no", "off", ""}:
            return False

    # The Store normalizes a descriptor into a capability object.  Accept that
    # shape too, so the resolver works with Engine.snapshot() as well as with a
    # raw fixture_config descriptor.
    if key == "cct_support":
        cct = caps.get("cct")
        if isinstance(cct, Mapping) and cct.get("min") is not None and cct.get("max") is not None:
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
        if isinstance(gm, Mapping) and gm.get("min") is not None and gm.get("max") is not None:
            return True
    elif key == "rgb_support":
        rgb = caps.get("rgb")
        if isinstance(rgb, bool):
            return rgb
    elif key.startswith("pixelfx_"):
        effects = caps.get("effects")
        if isinstance(effects, list):
            return key[len("pixelfx_"):] in effects
    elif key.startswith("systemfx_"):
        effects = caps.get("effects")
        if isinstance(effects, list):
            base = key[len("systemfx_"):]
            normalized = (
                "fault_bulb" + base[len("faulty_bulb"):]
                if base.startswith("faulty_bulb")
                else base
            )
            if normalized in effects:
                return True
            # The Store strips generation suffixes from normalized effect
            # names.  Absence of a generation flag is unknown, not false.
            if base.endswith(("_2", "_3")):
                return None
            return False
    return None


def _cap_int(caps: Mapping[str, Any], key: str) -> int | None:
    value = caps.get(key)
    if isinstance(value, bool) or value is None:
        if key in {"product_cct_min", "cct_min", "product_cct_max", "cct_max", "gm_min", "gm_max"}:
            nested_name = "cct" if "cct" in key else "gm"
            nested = caps.get(nested_name)
            if isinstance(nested, Mapping):
                child = "min" if key.endswith("min") else "max"
                nested_value = nested.get(child)
                if isinstance(nested_value, int) and not isinstance(nested_value, bool):
                    return nested_value
        if key == "pixel_num":
            pixels = caps.get("pixels")
            if isinstance(pixels, int) and not isinstance(pixels, bool):
                return pixels
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, float) and value.is_integer():
        return int(value)
    if isinstance(value, str) and value.strip().lstrip("-").isdigit():
        return int(value.strip())
    return None


def _integer(value: Any, name: str, minimum: int, maximum: int) -> int:
    if isinstance(value, bool):
        raise EffectError("invalid_override", f"{name} must be an integer")
    if isinstance(value, float):
        if not value.is_integer():
            raise EffectError("invalid_override", f"{name} must be an integer")
        value = int(value)
    if not isinstance(value, int):
        raise EffectError("invalid_override", f"{name} must be an integer")
    if value < minimum or value > maximum:
        raise EffectError("invalid_range", f"{name} must be {minimum}..{maximum}, got {value}")
    return value


def _state_int(state: Mapping[str, Any], *keys: str, minimum: int, maximum: int, label: str) -> int | None:
    for key in keys:
        if key not in state or state[key] is None:
            continue
        value = state[key]
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise EffectError("invalid_state", f"observed {label} is not numeric")
        if isinstance(value, float):
            if not value.is_integer():
                raise EffectError("invalid_state", f"observed {label} is not an integer")
            value = int(value)
        if value < minimum or value > maximum:
            raise EffectError("invalid_state", f"observed {label} is outside {minimum}..{maximum}")
        return value
    return None


def _override_int(overrides: Mapping[str, Any], name: str, minimum: int, maximum: int) -> int | None:
    if name not in overrides:
        return None
    return _integer(overrides[name], name, minimum, maximum)


def _support_status(effect: str, caps: Mapping[str, Any]) -> tuple[bool, str]:
    spec = _SPECS[effect]
    flag = _cap_bool(caps, spec.flag)
    if effect == "pulsing_3":
        if flag is True:
            return False, (
                "pulsing_3 is advertised but the Gen3 Pulsing SDK has only CCT/HSI/GEL "
                "methods; their public CCT unit conversion is not proven"
            )
        if flag is False:
            return False, f"fixture catalog marks pulsing_3 unsupported ({spec.flag}=0)"
        return False, f"fixture catalog does not declare pulsing_3 ({spec.flag} is absent)"
    if effect in _PIXEL_EFFECTS:
        if flag is True:
            return True, "declared"
        if flag is False:
            return False, f"fixture catalog marks {effect} unsupported ({spec.flag}=0)"
        return False, f"fixture catalog does not declare pixel effect {effect} ({spec.flag} is absent)"
    if flag is True:
        return True, "declared"
    if flag is False:
        return False, f"fixture catalog marks {effect} unsupported ({spec.flag}=0)"
    has_effect_metadata = any(str(key).startswith("systemfx_") for key in caps) or isinstance(caps.get("effects"), list)
    if spec.generation > 1 and isinstance(caps.get("effects"), list):
        base = effect[:-2] if effect.endswith("_2") else effect
        base = "fault_bulb" + base[len("fault_bulb"):] if base.startswith("fault_bulb") else base
        if base in caps["effects"]:
            return False, (
                f"fixture catalog normalized away the generation flag for {effect}; "
                f"raw {spec.flag} is required to prove generation-2 support"
            )
    if has_effect_metadata:
        return False, f"fixture catalog does not list {effect} ({spec.flag} is absent)"
    if spec.generation == 1:
        # Replacement fallback for fixtures whose imported catalog has no
        # system effect section at all (notably some Halo records).  Explicit
        # false or a catalog that lists other effects is always respected.
        return True, "undeclared first-generation fallback"
    return False, f"fixture catalog does not declare generation-2 support for {effect}"


def supported_effect_types(fixture_capabilities: Mapping[str, Any] | None = None) -> tuple[str, ...]:
    """Return protocol effect names this resolver maps and may support."""

    if fixture_capabilities is None:
        return SUPPORTED_EFFECT_TYPES
    cct_support = _cap_bool(fixture_capabilities, "cct_support")
    hsi_support = _cap_bool(fixture_capabilities, "hsi_support") is True
    result: list[str] = []
    for effect in SUPPORTED_EFFECT_TYPES:
        supported, _reason = _support_status(effect, fixture_capabilities)
        if not supported:
            continue
        variants = _SPECS[effect].variants
        if "plain" in variants:
            result.append(effect)
        elif "colorful" in variants:
            result.append(effect)
        elif "cct" in variants and cct_support is not False:
            result.append(effect)
        elif "hsi" in variants and hsi_support:
            result.append(effect)
    return tuple(result)


_OVERRIDE_RANGES: dict[str, tuple[int, int]] = {
    "intensity": RANGE_INTENSITY,
    "max_intensity": RANGE_INTENSITY,
    "min_intensity": RANGE_INTENSITY,
    "frequency": RANGE_FREQUENCY,
    "speed": RANGE_SPEED,
    "cct": RANGE_CCT,
    "gm": RANGE_GM,
    "hue": RANGE_HUE,
    "sat": RANGE_SATURATION,
    "saturation": RANGE_SATURATION,
    "trigger_mode": TRIGGER_MODE_RANGE,
    "effect_mode": RANGE_PALETTE,
    "state": RANGE_STATE,
    "cct_type": RANGE_PALETTE,
    "type": RANGE_PALETTE,
    "color": RANGE_PALETTE,
    "palette": RANGE_PALETTE,
    "decay": RANGE_DECAY,
    "min": RANGE_MIN,
    "min_brightness": RANGE_MIN_BRIGHTNESS,
    "min_gap_time": RANGE_GAP,
    "max_gap_time": RANGE_GAP,
    "min_cct": RANGE_CCT,
    "max_cct": RANGE_CCT,
    "min_hue": RANGE_HUE,
    "max_hue": RANGE_HUE,
    "duv": RANGE_DUV,
    "group": RANGE_PIXEL_GROUP,
    "direction": RANGE_PIXEL_DIRECTION,
    "length": RANGE_PIXEL_LENGTH,
    "color_number": RANGE_PIXEL_COLOR_NUMBER,
    "color_change_way": RANGE_PIXEL_COLOR_CHANGE_WAY,
}

_PIXEL_ONLY_OVERRIDES = frozenset({"group", "direction", "length", "color_number", "color_change_way"})


def _validate_overrides(overrides: Mapping[str, Any] | None, effect: str | None = None) -> dict[str, Any]:
    if overrides is None:
        return {}
    if not isinstance(overrides, Mapping):
        raise EffectError("invalid_override", "overrides must be an object")
    pixel = effect in _PIXEL_EFFECTS
    ranges = dict(_OVERRIDE_RANGES)
    if pixel:
        # The pixel widgets use a 0..100 speed slider and a 1..100 fire
        # frequency; the system effects use the smaller system ranges.
        ranges["speed"] = RANGE_PIXEL_SPEED
        if effect == "pixel_fire":
            ranges["frequency"] = RANGE_PIXEL_FIRE_FREQUENCY
    if effect in {"fault_bulb_3", "lightning_3", "tv_3"}:
        ranges["min_gap_time"] = RANGE_GEN3_GAP
        ranges["max_gap_time"] = RANGE_GEN3_GAP
    if effect == "cop_car_3":
        ranges["color"] = RANGE_GEN3_COLOR
        ranges["palette"] = RANGE_GEN3_COLOR
        ranges["type"] = RANGE_GEN3_COLOR
    result: dict[str, int] = {}
    for key, value in overrides.items():
        if not isinstance(key, str) or key not in _ALLOWED_OVERRIDES:
            raise EffectError("invalid_override", f"unknown override: {key!r}")
        if key in _PIXEL_ONLY_OVERRIDES and not pixel:
            raise EffectError("invalid_override", f"override {key!r} is only applicable to pixel effects")
        if key == "colors":
            if not pixel:
                raise EffectError("invalid_override", "colors is only applicable to pixel effects")
            if not isinstance(value, list):
                raise EffectError("invalid_override", "colors must be an array")
            result[key] = value
            continue
        minimum, maximum = ranges[key]
        result[key] = _integer(value, key, minimum, maximum)
    # Aliases are accepted but must not contradict each other.
    for left, right in (("sat", "saturation"), ("cct_type", "type"), ("cct_type", "palette"), ("color", "palette")):
        if left in result and right in result and result[left] != result[right]:
            raise EffectError("invalid_override", f"{left} and {right} disagree")
    for lower, upper in (
        ("min_gap_time", "max_gap_time"),
        ("min_cct", "max_cct"),
        ("min_hue", "max_hue"),
        ("min_intensity", "max_intensity"),
    ):
        if lower in result and upper in result and result[lower] > result[upper]:
            raise EffectError("invalid_range", f"{lower} must be <= {upper}")
    for left, right in (("intensity", "max_intensity"), ("min_brightness", "min_intensity"), ("gm", "duv")):
        if effect == "pixel_fire" and (left, right) == ("intensity", "max_intensity"):
            # For PixelFire the top-level intensity controls the base color
            # while max_intensity controls the animation envelope; they are
            # intentionally independent, not aliases.
            continue
        if left in result and right in result and result[left] != result[right]:
            raise EffectError("invalid_override", f"{left} and {right} disagree")
    return result


def _check_override_applicability(method: str, params: Mapping[str, Any], overrides: Mapping[str, int]) -> None:
    """Reject an override that this effect method would silently ignore."""

    if not overrides:
        return
    entry = _catalog_methods().get(method)
    specs = entry.get("params", []) if isinstance(entry, dict) else []
    kinds = {
        spec.get("name"): (spec.get("kind"), str(spec.get("type", "")))
        for spec in specs
        if isinstance(spec, dict) and spec.get("name")
    }
    mode_kind = kinds.get("mode", (None, ""))

    for key in overrides:
        consumed = False
        if key == "colors":
            consumed = method in set(_PIXEL_METHODS.values())
        elif key == "intensity":
            consumed = (
                "intensity" in params
                or "brightness" in params
                or method in set(_PIXEL_METHODS.values())
            )
        elif key == "max_intensity":
            consumed = (
                method == "sendWelding2ColorfulEffect" and "brightness" in params
            ) or method == "sendPixelFireEffect"
        elif key == "min_intensity":
            consumed = (
                method == "sendWelding2ColorfulEffect" and "min_brightness" in params
            ) or method == "sendPixelFireEffect"
        elif key in {"sat", "saturation"}:
            consumed = "sat" in params
        elif key == "trigger_mode":
            consumed = "mode" in params and mode_kind == ("enum", "enum:TriggerMode")
        elif key == "effect_mode":
            consumed = "mode" in params and mode_kind != ("enum", "enum:TriggerMode")
            if not consumed and method in {
                "sendPaparzzi2ColorfulEffect",
                "sendPaparzzi2CCTColorfulEffect",
                "sendPaparzzi2HSIColorfulEffect",
                "sendWelding2ColorfulEffect",
                "sendWelding2CCTColorfulEffect",
                "sendWelding2HSIColorfulEffect",
            }:
                # effect_mode selected the Paparazzi2/Welding2 variant; it is
                # not passed to the SDK method itself.
                consumed = True
        elif key in {"cct_type", "type", "color", "palette"}:
            consumed = any(name in params for name in ("cctType", "type", "color"))
            if not consumed:
                consumed = "mode" in params and mode_kind != ("enum", "enum:TriggerMode")
        elif key in {"min_gap_time", "max_gap_time"}:
            consumed = "min_gap_time" in params or "gap_time" in params
        elif key in {
            "min_cct",
            "max_cct",
            "min_hue",
            "max_hue",
            "min",
            "min_brightness",
            "decay",
            "duv",
            "state",
            "group",
            "direction",
            "length",
            "color_number",
            "color_change_way",
        }:
            consumed = key in params
        elif key in {"frequency", "speed", "cct", "hue"}:
            consumed = key in params
        elif key == "gm":
            consumed = "gm" in params or "duv" in params
        if not consumed:
            raise EffectError("invalid_override", f"override {key!r} is not applicable to {method}")


def _require_catalog_method(method: str, params: Mapping[str, Any]) -> None:
    methods = _catalog_methods()
    entry = methods.get(method)
    if not isinstance(entry, dict) or not entry.get("callable"):
        raise EffectError("unsupported_method", f"SDK catalog does not expose callable {method}")
    if entry.get("category") != "effect":
        raise EffectError("unsupported_method", f"{method} is not an SDK effect method")
    specs = entry.get("params")
    if not isinstance(specs, list):
        raise EffectError("unsupported_method", f"SDK catalog has no signature for {method}")
    allowed = {spec.get("name") for spec in specs if isinstance(spec, dict) and spec.get("name") != "address"}
    required = {
        spec.get("name")
        for spec in specs
        if isinstance(spec, dict)
        and spec.get("name") != "address"
        and spec.get("required", True)
    }
    missing = required - set(params)
    extra = set(params) - allowed
    if missing:
        raise EffectError("unsupported_method", f"{method} is missing catalog parameters: {sorted(missing)}")
    if extra:
        raise EffectError("unsupported_method", f"{method} has unknown catalog parameters: {sorted(extra)}")
    if "address" in params:
        raise EffectError("unsupported_method", "resolved params must not include address")
    for name, value in params.items():
        if isinstance(value, bool) or not isinstance(value, int):
            raise EffectError("unsupported_method", f"{method}.{name} must be an integer")
    for spec in specs:
        if not isinstance(spec, dict) or spec.get("name") not in params:
            continue
        if spec.get("kind") == "enum":
            type_name = str(spec.get("type", "")).split(":", 1)[-1]
            value = params[spec["name"]]
            if type_name == "TriggerMode" and value not in TRIGGER_MODE_VALUES:
                raise EffectError("invalid_range", f"{method}.{spec['name']} must be 0..2")


def _cct_bounds(caps: Mapping[str, Any]) -> tuple[int | None, int | None]:
    minimum = _cap_int(caps, "product_cct_min")
    maximum = _cap_int(caps, "product_cct_max")
    if minimum is None:
        minimum = _cap_int(caps, "cct_min")
    if maximum is None:
        maximum = _cap_int(caps, "cct_max")
    # Raw fixture_config descriptors store CCT bounds in hundreds of Kelvin.
    # Store-normalized capabilities are already Kelvin; only scale the raw
    # compact form.
    if minimum is not None and maximum is not None and 0 < minimum < maximum < 1000:
        minimum *= 100
        maximum *= 100
    extension_enabled = _cap_bool(caps, "cct_extension_enabled")
    if extension_enabled:
        extension_min = _cap_int(caps, "cct_extension_min")
        extension_max = _cap_int(caps, "cct_extension_max")
        if extension_min is not None:
            minimum = extension_min
        if extension_max is not None:
            maximum = extension_max
    return minimum, maximum


def _cct_value(caps: Mapping[str, Any], state: Mapping[str, Any], overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "cct", *RANGE_CCT)
    explicit = value is not None
    if value is None:
        value = _state_int(state, "cct", minimum=RANGE_CCT[0], maximum=RANGE_CCT[1], label="cct")
        explicit = value is not None
    if value is None:
        if _cap_bool(caps, "cct_support") is False:
            raise EffectError("unsupported_mode", "fixture catalog reports no CCT support")
        value = DEFAULT_CCT
    minimum, maximum = _cct_bounds(caps)
    if minimum is not None and maximum is not None and minimum > maximum:
        raise EffectError("invalid_range", f"fixture CCT bounds are inverted: {minimum}..{maximum}")
    if not explicit:
        # The app default is not a caller value: keep it inside the fixture's
        # declared range instead of rejecting every fixture whose range does
        # not contain 5600 K.  Explicit observed/override values still fail
        # loudly when out of range.
        if minimum is not None:
            value = max(value, minimum)
        if maximum is not None:
            value = min(value, maximum)
    if minimum is not None and value < minimum:
        raise EffectError("invalid_range", f"cct {value} is below fixture minimum {minimum}")
    if maximum is not None and value > maximum:
        raise EffectError("invalid_range", f"cct {value} is above fixture maximum {maximum}")
    return value


def _intensity_value(state: Mapping[str, Any], overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "intensity", *RANGE_INTENSITY)
    if value is not None:
        return value
    observed = state.get("brightness")
    if observed is not None:
        if isinstance(observed, bool) or not isinstance(observed, (int, float)):
            raise EffectError("invalid_state", "observed brightness is not numeric")
        if observed < 0 or observed > 100:
            raise EffectError("invalid_state", "observed brightness is outside 0..100")
        return int(round(float(observed) * 10))
    value = _state_int(state, "intensity", minimum=RANGE_INTENSITY[0], maximum=RANGE_INTENSITY[1], label="intensity")
    if value is not None:
        return value
    raise EffectError("missing_state", "intensity is required because observed brightness is unknown")


def _hue_value(state: Mapping[str, Any], overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "hue", *RANGE_HUE)
    if value is not None:
        return value
    value = _state_int(state, "hue", minimum=RANGE_HUE[0], maximum=RANGE_HUE[1], label="hue")
    if value is None:
        raise EffectError("missing_state", "hue is required for an HSI effect")
    return value


def _saturation_value(state: Mapping[str, Any], overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "sat", *RANGE_SATURATION)
    if value is None:
        value = _override_int(overrides, "saturation", *RANGE_SATURATION)
    if value is None:
        value = _state_int(state, "saturation", "sat", minimum=RANGE_SATURATION[0], maximum=RANGE_SATURATION[1], label="saturation")
    if value is None:
        value = DEFAULT_SATURATION
    return value


def _state_gm_flag(state: Mapping[str, Any]) -> int:
    """Return the proven gm_flag 0, or reject an explicit flag 1.

    Static inspection of every mapped first-generation CCT wrapper proves the
    gm field encoding only for gm_flag=0 (the SDK argument is divided by 10).
    gm_flag=1 selects a separate 7-bit packet encoding whose public units are
    not proven, so it is rejected rather than guessed.  A missing flag keeps the
    documented legacy default 0.
    """

    if "gm_flag" not in state or state["gm_flag"] is None:
        return 0
    value = state["gm_flag"]
    if isinstance(value, bool):
        value = int(value)
    elif isinstance(value, str) and value.strip() in {"0", "1"}:
        value = int(value.strip())
    elif not isinstance(value, int):
        raise EffectError("invalid_state", "gm_flag must be 0 or 1")
    if value == 0:
        return 0
    if value == 1:
        raise EffectError(
            "unsupported_mode",
            "gm_flag=1 selects an unproven first-generation GM encoding; only gm_flag=0 is supported",
        )
    raise EffectError("invalid_state", "gm_flag must be 0 or 1")


def _gm_values(state: Mapping[str, Any], overrides: Mapping[str, Any]) -> tuple[int, int]:
    """Return the first-generation SDK gm/gm_flag pair.

    Public GM is canonical -10..10 (telemetry raw 0..20 minus 10; 0 neutral).
    All mapped first-generation CCT wrappers divide the SDK gm argument by 10
    when gm_flag is 0, so canonical -10..10 maps to SDK 0..200 with 100 neutral:
    -10 -> 0, 0 -> 100, 2 -> 120, 10 -> 200.  A missing GM therefore uses the
    neutral SDK pair 100/0.  Out-of-range or ambiguous GM is rejected instead of
    being passed as a signed value to the SDK's unsigned field.
    """

    override = _override_int(overrides, "gm", *RANGE_FIRST_GEN_GM)
    value = override if override is not None else _state_int(
        state, "gm", minimum=RANGE_FIRST_GEN_GM[0], maximum=RANGE_FIRST_GEN_GM[1], label="gm"
    )
    canonical = 0 if value is None else int(value)
    flag = _state_gm_flag(state)
    return (canonical + 10) * 10, flag


def _sdk_first_gen_cct(public_kelvin: int) -> int:
    """Convert public Kelvin to the first-generation SDK CCT unit.

    The vendor RealBleLightControlManager was invoked offline with a fake SDK
    and recorded set_effect_lighting/set_effect_pulsing_cct cct=4300 -> SDK
    cct=430.  This conversion belongs only at the first-generation SDK call
    boundary.  Generation-2 CCT uses the separate proven /50 conversion.
    """

    return int(round(public_kelvin / 10))


def _sdk_gen2_cct(public_kelvin: int) -> int:
    """Convert public Kelvin to the proven second-generation SDK CCT unit.

    All 63 original wrappers were exercised offline: every generation-2 CCT or
    HSI cct field is divided by 50 (4300 -> 86).  Fire2/TV2 min_cct/max_cct use
    the same divisor (3000/6500 -> 60/130).
    """

    return int(round(public_kelvin / 50))


def _frequency_value(overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "frequency", *RANGE_FREQUENCY)
    return DEFAULT_FREQUENCY if value is None else value


def _speed_value(overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "speed", *RANGE_SPEED)
    return DEFAULT_SPEED if value is None else value


def _trigger_value(overrides: Mapping[str, Any], *, auto_only: bool = False, label: str = "HSI variant") -> int:
    if auto_only:
        if "trigger_mode" in overrides:
            raise EffectError(
                "invalid_override",
                f"{label} ignores trigger_mode and always uses TriggerMode.Auto (2); "
                "the trigger_mode override is not supported",
            )
        return TRIGGER_MODE_AUTO
    value = _override_int(overrides, "trigger_mode", *TRIGGER_MODE_RANGE)
    return DEFAULT_TRIGGER_MODE if value is None else value


def _effect_mode_value(overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "effect_mode", *RANGE_PALETTE)
    return DEFAULT_EFFECT_MODE if value is None else value


def _fireworks2_mode(overrides: Mapping[str, Any]) -> int:
    """Fireworks2's public type field maps to SDK mode unchanged."""

    value = _override_int(overrides, "effect_mode", *RANGE_PALETTE)
    for name in ("type", "palette", "color"):
        candidate = _override_int(overrides, name, *RANGE_PALETTE)
        if candidate is not None:
            if value is not None and value != candidate:
                raise EffectError("invalid_override", "type/effect_mode overrides disagree")
            value = candidate
    return DEFAULT_EFFECT_MODE if value is None else value


def _palette_value(overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "palette", *RANGE_PALETTE)
    for name in ("type", "cct_type", "color"):
        candidate = _override_int(overrides, name, *RANGE_PALETTE)
        if candidate is not None:
            if value is not None and value != candidate:
                raise EffectError("invalid_override", "palette/type/color overrides disagree")
            value = candidate
    return DEFAULT_PALETTE if value is None else value


def _gap_values(overrides: Mapping[str, Any]) -> tuple[int, int]:
    minimum = _override_int(overrides, "min_gap_time", *RANGE_GAP)
    maximum = _override_int(overrides, "max_gap_time", *RANGE_GAP)
    if minimum is None:
        minimum = DEFAULT_MIN_GAP_TIME
    if maximum is None:
        maximum = DEFAULT_MAX_GAP_TIME
    if minimum > maximum:
        raise EffectError("invalid_range", "min_gap_time must be <= max_gap_time")
    return minimum, maximum


def _cct_range_values(caps: Mapping[str, Any], state: Mapping[str, Any], overrides: Mapping[str, Any]) -> tuple[int, int]:
    minimum = _override_int(overrides, "min_cct", *RANGE_CCT)
    maximum = _override_int(overrides, "max_cct", *RANGE_CCT)
    observed = _state_int(state, "cct", minimum=RANGE_CCT[0], maximum=RANGE_CCT[1], label="cct")
    cap_min, cap_max = _cct_bounds(caps)
    if cap_min is not None and cap_max is not None and cap_min > cap_max:
        raise EffectError("invalid_range", f"fixture CCT bounds are inverted: {cap_min}..{cap_max}")
    if minimum is None:
        minimum = observed if observed is not None else DEFAULT_MIN_CCT
    if maximum is None:
        maximum = observed if observed is not None else DEFAULT_MAX_CCT
    if observed is None:
        # Select app defaults inside the fixture range; explicit bounds are
        # validated below and are never silently adjusted.
        if "min_cct" not in overrides and cap_min is not None:
            minimum = max(minimum, cap_min)
        if "max_cct" not in overrides and cap_max is not None:
            maximum = min(maximum, cap_max)
    if cap_min is not None and minimum < cap_min:
        raise EffectError("invalid_range", f"min_cct {minimum} is below fixture minimum {cap_min}")
    if cap_max is not None and maximum > cap_max:
        raise EffectError("invalid_range", f"max_cct {maximum} is above fixture maximum {cap_max}")
    if minimum > maximum:
        raise EffectError("invalid_range", "min_cct must be <= max_cct")
    return minimum, maximum


def _hue_range_values(state: Mapping[str, Any], overrides: Mapping[str, Any]) -> tuple[int, int]:
    minimum = _override_int(overrides, "min_hue", *RANGE_HUE)
    maximum = _override_int(overrides, "max_hue", *RANGE_HUE)
    observed = _state_int(state, "hue", minimum=RANGE_HUE[0], maximum=RANGE_HUE[1], label="hue")
    if minimum is None:
        minimum = observed if observed is not None else DEFAULT_MIN_HUE
    if maximum is None:
        maximum = observed if observed is not None else DEFAULT_MAX_HUE
    if minimum > maximum:
        raise EffectError("invalid_range", "min_hue must be <= max_hue")
    return minimum, maximum


def _duv_value(state: Mapping[str, Any], overrides: Mapping[str, Any]) -> int:
    """Second-generation CCT duv: explicit duv wins; otherwise GM maps unchanged."""

    duv = _override_int(overrides, "duv", *RANGE_DUV)
    gm = _override_int(overrides, "gm", *RANGE_GM)
    if duv is not None:
        if gm is not None and gm != duv:
            raise EffectError("invalid_override", "gm and duv disagree")
        return duv
    if gm is not None:
        return gm
    value = _state_int(state, "gm", minimum=RANGE_GM[0], maximum=RANGE_GM[1], label="gm")
    return DEFAULT_DUV if value is None else value


def _min_value(overrides: Mapping[str, Any], name: str = "min") -> int:
    value = _override_int(overrides, name, *RANGE_MIN)
    return DEFAULT_MIN if value is None else value


def _decay_value(overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "decay", *RANGE_DECAY)
    return DEFAULT_DECAY if value is None else value


def _state_value(overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "state", *RANGE_STATE)
    return DEFAULT_STATE if value is None else value


def _colorful_base_state(overrides: Mapping[str, Any]) -> int:
    """Return the vendor's Continue state for Paparazzi2/Welding2 Colorful.

    The installed application sends these base packets with
    EffectState2.Continue (3), then sends the CCT/HSI color packet with
    EffectState2.Run (1).  A single-command Colorful mapping is exactly that
    base packet, so state=3 is the proven value.  state=0 stops through the
    separate sendStopLightingEffect path and is not accepted here.
    """

    value = _override_int(overrides, "state", *RANGE_STATE)
    if value == 0:
        raise EffectError(
            "invalid_override",
            "state=0 stops the effect through sendStopLightingEffect, not through the Colorful base packet",
        )
    return EFFECT_STATE_CONTINUE


def _choose_variant(
    effect: str,
    caps: Mapping[str, Any],
    state: Mapping[str, Any],
    overrides: Mapping[str, Any] | None = None,
) -> str:
    spec = _SPECS[effect]
    variants = spec.variants
    cct_support = _cap_bool(caps, "cct_support")
    hsi_support = _cap_bool(caps, "hsi_support") is True
    observed_mode = state.get("mode")
    observed_mode = observed_mode if isinstance(observed_mode, str) else None

    # Paparazzi2 and Welding2 use the vendor's effect_mode selector:
    # 0 = CCT, 1 = HSI, 2 = the plain Colorful/base packet.  Fireworks2 uses
    # the same field as a palette index, so this selector is limited to the
    # two families whose SDK methods split on it.
    if effect in {"paparazzi_2", "welding_2"} and overrides:
        selector = _override_int(overrides, "effect_mode", *RANGE_PALETTE)
        if selector is not None:
            if selector == 2 and "colorful" in variants:
                return "colorful"
            if selector == 1:
                if hsi_support:
                    return "hsi"
                raise EffectError("unsupported_mode", f"{effect} effect_mode=1 requires HSI support")
            if selector == 0:
                if cct_support is not False:
                    return "cct"
                raise EffectError("unsupported_mode", f"{effect} effect_mode=0 requires CCT support")
            raise EffectError("unsupported_mode", f"{effect} effect_mode={selector} is not mapped")

    if "hsi" in variants and hsi_support and observed_mode == "hsi":
        return "hsi"
    if "cct" in variants and cct_support is not False and observed_mode != "hsi":
        return "cct"
    if "hsi" in variants and hsi_support:
        return "hsi"
    if "cct" in variants and cct_support is not False:
        return "cct"
    if "colorful" in variants:
        return "colorful"
    if "plain" in variants:
        return "plain"
    if "hsi" in variants:
        raise EffectError("unsupported_mode", f"{effect} requires HSI support, which the fixture catalog does not declare")
    if "cct" in variants:
        raise EffectError("unsupported_mode", f"{effect} requires CCT support, which the fixture catalog reports as unavailable")
    raise EffectError("unsupported_mode", f"{effect} has no usable mode for this fixture")


def _method_for(effect: str, variant: str) -> str:
    spec = _SPECS[effect]
    table = _FIRST_METHODS if spec.generation == 1 else _SECOND_METHODS
    method = table.get(spec.family, {}).get(variant)
    if method is None:
        raise EffectError("unsupported_mode", f"{effect} variant {variant} is not mapped")
    return method


def _first_gen_params(effect: str, variant: str, caps: Mapping[str, Any], state: Mapping[str, Any], overrides: Mapping[str, Any]) -> dict[str, int]:
    intensity = _intensity_value(state, overrides)
    frequency = _frequency_value(overrides)
    family = _SPECS[effect].family

    if family == "paparazzi":
        cct = _cct_value(caps, state, overrides)
        gm, gm_flag = _gm_values(state, overrides)
        return {
            "intensity": intensity,
            "cct": _sdk_first_gen_cct(cct),
            "gm": gm,
            "gm_flag": gm_flag,
            "frequency": frequency,
        }
    if family == "fireworks":
        return {"intensity": intensity, "frequency": frequency, "type": _palette_value(overrides)}
    if family == "fault_bulb":
        speed = _speed_value(overrides)
        if variant == "hsi":
            return {
                "intensity": intensity,
                "frequency": frequency,
                "hue": _hue_value(state, overrides),
                "sat": _saturation_value(state, overrides),
                "mode": _trigger_value(overrides, auto_only=True, label="fault_bulb HSI"),
                "speed": speed,
            }
        cct = _cct_value(caps, state, overrides)
        gm, gm_flag = _gm_values(state, overrides)
        return {
            "intensity": intensity,
            "cct": _sdk_first_gen_cct(cct),
            "gm": gm,
            "gm_flag": gm_flag,
            "frequency": frequency,
            "speed": speed,
        }
    if family == "lightning":
        cct = _cct_value(caps, state, overrides)
        gm, gm_flag = _gm_values(state, overrides)
        return {
            "intensity": intensity,
            "cct": _sdk_first_gen_cct(cct),
            "gm": gm,
            "gm_flag": gm_flag,
            "frequency": frequency,
            "speed": _speed_value(overrides),
            "mode": _trigger_value(overrides),
        }
    if family == "tv":
        return {"intensity": intensity, "cctType": _palette_value(overrides), "frequency": frequency}
    if family == "pulsing":
        speed = _speed_value(overrides)
        if variant == "hsi":
            return {
                "intensity": intensity,
                "frequency": frequency,
                "hue": _hue_value(state, overrides),
                "sat": _saturation_value(state, overrides),
                "mode": _trigger_value(overrides, auto_only=True, label="pulsing HSI"),
                "speed": speed,
            }
        cct = _cct_value(caps, state, overrides)
        gm, gm_flag = _gm_values(state, overrides)
        return {
            "intensity": intensity,
            "cct": _sdk_first_gen_cct(cct),
            "gm": gm,
            "gm_flag": gm_flag,
            "frequency": frequency,
            "speed": speed,
        }
    if family in {"strobe", "explosion"}:
        if variant == "hsi":
            mode = (
                _trigger_value(overrides, auto_only=True, label="strobe HSI")
                if family == "strobe"
                else _trigger_value(overrides)
            )
            return {
                "intensity": intensity,
                "frequency": frequency,
                "hue": _hue_value(state, overrides),
                "sat": _saturation_value(state, overrides),
                "mode": mode,
            }
        cct = _cct_value(caps, state, overrides)
        gm, gm_flag = _gm_values(state, overrides)
        return {
            "intensity": intensity,
            "cct": _sdk_first_gen_cct(cct),
            "gm": gm,
            "gm_flag": gm_flag,
            "frequency": frequency,
        }
    if family == "club_lights":
        return {"intensity": intensity, "frequency": frequency, "color": _palette_value(overrides)}
    if family == "candle":
        return {"intensity": intensity, "cctType": _palette_value(overrides), "frequency": frequency}
    if family == "fire":
        return {"intensity": intensity, "cctType": _palette_value(overrides), "frequency": frequency}
    if family == "welding":
        minimum = _min_value(overrides)
        if variant == "hsi":
            return {
                "intensity": intensity,
                "frequency": frequency,
                "hue": _hue_value(state, overrides),
                "sat": _saturation_value(state, overrides),
                "mode": _trigger_value(overrides, auto_only=True, label="welding HSI"),
                "min": minimum,
            }
        cct = _cct_value(caps, state, overrides)
        gm, gm_flag = _gm_values(state, overrides)
        return {
            "intensity": intensity,
            "cct": _sdk_first_gen_cct(cct),
            "gm": gm,
            "gm_flag": gm_flag,
            "frequency": frequency,
            "min": minimum,
        }
    if family == "cop_car":
        return {"intensity": intensity, "color": _palette_value(overrides), "frequency": frequency}
    if family == "color_chase":
        return {"intensity": intensity, "frequency": frequency, "sat": _saturation_value(state, overrides)}
    if family == "party_lights":
        return {"intensity": intensity, "frequency": frequency, "sat": _saturation_value(state, overrides)}
    raise EffectError("unsupported_method", f"no first-generation parameter builder for {effect}")


def _second_gen_params(effect: str, variant: str, caps: Mapping[str, Any], state: Mapping[str, Any], overrides: Mapping[str, Any]) -> dict[str, int]:
    family = _SPECS[effect].family
    max_intensity = _override_int(overrides, "max_intensity", *RANGE_INTENSITY)
    min_intensity = _override_int(overrides, "min_intensity", *RANGE_INTENSITY)
    welding_colorful = family == "welding_2" and variant == "colorful"
    if max_intensity is not None and not welding_colorful:
        raise EffectError("invalid_override", "max_intensity is only applicable to welding_2 Colorful")
    if min_intensity is not None and not welding_colorful:
        raise EffectError("invalid_override", "min_intensity is only applicable to welding_2 Colorful")
    if max_intensity is not None and "intensity" in overrides and overrides["intensity"] != max_intensity:
        raise EffectError("invalid_override", "intensity and max_intensity disagree")
    if min_intensity is not None and "min_brightness" in overrides and overrides["min_brightness"] != min_intensity:
        raise EffectError("invalid_override", "min_brightness and min_intensity disagree")

    if welding_colorful and max_intensity is not None:
        brightness = max_intensity
    else:
        brightness = _intensity_value(state, overrides)
    frequency = _frequency_value(overrides)
    speed = _speed_value(overrides)
    state_value = _state_value(overrides)

    if family == "paparazzi_2":
        if variant == "colorful":
            gap_min, gap_max = _gap_values(overrides)
            return {
                # Paparazzi2's Colorful packet is the vendor's base
                # (Continue=3) packet, not the final Run packet.
                "state": _colorful_base_state(overrides),
                "brightness": brightness,
                "gap_time": gap_max,
                "min_gap_time": gap_min,
            }
        if variant == "hsi":
            return {
                "state": state_value,
                "hue": _hue_value(state, overrides),
                "sat": _saturation_value(state, overrides),
                "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
            }
        return {
            "state": state_value,
            "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
            "duv": _duv_value(state, overrides),
        }
    if family == "fireworks_2":
        gap_min, gap_max = _gap_values(overrides)
        return {
            "state": state_value,
            "brightness": brightness,
            # Public max_gap_time maps to SDK gap_time; type maps to SDK mode.
            "gap_time": gap_max,
            "min_gap_time": gap_min,
            "mode": _fireworks2_mode(overrides),
        }
    if family in {"fault_bulb_2", "lightning_2", "pulsing_2"}:
        if variant == "hsi":
            return {
                "state": state_value,
                "brightness": brightness,
                "speed": speed,
                "frequency": frequency,
                "hue": _hue_value(state, overrides),
                "sat": _saturation_value(state, overrides),
                "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
            }
        return {
            "state": state_value,
            "brightness": brightness,
            "speed": speed,
            "frequency": frequency,
            "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
            "duv": _duv_value(state, overrides),
        }
    if family in {"tv_2", "fire_2"}:
        if variant == "hsi":
            min_hue, max_hue = _hue_range_values(state, overrides)
            return {
                "state": state_value,
                "brightness": brightness,
                "speed": speed,
                "max_hue": max_hue,
                "min_hue": min_hue,
                "sat": _saturation_value(state, overrides),
                "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
            }
        min_cct, max_cct = _cct_range_values(caps, state, overrides)
        return {
            "state": state_value,
            "brightness": brightness,
            "speed": speed,
            # SDK parameter order is max then min; dict names preserve that.
            "max_cct": _sdk_gen2_cct(max_cct),
            "min_cct": _sdk_gen2_cct(min_cct),
            "duv": _duv_value(state, overrides),
        }
    if family in {"strobe_2", "explosion_2"}:
        if variant == "hsi":
            result = {
                "state": state_value,
                "brightness": brightness,
                "hue": _hue_value(state, overrides),
                "sat": _saturation_value(state, overrides),
                "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
            }
        else:
            result = {
                "state": state_value,
                "brightness": brightness,
                "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
                "duv": _duv_value(state, overrides),
            }
        if family == "strobe_2":
            result["speed"] = speed
        else:
            result["decay"] = _decay_value(overrides)
        return result
    if family == "welding_2":
        if variant == "colorful":
            minimum = min_intensity if min_intensity is not None else _min_value(overrides, "min_brightness")
            # Provider order is max_intensity before min_intensity.  Welding2's
            # Colorful packet is the vendor's base (Continue=3) packet; CCT/HSI
            # send this base first and then their own Run packet.
            return {
                "state": _colorful_base_state(overrides),
                "brightness": brightness,
                "min_brightness": minimum,
                "frequency": frequency,
            }
        if variant == "hsi":
            return {
                "state": state_value,
                "hue": _hue_value(state, overrides),
                "sat": _saturation_value(state, overrides),
                "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
            }
        return {
            "state": state_value,
            "cct": _sdk_gen2_cct(_cct_value(caps, state, overrides)),
            "duv": _duv_value(state, overrides),
        }
    if family == "cop_car_2":
        return {
            "state": state_value,
            "brightness": brightness,
            "frequency": frequency,
            "color": _palette_value(overrides),
        }
    if family == "party_lights_2":
        return {
            "state": state_value,
            "brightness": brightness,
            # PartyLights2 is the one HSI-style payload whose SDK sat is x10.
            "sat": _saturation_value(state, overrides) * 10,
            "speed": speed,
        }
    raise EffectError("unsupported_method", f"no second-generation parameter builder for {effect}")


def _gen3_gap_values(overrides: Mapping[str, Any]) -> tuple[int, int]:
    minimum = _override_int(overrides, "min_gap_time", *RANGE_GEN3_GAP)
    maximum = _override_int(overrides, "max_gap_time", *RANGE_GEN3_GAP)
    if minimum is None:
        minimum = DEFAULT_GEN3_MIN_GAP
    if maximum is None:
        maximum = DEFAULT_GEN3_MAX_GAP
    if minimum > maximum:
        raise EffectError("invalid_range", "min_gap_time must be <= max_gap_time")
    return minimum, maximum


def _gen3_color_value(overrides: Mapping[str, Any]) -> int:
    value = _override_int(overrides, "color", *RANGE_GEN3_COLOR)
    for name in ("palette", "type"):
        candidate = _override_int(overrides, name, *RANGE_GEN3_COLOR)
        if candidate is not None:
            if value is not None and value != candidate:
                raise EffectError("invalid_override", "color/palette/type overrides disagree")
            value = candidate
    return DEFAULT_GEN3_COLOR if value is None else value


def _gen3_params(effect: str, caps: Mapping[str, Any], state: Mapping[str, Any], overrides: Mapping[str, Any]) -> dict[str, int]:
    state_value = _state_value(overrides)
    brightness = _intensity_value(state, overrides)

    if effect == "cop_car_3":
        frequency = _override_int(overrides, "frequency", *RANGE_FREQUENCY)
        return {
            "state": state_value,
            "brightness": brightness,
            "frequency": DEFAULT_GEN3_FREQUENCY if frequency is None else frequency,
            "color": _gen3_color_value(overrides),
        }

    if effect == "fire_3":
        frequency = _override_int(overrides, "frequency", *RANGE_FREQUENCY)
        return {
            "state": state_value,
            "brightness": brightness,
            "frequency": DEFAULT_GEN3_FREQUENCY if frequency is None else frequency,
        }

    if effect in {"fault_bulb_3", "lightning_3", "tv_3"}:
        gap_min, gap_max = _gen3_gap_values(overrides)
        return {
            "state": state_value,
            "brightness": brightness,
            "gap_time": gap_max,
            "min_gap_time": gap_min,
        }

    raise EffectError("unsupported_method", f"no Gen3 parameter builder for {effect}")


def _pixel_state(overrides: Mapping[str, Any]) -> int:
    """Validate the public start/stop flag and return the SDK RunLoop state.

    The installed application's pixel animation methods always receive
    EffectState2.RunLoop (2).  Stop uses a separate sendStopLightingEffect
    call, so state=0 is not representable through these methods.
    """

    value = _override_int(overrides, "state", *RANGE_STATE)
    if value == 0:
        raise EffectError(
            "invalid_override",
            "state=0 stops the effect through sendStopLightingEffect, not through a pixel animation method",
        )
    return EFFECT_STATE_RUN_LOOP


def _pixel_params(effect: str, state: Mapping[str, Any], overrides: Mapping[str, Any]) -> dict[str, int]:
    state_value = _pixel_state(overrides)

    if effect in _PIXEL_CHASE_NUMBER:
        group = _override_int(overrides, "group", *RANGE_PIXEL_GROUP)
        direction = _override_int(overrides, "direction", *RANGE_PIXEL_DIRECTION)
        length = _override_int(overrides, "length", *RANGE_PIXEL_LENGTH)
        speed = _override_int(overrides, "speed", *RANGE_PIXEL_SPEED)
        return {
            "state": state_value,
            "number": _PIXEL_CHASE_NUMBER[effect],
            "group": DEFAULT_PIXEL_GROUP if group is None else group,
            "direction": DEFAULT_PIXEL_DIRECTION if direction is None else direction,
            "length": DEFAULT_PIXEL_LENGTH if length is None else length,
            "speed": DEFAULT_PIXEL_CHASE_SPEED if speed is None else speed,
        }

    if effect == "pixel_fire":
        frequency = _override_int(overrides, "frequency", *RANGE_PIXEL_FIRE_FREQUENCY)
        direction = _override_int(overrides, "direction", *RANGE_PIXEL_BINARY_DIRECTION)
        return {
            "state": state_value,
            "frequency": DEFAULT_PIXEL_FIRE_FREQUENCY if frequency is None else frequency,
            "direction": DEFAULT_PIXEL_FIRE_DIRECTION if direction is None else direction,
        }

    if effect == "color_cycle":
        color_number = _override_int(overrides, "color_number", *RANGE_PIXEL_COLOR_NUMBER)
        speed = _override_int(overrides, "speed", *RANGE_PIXEL_SPEED)
        direction = _override_int(overrides, "direction", *RANGE_PIXEL_BINARY_DIRECTION)
        change_way = _override_int(overrides, "color_change_way", *RANGE_PIXEL_COLOR_CHANGE_WAY)
        return {
            "state": state_value,
            "color_number": DEFAULT_PIXEL_COLOR_NUMBER if color_number is None else color_number,
            "speed": DEFAULT_PIXEL_CYCLE_SPEED if speed is None else speed,
            "direction": DEFAULT_PIXEL_DIRECTION if direction is None else direction,
            "color_change_way": DEFAULT_PIXEL_COLOR_CHANGE_WAY if change_way is None else change_way,
        }

    if effect == "color_fade":
        color_number = _override_int(overrides, "color_number", *RANGE_PIXEL_COLOR_NUMBER)
        speed = _override_int(overrides, "speed", *RANGE_PIXEL_SPEED)
        direction = _override_int(overrides, "direction", *RANGE_PIXEL_BINARY_DIRECTION)
        return {
            "state": state_value,
            "color_number": DEFAULT_PIXEL_COLOR_NUMBER if color_number is None else color_number,
            "speed": DEFAULT_PIXEL_FADE_SPEED if speed is None else speed,
            "direction": DEFAULT_PIXEL_DIRECTION if direction is None else direction,
        }

    if effect == "rainbow":
        brightness = _intensity_value(state, overrides)
        speed = _override_int(overrides, "speed", *RANGE_PIXEL_SPEED)
        direction = _override_int(overrides, "direction", *RANGE_PIXEL_BINARY_DIRECTION)
        return {
            "state": state_value,
            "brightness": brightness,
            "speed": DEFAULT_PIXEL_RAINBOW_SPEED if speed is None else speed,
            "direction": DEFAULT_PIXEL_DIRECTION if direction is None else direction,
        }

    raise EffectError("unsupported_method", f"no pixel parameter builder for {effect}")


def resolve_effect(
    effect_type: str,
    fixture_capabilities: Mapping[str, Any] | None,
    observed_state: Mapping[str, Any] | None,
    overrides: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """Resolve a protocol effect to one SDK method and validated parameters.

    For effects whose vendor implementation is an ordered packet sequence this
    returns the final command only; use resolve_effect_commands() for the full
    sequence.  Raises EffectError for unknown/unsupported effects, unsupported
    generations or modes, missing required observed state, and invalid
    overrides.  It never clamps a caller value and never calls hardware.
    """

    if not isinstance(effect_type, str) or not effect_type.strip():
        raise EffectError("invalid_override", "effect_type must be a non-empty string")
    try:
        effect = normalize_effect_type(effect_type)
    except Exception as exc:
        raise EffectError("unsupported_effect", f"unknown effect_type: {effect_type!r}") from exc
    if effect.startswith("send"):
        raise EffectError("unsupported_effect", "effect_type must be a protocol name, not an SDK method")
    if effect not in _SPECS:
        if effect in EFFECT_TYPES:
            raise EffectError("unsupported_effect", f"{effect} is a protocol effect that this resolver does not map")
        raise EffectError("unsupported_effect", f"unknown effect_type: {effect_type!r}")

    caps: Mapping[str, Any] = fixture_capabilities if isinstance(fixture_capabilities, Mapping) else {}
    state: Mapping[str, Any] = observed_state if isinstance(observed_state, Mapping) else {}
    overrides_map = _validate_overrides(overrides, effect)

    supported, reason = _support_status(effect, caps)
    if not supported:
        raise EffectError("unsupported_generation" if effect.endswith("_2") else "unsupported_effect", reason)

    if effect in _GEN3_METHODS:
        method = _GEN3_METHODS[effect]
        params = _gen3_params(effect, caps, state, overrides_map)
        _require_catalog_method(method, params)
        _check_override_applicability(method, params, overrides_map)
        return {"method": method, "params": params}

    if effect in _PIXEL_EFFECTS:
        if effect == "rainbow" and "colors" in overrides_map:
            raise EffectError("invalid_override", "rainbow does not accept a colors array")
        if "colors" in overrides_map:
            count = _pixel_required_color_count(effect, overrides_map)
            try:
                palette_intensity = _intensity_value(state, overrides_map)
            except EffectError:
                palette_intensity = None
            _validate_palette_colors(
                overrides_map["colors"], effect, caps, state, palette_intensity, count
            )
        method = _PIXEL_METHODS[effect]
        params = _pixel_params(effect, state, overrides_map)
        _require_catalog_method(method, params)
        _check_override_applicability(method, params, overrides_map)
        return {"method": method, "params": params}

    variant = _choose_variant(effect, caps, state, overrides_map)
    selector = overrides_map.get("effect_mode")
    if effect == "welding_2" and ("max_intensity" in overrides_map or "min_intensity" in overrides_map):
        # max_intensity/min_intensity exist only on WeldingFirst2 Colorful.
        # Supplying either is an explicit request for that variant; an explicit
        # effect_mode that names a different variant is contradictory.
        if selector is not None and selector != 2:
            raise EffectError("invalid_override", "max_intensity/min_intensity require welding_2 effect_mode=2 (Colorful)")
        variant = "colorful"
    if effect == "paparazzi_2" and ("min_gap_time" in overrides_map or "max_gap_time" in overrides_map):
        # The gap fields exist only on Paparazzi2 Colorful.  Supplying either
        # is an explicit request for that variant, matching the vendor's
        # paparazzi_first2 base packet.
        if selector is not None and selector != 2:
            raise EffectError("invalid_override", "min_gap_time/max_gap_time require paparazzi_2 effect_mode=2 (Colorful)")
        variant = "colorful"
    method = _method_for(effect, variant)
    if _SPECS[effect].generation == 1:
        params = _first_gen_params(effect, variant, caps, state, overrides_map)
    else:
        params = _second_gen_params(effect, variant, caps, state, overrides_map)
    _require_catalog_method(method, params)
    _check_override_applicability(method, params, overrides_map)
    return {"method": method, "params": params}


def _pixel_required_color_count(effect: str, overrides: Mapping[str, Any]) -> int:
    if effect in _PIXEL_CHASE_NUMBER:
        return _PIXEL_CHASE_NUMBER[effect] + 1
    if effect == "pixel_fire":
        return 2
    if effect in {"color_cycle", "color_fade"}:
        value = _override_int(overrides, "color_number", *RANGE_PIXEL_COLOR_NUMBER)
        return DEFAULT_PIXEL_COLOR_NUMBER if value is None else value
    return 0


def _pixel_mode_supported(mode: int, caps: Mapping[str, Any]) -> bool:
    if mode == 0:
        return _cap_bool(caps, "cct_support") is True
    if mode == 1:
        return _cap_bool(caps, "hsi_support") is True
    return True


def _default_pixel_palette(
    effect: str,
    caps: Mapping[str, Any],
    intensity: int,
    count: int,
) -> list[dict[str, int]]:
    source = _VENDOR_PIXEL_PALETTES.get(effect)
    if source is None or count <= 0 or count > len(source):
        raise EffectError("unsupported_mode", f"no vendor pixel palette for {effect} with {count} colors")
    hsi = _cap_bool(caps, "hsi_support") is True
    cct = _cap_bool(caps, "cct_support") is True
    result: list[dict[str, int]] = []
    for entry in source[:count]:
        mode = entry["effect_mode"]
        if not (hsi and cct):
            if hsi:
                mode = 1
            elif cct:
                mode = 0
            else:
                mode = 2
        result.append(dict(entry, effect_mode=mode, intensity=intensity))
    return result


def _validate_palette_colors(
    raw: Any,
    effect: str,
    caps: Mapping[str, Any],
    state: Mapping[str, Any],
    intensity: int | None,
    count: int,
) -> list[dict[str, int]]:
    if effect == "rainbow":
        raise EffectError("invalid_override", "rainbow does not accept a colors array")
    if not isinstance(raw, list):
        raise EffectError("invalid_override", "colors must be an array")
    if len(raw) != count:
        raise EffectError(
            "invalid_range",
            f"colors must contain exactly {count} entries for {effect}, got {len(raw)}",
        )
    if len(raw) > 10:
        raise EffectError("invalid_range", "colors accepts at most 10 entries")

    try:
        observed_cct = _state_int(state, "cct", minimum=RANGE_CCT[0], maximum=RANGE_CCT[1], label="cct")
    except EffectError:
        observed_cct = None
    result: list[dict[str, int]] = []
    for index, entry in enumerate(raw):
        if not isinstance(entry, Mapping):
            raise EffectError("invalid_override", f"colors[{index}] must be an object")
        if any(not isinstance(key, str) for key in entry):
            raise EffectError("invalid_override", f"colors[{index}] keys must be strings")
        unknown = set(entry) - _PIXEL_COLOR_FIELDS
        if unknown:
            raise EffectError("invalid_override", f"colors[{index}] has unknown fields: {sorted(unknown)}")
        for field, bounds in (
            ("intensity", RANGE_INTENSITY),
            ("hue", RANGE_HUE),
            ("sat", RANGE_SATURATION),
            ("cct", RANGE_CCT),
            ("gm", RANGE_GM),
            ("gm_percent", RANGE_GM),
            ("hsi_cct", RANGE_CCT),
        ):
            if field in entry:
                _integer(entry[field], f"colors[{index}].{field}", *bounds)
        if "effect_mode" not in entry:
            raise EffectError("invalid_override", f"colors[{index}].effect_mode is required")
        mode = _integer(entry["effect_mode"], f"colors[{index}].effect_mode", 0, 2)
        if not _pixel_mode_supported(mode, caps):
            raise EffectError(
                "unsupported_mode",
                f"colors[{index}].effect_mode={mode} is not supported by the fixture catalog",
            )

        if "intensity" in entry:
            color_intensity = _integer(entry["intensity"], f"colors[{index}].intensity", *RANGE_INTENSITY)
        elif intensity is not None:
            color_intensity = intensity
        else:
            raise EffectError(
                "missing_state",
                f"colors[{index}].intensity is required because observed brightness is unknown",
            )

        if mode == 0:
            if "cct" not in entry:
                raise EffectError("invalid_override", f"colors[{index}].cct is required for effect_mode=0")
            cct = _integer(entry["cct"], f"colors[{index}].cct", *RANGE_CCT)
            if "gm" in entry and "gm_percent" in entry:
                raise EffectError(
                    "invalid_override",
                    f"colors[{index}] must not mix gm and gm_percent",
                )
            if "gm_percent" in entry:
                percent = _integer(entry["gm_percent"], f"colors[{index}].gm_percent", *RANGE_GM)
                raw_gm = PIXEL_CCT_GM_NEUTRAL + percent
            else:
                public_gm = _integer(entry.get("gm", 0), f"colors[{index}].gm", *RANGE_GM)
                if public_gm != 0:
                    raise EffectError(
                        "invalid_override",
                        f"colors[{index}].gm={public_gm} is non-neutral; use gm_percent for "
                        "percent tint or gm=0 for neutral. The pixel CCT packet uses the "
                        "vendor's raw internal 0..200 scale (100 neutral).",
                    )
                raw_gm = PIXEL_CCT_GM_NEUTRAL
            result.append(
                {
                    "effect_mode": 0,
                    "intensity": color_intensity,
                    "hue": 0,
                    "sat": 0,
                    "cct": cct,
                    "gm": raw_gm,
                    "hsi_cct": cct,
                }
            )
        elif mode == 1:
            if "hue" not in entry:
                raise EffectError("invalid_override", f"colors[{index}].hue is required for effect_mode=1")
            hue = _integer(entry["hue"], f"colors[{index}].hue", *RANGE_HUE)
            sat = _integer(entry.get("sat", 100), f"colors[{index}].sat", *RANGE_SATURATION)
            default_cct = observed_cct if observed_cct is not None else 5600
            hsi_cct = _integer(entry.get("hsi_cct", default_cct), f"colors[{index}].hsi_cct", *RANGE_CCT)
            result.append(
                {
                    "effect_mode": 1,
                    "intensity": color_intensity,
                    "hue": hue,
                    "sat": sat,
                    "cct": hsi_cct,
                    "gm": 0,
                    "hsi_cct": hsi_cct,
                }
            )
        else:
            result.append(
                {
                    "effect_mode": 2,
                    "intensity": color_intensity,
                    "hue": 0,
                    "sat": 0,
                    "cct": observed_cct if observed_cct is not None else 5600,
                    "gm": 0,
                    "hsi_cct": observed_cct if observed_cct is not None else 5600,
                }
            )
    return result


def _pixel_color_packet(effect: str, serial: int, number: int, color: Mapping[str, int]) -> dict[str, Any]:
    mode = color["effect_mode"]
    if effect in _PIXEL_CHASE_NUMBER:
        prefix = "sendPixelColorChase"
        params: dict[str, int] = {
            "state": EFFECT_STATE_CONTINUE,
            "number": number,
            "serial": serial,
            "brightness": color["intensity"],
        }
    elif effect == "color_cycle":
        prefix = "sendPixelColorCycle"
        params = {
            "state": EFFECT_STATE_CONTINUE,
            "serial": serial,
            "brightness": color["intensity"],
        }
    elif effect == "color_fade":
        prefix = "sendPixelColorFade"
        params = {
            "state": EFFECT_STATE_CONTINUE,
            "serial": serial,
            "brightness": color["intensity"],
        }
    else:
        raise EffectError("unsupported_method", f"no pixel color packet builder for {effect}")

    if mode == 0:
        method = prefix + "CCTEffect"
        params["cct"] = _sdk_gen2_cct(color["cct"])
        params["gm"] = color["gm"]
    elif mode == 1:
        method = prefix + "HSIEffect"
        params["hue"] = color["hue"]
        params["sat"] = color["sat"]
        params["cct"] = _sdk_gen2_cct(color["hsi_cct"])
    else:
        method = prefix + "BlackEffect"
    return {"method": method, "params": params}


def _pixel_fire_base_packet(color: Mapping[str, int]) -> dict[str, Any]:
    mode = color["effect_mode"]
    params: dict[str, int] = {"state": EFFECT_STATE_CONTINUE, "brightness": color["intensity"]}
    if mode == 0:
        method = "sendPixelFireBaseCCTEffect"
        params["cct"] = _sdk_gen2_cct(color["cct"])
        params["gm"] = color["gm"]
    elif mode == 1:
        method = "sendPixelFireBaseHSIEffect"
        params["hue"] = color["hue"]
        params["sat"] = color["sat"]
        params["cct"] = _sdk_gen2_cct(color["hsi_cct"])
    else:
        method = "sendPixelFireBaseBlackEffect"
    return {"method": method, "params": params}


def _pixel_fire_envelope(
    state: Mapping[str, Any],
    overrides: Mapping[str, Any],
    top_intensity: int | None,
) -> tuple[int, int]:
    """Resolve the PixelFire min/max envelope on the absolute 0..1000 scale.

    The vendor model's 180/500 defaults are absolute packet intensities; its
    manager passes them through without scaling by the effect intensity.  An
    implicit envelope is therefore scaled to the observed/caller top-level
    intensity so selecting the effect cannot raise the brightness ceiling
    above the current target.  Explicit min_intensity/max_intensity remain
    caller intent and are only range/order validated.
    """

    minimum = _override_int(overrides, "min_intensity", *RANGE_INTENSITY)
    maximum = _override_int(overrides, "max_intensity", *RANGE_INTENSITY)
    if maximum is None:
        if top_intensity is None:
            top_intensity = _intensity_value(state, overrides)
        maximum = top_intensity
    if minimum is None:
        minimum = int(round(maximum * DEFAULT_PIXEL_FIRE_MIN / DEFAULT_PIXEL_FIRE_MAX))
    if minimum > maximum:
        raise EffectError(
            "invalid_range",
            f"min_intensity must be <= max_intensity for pixel_fire, got {minimum}..{maximum}",
        )
    return minimum, maximum


def _pixel_fire_packet(
    color: Mapping[str, int],
    min_brightness: int,
    max_brightness: int,
) -> dict[str, Any]:
    mode = color["effect_mode"]
    params: dict[str, int] = {
        "state": EFFECT_STATE_CONTINUE,
        "min_brightness": min_brightness,
        "max_brightness": max_brightness,
    }
    if mode == 0:
        method = "sendPixelFireCCTEffect"
        params["cct"] = _sdk_gen2_cct(color["cct"])
        params["gm"] = color["gm"]
    elif mode == 1:
        method = "sendPixelFireHSIEffect"
        params["hue"] = color["hue"]
        params["sat"] = color["sat"]
        params["cct"] = _sdk_gen2_cct(color["hsi_cct"])
    else:
        method = "sendPixelFireBlackEffect"
    return {"method": method, "params": params}


def _pixel_commands(
    effect: str,
    caps: Mapping[str, Any],
    state: Mapping[str, Any],
    overrides: Mapping[str, Any],
) -> list[dict[str, Any]]:
    plan = resolve_effect(effect, caps, state, overrides)
    if effect == "rainbow":
        return [plan]

    count = _pixel_required_color_count(effect, overrides)
    colors_override = overrides.get("colors")
    if colors_override is not None:
        try:
            intensity = _intensity_value(state, overrides)
        except EffectError:
            intensity = None
        colors = _validate_palette_colors(colors_override, effect, caps, state, intensity, count)
    else:
        intensity = _intensity_value(state, overrides)
        colors = _default_pixel_palette(effect, caps, intensity, count)

    commands: list[dict[str, Any]] = []
    if effect in _PIXEL_CHASE_NUMBER:
        number = _PIXEL_CHASE_NUMBER[effect]
        for serial, color in enumerate(colors):
            commands.append(_pixel_color_packet(effect, serial, number, color))
    elif effect == "pixel_fire":
        min_brightness, max_brightness = _pixel_fire_envelope(state, overrides, intensity)
        commands.append(_pixel_fire_base_packet(colors[0]))
        commands.append(_pixel_fire_packet(colors[1], min_brightness, max_brightness))
    elif effect in {"color_cycle", "color_fade"}:
        for serial, color in enumerate(colors):
            commands.append(_pixel_color_packet(effect, serial, count, color))
    else:
        raise EffectError("unsupported_method", f"no pixel command builder for {effect}")

    commands.append(plan)
    for command in commands:
        _require_catalog_method(command["method"], command["params"])
    return commands


def resolve_effect_commands(
    effect_type: str,
    fixture_capabilities: Mapping[str, Any] | None,
    observed_state: Mapping[str, Any] | None,
    overrides: Mapping[str, Any] | None = None,
) -> list[dict[str, Any]]:
    """Resolve a protocol effect to the vendor's ordered SDK command list.

    Most effects return one command.  Pixel families program their palette
    packets first (EffectState2.Continue) and then the plain animation packet
    (EffectState2.RunLoop).  Paparazzi2 and Welding2 CCT/HSI send the
    Colorful base packet first and then their CCT/HSI packet.
    """

    if not isinstance(effect_type, str) or not effect_type.strip():
        raise EffectError("invalid_override", "effect_type must be a non-empty string")
    try:
        effect = normalize_effect_type(effect_type)
    except Exception as exc:
        raise EffectError("unsupported_effect", f"unknown effect_type: {effect_type!r}") from exc
    if effect.startswith("send"):
        raise EffectError("unsupported_effect", "effect_type must be a protocol name, not an SDK method")
    if effect not in _SPECS:
        raise EffectError("unsupported_effect", f"unknown effect_type: {effect_type!r}")

    caps: Mapping[str, Any] = fixture_capabilities if isinstance(fixture_capabilities, Mapping) else {}
    state: Mapping[str, Any] = observed_state if isinstance(observed_state, Mapping) else {}
    overrides_map = _validate_overrides(overrides, effect)

    if effect in _PIXEL_EFFECTS:
        return _pixel_commands(effect, caps, state, overrides_map)

    plan = resolve_effect(effect, caps, state, overrides_map)
    if effect in {"paparazzi_2", "welding_2"} and plan["method"] in {
        "sendPaparzzi2CCTColorfulEffect",
        "sendPaparzzi2HSIColorfulEffect",
        "sendWelding2CCTColorfulEffect",
        "sendWelding2HSIColorfulEffect",
    }:
        base_method = _method_for(effect, "colorful")
        base_params = _second_gen_params(effect, "colorful", caps, state, overrides_map)
        base_params["state"] = EFFECT_STATE_CONTINUE
        _require_catalog_method(base_method, base_params)
        return [{"method": base_method, "params": base_params}, plan]
    return [plan]
