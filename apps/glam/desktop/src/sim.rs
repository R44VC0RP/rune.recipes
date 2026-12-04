//! Simulated lights, for Glam on rune.recipes: a small rig held in memory that answers the
//! engine's requests the way the engine does (`src/amaran_cli/daemon.py`, its validators in
//! `transport.py`), so the window works in a browser with nothing to reach. In a browser the
//! client (`web_rpc.rs`) sends every request here; natively this only gives the `web` scene its
//! first snapshot. Nothing here touches Bluetooth, files, the network or the real profile.
//!
//! What needs the Mac and real lights (scanning and pairing, reset, firmware, the Mesh SDK,
//! importing, the local API) is refused with the reason the window also shows (`reason`).

// Natively only the first snapshot is used (the `web` scene); the rest answers the browser.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use serde_json::{Map, Value, json};

/// The connection backend the simulated engine reports; the window labels these lights by it.
pub const BACKEND: &str = "simulated";
/// What a simulated light reports as its last observation (`widgets::observed` shows it).
pub const OBSERVED: &str = "simulated";

/// The parts of Glam that need the Mac app and real lights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacOnly {
    Pairing,
    Reset,
    Firmware,
    Sdk,
    Import,
    LocalApi,
    Camera,
}

pub fn reason(what: MacOnly) -> &'static str {
    match what {
        MacOnly::Pairing => "Scanning and pairing need Bluetooth and the Mac app. The lights here are simulated.",
        MacOnly::Reset => "A reset goes to a real light over Bluetooth, from the Mac app. The lights here are simulated.",
        MacOnly::Firmware => "Firmware updates need real lights and the Mac app. The lights here are simulated.",
        MacOnly::Sdk => "The Mesh SDK runs in the Mac app's engine. The lights here are simulated.",
        MacOnly::Import => "Importing reads amaran Desktop's data on a Mac. The lights here are simulated.",
        MacOnly::LocalApi => "The local API is served by the engine on a Mac. The lights here are simulated.",
        MacOnly::Camera => "It monitors a camera connected to the Mac. This page doesn't open one.",
    }
}

#[derive(Debug)]
pub struct SimError {
    pub code: &'static str,
    pub message: String,
}

fn fail<T>(code: &'static str, message: impl Into<String>) -> Result<T, SimError> {
    Err(SimError { code, message: message.into() })
}

fn mac_only<T>(what: MacOnly) -> Result<T, SimError> {
    fail("simulated", reason(what))
}

const KINDS: [&str; 5] = ["groups", "scenes", "presets", "quick_actions", "workspaces"];

pub struct Rig {
    store: Map<String, Value>,
    connection: Value,
    revision: i64,
}

impl Default for Rig {
    fn default() -> Rig {
        Rig::new()
    }
}

impl Rig {
    /// A desk set up for a camera: a key and fill pair, a tube on the shelf behind and a
    /// backlight, with the looks someone who films at that desk would have saved.
    pub fn new() -> Rig {
        let halo_effects = json!(["candle", "fault_bulb", "fire", "lightning", "paparazzi", "pulsing", "strobe", "tv"]);
        let tube_effects = json!([
            "candle", "club_lights", "color_chase", "cop_car", "cop_car_2", "explosion", "fault_bulb", "fire", "fire_2",
            "fireworks", "lightning", "lightning_2", "paparazzi", "party_lights", "pulsing", "strobe", "tv", "tv_2",
            "welding", "one_pixel_chase", "two_pixel_chase", "three_pixel_chase", "pixel_fire", "color_cycle",
            "color_fade", "rainbow"
        ]);
        let store = json!({
            "fixtures": [
                {
                    "id": "sim-halo-key", "key": "key-good-side", "name": "Key · good side", "address": 17, "model": "Halo 60x",
                    "capabilities": {
                        "power": true, "brightness": true, "cct": true, "hsi": false, "rgb": false,
                        "gm": true, "gm_min": -10, "gm_max": 10, "fan": true, "cct_min": 2000, "cct_max": 6500,
                        "effects": halo_effects
                    },
                    "state": {"on": true, "brightness": 68, "cct": 4300, "gm": 1, "hue": null, "saturation": null, "mode": "cct", "online": true, "observed_at": OBSERVED}
                },
                {
                    "id": "sim-halo-fill", "key": "fill-damage-control", "name": "Fill · damage control", "address": 18, "model": "Halo 60x",
                    "capabilities": {
                        "power": true, "brightness": true, "cct": true, "hsi": false, "rgb": false,
                        "gm": true, "gm_min": -10, "gm_max": 10, "fan": true, "cct_min": 2000, "cct_max": 6500,
                        "effects": halo_effects
                    },
                    "state": {"on": true, "brightness": 42, "cct": 5600, "gm": 0, "hue": null, "saturation": null, "mode": "cct", "online": true, "observed_at": OBSERVED}
                },
                {
                    "id": "sim-t2c", "key": "shelf-moody-on-purpose", "name": "Shelf · moody on purpose", "address": 19, "model": "T2c",
                    "capabilities": {
                        "power": true, "brightness": true, "cct": false, "hsi": true, "rgb": true,
                        "gm": false, "fan": false, "cct_min": 2500, "cct_max": 7500,
                        "effects": tube_effects
                    },
                    "state": {"on": true, "brightness": 55, "cct": null, "gm": null, "hue": 208, "saturation": 78, "mode": "hsi", "online": true, "observed_at": OBSERVED}
                },
                {
                    "id": "sim-200x", "key": "back-makes-me-3d", "name": "Back · makes me 3D", "address": 20, "model": "200x",
                    "capabilities": {
                        "power": true, "brightness": true, "cct": true, "hsi": false, "rgb": false,
                        "gm": false, "fan": false, "cct_min": 2700, "cct_max": 6500
                    },
                    "state": {"on": true, "brightness": 35, "cct": 3200, "gm": null, "hue": null, "saturation": null, "mode": "cct", "online": true, "observed_at": OBSERVED}
                }
            ],
            "groups": [
                {"id": "sim-group-face", "name": "Face department", "fixture_ids": ["sim-halo-key", "sim-halo-fill"], "controls": [
                    {"target": "key-good-side", "mode": "cct", "brightness": 68, "cct": 4300, "gm": 1},
                    {"target": "fill-damage-control", "mode": "cct", "brightness": 42, "cct": 5600, "gm": 0}
                ]},
                {"id": "sim-group-behind", "name": "Things behind me", "fixture_ids": ["sim-t2c", "sim-200x"], "controls": [
                    {"target": "shelf-moody-on-purpose", "mode": "hsi", "brightness": 55, "hue": 208, "saturation": 78},
                    {"target": "back-makes-me-3d", "mode": "cct", "brightness": 35, "cct": 3200}
                ]}
            ],
            "scenes": [
                {"id": "sim-scene-care", "name": "Call I care about", "fixture_ids": ["sim-halo-key", "sim-halo-fill", "sim-t2c", "sim-200x"], "controls": [
                    {"target": "key-good-side", "mode": "cct", "brightness": 72, "cct": 4300, "gm": 1},
                    {"target": "fill-damage-control", "mode": "cct", "brightness": 45, "cct": 5200, "gm": 0},
                    {"target": "shelf-moody-on-purpose", "mode": "hsi", "brightness": 35, "hue": 32, "saturation": 60},
                    {"target": "back-makes-me-3d", "mode": "cct", "brightness": 40, "cct": 3200}
                ]},
                {"id": "sim-scene-dont", "name": "Call I don't", "fixture_ids": ["sim-halo-key", "sim-halo-fill", "sim-t2c", "sim-200x"], "controls": [
                    {"target": "key-good-side", "mode": "cct", "brightness": 20, "cct": 5600, "gm": 0},
                    {"target": "fill-damage-control", "mode": "power", "on": false},
                    {"target": "shelf-moody-on-purpose", "mode": "power", "on": false},
                    {"target": "back-makes-me-3d", "mode": "power", "on": false}
                ]},
                {"id": "sim-scene-take", "name": "Demo video, take 14", "fixture_ids": ["sim-halo-key", "sim-halo-fill", "sim-t2c", "sim-200x"], "controls": [
                    {"target": "key-good-side", "mode": "cct", "brightness": 80, "cct": 5000, "gm": 1},
                    {"target": "fill-damage-control", "mode": "cct", "brightness": 55, "cct": 5000, "gm": 0},
                    {"target": "shelf-moody-on-purpose", "mode": "hsi", "brightness": 60, "hue": 208, "saturation": 78},
                    {"target": "back-makes-me-3d", "mode": "cct", "brightness": 50, "cct": 4000}
                ]},
                {"id": "sim-scene-morning", "name": "Pretending it's morning", "fixture_ids": ["sim-halo-key", "sim-halo-fill", "sim-t2c", "sim-200x"], "controls": [
                    {"target": "key-good-side", "mode": "cct", "brightness": 75, "cct": 5600, "gm": 0},
                    {"target": "fill-damage-control", "mode": "cct", "brightness": 50, "cct": 5600, "gm": 0},
                    {"target": "shelf-moody-on-purpose", "mode": "power", "on": false},
                    {"target": "back-makes-me-3d", "mode": "cct", "brightness": 35, "cct": 5600}
                ]}
            ],
            "presets": [
                {"id": "sim-preset-golden", "name": "Golden hour, indoors, at midnight", "control": {"mode": "cct", "brightness": 50, "cct": 2800, "gm": 0}},
                {"id": "sim-preset-daylight", "name": "Daylight, technically", "control": {"mode": "cct", "brightness": 60, "cct": 5600, "gm": 0}},
                {"id": "sim-preset-slept", "name": "I slept, I promise", "control": {"mode": "cct", "brightness": 80, "cct": 5000, "gm": 1}},
                {"id": "sim-preset-blue", "name": "Blue, for credibility", "control": {"mode": "hsi", "brightness": 55, "hue": 208, "saturation": 78}},
                {"id": "sim-preset-late", "name": "Late night, still shipping", "control": {"mode": "cct", "brightness": 24, "cct": 2900, "gm": -2}}
            ],
            "quick_actions": [
                {"id": "sim-qa-panic", "name": "Panic: all off", "controls": [{"target": "all", "mode": "power", "on": false}], "shortcut": "⇧⌘B"},
                {"id": "sim-qa-false-alarm", "name": "False alarm: all on", "controls": [{"target": "all", "mode": "power", "on": true}], "shortcut": "⇧⌘L"},
                {"id": "sim-qa-awake", "name": "Look awake", "controls": [{"target": "key-good-side", "mode": "brightness", "brightness": 85}]}
            ],
            "workspaces": [
                {"id": "sim-workspace-filming", "name": "Desk, filming", "layout": {"columns": 3, "fixtures": ["sim-halo-key", "sim-halo-fill", "sim-200x"], "notes": "Key, fill, back. Mug out of frame."}},
                {"id": "sim-workspace-calls", "name": "Desk, calls", "layout": {"columns": 2, "fixtures": ["sim-halo-key", "sim-t2c"], "notes": "Camera at eye level, not chin level."}}
            ],
            "settings": {"auto_connect": true, "openapi_enabled": false, "theme": "system"}
        });
        let Value::Object(store) = store else { unreachable!("the rig is an object") };
        Rig { store, connection: connected(), revision: 1 }
    }

    /// The engine's snapshot: the store, the connection, the network, the revision.
    pub fn snapshot(&self) -> Value {
        let mut snapshot = self.store.clone();
        snapshot.insert("connection".into(), self.connection.clone());
        snapshot.insert("network".into(), json!({"configured": true, "name": "Studio A (it's a desk)"}));
        snapshot.insert("jobs".into(), json!([]));
        snapshot.insert(
            "capabilities".into(),
            json!({"full_parity_verified": false, "cloud_required": false, "simulated": true}),
        );
        snapshot.insert("version".into(), json!("0.2.0"));
        snapshot.insert("revision".into(), json!(self.revision));
        snapshot.insert("engine_id".into(), json!("simulated"));
        Value::Object(snapshot)
    }

    /// Roughly how long the engine takes, so the window shows its own progress as it would.
    pub fn latency_ms(action: &str) -> u32 {
        match action {
            "snapshot" => 20,
            "control" | "collection.put" | "collection.delete" | "settings.set" => 70,
            "connect" | "status" | "collection.apply" => 350,
            _ => 120,
        }
    }

    /// One request, answered as the engine answers it.
    pub fn handle(&mut self, action: &str, args: &Value) -> Result<Value, SimError> {
        let empty = Map::new();
        let args = match args {
            Value::Object(map) => map,
            Value::Null => &empty,
            _ => return fail("invalid_argument", "args must be an object"),
        };
        match action {
            "ping" => Ok(json!({"version": "0.2.0", "simulated": true})),
            "snapshot" => Ok(self.snapshot()),
            "connect" => {
                self.connection = connected();
                self.revision += 1;
                self.status("all")?;
                Ok(self.connection.clone())
            }
            "disconnect" => {
                self.connection = json!({"state": "disconnected", "error": null, "backend": BACKEND});
                self.revision += 1;
                Ok(self.connection.clone())
            }
            "status" => {
                let target = args.get("target").and_then(Value::as_str).unwrap_or("all").to_owned();
                self.status(&target)
            }
            "control" => self.control(args),
            "collection.apply" => self.apply(args),
            "collection.put" => self.put(args),
            "collection.delete" => self.delete(args),
            "settings.set" => self.settings(args),
            "devices.rename" => self.rename(args),
            "devices.forget" => self.forget(args),
            "devices.remove" => mac_only(MacOnly::Reset),
            "devices.scan" | "devices.pair" | "network.create" | "scan" => mac_only(MacOnly::Pairing),
            "firmware.check" | "firmware.download" | "firmware.prepare" | "firmware.update" | "jobs.cancel" | "jobs.verify" => {
                mac_only(MacOnly::Firmware)
            }
            "jobs.get" => Ok(json!([])),
            "sdk.catalog" | "sdk.call" | "sdk.status" => mac_only(MacOnly::Sdk),
            "import_desktop" => mac_only(MacOnly::Import),
            _ => fail("unknown_action", format!("Unknown action: {}", action.chars().take(80).collect::<String>())),
        }
    }

    fn fixtures(&self) -> &[Value] {
        self.store.get("fixtures").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
    }

    fn fixtures_mut(&mut self) -> &mut Vec<Value> {
        self.list("fixtures").expect("the rig keeps its lights in a list")
    }

    fn list(&mut self, kind: &str) -> Option<&mut Vec<Value>> {
        if kind != "fixtures" && !KINDS.contains(&kind) {
            return None;
        }
        self.store.entry(kind).or_insert_with(|| json!([])).as_array_mut()
    }

    /// The engine's `_targets`: all, a group or scene by id or name, an exact light, or a name match.
    fn targets(&self, target: &str) -> Result<Vec<usize>, SimError> {
        let fixtures = self.fixtures();
        let field = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
        if matches!(target.to_lowercase().as_str(), "all" | "*" | "") {
            return Ok((0..fixtures.len()).collect());
        }
        for kind in ["groups", "scenes"] {
            for item in self.store.get(kind).and_then(Value::as_array).into_iter().flatten() {
                if field(item, "id") == target || field(item, "name") == target {
                    let ids: Vec<&str> = item.get("fixture_ids").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                    return Ok(fixtures.iter().enumerate().filter(|(_, f)| ids.contains(&field(f, "id").as_str())).map(|(i, _)| i).collect());
                }
            }
        }
        let exact: Vec<usize> = fixtures
            .iter()
            .enumerate()
            .filter(|(_, f)| [field(f, "id"), field(f, "key"), field(f, "name")].iter().any(|value| value == target))
            .map(|(i, _)| i)
            .collect();
        if !exact.is_empty() {
            return Ok(exact);
        }
        let folded = target.to_lowercase();
        let close: Vec<usize> = fixtures
            .iter()
            .enumerate()
            .filter(|(_, f)| field(f, "name").to_lowercase().contains(&folded) || field(f, "key").to_lowercase().contains(&folded))
            .map(|(i, _)| i)
            .collect();
        if close.is_empty() {
            return fail("not_found", "No fixture or group matches that target");
        }
        Ok(close)
    }

    fn row(&self, index: usize) -> Value {
        let fixture = &self.fixtures()[index];
        json!({"id": fixture.get("id"), "key": fixture.get("key"), "state": fixture.get("state")})
    }

    fn connect_quietly(&mut self) {
        // As the engine does, reading or sending to a light connects first.
        if self.connection.get("state").and_then(Value::as_str) != Some("connected") {
            self.connection = connected();
        }
    }

    fn status(&mut self, target: &str) -> Result<Value, SimError> {
        let picked = self.targets(target)?;
        self.connect_quietly();
        for &index in &picked {
            if let Some(state) = self.fixtures_mut()[index].get_mut("state").and_then(Value::as_object_mut) {
                state.insert("observed_at".into(), json!(OBSERVED));
            }
        }
        self.revision += 1;
        Ok(Value::Array(picked.into_iter().map(|index| self.row(index)).collect()))
    }

    /// The engine's `_control` on one simulated mesh: the whole selection is checked before any
    /// light changes (as `Transport.prepare_control` does), then every selected light takes it.
    fn control(&mut self, args: &Map<String, Value>) -> Result<Value, SimError> {
        let target = match args.get("target") {
            None => "all".to_owned(),
            Some(Value::String(target)) => target.clone(),
            Some(_) => return fail("invalid_argument", "mode and target must be strings"),
        };
        let Some(mode) = args.get("mode").and_then(Value::as_str) else {
            return fail("invalid_argument", "mode and target must be strings");
        };
        let picked = self.targets(&target)?;
        if picked.is_empty() {
            return fail("not_found", "No fixtures selected");
        }
        let readback = match args.get("readback") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return fail("invalid_argument", "readback must be a boolean"),
        };
        let mut values = Map::new();
        match mode {
            "power" => {
                allowed(args, &["on"], mode)?;
                let Some(on) = args.get("on").and_then(Value::as_bool) else { return fail("invalid_argument", "on must be a boolean") };
                values.insert("on".into(), json!(on));
            }
            "brightness" => {
                allowed(args, &["brightness"], mode)?;
                values.insert("brightness".into(), json!(number(args.get("brightness"), "brightness", 0.0, 100.0, false)?));
            }
            "cct" => {
                allowed(args, &["brightness", "cct", "gm"], mode)?;
                values.insert("brightness".into(), json!(number(args.get("brightness"), "brightness", 0.0, 100.0, false)?));
                values.insert("cct".into(), json!(number(args.get("cct"), "cct", 1000.0, 20000.0, true)? as i64));
                let gm = match args.get("gm") {
                    None | Some(Value::Null) => 0.0,
                    value => number(value, "gm", -10.0, 10.0, true)?,
                };
                values.insert("gm".into(), json!(gm as i64));
            }
            "hsi" => {
                allowed(args, &["brightness", "hue", "saturation"], mode)?;
                values.insert("brightness".into(), json!(number(args.get("brightness"), "brightness", 0.0, 100.0, false)?));
                values.insert("hue".into(), json!(number(args.get("hue"), "hue", 0.0, 360.0, false)?));
                values.insert("saturation".into(), json!(number(args.get("saturation"), "saturation", 0.0, 100.0, false)?));
            }
            "effect" => {
                let Some(effect) = args.get("effect").and_then(Value::as_str) else {
                    return fail("invalid_argument", "Select a named effect or an SDK method");
                };
                if !args.get("parameters").is_none_or(Value::is_object) {
                    return fail("invalid_argument", "parameters must be an object");
                }
                for &index in &picked {
                    let fixture = &self.fixtures()[index];
                    let offered = fixture.pointer("/capabilities/effects").and_then(Value::as_array);
                    if !offered.is_some_and(|list| list.iter().any(|known| known == effect)) {
                        return fail("unsupported_capability", format!("fixture {:?} does not offer the {effect} effect", key_of(fixture)));
                    }
                }
                values.insert("effect".into(), json!(effect));
            }
            "fan" | "boost" | "rgb" | "identify" => return mac_only(MacOnly::Sdk),
            _ => return fail("invalid_argument", "Unknown control mode"),
        }
        for &index in &picked {
            check_capabilities(&self.fixtures()[index], mode, &values)?;
        }
        self.connect_quietly();
        for &index in &picked {
            let Some(state) = self.fixtures_mut()[index].get_mut("state").and_then(Value::as_object_mut) else { continue };
            match mode {
                "power" => {
                    state.insert("on".into(), values["on"].clone());
                }
                "brightness" => {
                    state.insert("brightness".into(), values["brightness"].clone());
                }
                "cct" => {
                    for key in ["brightness", "cct"] {
                        state.insert(key.into(), values[key].clone());
                    }
                    // A light without green–magenta keeps reporting none.
                    if state.get("gm").is_some_and(|gm| !gm.is_null()) {
                        state.insert("gm".into(), values["gm"].clone());
                    }
                    state.insert("mode".into(), json!("cct"));
                }
                "hsi" => {
                    for key in ["brightness", "hue", "saturation"] {
                        state.insert(key.into(), values[key].clone());
                    }
                    state.insert("mode".into(), json!("hsi"));
                }
                _ => {
                    state.insert("mode".into(), json!("effect"));
                    state.insert("effect".into(), values["effect"].clone());
                    state.insert("on".into(), json!(true));
                }
            }
            state.insert("online".into(), json!(true));
            state.insert("observed_at".into(), json!(OBSERVED));
        }
        self.revision += 1;
        let rows: Vec<Value> = if readback { picked.iter().map(|&index| self.row(index)).collect() } else { Vec::new() };
        let acknowledged = readback.then_some(true);
        Ok(json!({
            "results": [{"target": target, "mode": mode, "readback_attempted": readback, "acknowledged": acknowledged}],
            "readback": if rows.is_empty() { Value::Null } else { Value::Array(rows) },
            "readback_attempted": readback,
            "acknowledged": acknowledged,
        }))
    }

    /// The engine's `_apply`: a preset's control on the target, or an item's saved controls.
    fn apply(&mut self, args: &Map<String, Value>) -> Result<Value, SimError> {
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
        if !KINDS.contains(&kind) {
            return fail("invalid_argument", "Unknown collection kind");
        }
        let id = args.get("id").and_then(Value::as_str).unwrap_or("");
        let item = self
            .store
            .get(kind)
            .and_then(Value::as_array)
            .and_then(|list| list.iter().find(|item| item.get("id").and_then(Value::as_str) == Some(id)))
            .cloned();
        let Some(item) = item else { return fail("not_found", "Saved item not found") };
        if kind == "presets" {
            let Some(Value::Object(mut control)) = item.get("control").cloned() else {
                return fail("unsupported_format", "This imported preset needs a control mapping");
            };
            control.insert("target".into(), args.get("target").cloned().unwrap_or_else(|| json!("all")));
            return self.control(&control);
        }
        let Some(controls) = item.get("controls").and_then(Value::as_array).filter(|list| !list.is_empty()).cloned() else {
            return fail("invalid_argument", "This item has no saved lighting controls");
        };
        let mut outputs = Vec::new();
        for control in controls {
            let Value::Object(control) = control else { return fail("invalid_argument", "Saved controls must be objects") };
            outputs.push(self.control(&control)?);
        }
        Ok(json!({"results": outputs}))
    }

    /// The store's `put`, with its required fields per kind.
    fn put(&mut self, args: &Map<String, Value>) -> Result<Value, SimError> {
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
        let (true, Some(Value::Object(item))) = (KINDS.contains(&kind), args.get("item")) else {
            return fail("invalid_argument", "A collection kind and item object are required");
        };
        let mut item = item.clone();
        let Some(id) = item.get("id").and_then(Value::as_str).filter(|id| !id.trim().is_empty()).map(str::to_owned) else {
            return fail("invalid_argument", "item.id is required");
        };
        if item.get("name").and_then(Value::as_str).is_none_or(|name| name.trim().is_empty()) {
            return fail("invalid_argument", "item.name is required");
        }
        match kind {
            "groups" | "scenes" => {
                let Some(ids) = item.get("fixture_ids").and_then(Value::as_array) else {
                    return fail("invalid_argument", "item.fixture_ids is required");
                };
                let known = |id: &Value| self.fixtures().iter().any(|fixture| fixture.get("id") == Some(id));
                if !ids.iter().all(known) {
                    return fail("invalid_argument", "fixture_ids must name known fixtures");
                }
            }
            "presets" if !item.get("control").is_some_and(Value::is_object) => return fail("invalid_argument", "preset.control is required"),
            "quick_actions" => {
                let Some(controls) = item.get("controls").and_then(Value::as_array) else {
                    return fail("invalid_argument", "item.controls is required");
                };
                for control in controls {
                    let Some(target) = control.get("target").and_then(Value::as_str) else {
                        return fail("invalid_argument", "each quick action control needs a target");
                    };
                    self.targets(target)?;
                }
            }
            "workspaces" if !item.get("layout").is_some_and(Value::is_object) => return fail("invalid_argument", "workspace.layout must be an object"),
            _ => {}
        }
        item.insert("lifecycle".into(), json!("active"));
        let item = Value::Object(item);
        let list = self.list(kind).expect("a known kind");
        match list.iter_mut().find(|existing| existing.get("id").and_then(Value::as_str) == Some(id.as_str())) {
            Some(existing) => *existing = item.clone(),
            None => list.push(item.clone()),
        }
        self.revision += 1;
        Ok(item)
    }

    fn delete(&mut self, args: &Map<String, Value>) -> Result<Value, SimError> {
        let (Some(kind), Some(id)) = (args.get("kind").and_then(Value::as_str), args.get("id").and_then(Value::as_str)) else {
            return fail("invalid_argument", "A collection kind and item id are required");
        };
        let Some(list) = self.list(kind).filter(|_| kind != "fixtures") else {
            return fail("invalid_argument", "A collection kind and item id are required");
        };
        list.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
        self.revision += 1;
        Ok(json!({"deleted": true}))
    }

    fn settings(&mut self, args: &Map<String, Value>) -> Result<Value, SimError> {
        let Some(values) = args.get("values").and_then(Value::as_object) else {
            return fail("invalid_argument", "Settings values must be an object");
        };
        if let Some(theme) = values.get("theme")
            && !theme.as_str().is_some_and(|theme| ["system", "light", "dark"].contains(&theme))
        {
            return fail("invalid_argument", "Appearance must be system, light or dark");
        }
        if values.get("auto_connect").is_some_and(|value| !value.is_boolean()) {
            return fail("invalid_argument", "auto_connect must be a boolean");
        }
        match values.get("openapi_enabled") {
            None | Some(Value::Bool(false)) => {}
            Some(Value::Bool(true)) => return mac_only(MacOnly::LocalApi),
            Some(_) => return fail("invalid_argument", "openapi_enabled must be a boolean"),
        }
        let settings = self.store.entry("settings").or_insert_with(|| json!({}));
        if let Some(settings) = settings.as_object_mut() {
            for (key, value) in values {
                settings.insert(key.clone(), value.clone());
            }
        }
        let settings = settings.clone();
        self.revision += 1;
        Ok(settings)
    }

    fn rename(&mut self, args: &Map<String, Value>) -> Result<Value, SimError> {
        let (Some(id), Some(name)) = (args.get("id").and_then(Value::as_str), args.get("name").and_then(Value::as_str)) else {
            return fail("invalid_argument", "A light id and name are required");
        };
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 120 {
            return fail("invalid_argument", "Give the light a name of up to 120 characters");
        }
        let Some(fixture) = self.fixtures_mut().iter_mut().find(|f| f.get("id").and_then(Value::as_str) == Some(id)) else {
            return fail("fixture_not_found", "No light has that id");
        };
        fixture["name"] = json!(name);
        let fixture = fixture.clone();
        self.revision += 1;
        Ok(json!({"renamed": true, "fixture": fixture}))
    }

    /// Forget a light here: its record goes, and with it its place in groups and scenes.
    fn forget(&mut self, args: &Map<String, Value>) -> Result<Value, SimError> {
        let Some(id) = args.get("id").and_then(Value::as_str).map(str::to_owned) else {
            return fail("invalid_argument", "A light id is required");
        };
        if args.get("confirm").and_then(Value::as_bool) != Some(true) {
            return fail("confirmation_required", "Forgetting a light requires confirm=true");
        }
        let before = self.fixtures().len();
        self.fixtures_mut().retain(|f| f.get("id").and_then(Value::as_str) != Some(id.as_str()));
        if self.fixtures().len() == before {
            return fail("fixture_not_found", "No light has that id");
        }
        for kind in ["groups", "scenes"] {
            for item in self.list(kind).into_iter().flatten() {
                if let Some(ids) = item.get_mut("fixture_ids").and_then(Value::as_array_mut) {
                    ids.retain(|known| known.as_str() != Some(id.as_str()));
                }
            }
        }
        self.revision += 1;
        Ok(json!({"forgotten": true, "id": id, "sdk_reload_required": false}))
    }
}

fn connected() -> Value {
    json!({"state": "connected", "error": null, "backend": BACKEND})
}

fn key_of(fixture: &Value) -> String {
    fixture.get("key").and_then(Value::as_str).unwrap_or("").to_owned()
}

/// `Transport._validate_control`'s field check.
fn allowed(args: &Map<String, Value>, fields: &[&str], mode: &str) -> Result<(), SimError> {
    for (key, value) in args {
        if !["target", "mode", "readback"].contains(&key.as_str()) && !fields.contains(&key.as_str()) && !value.is_null() {
            return fail("invalid_argument", format!("field {key:?} is not valid for mode {mode:?}"));
        }
    }
    Ok(())
}

/// `Transport._number`.
fn number(value: Option<&Value>, field: &str, minimum: f64, maximum: f64, integer: bool) -> Result<f64, SimError> {
    let Some(number) = value.filter(|value| !value.is_boolean()).and_then(Value::as_f64) else {
        return fail("invalid_argument", format!("{field} must be a number"));
    };
    if !number.is_finite() {
        return fail("invalid_argument", format!("{field} must be finite"));
    }
    if number < minimum || number > maximum {
        return fail("invalid_argument", format!("{field} must be between {minimum} and {maximum}"));
    }
    if integer && number.fract() != 0.0 {
        return fail("invalid_argument", format!("{field} must be an integer"));
    }
    Ok(number)
}

/// `Transport._check_capabilities`: the catalog says what each light takes.
fn check_capabilities(fixture: &Value, mode: &str, values: &Map<String, Value>) -> Result<(), SimError> {
    let caps = fixture.get("capabilities").cloned().unwrap_or(Value::Null);
    let key = key_of(fixture);
    let flag = |name: &str| caps.get(name).and_then(Value::as_bool);
    let range = |low: &str, high: &str| Some((caps.get(low)?.as_f64()?, caps.get(high)?.as_f64()?));
    match mode {
        "hsi" if flag("hsi") == Some(false) => fail("unsupported_capability", format!("fixture {key:?} does not support HSI color")),
        "cct" => {
            if flag("cct") == Some(false) {
                return fail("unsupported_capability", format!("fixture {key:?} does not support CCT"));
            }
            let kelvin = values["cct"].as_f64().unwrap_or_default();
            if let Some((low, high)) = range("cct_min", "cct_max")
                && !(low..=high).contains(&kelvin)
            {
                return fail("unsupported_capability", format!("fixture {key:?} supports CCT {low}-{high} K"));
            }
            let gm = values["gm"].as_f64().unwrap_or_default();
            if gm != 0.0 {
                if flag("gm") == Some(false) {
                    return fail("unsupported_capability", format!("fixture {key:?} does not support green/magenta shift"));
                }
                if let Some((low, high)) = range("gm_min", "gm_max")
                    && !(low..=high).contains(&gm)
                {
                    return fail("unsupported_capability", format!("fixture {key:?} supports gm {low}..{high}"));
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}