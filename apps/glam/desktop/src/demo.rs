//! Explicit demonstration data. This module is only reachable with --demo; normal launches
//! never construct these fixtures and never present them as hardware. `web` is rune.recipes'
//! start: simulated lights (`sim.rs`), named so in the window.

use serde_json::{Value, json};

use crate::app::App;

/// The window as rune.recipes shows it: its still (`--demo --scene web`) and the live
/// instance's first frame (`web.rs`), on simulated lights with the key light selected.
pub fn web(s: &mut App) {
    s.start_simulated();
    s.select_target("key-good-side".into());
}

pub fn snapshot() -> Value {
    json!({
        "connection": {
            "state": "demo",
            "error": null,
            "backend": "fixture"
        },
        "fixtures": [
            {
                "id": "demo-halo-key",
                "key": "halo-key",
                "name": "Halo 60x · Key",
                "address": 17,
                "model": "Halo 60x",
                "capabilities": {
                    "power": true, "brightness": true, "cct": true, "hsi": false, "rgb": false,
                    "gm": true, "gm_min": -10, "gm_max": 10, "fan": true,
                    "cct_min": 2000, "cct_max": 6500,
                    "effects": ["candle", "fault_bulb", "fire", "lightning", "paparazzi", "pulsing", "strobe", "tv"]
                },
                "state": {
                    "on": true, "brightness": 68, "cct": 4300, "gm": 1, "hue": null,
                    "saturation": null, "mode": "cct", "online": true,
                    "observed_at": "demo — not a readback"
                }
            },
            {
                "id": "demo-halo-fill",
                "key": "halo-fill",
                "name": "Halo 60x · Fill",
                "address": 18,
                "model": "Halo 60x",
                "capabilities": {
                    "power": true, "brightness": true, "cct": true, "hsi": false, "rgb": false,
                    "gm": true, "gm_min": -10, "gm_max": 10, "fan": true,
                    "cct_min": 2000, "cct_max": 6500
                },
                "state": {
                    "on": true, "brightness": 42, "cct": 5600, "gm": 0, "hue": null,
                    "saturation": null, "mode": "cct", "online": true,
                    "observed_at": "demo — not a readback"
                }
            },
            {
                "id": "demo-t2c",
                "key": "t2c-tube",
                "name": "T2c · Practical",
                "address": 19,
                "model": "T2c",
                "capabilities": {
                    "power": true, "brightness": true, "cct": false, "hsi": true, "rgb": true,
                    "gm": false, "fan": false, "cct_min": 2500, "cct_max": 7500,
                    "effects": [
                        "candle", "club_lights", "color_chase", "cop_car", "cop_car_2", "explosion", "fault_bulb",
                        "fire", "fire_2", "fireworks", "lightning", "lightning_2", "paparazzi", "party_lights",
                        "pulsing", "strobe", "tv", "tv_2", "welding", "one_pixel_chase", "two_pixel_chase",
                        "three_pixel_chase", "pixel_fire", "color_cycle", "color_fade", "rainbow"
                    ]
                },
                "state": {
                    "on": true, "brightness": 55, "cct": null, "gm": null, "hue": 208,
                    "saturation": 78, "mode": "hsi", "online": true,
                    "observed_at": "demo — not a readback"
                }
            },
            {
                "id": "demo-200x",
                "key": "200x-backlight",
                "name": "200x · Backlight",
                "address": 20,
                "model": "200x",
                "capabilities": {
                    "power": true, "brightness": true, "cct": true, "hsi": false, "rgb": false,
                    "gm": false, "fan": false, "cct_min": 2700, "cct_max": 6500, "hardware_fallback": true
                },
                "state": {
                    "on": false, "brightness": 30, "cct": 3200, "gm": null, "hue": null,
                    "saturation": null, "mode": "cct", "online": true,
                    "observed_at": "demo — not a readback"
                }
            },
            {
                "id": "demo-cob-spare",
                "key": "cob-spare",
                "name": "COB 60x · Spare",
                "address": 21,
                "model": "COB 60x",
                "capabilities": {
                    "power": true, "brightness": true, "cct": {"min": 2000, "max": 10000}, "hsi": false, "rgb": false,
                    "gm": false, "fan": false, "known": true, "vendor_default": true
                },
                "state": {
                    "on": null, "brightness": null, "cct": null, "gm": null, "hue": null,
                    "saturation": null, "mode": null, "online": false,
                    "observed_at": null
                }
            },
            {
                "id": "demo-halo-long",
                "key": "halo-stage-left-background-practical",
                "name": "Halo 60x · Stage left background practical, far corner behind the set wall",
                "address": 22,
                "model": "Halo 60x",
                "capabilities": {
                    "power": true, "brightness": true, "cct": true, "hsi": false, "rgb": false,
                    "gm": true, "gm_min": -10, "gm_max": 10, "fan": true,
                    "cct_min": 2000, "cct_max": 6500
                },
                "state": {
                    "on": true, "brightness": 12, "cct": 3000, "gm": -1, "hue": null,
                    "saturation": null, "mode": "cct", "online": true,
                    "observed_at": "demo — not a readback"
                }
            }
        ],
        "groups": [
            {"id": "demo-group-key", "name": "Key light", "fixture_ids": ["demo-halo-key"]},
            {"id": "demo-group-fill", "name": "Fill pair", "fixture_ids": ["demo-halo-fill", "demo-200x"]},
            {"id": "demo-group-long", "name": "Everything stage left, including the background practical and the spare COB in the corner", "fixture_ids": ["demo-halo-key", "demo-halo-long", "demo-cob-spare"]}
        ],
        "scenes": [
            {"id": "demo-scene-interview", "name": "Interview warmth", "fixture_ids": ["demo-halo-key", "demo-halo-fill"]},
            {"id": "demo-scene-night", "name": "Night practical", "fixture_ids": ["demo-t2c"]},
            {"id": "demo-scene-long", "name": "Night exterior through the window with the long lens and a warm practical in the background", "fixture_ids": ["demo-halo-long", "demo-t2c"]}
        ],
        "presets": [
            {"id": "demo-preset-soft-key", "name": "Soft key 68% / 4300K", "control": {"mode": "cct", "brightness": 68, "cct": 4300, "gm": 1}},
            {"id": "demo-preset-cool-fill", "name": "Cool fill 42% / 5600K", "control": {"mode": "cct", "brightness": 42, "cct": 5600}},
            {"id": "demo-preset-blue-practical", "name": "Blue practical", "control": {"mode": "hsi", "brightness": 55, "hue": 208, "saturation": 78}},
            {"id": "demo-preset-long", "name": "Warm low-key fill for the wide master, with a slight green correction for the practicals", "control": {"mode": "cct", "brightness": 24, "cct": 2900, "gm": -2}}
        ],
        "quick_actions": [
            {"id": "demo-qa-blackout", "name": "Blackout", "controls": [{"target": "all", "mode": "power", "on": false}], "shortcut": "⇧⌘B"},
            {"id": "demo-qa-all-on", "name": "All lights on", "controls": [{"target": "all", "mode": "power", "on": true}], "shortcut": "⇧⌘L"},
            {"id": "demo-qa-key-up", "name": "Key up 10%", "controls": [{"target": "halo-key", "mode": "brightness", "brightness": 78}]},
            {"id": "demo-qa-long", "name": "Bring the whole stage-left background practical up slowly while keeping the key where it is", "controls": [{"target": "halo-stage-left-background-practical", "mode": "brightness", "brightness": 26}], "shortcut": "⌃⌥⇧K"}
        ],
        "workspaces": [
            {"id": "demo-workspace-a", "name": "Studio A", "layout": {"columns": 3, "fixtures": ["demo-halo-key", "demo-halo-fill", "demo-200x"], "notes": "Key / fill / backlight"}},
            {"id": "demo-workspace-b", "name": "Tabletop", "layout": {"columns": 2, "fixtures": ["demo-t2c"], "notes": "Practical only"}},
            {"id": "demo-workspace-long", "name": "Long-form interview set with the window practical and a portable fill in the far corner", "layout": {"columns": 4, "fixtures": ["demo-halo-key", "demo-halo-fill", "demo-halo-long", "demo-t2c"], "notes": "Everything the long lens can see"}}
        ],
        "settings": {
            "auto_connect": false,
            "theme": "system",
            "openapi_enabled": false
        },
        "network": {"configured": true, "name": "Studio preview"},
        "jobs": [],
        "capabilities": {
            "full_parity_verified": false,
            "native_transport": true,
            "sdk_bridge": false,
            "demo": true
        },
        "version": "0.2.0",
        "revision": 1
    })
}
