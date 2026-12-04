//! The shared contract's JSON, parsed into the small shapes the interface needs. Fields the
//! engine omits stay absent: a missing light state is unknown, never an assumed success.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub connection: Connection,
    #[serde(default)]
    pub fixtures: Vec<Fixture>,
    #[serde(default)]
    pub groups: Vec<CollectionItem>,
    #[serde(default)]
    pub scenes: Vec<CollectionItem>,
    #[serde(default)]
    pub presets: Vec<CollectionItem>,
    #[serde(default)]
    pub quick_actions: Vec<CollectionItem>,
    #[serde(default)]
    pub workspaces: Vec<CollectionItem>,
    #[serde(default)]
    pub jobs: Vec<Value>,
    #[serde(default)]
    pub network: NetworkInfo,
    #[serde(default)]
    pub settings: Value,
    #[serde(default)]
    pub capabilities: Value,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub revision: Option<i64>,
    /// A stable id for one engine process. A restarted engine starts its revisions again.
    #[serde(default)]
    pub engine_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct NetworkInfo {
    #[serde(default)]
    pub configured: bool,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Connection {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
}

impl Connection {
    pub fn is_connected(&self) -> bool {
        matches!(self.state.as_str(), "connected" | "sdk_ready")
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state.as_str(), "connecting" | "scanning" | "starting")
    }

    pub fn backend_label(&self) -> &str {
        match self.backend.as_deref() {
            Some("native") => "Native transport",
            Some("sdk") => "Mesh SDK",
            Some("fixture") => "Fixture data",
            Some(crate::sim::BACKEND) => "Simulated lights",
            Some(other) if !other.is_empty() => other,
            _ => "No backend",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Fixture {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub address: i64,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub capabilities: Value,
    #[serde(default)]
    pub state: Option<FixtureState>,
}

impl Fixture {
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.key } else { &self.name }
    }

    pub fn target(&self) -> &str {
        if self.key.is_empty() { &self.id } else { &self.key }
    }

    pub fn caps(&self) -> Caps {
        Caps::parse(&self.capabilities)
    }

    pub fn online(&self) -> Option<bool> {
        self.state.as_ref().and_then(|s| s.online)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct FixtureState {
    #[serde(default)]
    pub on: Option<bool>,
    #[serde(default)]
    pub brightness: Option<f64>,
    #[serde(default)]
    pub cct: Option<f64>,
    #[serde(default)]
    pub hue: Option<f64>,
    #[serde(default)]
    pub saturation: Option<f64>,
    #[serde(default)]
    pub gm: Option<f64>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub online: Option<bool>,
    #[serde(default)]
    pub observed_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CollectionItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(flatten, default)]
    pub extra: Map<String, Value>,
}

impl CollectionItem {
    pub fn fixture_ids(&self) -> Vec<String> {
        self.extra
            .get("fixture_ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    }

    pub fn control(&self) -> Option<&Map<String, Value>> {
        self.extra.get("control").and_then(Value::as_object)
    }

    pub fn controls(&self) -> &[Value] {
        self.extra
            .get("controls")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn shortcut(&self) -> Option<&str> {
        self.extra.get("shortcut").and_then(Value::as_str)
    }

    pub fn layout(&self) -> Option<&Value> {
        self.extra.get("layout")
    }
}

/// What a fixture's capability object actually reports. None means "not reported", which the
/// interface treats as unavailable for that control rather than guessing.
#[derive(Clone, Debug)]
pub struct Caps {
    pub cct: Option<bool>,
    pub hsi: Option<bool>,
    pub rgb: Option<bool>,
    pub gm: Option<bool>,
    pub fan: Option<bool>,
    pub boost: Option<bool>,
    pub identify: Option<bool>,
    pub effects: Vec<String>,
    pub cct_min: f64,
    pub cct_max: f64,
    /// The light reported its own CCT range; otherwise the range is a working default.
    pub cct_range_reported: bool,
    pub gm_min: f64,
    pub gm_max: f64,
    /// The engine's own provenance flags for this capability object.
    pub vendor_default: bool,
    pub hardware_fallback: bool,
    pub known: Option<bool>,
    /// The vendor metadata says the light has green–magenta, but no proven public range.
    pub gm_unverified: bool,
}

impl Default for Caps {
    fn default() -> Self {
        Caps {
            cct: None,
            hsi: None,
            rgb: None,
            gm: None,
            fan: None,
            boost: None,
            identify: None,
            effects: Vec::new(),
            cct_min: 2000.0,
            cct_max: 10000.0,
            cct_range_reported: false,
            gm_min: -10.0,
            gm_max: 10.0,
            vendor_default: false,
            hardware_fallback: false,
            known: None,
            gm_unverified: false,
        }
    }
}

impl Caps {
    pub fn parse(value: &Value) -> Caps {
        let mut caps = Caps::default();
        let Some(obj) = value.as_object() else { return caps };
        caps.cct = lookup(obj, &["cct", "cct_support", "cct_supported"]);
        caps.hsi = lookup(obj, &["hsi", "hsi_support", "hsi_supported"]);
        caps.rgb = lookup(obj, &["rgb", "rgb_support", "rgb_supported"]);
        caps.gm = if let Some(raw) = obj.get("gm_raw") {
            // Normalized metadata publishes a public GM range only when its units are proven;
            // gm: null then means unknown, whatever the raw support flag says.
            let raw_support = raw.get("support").and_then(Value::as_bool) == Some(true);
            match obj.get("gm") {
                Some(Value::Object(range)) if !range.is_empty() => Some(true),
                Some(Value::Bool(flag)) => Some(*flag),
                _ => {
                    caps.gm_unverified = raw_support;
                    None
                }
            }
        } else {
            lookup(obj, &["gm", "gm_support", "gm_supported", "green_magenta"])
        };
        caps.fan = lookup(obj, &["fan", "fan_support", "fan_supported"]);
        caps.boost = lookup(obj, &["boost", "boost_support", "boost_mode_support"]);
        caps.identify = lookup(obj, &["identify", "identify_support", "i_am_here", "iamhere"]);
        caps.known = obj.get("known").and_then(Value::as_bool);
        caps.vendor_default = obj.get("vendor_default").and_then(Value::as_bool) == Some(true);
        caps.hardware_fallback = obj.get("hardware_fallback").and_then(Value::as_bool) == Some(true);
        // The engine's mode list is authoritative for a known light: a mode it leaves out is
        // unsupported, not unreported.
        if let Some(modes) = obj.get("modes").and_then(Value::as_array) {
            let has = |mode: &str| modes.iter().any(|value| value.as_str() == Some(mode));
            caps.cct = caps.cct.or(Some(has("cct")));
            caps.hsi = caps.hsi.or(Some(has("hsi")));
            caps.rgb = caps.rgb.or(Some(has("rgb")));
            caps.fan = caps.fan.or(Some(has("fan")));
        }
        // The engine reports a CCT range as {"min", "max"} in kelvin.
        let range = obj.get("cct").and_then(Value::as_object);
        let range_value = |key: &str| range.and_then(|range| range.get(key)).and_then(Value::as_f64);
        let reported_min = numeric(obj, &["cct_min", "product_cct_min", "cct_extension_min"])
            .or_else(|| range_value("min"))
            .filter(|v| (1000.0..=20000.0).contains(v));
        let reported_max = numeric(obj, &["cct_max", "product_cct_max", "cct_extension_max"])
            .or_else(|| range_value("max"))
            .filter(|v| (1000.0..=20000.0).contains(v));
        caps.cct_range_reported = reported_min.is_some() && reported_max.is_some();
        caps.cct_min = reported_min.unwrap_or(caps.cct_min);
        caps.cct_max = reported_max.unwrap_or(caps.cct_max);
        if caps.cct_min > caps.cct_max {
            std::mem::swap(&mut caps.cct_min, &mut caps.cct_max);
        }
        caps.gm_min = numeric(obj, &["gm_min"]).unwrap_or(caps.gm_min).clamp(-100.0, 0.0);
        caps.gm_max = numeric(obj, &["gm_max"]).unwrap_or(caps.gm_max).clamp(0.0, 100.0);
        if caps.gm_min > caps.gm_max {
            std::mem::swap(&mut caps.gm_min, &mut caps.gm_max);
        }
        let mut seen = HashSet::new();
        if let Some(list) = obj.get("effects").and_then(Value::as_array) {
            // The engine's list is the planner-supported set; raw generation flags beside it
            // are vendor metadata, not extra effects.
            for effect in list.iter().filter_map(Value::as_str) {
                if seen.insert(effect.to_owned()) {
                    caps.effects.push(effect.to_owned());
                }
            }
        } else {
            let prefixes = ["systemfx_", "pixelfx_", "magic_pixelfx_", "effect_", "fx_"];
            for (key, value) in obj {
                if truthy(value) == Some(true) && prefixes.iter().any(|p| key.starts_with(p)) && seen.insert(key.clone()) {
                    caps.effects.push(key.clone());
                }
            }
        }
        caps.effects.sort();
        caps
    }

    /// Where these capabilities come from when it is not the light's own descriptor.
    pub fn provenance(&self) -> Option<&'static str> {
        if self.known == Some(false) {
            Some("Capabilities unknown for this model.")
        } else if self.vendor_default {
            Some("Vendor defaults for this model, not verified on this light.")
        } else if self.hardware_fallback {
            Some("Using a fallback hardware profile, not verified on this light.")
        } else {
            None
        }
    }

    pub fn supports_cct(&self) -> bool {
        self.cct == Some(true)
    }
    pub fn supports_hsi(&self) -> bool {
        self.hsi == Some(true) || self.rgb == Some(true)
    }
    pub fn supports_gm(&self) -> bool {
        self.gm == Some(true)
    }
    pub fn supports_fan(&self) -> bool {
        self.fan == Some(true)
    }
    pub fn supports_boost(&self) -> bool {
        self.boost == Some(true)
    }
    pub fn supports_identify(&self) -> bool {
        self.identify == Some(true)
    }
    pub fn has_effects(&self) -> bool {
        !self.effects.is_empty()
    }
}

fn lookup(obj: &Map<String, Value>, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|key| obj.get(*key).and_then(truthy))
}

fn truthy(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(v) => Some(*v),
        Value::Number(n) => Some(n.as_f64().is_some_and(|v| v != 0.0)),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "y" | "on" | "supported" => Some(true),
            "0" | "false" | "no" | "n" | "off" | "unsupported" => Some(false),
            _ => None,
        },
        Value::Array(a) => Some(!a.is_empty()),
        Value::Object(o) => Some(!o.is_empty()),
        Value::Null => None,
    }
}

fn numeric(obj: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| {
        let value = obj.get(*key)?;
        match value {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.parse().ok(),
            _ => None,
        }
    })
}

/// An unprovisioned device returned by sdk devices.scan. The reference is opaque and
/// expires when the SDK scan session changes.
#[derive(Clone, Debug, Default)]
pub struct ScanDevice {
    pub device_ref: String,
    pub name: String,
    pub rssi: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanOutcome {
    pub devices: Vec<ScanDevice>,
    pub cleanup: Option<String>,
    pub warnings: Vec<String>,
}

pub fn scan_outcome(value: &Value) -> ScanOutcome {
    let mut outcome = ScanOutcome::default();
    if let Some(list) = value.get("devices").and_then(Value::as_array) {
        for item in list {
            let Some(obj) = item.as_object() else { continue };
            let Some(reference) = obj.get("device_ref").and_then(Value::as_str).filter(|value| !value.is_empty()) else {
                continue;
            };
            outcome.devices.push(ScanDevice {
                device_ref: reference.to_owned(),
                name: obj
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or("Unnamed light")
                    .to_owned(),
                rssi: obj.get("rssi").and_then(Value::as_i64),
            });
        }
    }
    if let Some(cleanup) = value.get("scan_cleanup") {
        let confirmed = cleanup.get("confirmed").and_then(Value::as_bool);
        let error = cleanup.get("error").and_then(Value::as_str).filter(|error| !error.is_empty());
        outcome.cleanup = Some(match (confirmed, error) {
            (Some(true), _) => "Scan stopped".into(),
            (Some(false), Some(error)) => format!("Scan stop {error}"),
            (Some(false), None) => "Scan stop unconfirmed".into(),
            (None, _) => "Scan stop unconfirmed".into(),
        });
    }
    for warning in value.get("warnings").and_then(Value::as_array).into_iter().flatten() {
        if let Some(warning) = warning.as_str() {
            outcome.warnings.push(warning.replace('_', " "));
        }
    }
    outcome
}

/// A normalized SDK catalog method. The catalog is a data document, so the interface accepts
/// both a list and a name-keyed object and only invents arguments it can read.
#[derive(Clone, Debug, Default)]
pub struct SdkMethod {
    pub name: String,
    pub summary: String,
    pub args: Vec<SdkArg>,
    pub unsafe_note: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SdkArg {
    pub name: String,
    pub kind: SdkKind,
    pub required: bool,
    pub default: Option<Value>,
    pub description: String,
    pub choices: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SdkKind {
    #[default]
    String,
    Number,
    Integer,
    Bool,
    Object,
    Array,
    Enum,
}

impl SdkKind {
    pub fn label(&self) -> &'static str {
        match self {
            SdkKind::String => "text",
            SdkKind::Number => "number",
            SdkKind::Integer => "integer",
            SdkKind::Bool => "boolean",
            SdkKind::Object => "object",
            SdkKind::Array => "array",
            SdkKind::Enum => "choice",
        }
    }
}

pub fn parse_catalog(value: &Value) -> Vec<SdkMethod> {
    let candidate = ["methods", "operations", "catalog", "items"]
        .iter()
        .find_map(|key| value.get(*key))
        .unwrap_or(value);
    let mut methods = Vec::new();
    match candidate {
        Value::Array(items) => {
            for item in items {
                if let Some(method) = method_from(item, None) {
                    methods.push(method);
                }
            }
        }
        Value::Object(map) => {
            for (name, item) in map {
                if matches!(name.as_str(), "version" | "count" | "metadata" | "generated") {
                    continue;
                }
                if let Some(method) = method_from(item, Some(name)) {
                    methods.push(method);
                }
            }
        }
        _ => {}
    }
    methods.sort_by(|a, b| a.name.cmp(&b.name));
    methods
}

fn method_from(value: &Value, fallback: Option<&String>) -> Option<SdkMethod> {
    if let Some(name) = value.as_str() {
        return Some(SdkMethod { name: name.into(), summary: String::new(), ..SdkMethod::default() });
    }
    let obj = value.as_object()?;
    let name = obj
        .get("name")
        .or_else(|| obj.get("method"))
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback.cloned())?;
    let summary = obj
        .get("summary")
        .or_else(|| obj.get("description"))
        .or_else(|| obj.get("doc"))
        .or_else(|| obj.get("docstring"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut args = Vec::new();
    let arguments = obj
        .get("args")
        .or_else(|| obj.get("arguments"))
        .or_else(|| obj.get("params"))
        .or_else(|| obj.get("parameters"))
        .or_else(|| obj.get("signature"));
    if let Some(arguments) = arguments {
        match arguments {
            Value::Array(items) => {
                for item in items {
                    if let Some(arg) = arg_from(item, None) {
                        args.push(arg);
                    }
                }
            }
            Value::Object(map) => {
                let required: Vec<String> = obj
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default();
                for (name, item) in map {
                    if let Some(mut arg) = arg_from(item, Some(name)) {
                        arg.required = arg.required || required.iter().any(|r| r == name);
                        args.push(arg);
                    }
                }
            }
            _ => {}
        }
    }
    let unsafe_note = obj
        .get("unsafe")
        .and_then(truthy)
        .filter(|v| *v)
        .map(|_| "Catalog marks this operation unsafe.".to_owned())
        .or_else(|| {
            obj.get("safety")
                .or_else(|| obj.get("warning"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    Some(SdkMethod { name, summary, args, unsafe_note })
}

fn arg_from(value: &Value, fallback: Option<&String>) -> Option<SdkArg> {
    if let Some(name) = value.as_str() {
        return Some(SdkArg { name: name.into(), required: true, ..SdkArg::default() });
    }
    let obj = value.as_object()?;
    let name = obj
        .get("name")
        .or_else(|| obj.get("arg"))
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback.cloned())?;
    let type_name = obj
        .get("type")
        .or_else(|| obj.get("kind"))
        .or_else(|| obj.get("annotation"))
        .or_else(|| obj.get("py_type"))
        .and_then(Value::as_str)
        .unwrap_or("string");
    let choices: Vec<String> = obj
        .get("choices")
        .or_else(|| obj.get("enum"))
        .or_else(|| obj.get("values"))
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())).collect())
        .unwrap_or_default();
    let lower = type_name.to_ascii_lowercase();
    let kind = if !choices.is_empty() {
        SdkKind::Enum
    } else if lower.contains("bool") {
        SdkKind::Bool
    } else if lower.contains("int") {
        SdkKind::Integer
    } else if lower.contains("float") || lower.contains("double") || lower.contains("number") {
        SdkKind::Number
    } else if lower.contains("dict") || lower.contains("object") || lower.contains("map") {
        SdkKind::Object
    } else if lower.contains("list") || lower.contains("array") || lower.contains("tuple") {
        SdkKind::Array
    } else {
        SdkKind::String
    };
    let required = obj.get("required").and_then(truthy).unwrap_or(true);
    let description = obj
        .get("description")
        .or_else(|| obj.get("doc"))
        .or_else(|| obj.get("summary"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    Some(SdkArg {
        name,
        kind,
        required,
        default: obj.get("default").cloned().filter(|v| !v.is_null()),
        description,
        choices,
    })
}

pub fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

pub fn compact(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}
