//! Application state and the operations the interface can ask the control engine to perform.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

// std's Instant natively; a page clock on wasm32, where std's panics.
use rune::time::Instant;

use rune::{Key, KeyEvent, Pixels, TextEdit, Tx, Waker};
use serde_json::{Map, Value, json};

use crate::model::{
    Caps, CollectionItem, Fixture, ScanDevice, SdkKind, SdkMethod, Snapshot, compact, parse_catalog, pretty,
    scan_outcome,
};
use crate::camera;
use crate::camera_service::{CameraService, Event as CameraEvent};
use crate::rpc::{Client, Event, RpcError, app_home};
use crate::shortcuts::Shortcuts;
use crate::{demo, icons};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Lighting,
    Devices,
    LiveView,
    Scenes,
    Groups,
    Presets,
    QuickActions,
    Workspace,
    Sdk,
    Settings,
}

impl Tab {
    pub fn label(self) -> &'static str {
        match self {
            Tab::Lighting => "Lighting",
            Tab::Devices => "Devices",
            Tab::LiveView => "Live View",
            Tab::Scenes => "Scenes",
            Tab::Groups => "Groups",
            Tab::Presets => "Presets",
            Tab::QuickActions => "Quick actions",
            Tab::Workspace => "Workspaces",
            Tab::Sdk => "Mesh SDK",
            Tab::Settings => "Settings",
        }
    }

    pub fn icon(self) -> &'static rune::Icon {
        match self {
            Tab::Lighting => &icons::LAMP,
            Tab::Devices => &icons::DEVICES,
            Tab::LiveView => &icons::PLAY,
            Tab::Scenes => &icons::SCENES,
            Tab::Groups => &icons::GROUPS,
            Tab::Presets => &icons::PRESETS,
            Tab::QuickActions => &icons::BOLT,
            Tab::Workspace => &icons::WORKSPACE,
            Tab::Sdk => &icons::SDK,
            Tab::Settings => &icons::SETTINGS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    Groups,
    Scenes,
    Presets,
    QuickActions,
    Workspaces,
}

impl CollectionKind {
    pub fn key(self) -> &'static str {
        match self {
            CollectionKind::Groups => "groups",
            CollectionKind::Scenes => "scenes",
            CollectionKind::Presets => "presets",
            CollectionKind::QuickActions => "quick_actions",
            CollectionKind::Workspaces => "workspaces",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            CollectionKind::Groups => "Groups",
            CollectionKind::Scenes => "Scenes",
            CollectionKind::Presets => "Presets",
            CollectionKind::QuickActions => "Quick actions",
            CollectionKind::Workspaces => "Workspaces",
        }
    }

    pub fn singular(self) -> &'static str {
        match self {
            CollectionKind::Groups => "group",
            CollectionKind::Scenes => "scene",
            CollectionKind::Presets => "preset",
            CollectionKind::QuickActions => "quick action",
            CollectionKind::Workspaces => "workspace",
        }
    }

    pub fn icon(self) -> &'static rune::Icon {
        match self {
            CollectionKind::Groups => &icons::GROUPS,
            CollectionKind::Scenes => &icons::SCENES,
            CollectionKind::Presets => &icons::PRESETS,
            CollectionKind::QuickActions => &icons::BOLT,
            CollectionKind::Workspaces => &icons::WORKSPACE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftMode {
    Cct,
    Hsi,
}

#[derive(Clone, Debug)]
pub struct Draft {
    pub on: Option<bool>,
    pub brightness: f32,
    pub cct: f32,
    pub hue: f32,
    pub saturation: f32,
    pub gm: f32,
    pub mode: DraftMode,
    pub effect: Option<String>,
    pub parameters: TextEdit,
    /// The lights in a multi-light target report different brightness levels.
    pub mixed: bool,
    /// The lights in a multi-light target report different colours.
    pub mixed_colour: bool,
    /// Colour edits waiting for Apply (a mode switch, or a mixed multi-light target).
    pub colour_pending: bool,
}

impl Default for Draft {
    fn default() -> Self {
        Draft {
            on: None,
            brightness: 50.0,
            cct: 5600.0,
            hue: 208.0,
            saturation: 60.0,
            gm: 0.0,
            mode: DraftMode::Cct,
            effect: None,
            parameters: TextEdit::new(""),
            mixed: false,
            mixed_colour: false,
            colour_pending: false,
        }
    }
}

impl Draft {
    pub fn from_fixture(fixture: &Fixture) -> Draft {
        let mut draft = Draft::default();
        if let Some(state) = fixture.state.as_ref() {
            draft.on = state.on;
            if let Some(v) = state.brightness {
                draft.brightness = v as f32;
            }
            if let Some(v) = state.cct {
                draft.cct = v as f32;
            }
            if let Some(v) = state.hue {
                draft.hue = v as f32;
            }
            if let Some(v) = state.saturation {
                draft.saturation = v as f32;
            }
            if let Some(v) = state.gm {
                draft.gm = v as f32;
            }
            if state.mode.as_deref() == Some("hsi") {
                draft.mode = DraftMode::Hsi;
            }
        }
        draft
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Good,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub id: u64,
    pub tone: Tone,
    pub title: String,
    pub detail: String,
}

/// Seconds a non-error notice stays before it leaves on its own.
pub const NOTICE_SECONDS: f64 = 4.0;

/// The device cadence for streamed control: one write in flight, at most one every 200 ms.
const CONTROL_CADENCE: Duration = Duration::from_millis(200);

/// What the last light command did, shown next to the target instead of a notice per send.
#[derive(Clone, Debug)]
pub struct ControlStatus {
    pub label: String,
    pub tone: Tone,
    pub busy: bool,
}

/// One pending light command. The queue keeps only the latest command per target and mode, so
/// a fast drag never builds a backlog.
#[derive(Clone, Debug)]
struct QueuedControl {
    mode: String,
    target: String,
    args: Map<String, Value>,
    label: String,
    settle: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColourField {
    Cct,
    Gm,
    Hue,
    Saturation,
}

#[derive(Clone, Debug)]
pub struct Pending {
    pub label: String,
    pub action: String,
}

#[derive(Clone, Debug)]
pub struct CollectionForm {
    pub id: Option<String>,
    pub kind: CollectionKind,
    pub name: TextEdit,
    pub fixture_ids: HashSet<String>,
    pub brightness: f32,
    pub cct: f32,
    pub hue: f32,
    pub saturation: f32,
    pub gm: f32,
    pub mode: DraftMode,
    pub shortcut: TextEdit,
    pub layout: TextEdit,
    pub target: String,
    pub submitted: bool,
}

impl CollectionForm {
    pub fn new(kind: CollectionKind, draft: &Draft) -> CollectionForm {
        CollectionForm {
            id: None,
            kind,
            name: TextEdit::new(""),
            fixture_ids: HashSet::new(),
            brightness: draft.brightness,
            cct: draft.cct,
            hue: draft.hue,
            saturation: draft.saturation,
            gm: draft.gm,
            mode: draft.mode,
            shortcut: TextEdit::new(""),
            layout: TextEdit::new("{\n  \"columns\": 3,\n  \"notes\": \"\"\n}"),
            target: "all".into(),
            submitted: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SettingsPanel {
    pub edits: HashMap<String, TextEdit>,
    pub json_edits: HashMap<String, TextEdit>,
    pub bools: HashMap<String, bool>,
    pub import_path: TextEdit,
    pub import_summary: Option<String>,
    pub initialized: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareScope {
    Selected,
    All,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FirmwareKey {
    pub fixture_ids: Vec<String>,
    pub components: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct FirmwareErrorUi {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct FirmwarePanel {
    pub scope: FirmwareScope,
    pub components: Vec<String>,
    pub check: Option<Value>,
    pub check_key: Option<FirmwareKey>,
    pub downloads: Vec<Value>,
    pub downloads_key: Option<FirmwareKey>,
    pub plan: Vec<Value>,
    pub plan_key: Option<FirmwareKey>,
    pub confirm_install: bool,
    pub job_id: Option<String>,
    pub verify: Option<Value>,
    pub error: Option<FirmwareErrorUi>,
    pub stale: Option<String>,
    pub cancel_requested: bool,
}

impl Default for FirmwarePanel {
    fn default() -> Self {
        FirmwarePanel {
            scope: FirmwareScope::Selected,
            components: vec!["ctr".into(), "dr".into(), "ble".into()],
            check: None,
            check_key: None,
            downloads: Vec::new(),
            downloads_key: None,
            plan: Vec::new(),
            plan_key: None,
            confirm_install: false,
            job_id: None,
            verify: None,
            error: None,
            stale: None,
            cancel_requested: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceConfirmKind {
    Forget,
    Remove,
}

#[derive(Clone, Debug)]
pub struct DeviceConfirm {
    pub kind: DeviceConfirmKind,
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct SdkPanel {
    pub catalog: Option<Vec<SdkMethod>>,
    pub error: Option<String>,
    pub search: TextEdit,
    pub selected: Option<String>,
    pub edits: HashMap<String, TextEdit>,
    pub bools: HashMap<String, bool>,
    pub choices: HashMap<String, String>,
    pub raw: TextEdit,
    pub result: Option<String>,
    pub result_ok: Option<bool>,
}

pub struct App {
    pub demo: bool,
    pub home: PathBuf,
    pub client: Option<Client>,
    pub snapshot: Option<Snapshot>,
    pub revision: Option<i64>,
    engine_id: Option<String>,
    pub load_error: Option<String>,
    pub tab: Tab,
    pub selected_fixture: Option<String>,
    pub target: String,
    pub draft: Draft,
    pub draft_dirty: bool,
    pub pending: HashMap<u64, Pending>,
    next_id: u64,
    pub notice: Option<Notice>,
    notice_since: Option<f64>,
    notice_seq: u64,
    pub now: f64,
    pub menu_cursor: usize,
    /// The snapshot request started by an explicit Refresh; only that one says "Updated".
    refresh_id: Option<u64>,
    pub dragging: bool,
    pub control_status: Option<ControlStatus>,
    control_inflight: Option<(u64, bool)>,
    control_queue: Vec<QueuedControl>,
    control_last_sent: Option<Instant>,
    pub network_name: TextEdit,
    pub network_error: Option<String>,
    pub network_summary: Option<String>,
    pub scan_devices: Vec<ScanDevice>,
    pub scan_cleanup: Option<String>,
    pub scan_warnings: Vec<String>,
    pub scan_error: Option<String>,
    pub pair_target: Option<ScanDevice>,
    pub pair_name: TextEdit,
    pub pair_error: Option<String>,
    pub rename_edit: TextEdit,
    pub rename_for: Option<String>,
    pub rename_error: Option<String>,
    pub device_confirm: Option<DeviceConfirm>,
    pub device_error: Option<String>,
    pub firmware: FirmwarePanel,
    pub search: TextEdit,
    pub form: Option<CollectionForm>,
    pub confirm_delete: Option<(String, String)>,
    pub settings_panel: SettingsPanel,
    pub sdk_panel: SdkPanel,
    pub open: Option<String>,
    pub camera_devices: Option<Result<Vec<camera::CameraDevice>, String>>,
    pub camera_selected: Option<String>,
    pub camera_service: Option<CameraService>,
    pub camera_pending: Option<String>,
    pub camera_pixels: Option<Pixels>,
    pub camera_status: Option<camera::CameraStatus>,
    pub camera_error: Option<String>,
    camera_last_frame: u64,
    pub shortcuts: Option<Shortcuts>,
    pub shortcut_error: Option<String>,
    shortcuts_synced: Vec<(String, String)>,
}

impl App {
    pub fn init() -> App {
        let args = rune::extra_args();
        // rune.recipes' still (`--scene web`) is simulated lights: it never reaches the engine,
        // even without --demo.
        let web_scene = std::env::args().collect::<Vec<_>>().windows(2).any(|pair| pair[0] == "--scene" && pair[1] == "web");
        let demo = args.iter().any(|arg| arg == "--demo") || web_scene;
        let autostart = !args.iter().any(|arg| arg == "--no-autostart");
        let home = arg_value("--home").map(PathBuf::from).unwrap_or_else(app_home);
        let headless = std::env::args().any(|arg| {
            matches!(
                arg.as_str(),
                "--snap" | "--script" | "--tree" | "--trace" | "--frames" | "--strip" | "--list-scenes" | "--first-pixels" | "--list-windows"
            )
        });
        let (shortcuts, shortcut_error) = if demo || headless {
            (None, None)
        } else {
            match Shortcuts::new() {
                Ok(shortcuts) => (Some(shortcuts), None),
                Err(error) => (None, Some(error)),
            }
        };
        let mut app = App {
            demo,
            home,
            client: None,
            snapshot: None,
            revision: None,
            engine_id: None,
            load_error: None,
            tab: Tab::Lighting,
            selected_fixture: None,
            target: "all".into(),
            draft: Draft::default(),
            draft_dirty: false,
            pending: HashMap::new(),
            next_id: 1,
            notice: None,
            notice_since: None,
            notice_seq: 0,
            now: 0.0,
            menu_cursor: 0,
            refresh_id: None,
            dragging: false,
            control_status: None,
            control_inflight: None,
            control_queue: Vec::new(),
            control_last_sent: None,
            network_name: TextEdit::new("Glam"),
            network_error: None,
            network_summary: None,
            scan_devices: Vec::new(),
            scan_cleanup: None,
            scan_warnings: Vec::new(),
            scan_error: None,
            pair_target: None,
            pair_name: TextEdit::new(""),
            pair_error: None,
            rename_edit: TextEdit::new(""),
            rename_for: None,
            rename_error: None,
            device_confirm: None,
            device_error: None,
            firmware: FirmwarePanel::default(),
            search: TextEdit::new(""),
            form: None,
            confirm_delete: None,
            settings_panel: SettingsPanel::default(),
            sdk_panel: SdkPanel { raw: TextEdit::new("{}"), ..SdkPanel::default() },
            open: None,
            camera_devices: None,
            camera_selected: None,
            // No camera worker in the demo, nor in a browser (it needs a thread and AVFoundation).
            camera_service: if demo || cfg!(target_arch = "wasm32") { None } else { Some(CameraService::new()) },
            camera_pending: None,
            camera_pixels: None,
            camera_status: None,
            camera_error: None,
            camera_last_frame: 0,
            shortcuts,
            shortcut_error,
            shortcuts_synced: Vec::new(),
        };
        if demo {
            app.apply_value(demo::snapshot(), true);
        } else {
            let client = Client::new(app.home.clone(), autostart);
            app.client = Some(client);
            app.request_snapshot();
        }
        app
    }

    pub fn setup(&mut self, waker: Waker) {
        if let Some(client) = &self.client {
            client.set_waker(waker);
        }
    }

    pub fn poll(&mut self, t: f64, tx: &mut Tx) -> bool {
        self.now = t;
        let mut changed = false;
        if let Some(client) = self.client.as_ref() {
            let mut events = Vec::new();
            while let Some(event) = client.try_recv() {
                events.push(event);
            }
            for event in events {
                self.handle_event(event);
                changed = true;
            }
        }
        if self.tab != Tab::LiveView
            && self.camera_pending.as_deref() != Some("Stopping camera")
            && (self.camera_running() || self.camera_pending.as_deref() == Some("Opening camera"))
        {
            if let Some(service) = self.camera_service.as_ref() {
                service.stop();
                self.camera_pending = Some("Stopping camera".into());
                changed = true;
            }
        }
        if self.poll_camera() {
            changed = true;
        }
        let actions = self.shortcuts.as_ref().map(Shortcuts::drain).unwrap_or_default();
        for action in actions {
            if self.run_shortcut(&action) {
                changed = true;
            }
        }
        let had_inflight = self.control_inflight.is_some();
        if let Some(wait) = self.flush_control() {
            tx.wake_after(wait);
        }
        if self.control_inflight.is_some() != had_inflight {
            changed = true;
        }
        if let Some(remaining) = self.notice_remaining() {
            if remaining <= 0.0 {
                self.notice = None;
                self.notice_since = None;
            } else {
                tx.wake_after(Duration::from_millis(50));
            }
            changed = true;
        }
        changed
    }

    /// The share of a timed notice's life that is left, or None for no notice or an error.
    pub fn notice_remaining(&mut self) -> Option<f32> {
        let notice = self.notice.as_ref()?;
        if notice.tone == Tone::Error {
            return None;
        }
        let since = *self.notice_since.get_or_insert(self.now);
        Some((1.0 - (self.now - since) / NOTICE_SECONDS).clamp(0.0, 1.0) as f32)
    }

    pub fn notice_fraction(&self) -> Option<f32> {
        let notice = self.notice.as_ref()?;
        if notice.tone == Tone::Error {
            return None;
        }
        let since = self.notice_since.unwrap_or(self.now);
        Some((1.0 - (self.now - since) / NOTICE_SECONDS).clamp(0.0, 1.0) as f32)
    }

    fn sync_shortcuts(&mut self) {
        let Some(snapshot) = self.snapshot.as_ref() else { return };
        let mut bindings: Vec<(String, String)> = snapshot
            .quick_actions
            .iter()
            .filter_map(|item| {
                item.shortcut()
                    .filter(|shortcut| !shortcut.trim().is_empty())
                    .map(|shortcut| (item.id.clone(), accelerator_for_carbon(shortcut)))
            })
            .collect();
        bindings.sort();
        if bindings == self.shortcuts_synced {
            return;
        }
        let Some(shortcuts) = self.shortcuts.as_mut() else { return };
        match shortcuts.replace(&bindings) {
            Ok(()) => {
                self.shortcuts_synced = bindings;
                self.shortcut_error = None;
            }
            Err(error) => {
                let changed = self.shortcut_error.as_deref() != Some(error.as_str());
                self.shortcut_error = Some(error.clone());
                if changed {
                    self.notify(
                        Tone::Warning,
                        "Quick action shortcuts are not registered",
                        error,
                    );
                }
            }
        }
    }

    fn run_shortcut(&mut self, id: &str) -> bool {
        let Some(item) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.quick_actions.iter().find(|item| item.id == id))
        else {
            self.notify(Tone::Warning, "Quick action not found", "Its shortcut no longer matches a saved quick action.");
            return true;
        };
        let name = item.name.clone();
        self.send(
            "collection.apply",
            json!({ "kind": "quick_actions", "id": id, "target": self.target }),
            format!("Ran {name}"),
        );
        true
    }

    fn poll_camera(&mut self) -> bool {
        let (events, latest) = {
            let Some(service) = self.camera_service.as_ref() else { return false };
            let mut events = Vec::new();
            while let Some(event) = service.try_recv() {
                events.push(event);
            }
            (events, service.latest())
        };
        let mut changed = !events.is_empty();
        for event in events {
            match event {
                CameraEvent::Devices(Ok(devices)) => {
                    if self.camera_pending.as_deref() == Some("Finding cameras") {
                        self.camera_pending = None;
                    }
                    if self.camera_selected.is_none() {
                        self.camera_selected = devices.first().map(|device| device.id.clone());
                    }
                    self.camera_devices = Some(Ok(devices));
                    self.camera_error = None;
                }
                CameraEvent::Devices(Err(error)) => {
                    if self.camera_pending.as_deref() == Some("Finding cameras") {
                        self.camera_pending = None;
                    }
                    self.camera_error = Some(error.clone());
                    self.camera_devices = Some(Err(error));
                }
                CameraEvent::Started(Ok(status)) => {
                    self.camera_pending = None;
                    self.camera_last_frame = status.frames;
                    self.camera_status = Some(status);
                    self.camera_error = None;

                }
                CameraEvent::Started(Err(error)) => {
                    self.camera_pending = None;
                    self.camera_error = Some(error.clone());
                    self.notify(Tone::Error, "Camera did not start", error);
                }
                CameraEvent::Stopped => {
                    self.camera_pending = None;
                    self.camera_status = None;
                    self.camera_last_frame = 0;
                    if let Some(pixels) = self.camera_pixels.as_ref() {
                        pixels.set(0, 0, Vec::new());
                    }
                }
            }
        }
        let should_copy = match self.camera_status.as_ref() {
            Some(current) => current != &latest,
            None => latest.running || latest.frames > 0 || latest.error.is_some(),
        };
        if should_copy {
            let error = latest.error.clone();
            self.camera_last_frame = latest.frames;
            self.camera_status = Some(latest);
            if error.is_some() && self.camera_error != error {
                self.camera_error = error.clone();
                if let Some(error) = error {
                    self.notify(Tone::Error, "Camera stopped", error);
                }
            }
            changed = true;
        }
        changed
    }

    fn handle_event(&mut self, event: Event) {
        let Event::Response { id, result } = event;
        let pending = self.pending.remove(&id);
        if self.control_inflight.is_some_and(|(current, _)| current == id) {
            let label = pending.map(|pending| pending.label).unwrap_or_else(|| "Send".into());
            self.control_done(result, &label);
            return;
        }
        match result {
            Ok(value) => {
                let is_snapshot = value.get("fixtures").is_some() && value.get("connection").is_some();
                if is_snapshot {
                    self.apply_value(value.clone(), false);
                }
                if let Some(pending) = pending {
                    if pending.action == "snapshot" {
                        // Snapshots refresh the window quietly; only an explicit Refresh says so.
                        if self.refresh_id == Some(id) {
                            self.refresh_id = None;
                            self.notify(Tone::Good, "Updated", "");
                        }
                    } else if pending.action == "sdk.catalog" {
                        self.take_catalog(value.clone());
                    } else if pending.action == "devices.scan" {
                        self.take_scan(value.clone());
                    } else if pending.action == "network.create" {
                        self.take_network(value.clone());
                    } else if pending.action == "devices.pair" {
                        self.take_pair(value.clone());
                    } else if pending.action == "devices.rename" {
                        self.take_rename(value.clone());
                    } else if pending.action == "devices.forget" {
                        self.take_forget(value.clone());
                    } else if pending.action == "devices.remove" {
                        self.take_remove(value.clone());
                    } else if pending.action == "firmware.check" {
                        self.take_firmware_check(value.clone());
                    } else if pending.action == "firmware.download" {
                        self.take_firmware_download(value.clone());
                    } else if pending.action == "firmware.prepare" {
                        self.take_firmware_plan(value.clone());
                    } else if pending.action == "firmware.update" {
                        self.take_firmware_update(value.clone());
                    } else if pending.action == "jobs.cancel" {
                        self.take_cancel_request(value.clone());
                    } else if pending.action == "jobs.verify" {
                        self.take_firmware_verify(value.clone());
                    } else {
                        self.notice_for(&pending.action, &pending.label, &value);
                    }
                    if pending.action == "collection.put" {
                        self.form = None;
                    }
                    if pending.action == "collection.delete" {
                        self.confirm_delete = None;
                    }
                    if pending.action == "import_desktop" {
                        self.settings_panel.import_summary = Some(summarize(&value));
                    }
                    if pending.action == "sdk.call" {
                        self.sdk_panel.result = Some(pretty(&value));
                        self.sdk_panel.result_ok = Some(true);
                    }
                    if !matches!(pending.action.as_str(), "snapshot" | "shutdown") {
                        self.request_snapshot();
                    }
                }
            }
            Err(error) => {
                let label = pending.as_ref().map(|p| p.label.clone()).unwrap_or_else(|| "Request".into());
                let action = pending.as_ref().map(|p| p.action.clone());
                self.failed(&label, action.as_deref(), &error);
            }
        }
    }

    fn take_scan(&mut self, value: Value) {
        let outcome = scan_outcome(&value);
        let count = outcome.devices.len();
        self.scan_devices = outcome.devices;
        self.scan_cleanup = outcome.cleanup;
        self.scan_warnings = outcome.warnings;
        self.scan_error = None;
        self.pair_target = None;
        self.pair_error = None;
        if count == 0 {
            self.notify(
                Tone::Warning,
                "No unprovisioned lights found",
                "Put the light into pairing mode, keep it close to this Mac, then scan again.",
            );
        } else {
            let cleanup = self.scan_cleanup.clone().unwrap_or_else(|| "Scan stopped".into());
            let warning = if self.scan_warnings.is_empty() { String::new() } else { format!(" · {}", self.scan_warnings.join(", ")) };
            self.notify(
                Tone::Info,
                format!("Found {} unprovisioned light{}", count, if count == 1 { "" } else { "s" }),
                format!("{cleanup}{warning}"),
            );
        }
    }

    fn take_network(&mut self, value: Value) {
        let created = value.get("created").and_then(Value::as_bool) == Some(true);
        if !created {
            self.network_error = Some("The engine did not confirm a new network.".into());
            self.notify(Tone::Error, "Network not created", "No network was reported.");
            return;
        }
        let name = value
            .get("mesh")
            .and_then(|mesh| mesh.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("Glam")
            .to_owned();
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.network.configured = true;
            snapshot.network.name = name.clone();
        }
        self.network_error = None;
        self.network_summary = Some(format!("Network “{name}” created. You can scan and pair lights now."));
        self.notify(Tone::Good, "Network created", format!("{name} is ready. Scan for lights to pair."));
    }

    fn take_pair(&mut self, value: Value) {
        let paired = value.get("paired").and_then(Value::as_bool) == Some(true);
        if !paired {
            self.pair_error = Some("The engine did not confirm pairing. The local record was preserved.".into());
            self.notify(Tone::Error, "Pairing not confirmed", "The light was not reported as paired.");
            return;
        }
        let name = value
            .get("fixture")
            .and_then(|fixture| fixture.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .filter(|name| !name.is_empty())
            .or_else(|| {
                let typed = self.pair_name.text.trim();
                (!typed.is_empty()).then(|| typed.to_owned())
            })
            .unwrap_or_else(|| "Light".into());
        let stored = value.get("stored").and_then(Value::as_bool) == Some(true);
        let configured = value
            .get("all_group")
            .and_then(|group| group.get("subscribed"))
            .and_then(Value::as_bool)
            == Some(true);
        let warnings: Vec<String> = value
            .get("warnings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|warning| warning.replace('_', " "))
            .collect();
        self.scan_devices.clear();
        self.scan_clear_cleanup();
        self.pair_target = None;
        self.pair_error = None;
        self.pair_name = TextEdit::new("");
        let mut detail = Vec::new();
        if stored {
            detail.push("Local fixture record saved.".to_owned());
        } else {
            detail.push("The light paired, but its local record was not available; scan/status next.".to_owned());
        }
        if !configured {
            detail.push("All-group membership was not confirmed.".to_owned());
        }
        if !warnings.is_empty() {
            detail.push(format!("Warnings: {}", warnings.join(", ")));
        }
        let tone = if stored && configured { Tone::Good } else { Tone::Warning };
        self.notify(tone, format!("Paired {name}"), detail.join(" "));
    }

    fn scan_clear_cleanup(&mut self) {
        self.scan_cleanup = None;
        self.scan_warnings.clear();
        self.scan_error = None;
    }

    fn take_rename(&mut self, value: Value) {
        if value.get("renamed").and_then(Value::as_bool) != Some(true) {
            self.rename_error = Some("The engine did not confirm the rename.".into());
            return;
        }
        if let Some(fixture) = value.get("fixture") {
            let name = fixture.get("name").and_then(Value::as_str).unwrap_or("");
            if !name.is_empty() {
                self.rename_edit = TextEdit::new(name.to_owned());
            }
        }
        self.rename_error = None;
        self.notify(Tone::Good, "Light renamed", "");
    }

    fn take_forget(&mut self, value: Value) {
        if value.get("forgotten").and_then(Value::as_bool) != Some(true) {
            self.device_error = Some("The engine did not confirm the local removal.".into());
            return;
        }
        self.device_confirm = None;
        self.device_error = None;
        let reload = value.get("sdk_reload_required").and_then(Value::as_bool) == Some(true);
        self.notify(
            Tone::Good,
            "Forgotten locally",
            if reload { "The light was not reset. The engine will reload its SDK configuration." } else { "No reset was sent to the light." },
        );
    }

    fn take_remove(&mut self, value: Value) {
        if value.get("removed").and_then(Value::as_bool) != Some(true) {
            self.device_error = Some("The engine did not confirm removal; the local record was preserved.".into());
            self.device_confirm = None;
            return;
        }
        self.device_confirm = None;
        self.device_error = None;
        // reset.verification is {verified, source, reason}; say how the reset was proven.
        let proof = value.get("reset").and_then(|reset| reset.get("verification"));
        let source = proof.and_then(|proof| proof.get("source")).and_then(Value::as_str);
        let detail = match source {
            Some("unprovisioned_advertisement") => "The light was seen again as unpaired, so its record was removed.",
            Some("sdk") => "The SDK confirmed the reset, so its record was removed.",
            _ => "Its record was removed.",
        };
        self.notify(Tone::Good, "Light reset and removed", detail);
    }

    fn take_firmware_check(&mut self, value: Value) {
        let current = self.firmware_key();
        if current.is_none() || self.firmware.check_key != current {
            self.firmware.check = None;
            self.firmware.check_key = None;
            self.firmware.stale = Some("The selection changed during the check. Check again for the current selection.".into());
            self.firmware.error = None;
            return;
        }
        self.firmware.error = None;
        self.firmware.stale = None;
        let summary = value.get("summary");
        let errors = summary.and_then(|summary| summary.get("errors")).and_then(Value::as_u64).unwrap_or(0);
        let updates = summary
            .and_then(|summary| summary.get("updates_available"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        self.firmware.check = Some(value);
        self.notify(
            if errors > 0 { Tone::Warning } else { Tone::Info },
            "Firmware check finished",
            if errors > 0 {
                format!("{errors} light{} could not be checked. Nothing was installed.", if errors == 1 { "" } else { "s" })
            } else if updates > 0 {
                format!("{updates} update{} available. Nothing was installed.", if updates == 1 { "" } else { "s" })
            } else {
                "No update was confirmed as available. Unknown metadata stays unknown.".into()
            },
        );
    }

    fn take_firmware_download(&mut self, value: Value) {
        let current = self.firmware_key();
        if current.is_none() || self.firmware.downloads_key != current {
            self.firmware.downloads.clear();
            self.firmware.downloads_key = None;
            self.firmware.stale = Some("The selection changed during download. Check and download again.".into());
            self.firmware.error = None;
            self.notify(Tone::Warning, "Download was for an earlier selection", "Nothing was installed. Check and download again.");
            return;
        }
        let mut artifacts = Vec::new();
        let mut errors = 0u64;
        for entry in value.get("fixtures").and_then(Value::as_array).into_iter().flatten() {
            if entry.get("error").is_some() {
                errors += 1;
            }
            if let Some(result) = entry.get("result").filter(|result| result.is_object()) {
                artifacts.push(result.clone());
            }
        }
        self.firmware.downloads = artifacts;
        self.firmware.plan.clear();
        self.firmware.plan_key = None;
        self.firmware.confirm_install = false;
        self.firmware.verify = None;
        self.firmware.error = None;
        self.firmware.stale = None;
        self.notify(
            if errors > 0 { Tone::Warning } else { Tone::Info },
            "Firmware downloaded",
            if errors > 0 {
                "Some packages failed. Nothing was installed.".to_owned()
            } else {
                "Packages are saved by the engine. Nothing was installed.".to_owned()
            },
        );
    }

    fn take_firmware_plan(&mut self, value: Value) {
        let current = self.firmware_key();
        if current.is_none() || self.firmware.plan_key != current {
            self.firmware.plan.clear();
            self.firmware.plan_key = None;
            self.firmware.stale = Some("The selection changed while the plan was being prepared. Prepare it again.".into());
            self.firmware.confirm_install = false;
            self.notify(Tone::Warning, "Plan discarded", "The selection changed; nothing will be installed from the old plan.");
            return;
        }
        let plans: Vec<Value> = value.as_array().cloned().unwrap_or_default();
        if plans.is_empty() {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "empty_plan".into(),
                message: "The engine returned no installable firmware steps.".into(),
            });
            self.firmware.plan.clear();
            return;
        }
        self.firmware.error = None;
        self.firmware.stale = None;
        self.firmware.plan = plans;
        self.firmware.confirm_install = false;
        self.notify(Tone::Info, "Update plan ready", "Nothing has been installed. Review the steps and confirm explicitly.");
    }

    fn take_firmware_update(&mut self, value: Value) {
        let Some(job_id) = value.get("job_id").and_then(Value::as_str) else {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "job_missing".into(),
                message: "The engine did not return a firmware job id.".into(),
            });
            return;
        };
        self.firmware.job_id = Some(job_id.to_owned());
        self.firmware.cancel_requested = false;
        self.firmware.verify = None;
        self.firmware.error = None;
        self.firmware.confirm_install = false;
        self.firmware.plan.clear();
        self.firmware.plan_key = None;
        self.notify(
            Tone::Info,
            "Firmware queued",
            "The job has not finished. Follow its progress; a queued reply is not success.",
        );
    }

    fn take_cancel_request(&mut self, value: Value) {
        if value.get("cancel_requested").and_then(Value::as_bool) == Some(true) {
            self.firmware.cancel_requested = true;
            self.notify(
                Tone::Info,
                "Cancellation requested",
                "The job has not reached a terminal state yet. Wait for the engine to confirm cancelled or another outcome.",
            );
        } else {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "cancel_not_requested".into(),
                message: "The engine did not accept a cancellation request.".into(),
            });
        }
    }

    fn take_firmware_verify(&mut self, value: Value) {
        let checks = value.get("verification").and_then(Value::as_array).cloned().unwrap_or_default();
        let all_ok = !checks.is_empty()
            && checks.iter().all(|check| check.get("verified").and_then(Value::as_bool) == Some(true));
        self.firmware.verify = Some(value);
        self.firmware.cancel_requested = false;
        self.notify(
            if all_ok { Tone::Good } else { Tone::Warning },
            if all_ok { "Firmware verified" } else { "Firmware not verified" },
            if all_ok {
                "Fresh version readback matched every attempted step."
            } else {
                "The fresh readback did not confirm every expected version."
            },
        );
    }

    fn apply_value(&mut self, value: Value, demo_seed: bool) {
        let parsed: Snapshot = match serde_json::from_value(value) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.load_error = Some(format!("The engine snapshot is not readable: {error}"));
                return;
            }
        };
        // A different engine instance restarts its revision count, so its first snapshot is
        // the truth even when its revision is lower. Snapshots without an id keep the old rule.
        let new_instance = !demo_seed && parsed.engine_id.is_some() && parsed.engine_id != self.engine_id;
        if !demo_seed
            && !new_instance
            && let (Some(current), Some(incoming)) = (self.revision, parsed.revision)
            && incoming < current
        {
            return;
        }
        if new_instance {
            if self.engine_id.is_some() {
                // A confirmation or an unconfirmed draft from the old instance no longer describes
                // these lights. A drag or a queued command stays the person's.
                self.control_status = None;
                if !self.dragging && !self.control_busy() {
                    self.draft_dirty = false;
                    self.draft.colour_pending = false;
                }
            }
            self.engine_id = parsed.engine_id.clone();
            self.revision = parsed.revision;
        }
        self.revision = parsed.revision.or(self.revision);
        self.load_error = None;
        let previous_selected = self.selected_fixture.clone();
        let selected_still_there = self
            .selected_fixture
            .as_ref()
            .is_some_and(|id| parsed.fixtures.iter().any(|fixture| &fixture.id == id));
        if !selected_still_there {
            self.selected_fixture = parsed.fixtures.first().map(|fixture| fixture.id.clone());
        }
        let target_still_there = self.target == "all"
            || parsed
                .fixtures
                .iter()
                .any(|fixture| fixture.id == self.target || fixture.key == self.target || fixture.name == self.target);
        if !target_still_there {
            self.target = "all".into();
        }
        self.snapshot = Some(parsed);
        self.sync_device_selection();
        if self.firmware.scope == FirmwareScope::Selected && previous_selected != self.selected_fixture {
            self.invalidate_firmware_plan("The selected light changed. Check and download again.");
        }
        if self.firmware.cancel_requested {
            let terminal = self
                .firmware_job()
                .and_then(|job| job.get("state"))
                .and_then(Value::as_str)
                .is_some_and(|state| matches!(state, "cancelled" | "succeeded" | "failed" | "unconfirmed" | "partial"));
            if terminal {
                self.firmware.cancel_requested = false;
            }
        }
        if !self.draft_dirty && !self.control_busy() {
            self.sync_draft();
        }
        self.ensure_settings();
        if !self.demo {
            self.sync_shortcuts();
        }
    }

    fn failed(&mut self, label: &str, action: Option<&str>, error: &RpcError) {
        if error.code == "engine_unavailable" || error.code == "engine_start_failed" {
            self.load_error = Some(error.message.clone());
        }
        if action == Some("sdk.call") {
            self.sdk_panel.result = Some(format!("{}: {}", error.code, error.message));
            self.sdk_panel.result_ok = Some(false);
        }
        if action == Some("collection.put") {
            if let Some(form) = self.form.as_mut() {
                form.submitted = false;
            }
        }
        match action {
            Some("devices.scan") => {
                self.scan_error = Some(if error.code == "network_required" {
                    "Create a network before scanning. An empty profile has no mesh yet.".into()
                } else {
                    error.message.clone()
                });
                self.notify(Tone::Error, "Scan failed", self.scan_error.clone().unwrap_or_default());
            }
            Some("network.create") => {
                self.network_error = Some(if error.code == "store_not_empty" {
                    "This profile already has a network. Scan for lights instead of creating another.".into()
                } else {
                    error.message.clone()
                });
                self.notify(Tone::Error, "Network not created", self.network_error.clone().unwrap_or_default());
            }
            Some("devices.pair") => {
                let expired = matches!(error.code.as_str(), "invalid_argument" | "fixture_not_found");
                self.pair_error = Some(if expired {
                    "This scan reference is no longer valid. Scan again and choose the light from the fresh results.".into()
                } else {
                    error.message.clone()
                });
                self.notify(
                    if error.code == "pair_unconfirmed" { Tone::Warning } else { Tone::Error },
                    "Pairing not completed",
                    self.pair_error.clone().unwrap_or_default(),
                );
            }
            Some("devices.rename") => {
                self.rename_error = Some(error.message.clone());
                self.notify(Tone::Error, "Rename not confirmed", error.message.clone());
            }
            Some("devices.forget") => {
                self.device_error = Some(error.message.clone());
                self.notify(Tone::Error, "Local removal not confirmed", error.message.clone());
            }
            Some("devices.remove") => {
                if error.code == "reset_unconfirmed" {
                    self.device_error = Some(
                        "The reset wasn't confirmed, so this light's record was kept. If you reset it by hand, use Forget on this Mac.".into(),
                    );
                    self.notify(Tone::Warning, "Reset not confirmed", "The light's record was kept.");
                } else {
                    self.device_error = Some(error.message.clone());
                    self.notify(Tone::Error, "Reset/removal failed", error.message.clone());
                }
                self.device_confirm = None;
            }
            Some("firmware.check" | "firmware.download" | "firmware.prepare" | "firmware.update" | "jobs.verify") => {
                self.firmware.error = Some(FirmwareErrorUi { code: error.code.clone(), message: error.message.clone() });
                if action == Some("firmware.prepare") {
                    self.firmware.plan.clear();
                    self.firmware.plan_key = None;
                    self.firmware.confirm_install = false;
                }
                self.notify(
                    if matches!(error.code.as_str(), "busy" | "reset_unconfirmed") { Tone::Warning } else { Tone::Error },
                    format!("{label} failed"),
                    format!("{}: {}", error.code, error.message),
                );
            }
            Some("jobs.cancel") => {
                self.firmware.cancel_requested = false;
                self.firmware.error = Some(FirmwareErrorUi { code: error.code.clone(), message: error.message.clone() });
                self.notify(Tone::Warning, "Cancellation not requested", error.message.clone());
            }
            _ => {
                if action.is_none() {
                    return;
                }
                let mut words = label.chars();
                let lowered = words.next().map(|first| first.to_lowercase().collect::<String>() + words.as_str()).unwrap_or_default();
                self.notify(Tone::Error, format!("Could not {lowered}"), format!("{}: {}", error.code, error.message));
            }
        }
    }

    pub fn notify(&mut self, tone: Tone, title: impl Into<String>, detail: impl Into<String>) {
        let detail = crate::ui::widgets::short(&detail.into(), 280);
        self.notice_seq = self.notice_seq.wrapping_add(1);
        self.notice = Some(Notice { id: self.notice_seq, tone, title: title.into(), detail });
        self.notice_since = None;
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    pub fn request_snapshot(&mut self) {
        self.send("snapshot", json!({}), "Refresh");
    }

    pub fn connect(&mut self) {
        self.send("connect", json!({}), "Connect");
    }

    pub fn disconnect(&mut self) {
        self.send("disconnect", json!({}), "Disconnect");
    }

    pub fn scan(&mut self) {
        self.scan_devices.clear();
        self.scan_cleanup = None;
        self.scan_warnings.clear();
        self.scan_error = None;
        self.pair_target = None;
        self.pair_error = None;
        self.send("devices.scan", json!({}), "Scan for lights");
    }

    pub fn request_status(&mut self, target: &str) {
        self.send("status", json!({ "target": target }), "Read status");
    }

    pub fn create_network(&mut self) {
        let name = self.network_name.text.trim().to_owned();
        if name.is_empty() {
            self.network_error = Some("Give the network a name.".into());
            return;
        }
        self.network_error = None;
        self.network_summary = None;
        self.send("network.create", json!({ "name": name }), "Create network");
    }

    pub fn clear_scan_results(&mut self) {
        self.scan_devices.clear();
        self.scan_clear_cleanup();
        self.pair_target = None;
        self.pair_error = None;
    }

    pub fn begin_pair(&mut self, device: ScanDevice) {
        self.pair_name = TextEdit::new(device.name.clone());
        self.pair_target = Some(device);
        self.pair_error = None;
    }

    pub fn cancel_pair(&mut self) {
        self.pair_target = None;
        self.pair_error = None;
    }

    pub fn confirm_pair(&mut self) {
        let Some(device) = self.pair_target.clone() else { return };
        let name = self.pair_name.text.trim().to_owned();
        let mut args = Map::new();
        args.insert("device_ref".into(), Value::String(device.device_ref.clone()));
        args.insert("confirm".into(), Value::Bool(true));
        if !name.is_empty() {
            args.insert("name".into(), Value::String(name));
        }
        self.pair_error = None;
        self.send("devices.pair", Value::Object(args), "Pair light");
    }

    pub fn sync_device_selection(&mut self) {
        let id = self.selected_fixture.clone();
        if self.rename_for == id {
            return;
        }
        self.rename_for = id.clone();
        self.device_confirm = None;
        self.device_error = None;
        self.rename_error = None;
        self.rename_edit = TextEdit::new(
            id.as_ref()
                .and_then(|id| self.fixtures().iter().find(|fixture| &fixture.id == id))
                .map(|fixture| fixture.display_name().to_owned())
                .unwrap_or_default(),
        );
    }

    pub fn rename_fixture(&mut self) {
        let Some(id) = self.rename_for.clone() else { return };
        let name = self.rename_edit.text.trim().to_owned();
        if name.is_empty() {
            self.rename_error = Some("Give the light a name.".into());
            return;
        }
        self.rename_error = None;
        self.device_error = None;
        self.send("devices.rename", json!({ "id": id, "name": name }), "Rename light");
    }

    pub fn ask_forget(&mut self) {
        let Some(fixture) = self.selected() else { return };
        self.device_confirm = Some(DeviceConfirm {
            kind: DeviceConfirmKind::Forget,
            id: fixture.id.clone(),
            name: fixture.display_name().to_owned(),
        });
        self.device_error = None;
    }

    pub fn ask_remove(&mut self) {
        let Some(fixture) = self.selected() else { return };
        self.device_confirm = Some(DeviceConfirm {
            kind: DeviceConfirmKind::Remove,
            id: fixture.id.clone(),
            name: fixture.display_name().to_owned(),
        });
        self.device_error = None;
    }

    pub fn cancel_device_confirm(&mut self) {
        self.device_confirm = None;
    }

    pub fn confirm_device_action(&mut self) {
        let Some(action) = self.device_confirm.clone() else { return };
        self.device_error = None;
        let label = match action.kind {
            DeviceConfirmKind::Forget => "Forget light locally",
            DeviceConfirmKind::Remove => "Reset and remove light",
        };
        let name = match action.kind {
            DeviceConfirmKind::Forget => "devices.forget",
            DeviceConfirmKind::Remove => "devices.remove",
        };
        self.send(name, json!({ "id": action.id, "confirm": true }), label);
    }

    fn clear_firmware_results(&mut self) {
        self.firmware.check = None;
        self.firmware.check_key = None;
        self.firmware.downloads.clear();
        self.firmware.downloads_key = None;
        self.firmware.plan.clear();
        self.firmware.plan_key = None;
        self.firmware.confirm_install = false;
        self.firmware.verify = None;
        self.firmware.error = None;
        self.firmware.stale = None;
    }

    fn firmware_key(&self) -> Option<FirmwareKey> {
        let mut fixture_ids: Vec<String> = match self.firmware.scope {
            FirmwareScope::Selected => self.selected_fixture.iter().cloned().collect(),
            FirmwareScope::All => self.fixtures().iter().map(|fixture| fixture.id.clone()).collect(),
        };
        if fixture_ids.is_empty() {
            return None;
        }
        fixture_ids.sort();
        let mut components: Vec<String> = Vec::new();
        for component in ["ctr", "dr", "ble", "bt", "rf"] {
            if self.firmware.components.iter().any(|value| value == component) {
                components.push(component.to_owned());
            }
        }
        if components.is_empty() {
            return None;
        }
        Some(FirmwareKey { fixture_ids, components })
    }

    fn invalidate_firmware_plan(&mut self, reason: &str) {
        if self.firmware.plan.is_empty() && self.firmware.downloads.is_empty() && self.firmware.check.is_none() {
            return;
        }
        self.firmware.plan.clear();
        self.firmware.plan_key = None;
        self.firmware.confirm_install = false;
        self.firmware.downloads.clear();
        self.firmware.downloads_key = None;
        self.firmware.check = None;
        self.firmware.check_key = None;
        self.firmware.verify = None;
        self.firmware.stale = Some(reason.into());
    }

    pub fn firmware_set_scope(&mut self, scope: FirmwareScope) {
        if self.firmware.scope == scope || self.firmware_change_blocked() {
            return;
        }
        self.firmware.scope = scope;
        self.invalidate_firmware_plan("The selected lights changed. Check and download again.");
    }

    pub fn firmware_toggle_component(&mut self, component: &str) {
        if !["ctr", "dr", "ble", "bt", "rf"].contains(&component) || self.firmware_change_blocked() {
            return;
        }
        if self.firmware.components.iter().any(|value| value == component) {
            if self.firmware.components.len() == 1 {
                return;
            }
            self.firmware.components.retain(|value| value != component);
        } else {
            self.firmware.components.push(component.to_owned());
        }
        self.invalidate_firmware_plan("The component selection changed. Check and download again.");
    }

    fn firmware_args(&self) -> Option<Value> {
        let key = self.firmware_key()?;
        Some(json!({ "fixture_ids": key.fixture_ids, "components": key.components }))
    }

    fn firmware_job_active(&self) -> bool {
        self.snapshot
            .as_ref()
            .map(|snapshot| snapshot.jobs.iter().any(|job| {
                matches!(job.get("state").and_then(Value::as_str), Some("queued" | "running"))
            }))
            .unwrap_or(false)
    }

    pub fn firmware_job(&self) -> Option<&Value> {
        let id = self.firmware.job_id.as_deref()?;
        self.snapshot
            .as_ref()?
            .jobs
            .iter()
            .find(|job| job.get("id").and_then(Value::as_str) == Some(id))
    }

    pub fn firmware_busy_elsewhere(&self) -> bool {
        self.firmware_job_active()
    }

    fn firmware_change_blocked(&self) -> bool {
        self.firmware_job_active()
            || ["firmware.check", "firmware.download", "firmware.prepare", "firmware.update", "jobs.cancel", "jobs.verify"]
                .iter()
                .any(|action| self.is_pending(action))
    }

    /// The prepared plan still matches the lights and components selected now.
    pub fn firmware_plan_current(&self) -> bool {
        !self.firmware.plan.is_empty() && self.firmware.plan_key.is_some() && self.firmware.plan_key == self.firmware_key()
    }

    pub fn firmware_selection_ready(&self) -> bool {
        self.firmware_key().is_some()
    }

    pub fn firmware_can_prepare(&self) -> bool {
        let Some(key) = self.firmware_key() else { return false };
        self.firmware.downloads_key.as_ref() == Some(&key)
            && !self.firmware.downloads.is_empty()
            && ["ctr", "dr", "ble"]
                .into_iter()
                .any(|component| key.components.iter().any(|value| value == component))
    }

    pub fn firmware_check(&mut self) {
        if self.firmware_job_active() {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "busy".into(),
                message: "A firmware job is running. Wait for it to finish or cancel it.".into(),
            });
            return;
        }
        let Some(key) = self.firmware_key() else {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "selection_required".into(),
                message: "Select at least one light and component.".into(),
            });
            return;
        };
        let Some(args) = self.firmware_args() else { return };
        self.clear_firmware_results();
        self.firmware.check_key = Some(key);
        self.send("firmware.check", args, "Check firmware");
    }

    pub fn firmware_download(&mut self) {
        if self.firmware_job_active() {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "busy".into(),
                message: "A firmware job is running. Wait for it to finish or cancel it.".into(),
            });
            return;
        }
        let Some(key) = self.firmware_key() else {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "selection_required".into(),
                message: "Select at least one light and component.".into(),
            });
            return;
        };
        let Some(args) = self.firmware_args() else { return };
        self.firmware.downloads.clear();
        self.firmware.downloads_key = Some(key);
        self.firmware.plan.clear();
        self.firmware.plan_key = None;
        self.firmware.confirm_install = false;
        self.firmware.verify = None;
        self.firmware.error = None;
        self.send("firmware.download", args, "Download firmware");
    }

    fn firmware_installable(&self) -> Vec<String> {
        ["ctr", "dr", "ble"]
            .into_iter()
            .filter(|component| self.firmware.components.iter().any(|value| value == component))
            .map(str::to_owned)
            .collect()
    }

    fn firmware_artifacts(&self, components: &[String]) -> Vec<Value> {
        let Some(key) = self.firmware_key() else { return Vec::new() };
        self.firmware
            .downloads
            .iter()
            .filter(|artifact| {
                let fixture = artifact.get("fixture_id").and_then(Value::as_str);
                let component = artifact.get("component").and_then(Value::as_str);
                fixture.is_some_and(|id| key.fixture_ids.iter().any(|known| known == id))
                    && component.is_some_and(|component| components.iter().any(|known| known == component))
            })
            .cloned()
            .collect()
    }

    pub fn firmware_prepare(&mut self) {
        if self.firmware_job_active() {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "busy".into(),
                message: "A firmware job is running. Wait for it to finish or cancel it.".into(),
            });
            return;
        }
        let components = self.firmware_installable();
        if components.is_empty() {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "download_only".into(),
                message: "BT and RF are download/check only. Select CTR, DR or BLE to prepare an install.".into(),
            });
            return;
        }
        let Some(key) = self.firmware_key() else { return };
        if self.firmware.downloads_key.as_ref() != Some(&key) {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "download_required".into(),
                message: "Download the selected components for this exact selection before preparing an install.".into(),
            });
            return;
        }
        let artifacts = self.firmware_artifacts(&components);
        if artifacts.is_empty() {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "download_required".into(),
                message: "No downloaded artifact matches this selection.".into(),
            });
            return;
        }
        self.firmware.plan.clear();
        self.firmware.plan_key = Some(key.clone());
        self.firmware.confirm_install = false;
        self.firmware.error = None;
        self.send(
            "firmware.prepare",
            json!({
                "fixture_ids": key.fixture_ids,
                "components": components,
                "artifacts": artifacts,
                "confirm": true
            }),
            "Prepare firmware update",
        );
    }

    pub fn firmware_request_install(&mut self) {
        if self.firmware.plan.is_empty() {
            return;
        }
        self.firmware.confirm_install = true;
    }

    pub fn firmware_cancel_install(&mut self) {
        self.firmware.confirm_install = false;
    }

    pub fn firmware_confirm_install(&mut self) {
        if !self.firmware.confirm_install || self.firmware.plan.is_empty() {
            return;
        }
        if self.firmware_job_active() {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "busy".into(),
                message: "A firmware job is already running.".into(),
            });
            return;
        }
        let unconfirmed = self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.jobs.iter().any(|job| job.get("state").and_then(Value::as_str) == Some("unconfirmed"))
        });
        if unconfirmed {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "unconfirmed".into(),
                message: "Verify the previous firmware outcome before starting another install.".into(),
            });
            self.firmware.confirm_install = false;
            return;
        }
        let Some(key) = self.firmware_key() else { return };
        if self.firmware.plan_key.as_ref() != Some(&key) {
            self.firmware.error = Some(FirmwareErrorUi {
                code: "stale_plan".into(),
                message: "The selection changed after this plan was prepared. Prepare it again.".into(),
            });
            self.firmware.confirm_install = false;
            return;
        }
        let components: Vec<String> = ["ctr", "dr", "ble"]
            .into_iter()
            .filter(|component| key.components.iter().any(|value| value == component))
            .map(str::to_owned)
            .collect();
        let artifacts = self.firmware_artifacts(&components);
        self.firmware.error = None;
        self.firmware.confirm_install = false;
        self.send(
            "firmware.update",
            json!({
                "fixture_ids": key.fixture_ids,
                "components": components,
                "artifacts": artifacts,
                "confirm": true
            }),
            "Install firmware",
        );
    }

    pub fn firmware_cancel_job(&mut self) {
        let Some(id) = self.firmware.job_id.clone() else { return };
        self.firmware.error = None;
        let queued = self.send_tracked("jobs.cancel", json!({ "id": id }), "Cancel firmware job").is_some();
        self.firmware.cancel_requested = queued;
    }

    pub fn firmware_verify_job(&mut self) {
        let Some(id) = self.firmware.job_id.clone() else { return };
        self.firmware.error = None;
        self.send("jobs.verify", json!({ "id": id }), "Verify firmware");
    }

    pub fn import_desktop(&mut self) {
        let path = self.settings_panel.import_path.text.trim().to_owned();
        let args = if path.is_empty() { json!({}) } else { json!({ "path": path }) };
        self.send("import_desktop", args, "Import Desktop data");
    }

    pub fn save_settings(&mut self) {
        let Some(snapshot) = self.snapshot.as_ref() else {
            self.notify(Tone::Warning, "No snapshot yet", "Wait for the engine before saving settings.");
            return;
        };
        let Some(settings) = snapshot.settings.as_object() else {
            self.notify(Tone::Warning, "No settings object", "The engine did not report settings.");
            return;
        };
        let mut values = Map::new();
        for (key, current) in settings {
            match current {
                Value::Bool(_) => {
                    if let Some(value) = self.settings_panel.bools.get(key) {
                        values.insert(key.clone(), Value::Bool(*value));
                    }
                }
                Value::Number(_) => {
                    let text = self.settings_panel.edits.get(key).map(|e| e.text.trim()).unwrap_or_default();
                    match text.parse::<f64>() {
                        Ok(value) => {
                            values.insert(key.clone(), serde_json::json!(value));
                        }
                        Err(_) => {
                            self.notify(Tone::Error, "Setting is not a number", format!("{key}: {text}"));
                            return;
                        }
                    }
                }
                Value::String(_) => {
                    let text = self.settings_panel.edits.get(key).map(|e| e.text.clone()).unwrap_or_default();
                    values.insert(key.clone(), Value::String(text));
                }
                _ => {
                    let text = self.settings_panel.json_edits.get(key).map(|e| e.text.clone()).unwrap_or_default();
                    match serde_json::from_str::<Value>(&text) {
                        Ok(value) => {
                            values.insert(key.clone(), value);
                        }
                        Err(error) => {
                            self.notify(Tone::Error, "Setting is not valid JSON", format!("{key}: {error}"));
                            return;
                        }
                    }
                }
            }
        }
        self.send("settings.set", json!({ "values": Value::Object(values) }), "Save settings");
    }

    pub fn reload_settings(&mut self) {
        self.settings_panel = SettingsPanel::default();
        self.ensure_settings();
        self.notify(Tone::Info, "Settings reloaded", "Values now follow the last snapshot.");
    }

    pub fn ensure_settings(&mut self) {
        let Some(settings) = self.snapshot.as_ref().and_then(|s| s.settings.as_object()).cloned() else { return };
        for (key, value) in settings {
            match value {
                Value::Bool(on) => {
                    self.settings_panel.bools.entry(key).or_insert(on);
                }
                Value::Number(number) => {
                    self.settings_panel
                        .edits
                        .entry(key)
                        .or_insert_with(|| TextEdit::new(number.to_string()));
                }
                Value::String(text) => {
                    self.settings_panel.edits.entry(key).or_insert_with(|| TextEdit::new(text));
                }
                other => {
                    self.settings_panel
                        .json_edits
                        .entry(key)
                        .or_insert_with(|| TextEdit::new(pretty(&other)));
                }
            }
        }
        self.settings_panel.initialized = true;
    }

    fn send(&mut self, action: &str, args: Value, label: impl Into<String>) {
        self.send_tracked(action, args, label);
    }

    fn send_tracked(&mut self, action: &str, args: Value, label: impl Into<String>) -> Option<u64> {
        let label = label.into();
        if self.demo {
            self.demo_action(action, args, &label);
            return None;
        }
        let Some(client) = self.client.as_ref() else {
            self.notify(Tone::Error, "No engine", "This window has no connection to the lighting engine.");
            return None;
        };
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.pending.insert(id, Pending { label, action: action.into() });
        if let Err(error) = client.request(id, action, args) {
            self.pending.remove(&id);
            self.notify(Tone::Error, "The request could not be queued", error);
            return None;
        }
        Some(id)
    }

    /// Foreground work worth showing in the header. Background refreshes and light commands
    /// (which report next to the target) are left out.
    pub fn pending_label(&self) -> Option<&str> {
        self.pending
            .values()
            .find(|pending| !matches!(pending.action.as_str(), "snapshot" | "control"))
            .map(|pending| pending.label.as_str())
    }

    /// Refresh on request: also lets the controls follow the observed state again.
    pub fn refresh(&mut self) {
        if !self.dragging && !self.control_busy() {
            self.draft_dirty = false;
            self.draft.colour_pending = false;
        }
        self.refresh_id = self.send_tracked("snapshot", json!({}), "Refresh");
    }

    pub fn is_pending(&self, action: &str) -> bool {
        self.pending.values().any(|pending| pending.action == action)
    }

    fn notice_for(&mut self, action: &str, label: &str, value: &Value) {
        match action {
            "connect" => self.notify(Tone::Good, "Connected", ""),
            "disconnect" => self.notify(Tone::Info, "Disconnected", ""),
            "status" => {
                let rows = value.as_array().map(Vec::as_slice).unwrap_or(&[]);
                let known = rows.iter().filter(|row| !row.get("state").unwrap_or(&Value::Null).is_null()).count();
                self.notify(
                    Tone::Info,
                    "Status read",
                    format!("{known} of {} replied. Lights that did not reply stay unknown.", crate::ui::widgets::plural(rows.len(), "light", "lights")),
                );
            }
            "control" => self.notify(Tone::Good, format!("{label} sent"), ""),
            "collection.apply" => {
                let confirmed = value.get("acknowledged").and_then(Value::as_bool) == Some(true);
                self.notify(Tone::Good, label, if confirmed { "Confirmed by the lights." } else { "" });
            }
            "collection.put" => {
                let name = value.get("name").and_then(Value::as_str).unwrap_or("Item");
                self.notify(Tone::Good, format!("Saved {name}"), "");
            }
            "collection.delete" => self.notify(Tone::Good, "Deleted", ""),
            "settings.set" => self.notify(Tone::Good, "Settings saved", ""),
            "firmware.check" => self.notify(Tone::Info, "Firmware check finished", "Nothing was installed."),
            "firmware.download" => {
                self.notify(Tone::Info, "Firmware downloaded", "Saved by the engine. Nothing was installed.")
            }
            // Result payloads stay where they belong (the Settings import card, the SDK result
            // panel); a notice never carries raw engine JSON.
            "import_desktop" => self.notify(Tone::Good, "Import finished", summarize(value)),
            "sdk.call" => self.notify(Tone::Info, "SDK call returned", "The reply is shown under the method."),
            _ => self.notify(Tone::Good, label, ""),
        }
    }

    pub fn fixtures(&self) -> &[Fixture] {
        self.snapshot.as_ref().map(|s| s.fixtures.as_slice()).unwrap_or(&[])
    }

    pub fn selected(&self) -> Option<&Fixture> {
        let id = self.selected_fixture.as_ref()?;
        self.fixtures().iter().find(|fixture| &fixture.id == id)
    }

    pub fn target_fixture(&self) -> Option<&Fixture> {
        if self.target == "all" {
            return None;
        }
        self.fixtures()
            .iter()
            .find(|fixture| fixture.target() == self.target || fixture.id == self.target || fixture.name == self.target)
    }

    pub fn target_name(&self) -> String {
        if self.target == "all" {
            return "All lights".into();
        }
        self.target_fixture()
            .map(|fixture| fixture.display_name().to_owned())
            .unwrap_or_else(|| self.target.clone())
    }

    /// A target key as people read it.
    pub fn target_label(&self, target: &str) -> String {
        if matches!(target, "all" | "*" | "") {
            return "All lights".into();
        }
        self.fixtures()
            .iter()
            .find(|fixture| fixture.target() == target || fixture.id == target || fixture.name == target)
            .map(|fixture| fixture.display_name().to_owned())
            .unwrap_or_else(|| target.to_owned())
    }

    /// What the current target supports. For All lights: a mode is available when any light
    /// reports it, and the CCT range is the span every CCT light shares.
    pub fn target_caps(&self) -> Option<Caps> {
        if self.target != "all" {
            return self.target_fixture().map(Fixture::caps);
        }
        let all: Vec<Caps> = self.fixtures().iter().map(Fixture::caps).collect();
        if all.is_empty() {
            return None;
        }
        let mut merged = Caps::default();
        merged.cct = Some(all.iter().any(Caps::supports_cct));
        merged.hsi = Some(all.iter().any(Caps::supports_hsi));
        merged.gm = Some(all.iter().any(Caps::supports_gm));
        let cct: Vec<&Caps> = all.iter().filter(|caps| caps.supports_cct()).collect();
        if !cct.is_empty() {
            let low = cct.iter().map(|caps| caps.cct_min).fold(f64::MIN, f64::max);
            let high = cct.iter().map(|caps| caps.cct_max).fold(f64::MAX, f64::min);
            if low < high {
                merged.cct_min = low;
                merged.cct_max = high;
            } else {
                merged.cct_min = cct.iter().map(|caps| caps.cct_min).fold(f64::MAX, f64::min);
                merged.cct_max = cct.iter().map(|caps| caps.cct_max).fold(f64::MIN, f64::max);
            }
        }
        Some(merged)
    }

    /// Targets in the order the menu and arrow keys walk them: All lights, then each light.
    pub fn target_order(&self) -> Vec<String> {
        let mut order = vec!["all".to_owned()];
        order.extend(self.fixtures().iter().map(|fixture| fixture.target().to_owned()));
        order
    }

    pub fn target_index(&self) -> usize {
        self.target_order().iter().position(|target| target == &self.target).unwrap_or(0)
    }

    pub fn step_target(&mut self, delta: i32) {
        let order = self.target_order();
        let next = (self.target_index() as i32 + delta).clamp(0, order.len() as i32 - 1) as usize;
        if let Some(target) = order.get(next).cloned() {
            self.select_target(target);
        }
    }

    pub fn select_target(&mut self, target: String) {
        if self.target != target {
            self.control_status = None;
        }
        let previous = self.selected_fixture.clone();
        self.target = target;
        if let Some(id) = self.target_fixture().map(|fixture| fixture.id.clone()) {
            self.selected_fixture = Some(id);
        }
        self.sync_device_selection();
        if self.firmware.scope == FirmwareScope::Selected && previous != self.selected_fixture {
            self.invalidate_firmware_plan("The selected light changed. Check and download again.");
        }
        self.sync_draft();
    }

    /// Selects a light for inspection on Devices and makes it the control target.
    pub fn select_fixture(&mut self, id: &str) {
        let previous = self.selected_fixture.clone();
        self.selected_fixture = Some(id.into());
        if let Some(target) = self.fixtures().iter().find(|fixture| fixture.id == id).map(|fixture| fixture.target().to_owned()) {
            self.select_target(target);
        }
        self.sync_device_selection();
        if self.firmware.scope == FirmwareScope::Selected && previous.as_deref() != Some(id) {
            self.invalidate_firmware_plan("The selected light changed. Check and download again.");
        }
    }

    pub fn sync_draft(&mut self) {
        let mut draft = if self.target == "all" {
            self.draft_for_all()
        } else if let Some(fixture) = self.target_fixture() {
            Draft::from_fixture(fixture)
        } else {
            self.draft.clone()
        };
        draft.parameters = self.draft.parameters.clone();
        // Keep a chosen effect while the target still offers it; never preselect one.
        let offered = self.target_fixture().map(|fixture| fixture.caps().effects).unwrap_or_default();
        draft.effect = self.draft.effect.clone().filter(|effect| offered.contains(effect));
        self.draft = draft;
        self.draft_dirty = false;
    }

    /// The All lights draft starts from what the lights report: a shared value when they
    /// agree, the first reported value (marked mixed) when they do not.
    fn draft_for_all(&self) -> Draft {
        let mut draft = Draft::default();
        let states: Vec<&crate::model::FixtureState> = self
            .fixtures()
            .iter()
            .filter(|fixture| self.online_now(fixture) != Some(false))
            .filter_map(|fixture| fixture.state.as_ref())
            .collect();
        let power: Vec<bool> = states.iter().filter_map(|state| state.on).collect();
        if !power.is_empty() && power.len() == states.len() && power.iter().all(|on| *on == power[0]) {
            draft.on = Some(power[0]);
        }
        let levels: Vec<f64> = states.iter().filter_map(|state| state.brightness).collect();
        if let Some(first) = levels.first() {
            draft.brightness = *first as f32;
            draft.mixed = levels.iter().any(|level| (level - first).abs() >= 0.5);
        }
        let modes: Vec<&str> = states.iter().filter_map(|state| state.mode.as_deref()).collect();
        if !modes.is_empty() && modes.iter().all(|mode| *mode == "hsi") {
            draft.mode = DraftMode::Hsi;
        }
        let temperatures: Vec<f64> = states.iter().filter_map(|state| state.cct).collect();
        if let Some(first) = temperatures.first() {
            draft.cct = *first as f32;
        }
        let hues: Vec<f64> = states.iter().filter_map(|state| state.hue).collect();
        if let Some(first) = hues.first() {
            draft.hue = *first as f32;
        }
        let gm: Vec<f64> = states.iter().filter_map(|state| state.gm).collect();
        if let Some(first) = gm.first() {
            draft.gm = *first as f32;
        }
        draft.mixed_colour = match draft.mode {
            DraftMode::Cct => temperatures.iter().any(|value| (value - temperatures[0]).abs() >= 1.0),
            DraftMode::Hsi => hues.iter().any(|value| (value - hues[0]).abs() >= 1.0),
        };
        draft
    }

    pub fn mark_dirty(&mut self) {
        self.draft_dirty = true;
    }

    pub fn target_offline(&self) -> Option<&'static str> {
        self.target_fixture().and_then(|fixture| match self.online_now(fixture) {
            Some(false) => Some("This light is offline."),
            _ => None,
        })
    }

    fn control_args(&self, mode: &str) -> Map<String, Value> {
        let mut args = Map::new();
        args.insert("target".into(), Value::String(self.target.clone()));
        args.insert("mode".into(), Value::String(mode.into()));
        args
    }

    /// True when the engine holds a live link (or this is the demo). Without one, stored states
    /// are the last observation, never a current online report.
    pub fn is_live(&self) -> bool {
        self.demo || self.snapshot.as_ref().is_some_and(|snapshot| snapshot.connection.is_connected())
    }

    /// A light's online report, only while the engine is connected.
    pub fn online_now(&self, fixture: &Fixture) -> Option<bool> {
        if self.is_live() { fixture.online() } else { None }
    }

    pub fn set_power(&mut self, on: bool) {
        let mut args = self.control_args("power");
        args.insert("on".into(), Value::Bool(on));
        self.draft.on = Some(on);
        self.queue_control(args, if on { "Turn on" } else { "Turn off" }, true);
    }

    pub fn drag_brightness(&mut self, value: f32, phase: rune::Phase) {
        self.draft.brightness = value;
        self.draft.mixed = false;
        self.mark_dirty();
        self.dragging = phase != rune::Phase::Up;
        let mut args = self.control_args("brightness");
        args.insert("brightness".into(), json!(round1(value)));
        self.queue_control(args, "Set brightness", phase == rune::Phase::Up);
    }

    pub fn drag_colour(&mut self, field: ColourField, value: f32, phase: rune::Phase) {
        match field {
            ColourField::Cct => self.draft.cct = value,
            ColourField::Gm => self.draft.gm = value,
            ColourField::Hue => self.draft.hue = value,
            ColourField::Saturation => self.draft.saturation = value,
        }
        self.draft.mixed_colour = false;
        self.draft.colour_pending = false;
        self.mark_dirty();
        self.dragging = phase != rune::Phase::Up;
        self.send_colour(phase == rune::Phase::Up);
    }

    pub fn set_mode(&mut self, mode: DraftMode) {
        if self.draft.mode != mode {
            self.draft.mode = mode;
            self.draft.colour_pending = true;
            self.mark_dirty();
        }
    }

    /// The explicit Apply: sends the whole colour (with brightness) once and settles.
    pub fn apply_colour(&mut self) {
        self.draft.colour_pending = false;
        self.mark_dirty();
        self.send_colour(true);
    }

    fn supports_mode(&self, caps: &Caps) -> bool {
        match self.draft.mode {
            DraftMode::Cct => caps.supports_cct(),
            DraftMode::Hsi => caps.supports_hsi(),
        }
    }

    /// Who an All lights colour change reaches. It is one broadcast only when every light takes
    /// the mode, they agree on green–magenta and they share one brightness. Otherwise each light
    /// that takes the mode gets its own command (green–magenta only where supported, its own
    /// observed brightness unless brightness was edited) and the rest are left alone, so a
    /// broadcast the engine would reject is never sent. None means broadcast.
    fn colour_split(&self) -> Option<Vec<(String, f32, bool)>> {
        if self.target != "all" {
            return None;
        }
        let lights: Vec<(&Fixture, Caps)> = self.fixtures().iter().map(|fixture| (fixture, fixture.caps())).collect();
        let cct = self.draft.mode == DraftMode::Cct;
        let every_mode = lights.iter().all(|(_, caps)| self.supports_mode(caps));
        let same_gm = !cct
            || lights.iter().all(|(_, caps)| caps.supports_gm())
            || lights.iter().all(|(_, caps)| !caps.supports_gm());
        if every_mode && same_gm && !self.draft.mixed {
            return None;
        }
        let live = self.is_live();
        Some(
            lights
                .iter()
                .filter(|(fixture, caps)| self.supports_mode(caps) && !(live && fixture.online() == Some(false)))
                .map(|(fixture, caps)| {
                    let own = fixture.state.as_ref().and_then(|state| state.brightness).map(|level| level as f32);
                    let level = if self.draft.mixed { own.unwrap_or(self.draft.brightness) } else { self.draft.brightness };
                    (fixture.target().to_owned(), level, cct && caps.supports_gm())
                })
                .collect(),
        )
    }

    /// A short line saying when an All lights colour change reaches only some lights.
    pub fn colour_reach(&self) -> Option<String> {
        let split = self.colour_split()?;
        let total = self.fixtures().len();
        let mut parts = Vec::new();
        if split.len() < total {
            let mode = if self.draft.mode == DraftMode::Cct { "CCT" } else { "HSI" };
            parts.push(format!("{mode} applies to {} of {total} lights", split.len()));
        }
        let gm = split.iter().filter(|(_, _, gm)| *gm).count();
        if self.draft.mode == DraftMode::Cct && gm > 0 && gm < split.len() {
            parts.push(format!("green–magenta to {gm} of {}", split.len()));
        }
        if self.draft.mixed {
            parts.push("each keeps its own brightness".into());
        }
        let line = parts.join(" · ");
        let mut chars = line.chars();
        let first = chars.next()?;
        Some(first.to_uppercase().collect::<String>() + chars.as_str() + ".")
    }

    fn send_colour(&mut self, settle: bool) {
        let label = match self.draft.mode {
            DraftMode::Cct => "Set colour temperature",
            DraftMode::Hsi => "Set colour",
        };
        if let Some(plan) = self.colour_split() {
            for (target, brightness, gm) in plan {
                let mut args = self.colour_args(gm, brightness);
                args.insert("target".into(), Value::String(target));
                self.queue_control(args, label, settle);
            }
            return;
        }
        let gm = self.draft.mode == DraftMode::Cct && self.target_caps().is_some_and(|caps| caps.supports_gm());
        let args = self.colour_args(gm, self.draft.brightness);
        self.queue_control(args, label, settle);
    }

    fn colour_args(&self, gm: bool, brightness: f32) -> Map<String, Value> {
        let mut args;
        match self.draft.mode {
            DraftMode::Cct => {
                args = self.control_args("cct");
                args.insert("cct".into(), json!(self.draft.cct.round() as i64));
                if gm {
                    args.insert("gm".into(), json!(self.draft.gm.round() as i64));
                }
            }
            DraftMode::Hsi => {
                args = self.control_args("hsi");
                args.insert("hue".into(), json!(round1(self.draft.hue)));
                args.insert("saturation".into(), json!(round1(self.draft.saturation)));
            }
        }
        args.insert("brightness".into(), json!(round1(brightness)));
        args
    }

    /// Queue a light command. One request is in flight at a time, at most one every 200 ms;
    /// the queue keeps only the latest command per target and mode. A settling command asks the
    /// engine to read the lights back.
    fn queue_control(&mut self, args: Map<String, Value>, label: &str, settle: bool) {
        if let Some(reason) = self.target_offline() {
            if settle {
                self.notify(Tone::Warning, "Light offline", reason);
            }
            return;
        }
        if self.demo {
            self.demo_control(&Value::Object(args));
            self.control_status = Some(ControlStatus { label: "Demo · not sent".into(), tone: Tone::Warning, busy: false });
            return;
        }
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or_default().to_owned();
        let target = args.get("target").and_then(Value::as_str).unwrap_or("all").to_owned();
        let colour = matches!(mode.as_str(), "cct" | "hsi");
        // A colour command carries brightness, and CCT and HSI replace each other.
        self.control_queue.retain(|queued| {
            queued.target != target || !(queued.mode == mode || (colour && matches!(queued.mode.as_str(), "brightness" | "cct" | "hsi")))
        });
        self.control_queue.push(QueuedControl { mode, target, args, label: label.to_owned(), settle });
        self.control_status = Some(ControlStatus { label: "Sending".into(), tone: Tone::Info, busy: true });
        self.flush_control();
    }

    /// Sends the next queued command when nothing is in flight and the cadence allows. Returns
    /// how long to wait when the cadence holds it back.
    fn flush_control(&mut self) -> Option<Duration> {
        if self.control_inflight.is_some() || self.control_queue.is_empty() {
            return None;
        }
        if let Some(last) = self.control_last_sent {
            let elapsed = last.elapsed();
            if elapsed < CONTROL_CADENCE {
                return Some(CONTROL_CADENCE - elapsed);
            }
        }
        let next = self.control_queue.remove(0);
        let mut args = next.args;
        args.insert("readback".into(), Value::Bool(next.settle));
        self.control_last_sent = Some(Instant::now());
        match self.send_tracked("control", Value::Object(args), next.label) {
            Some(id) => self.control_inflight = Some((id, next.settle)),
            None => {
                self.control_queue.clear();
                self.control_status = None;
            }
        }
        None
    }

    pub fn control_busy(&self) -> bool {
        self.control_inflight.is_some() || !self.control_queue.is_empty()
    }

    fn control_done(&mut self, result: Result<Value, RpcError>, label: &str) {
        let settled = self.control_inflight.take().is_some_and(|(_, settle)| settle);
        match result {
            Ok(value) => {
                let confirmed = value.get("acknowledged").and_then(Value::as_bool) == Some(true);
                let attempted = value.get("readback_attempted").and_then(Value::as_bool) == Some(true);
                if self.control_queue.is_empty() {
                    self.control_status = Some(if confirmed {
                        ControlStatus { label: "Confirmed".into(), tone: Tone::Good, busy: false }
                    } else if settled && attempted {
                        ControlStatus { label: "Sent · not confirmed".into(), tone: Tone::Warning, busy: false }
                    } else {
                        ControlStatus { label: "Sent".into(), tone: Tone::Info, busy: false }
                    });
                }
                if settled && self.control_queue.is_empty() && !self.dragging {
                    // A confirmed readback is the observed state, so the controls follow it. An
                    // unconfirmed send keeps the values the person chose instead of jumping back.
                    if confirmed {
                        self.draft_dirty = false;
                    }
                    self.request_snapshot();
                }
            }
            Err(error) => {
                self.control_queue.clear();
                self.control_status = Some(ControlStatus { label: "Not sent".into(), tone: Tone::Error, busy: false });
                if error.code == "engine_unavailable" || error.code == "engine_start_failed" {
                    self.load_error = Some(error.message.clone());
                }
                self.notify(Tone::Error, format!("{label} failed"), format!("{}: {}", error.code, error.message));
                if !self.dragging {
                    self.draft_dirty = false;
                    self.request_snapshot();
                }
            }
        }
        self.flush_control();
    }

    pub fn apply_effect(&mut self) {
        let Some(effect) = self.draft.effect.clone() else {
            self.notify(Tone::Warning, "Choose an effect", "");
            return;
        };
        let text = self.draft.parameters.text.trim();
        let parameters = match serde_json::from_str::<Value>(if text.is_empty() { "{}" } else { text }) {
            Ok(Value::Object(map)) => Value::Object(map),
            Ok(_) => {
                self.notify(Tone::Error, "Effect parameters must be an object", "Enter a JSON object, for example {}.");
                return;
            }
            Err(error) => {
                self.notify(Tone::Error, "Effect parameters are not JSON", error.to_string());
                return;
            }
        };
        let mut args = self.control_args("effect");
        args.insert("effect".into(), Value::String(effect));
        args.insert("parameters".into(), parameters);
        self.send("control", Value::Object(args), "Effect");
    }

    pub fn identify(&mut self) {
        let args = self.control_args("identify");
        self.send("control", Value::Object(args), "Identify");
    }

    pub fn open_form(&mut self, kind: CollectionKind) {
        let mut form = CollectionForm::new(kind, &self.draft);
        form.name.focused = true;
        form.target = self.target.clone();
        if let Some(id) = self.selected_fixture.clone() {
            form.fixture_ids.insert(id);
        }
        self.form = Some(form);
    }

    pub fn open_edit(&mut self, kind: CollectionKind, item: CollectionItem) {
        let mut form = CollectionForm::new(kind, &self.draft);
        form.id = Some(item.id.clone());
        form.name = TextEdit::new(item.name.clone());
        form.fixture_ids = item.fixture_ids().into_iter().collect();
        form.target = self.target.clone();
        let control = item.control().cloned().or_else(|| {
            item.controls()
                .first()
                .and_then(Value::as_object)
                .cloned()
        });
        if let Some(control) = control {
            if control.get("mode").and_then(Value::as_str) == Some("hsi") {
                form.mode = DraftMode::Hsi;
            }
            form.brightness = control.get("brightness").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(form.brightness);
            form.cct = control.get("cct").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(form.cct);
            form.hue = control.get("hue").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(form.hue);
            form.saturation = control.get("saturation").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(form.saturation);
            form.gm = control.get("gm").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(form.gm);
            if let Some(target) = control.get("target").and_then(Value::as_str) {
                form.target = target.to_owned();
            }
            form.shortcut = TextEdit::new(item.shortcut().unwrap_or("").to_owned());
        }
        if let Some(layout) = item.layout() {
            form.layout = TextEdit::new(pretty(layout));
        }
        self.form = Some(form);
        self.confirm_delete = None;
    }

    pub fn cancel_form(&mut self) {
        self.form = None;
    }

    pub fn submit_form(&mut self) {
        let Some(form) = self.form.as_ref() else { return };
        let name = form.name.text.trim().to_owned();
        if name.is_empty() {
            self.notify(Tone::Warning, "Name required", format!("Give the {} a name.", form.kind.singular()));
            return;
        }
        let kind = form.kind;
        let item_id = form.id.clone().unwrap_or_else(|| new_id(kind.key()));
        let mut item = Map::new();
        item.insert("id".into(), Value::String(item_id));
        item.insert("name".into(), Value::String(name));
        match kind {
            CollectionKind::Groups | CollectionKind::Scenes => {
                if form.fixture_ids.is_empty() {
                    self.notify(Tone::Warning, "Choose fixtures", "Select at least one fixture for this item.");
                    return;
                }
                let mut ids: Vec<String> = form.fixture_ids.iter().cloned().collect();
                ids.sort();
                item.insert("fixture_ids".into(), serde_json::json!(ids));
            }
            CollectionKind::Presets => {
                item.insert("control".into(), self.form_control());
            }
            CollectionKind::QuickActions => {
                let mut control = self.form_control();
                if let Value::Object(map) = &mut control {
                    let target = self.form.as_ref().map(|form| form.target.clone()).unwrap_or_else(|| self.target.clone());
                    map.insert("target".into(), Value::String(target));
                }
                item.insert("controls".into(), Value::Array(vec![control]));
                let shortcut = form.shortcut.text.trim();
                if !shortcut.is_empty() {
                    item.insert("shortcut".into(), Value::String(shortcut.into()));
                }
            }
            CollectionKind::Workspaces => {
                let layout = match serde_json::from_str::<Value>(form.layout.text.trim()) {
                    Ok(Value::Object(layout)) => Value::Object(layout),
                    Ok(_) => {
                        self.notify(Tone::Error, "Layout must be an object", "Enter a JSON object for the workspace layout.");
                        return;
                    }
                    Err(error) => {
                        self.notify(Tone::Error, "Layout is not JSON", error.to_string());
                        return;
                    }
                };
                item.insert("layout".into(), layout);
            }
        }
        if let Some(form) = self.form.as_mut() {
            form.submitted = true;
        }
        self.send(
            "collection.put",
            json!({ "kind": kind.key(), "item": Value::Object(item) }),
            format!("Save {}", kind.singular()),
        );
    }

    fn form_control(&self) -> Value {
        let Some(form) = self.form.as_ref() else { return json!({}) };
        match form.mode {
            DraftMode::Cct => json!({
                "mode": "cct",
                "brightness": round1(form.brightness),
                "cct": form.cct.round() as i64,
                "gm": round1(form.gm)
            }),
            DraftMode::Hsi => json!({
                "mode": "hsi",
                "brightness": round1(form.brightness),
                "hue": round1(form.hue),
                "saturation": round1(form.saturation)
            }),
        }
    }

    pub fn apply_collection(&mut self, kind: &str, id: &str, name: &str) {
        self.send(
            "collection.apply",
            json!({ "kind": kind, "id": id, "target": self.target }),
            format!("Applied {name}"),
        );
    }

    pub fn ask_delete(&mut self, kind: &str, id: &str) {
        self.confirm_delete = Some((kind.into(), id.into()));
    }

    pub fn cancel_delete(&mut self) {
        self.confirm_delete = None;
    }

    pub fn confirm_delete(&mut self) {
        let Some((kind, id)) = self.confirm_delete.clone() else { return };
        self.send("collection.delete", json!({ "kind": kind, "id": id }), "Delete saved item");
    }

    pub fn collection(&self, kind: CollectionKind) -> &[CollectionItem] {
        let Some(snapshot) = self.snapshot.as_ref() else { return &[] };
        match kind {
            CollectionKind::Groups => &snapshot.groups,
            CollectionKind::Scenes => &snapshot.scenes,
            CollectionKind::Presets => &snapshot.presets,
            CollectionKind::QuickActions => &snapshot.quick_actions,
            CollectionKind::Workspaces => &snapshot.workspaces,
        }
    }

    pub fn load_catalog(&mut self) {
        if self.demo {
            self.notify(Tone::Warning, "Not available in the demo", "The SDK catalog comes from the lighting engine.");
            return;
        }
        self.sdk_panel.error = None;
        self.send("sdk.catalog", json!({}), "Load SDK catalog");
    }

    fn take_catalog(&mut self, value: Value) {
        let methods = parse_catalog(&value);
        if methods.is_empty() {
            self.sdk_panel.error = Some("The engine returned a catalog with no readable methods.".into());
            self.notify(Tone::Warning, "SDK catalog empty", "No methods could be read from the catalog document.");
        } else {
            self.sdk_panel.error = None;
            self.notify(Tone::Info, "SDK catalog loaded", format!("{} methods available.", methods.len()));
            if self.sdk_panel.selected.is_none() {
                self.sdk_panel.selected = methods.first().map(|method| method.name.clone());
            }
            self.sdk_panel.catalog = Some(methods);
            self.ensure_sdk_params();
        }
    }

    pub fn select_sdk_method(&mut self, name: &str) {
        self.sdk_panel.selected = Some(name.into());
        self.sdk_panel.result = None;
        self.sdk_panel.result_ok = None;
        self.ensure_sdk_params();
    }

    pub fn ensure_sdk_params(&mut self) {
        let Some(name) = self.sdk_panel.selected.clone() else { return };
        let method = self
            .sdk_panel
            .catalog
            .as_ref()
            .and_then(|methods| methods.iter().find(|method| method.name == name))
            .cloned();
        let Some(method) = method else { return };
        for arg in &method.args {
            let key = format!("{}.{}", method.name, arg.name);
            match arg.kind {
                SdkKind::Bool => {
                    let value = arg.default.as_ref().and_then(Value::as_bool).unwrap_or(false);
                    self.sdk_panel.bools.entry(key).or_insert(value);
                }
                SdkKind::Enum => {
                    let value = arg
                        .default
                        .as_ref()
                        .map(default_text)
                        .filter(|text| arg.choices.contains(text))
                        .or_else(|| arg.choices.first().cloned())
                        .unwrap_or_default();
                    self.sdk_panel.choices.entry(key).or_insert(value);
                }
                _ => {
                    let value = arg.default.as_ref().map(default_text).unwrap_or_else(|| match arg.kind {
                        SdkKind::Object => "{}".into(),
                        SdkKind::Array => "[]".into(),
                        _ => String::new(),
                    });
                    self.sdk_panel.edits.entry(key).or_insert_with(|| TextEdit::new(value));
                }
            }
        }
    }

    pub fn call_sdk(&mut self) {
        let Some(name) = self.sdk_panel.selected.clone() else {
            self.notify(Tone::Warning, "Choose an SDK method", "Select a method from the catalog first.");
            return;
        };
        let method = self
            .sdk_panel
            .catalog
            .as_ref()
            .and_then(|methods| methods.iter().find(|method| method.name == name))
            .cloned();
        let Some(method) = method else { return };
        let params = match self.sdk_params(&method) {
            Ok(params) => params,
            Err(message) => {
                self.notify(Tone::Error, "Check the SDK parameters", message);
                return;
            }
        };
        self.sdk_panel.result = None;
        self.sdk_panel.result_ok = None;
        self.send("sdk.call", json!({ "method": method.name, "params": params }), "Call SDK method");
    }

    fn sdk_params(&self, method: &SdkMethod) -> Result<Value, String> {
        if method.args.is_empty() {
            let raw = self.sdk_panel.raw.text.trim();
            let raw = if raw.is_empty() { "{}" } else { raw };
            return serde_json::from_str::<Value>(raw)
                .map_err(|error| format!("Parameters JSON: {error}"))
                .and_then(|value| match value {
                    Value::Object(map) => Ok(Value::Object(map)),
                    _ => Err("Parameters must be a JSON object".into()),
                });
        }
        let mut map = Map::new();
        for arg in &method.args {
            let key = format!("{}.{}", method.name, arg.name);
            match arg.kind {
                SdkKind::Bool => {
                    if let Some(value) = self.sdk_panel.bools.get(&key) {
                        map.insert(arg.name.clone(), Value::Bool(*value));
                    }
                }
                SdkKind::Enum => {
                    if let Some(value) = self.sdk_panel.choices.get(&key).filter(|value| !value.is_empty()) {
                        map.insert(arg.name.clone(), Value::String(value.clone()));
                    } else if arg.required {
                        return Err(format!("{} needs a value", arg.name));
                    }
                }
                SdkKind::Number | SdkKind::Integer | SdkKind::String | SdkKind::Object | SdkKind::Array => {
                    let text = self.sdk_panel.edits.get(&key).map(|edit| edit.text.trim()).unwrap_or("");
                    if text.is_empty() {
                        if arg.required {
                            return Err(format!("{} needs a value", arg.name));
                        }
                        continue;
                    }
                    let value = match arg.kind {
                        SdkKind::Number => text
                            .parse::<f64>()
                            .map(|value| serde_json::json!(value))
                            .map_err(|_| format!("{} must be a number", arg.name))?,
                        SdkKind::Integer => text
                            .parse::<i64>()
                            .map(|value| serde_json::json!(value))
                            .map_err(|_| format!("{} must be an integer", arg.name))?,
                        SdkKind::Object | SdkKind::Array => serde_json::from_str::<Value>(text)
                            .map_err(|error| format!("{} is not valid JSON: {error}", arg.name))?,
                        _ => Value::String(text.into()),
                    };
                    map.insert(arg.name.clone(), value);
                }
            }
        }
        Ok(Value::Object(map))
    }

    pub fn refresh_cameras(&mut self) {
        // The demo has no camera worker, and neither has a browser (live.rs says why).
        if self.demo || self.camera_service.is_none() {
            self.camera_devices = None;
            return;
        }
        if self.camera_running() || self.camera_pending.is_some() {
            return;
        }
        let Some(service) = self.camera_service.as_ref() else {
            self.camera_error = Some("The camera worker is not available in this session.".into());
            return;
        };
        self.camera_pending = Some("Finding cameras".into());
        service.list();
    }

    pub fn select_camera(&mut self, id: String) {
        if self.camera_running() || self.camera_pending.is_some() {
            return;
        }
        self.camera_selected = Some(id);
        self.camera_error = None;
    }

    pub fn start_camera(&mut self) {
        if self.demo {
            return;
        }
        let Some(device_id) = self.camera_selected.clone() else {
            self.notify(Tone::Warning, "Choose a camera first", "");
            return;
        };
        let Some(service) = self.camera_service.as_ref() else {
            self.notify(Tone::Error, "Camera worker unavailable", "No camera worker exists in this session.");
            return;
        };
        if self.camera_pending.is_some() {
            return;
        }
        let pixels = self.camera_pixels.get_or_insert_with(Pixels::new).clone();
        self.camera_pending = Some("Opening camera".into());
        self.camera_error = None;
        service.start(device_id, pixels);
    }

    pub fn stop_camera(&mut self) {
        if self.camera_pending.as_deref() == Some("Stopping camera") {
            return;
        }
        let Some(service) = self.camera_service.as_ref() else {
            self.camera_error = Some("The camera worker is not available in this session.".into());
            return;
        };
        self.camera_pending = Some("Stopping camera".into());
        service.stop();
    }

    pub fn camera_running(&self) -> bool {
        self.camera_status.as_ref().is_some_and(|status| status.running)
    }

    pub fn cameras(&self) -> &[camera::CameraDevice] {
        match &self.camera_devices {
            Some(Ok(devices)) => devices,
            _ => &[],
        }
    }

    pub fn menu_len(&self, menu: &str) -> usize {
        match menu {
            "target" => self.target_order().len(),
            "camera" => self.cameras().len(),
            "effect" => self.target_fixture().map(|fixture| fixture.caps().effects.len()).unwrap_or(0),
            _ => self.sdk_menu_choices(menu).map(|choices| choices.len()).unwrap_or(0),
        }
    }

    fn sdk_menu_choices(&self, menu: &str) -> Option<Vec<String>> {
        let key = menu.strip_prefix("sdk:")?;
        let (method, arg) = key.rsplit_once('.')?;
        let method = self.sdk_panel.catalog.as_ref()?.iter().find(|candidate| candidate.name == method)?;
        Some(method.args.iter().find(|candidate| candidate.name == arg)?.choices.clone())
    }

    pub fn menu_choose(&mut self, menu: &str, index: usize) {
        match menu {
            "target" => {
                if let Some(target) = self.target_order().get(index).cloned() {
                    self.select_target(target);
                }
            }
            "camera" => {
                if let Some(id) = self.cameras().get(index).map(|device| device.id.clone()) {
                    self.select_camera(id);
                }
            }
            "effect" => {
                if let Some(effect) = self.target_fixture().and_then(|fixture| fixture.caps().effects.get(index).cloned()) {
                    self.draft.effect = Some(effect);
                }
            }
            _ => {
                if let Some(choice) = self.sdk_menu_choices(menu).and_then(|choices| choices.get(index).cloned())
                    && let Some(key) = menu.strip_prefix("sdk:")
                {
                    self.sdk_panel.choices.insert(key.to_owned(), choice);
                }
            }
        }
    }

    /// Arrows, Home and End move the highlight of the open dropdown; Enter picks it; Escape
    /// and Tab close it.
    pub fn menu_key(&mut self, key: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(menu) = self.open.clone() else { return false };
        let len = self.menu_len(&menu);
        match key.key {
            Key::Down => self.menu_cursor = (self.menu_cursor + 1).min(len.saturating_sub(1)),
            Key::Up => self.menu_cursor = self.menu_cursor.saturating_sub(1),
            Key::Home => self.menu_cursor = 0,
            Key::End => self.menu_cursor = len.saturating_sub(1),
            Key::Enter => {
                self.open = None;
                if self.menu_cursor < len {
                    let index = self.menu_cursor;
                    self.menu_choose(&menu, index);
                }
                tx.instant();
                return true;
            }
            Key::Escape | Key::Tab => {
                self.open = None;
                return true;
            }
            _ => return false,
        }
        tx.scroll_into_view(format!("{menu}-option-{}", self.menu_cursor));
        tx.instant();
        true
    }

    /// Whether one of the app's text fields has keyboard focus.
    pub fn text_focused(&self) -> bool {
        let mut focused = self.search.focused
            || self.draft.parameters.focused
            || self.settings_panel.import_path.focused
            || self.sdk_panel.search.focused
            || self.sdk_panel.raw.focused
            || self.settings_panel.edits.values().any(|edit| edit.focused)
            || self.settings_panel.json_edits.values().any(|edit| edit.focused)
            || self.sdk_panel.edits.values().any(|edit| edit.focused);
        if let Some(form) = &self.form {
            focused |= form.name.focused || form.shortcut.focused || form.layout.focused;
        }
        focused
    }

    /// Tab and Shift-Tab between the open form's text fields.
    pub fn focus_next_field(&mut self, back: bool) -> bool {
        let Some(form) = self.form.as_mut() else { return false };
        let kind = form.kind;
        let mut fields: Vec<&mut TextEdit> = vec![&mut form.name];
        match kind {
            CollectionKind::QuickActions => fields.push(&mut form.shortcut),
            CollectionKind::Workspaces => fields.push(&mut form.layout),
            _ => {}
        }
        let len = fields.len();
        let next = match fields.iter().position(|field| field.focused) {
            Some(index) if back => (index + len - 1) % len,
            Some(index) => (index + 1) % len,
            None => 0,
        };
        for (index, field) in fields.iter_mut().enumerate() {
            field.focused = index == next;
        }
        true
    }

    fn demo_action(&mut self, action: &str, args: Value, label: &str) {
        match action {
            "snapshot" => {
                // Rebuilding from scratch would erase demonstration edits; keep the current state.
                self.ensure_settings();
            }
            "connect" | "disconnect" | "scan" | "status" | "sdk.catalog" | "sdk.call" | "import_desktop"
            | "devices.scan" | "network.create" | "devices.pair" | "devices.rename" | "devices.forget"
            | "devices.remove" | "firmware.check" | "firmware.download" | "firmware.prepare"
            | "firmware.update" | "jobs.get" | "jobs.cancel" | "jobs.verify" => {
                self.notify(Tone::Warning, "Not available in the demo", format!("{label} needs the lighting engine."));
            }
            "control" => self.notify(Tone::Warning, format!("{label}: nothing sent"), "The demo has no lights to send to."),
            "collection.put" => {
                if let Some(item) = args.get("item").cloned() {
                    self.demo_put(args.get("kind").and_then(Value::as_str).unwrap_or(""), item);
                }
                self.form = None;
                self.notify(Tone::Info, "Saved in this demo only", "");
            }
            "collection.delete" => {
                let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
                let id = args.get("id").and_then(Value::as_str).unwrap_or("");
                self.demo_delete(kind, id);
                self.confirm_delete = None;
                self.notify(Tone::Info, "Deleted in this demo only", "");
            }
            "collection.apply" => self.notify(Tone::Warning, format!("{label}: nothing sent"), "The demo has no lights to send to."),
            "settings.set" => {
                if let Some(values) = args.get("values") {
                    self.demo_settings(values);
                }
                self.notify(Tone::Info, "Settings changed in this demo only", "");
            }
            _ => self.notify(Tone::Warning, "Not available in the demo", format!("{label} needs the lighting engine.")),
        }
        self.ensure_settings();
    }

    fn demo_control(&mut self, args: &Value) {
        let target = args.get("target").and_then(Value::as_str).unwrap_or("all");
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or("");
        let Some(snapshot) = self.snapshot.as_mut() else { return };
        for fixture in &mut snapshot.fixtures {
            let matches = target == "all"
                || fixture.id == target
                || fixture.key == target
                || fixture.name == target;
            if !matches {
                continue;
            }
            let state = fixture.state.get_or_insert_with(Default::default);
            if mode == "power" {
                state.on = args.get("on").and_then(Value::as_bool);
            } else if mode == "brightness" {
                state.brightness = args.get("brightness").and_then(Value::as_f64);
            } else if mode == "cct" {
                state.cct = args.get("cct").and_then(Value::as_f64);
                state.brightness = args.get("brightness").and_then(Value::as_f64);
                state.gm = args.get("gm").and_then(Value::as_f64);
                state.mode = Some("cct".into());
            } else if mode == "hsi" {
                state.hue = args.get("hue").and_then(Value::as_f64);
                state.saturation = args.get("saturation").and_then(Value::as_f64);
                state.brightness = args.get("brightness").and_then(Value::as_f64);
                state.mode = Some("hsi".into());
            } else {
                continue;
            }
            state.online = Some(true);
            state.observed_at = Some("demo — local edit, not a readback".into());
        }
        if let Some(revision) = snapshot.revision.as_mut() {
            *revision += 1;
        }
        self.revision = snapshot.revision;
        self.draft_dirty = false;
    }

    fn demo_put(&mut self, kind: &str, item: Value) {
        let Ok(item) = serde_json::from_value::<CollectionItem>(item) else { return };
        let Some(snapshot) = self.snapshot.as_mut() else { return };
        let list = match kind {
            "groups" => &mut snapshot.groups,
            "scenes" => &mut snapshot.scenes,
            "presets" => &mut snapshot.presets,
            "quick_actions" => &mut snapshot.quick_actions,
            "workspaces" => &mut snapshot.workspaces,
            _ => return,
        };
        match list.iter_mut().find(|existing| existing.id == item.id) {
            Some(existing) => *existing = item,
            None => list.push(item),
        }
    }

    fn demo_delete(&mut self, kind: &str, id: &str) {
        let Some(snapshot) = self.snapshot.as_mut() else { return };
        let list = match kind {
            "groups" => &mut snapshot.groups,
            "scenes" => &mut snapshot.scenes,
            "presets" => &mut snapshot.presets,
            "quick_actions" => &mut snapshot.quick_actions,
            "workspaces" => &mut snapshot.workspaces,
            _ => return,
        };
        list.retain(|item| item.id != id);
    }

    fn demo_settings(&mut self, values: &Value) {
        let Some(snapshot) = self.snapshot.as_mut() else { return };
        if let (Some(settings), Some(values)) = (snapshot.settings.as_object_mut(), values.as_object()) {
            for (key, value) in values {
                settings.insert(key.clone(), value.clone());
            }
        }
    }

    /// rune.recipes: the window on simulated lights (`sim.rs`), as the live instance starts. It
    /// is not the demo: every request goes to the client, which in a browser is the simulated
    /// engine (`web_rpc.rs`). Natively (`--demo --scene web`, for the still) there is no client,
    /// only the same first snapshot.
    pub fn start_simulated(&mut self) {
        self.demo = false;
        self.tab = Tab::Lighting;
        self.target = "all".into();
        self.apply_value(crate::sim::Rig::new().snapshot(), true);
    }

    /// Lights from the simulated engine (rune.recipes), never a real engine's.
    pub fn simulated(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| snapshot.connection.backend.as_deref() == Some(crate::sim::BACKEND))
    }

    /// Why a control that needs the Mac and real lights is off with simulated lights.
    pub fn needs_mac(&self, what: crate::sim::MacOnly) -> Option<&'static str> {
        self.simulated().then(|| crate::sim::reason(what))
    }

    pub fn demo_scene_empty(&mut self) {
        self.snapshot = Some(serde_json::from_value(serde_json::json!({
            "connection": {"state": "disconnected", "error": null, "backend": null},
            "fixtures": [],
            "groups": [],
            "scenes": [],
            "presets": [],
            "quick_actions": [],
            "workspaces": [],
            "settings": {},
            "capabilities": {"full_parity_verified": false, "demo": true},
            "version": "0.2.0",
            "revision": 1
        })).unwrap_or_default());
        self.selected_fixture = None;
        self.target = "all".into();
        self.draft = Draft::default();
        self.notice = None;
        self.load_error = None;
        self.network_error = None;
        self.network_summary = None;
        self.scan_devices.clear();
        self.scan_cleanup = None;
        self.scan_warnings.clear();
        self.scan_error = None;
        self.pair_target = None;
        self.pair_error = None;
        self.device_confirm = None;
        self.device_error = None;
        self.firmware = FirmwarePanel::default();
        self.tab = Tab::Lighting;
        self.sync_device_selection();
    }

    pub fn demo_scene_error(&mut self) {
        self.tab = Tab::Lighting;
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.connection.state = "disconnected".into();
            snapshot.connection.error = Some("Bluetooth permission was denied.".into());
        }
        self.notify(
            Tone::Error,
            "Bluetooth permission denied",
            "Allow Bluetooth for Glam in System Settings › Privacy & Security, then connect again.",
        );
    }

    pub fn demo_scene_pending(&mut self) {
        self.tab = Tab::Lighting;
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.connection.state = "connecting".into();
            snapshot.connection.error = None;
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.pending.insert(id, Pending { label: "Connecting".into(), action: "connect".into() });
    }

    pub fn demo_scene_live_permission(&mut self) {
        self.tab = Tab::LiveView;
        let message = "Camera access is off. Allow it for Glam in System Settings › Privacy & Security.";
        self.camera_devices = Some(Err(message.into()));
        self.camera_error = Some(message.into());
    }

    pub fn demo_scene_t2c(&mut self) {
        self.tab = Tab::Lighting;
        self.select_target("t2c-tube".into());
    }

    pub fn demo_scene_halo(&mut self) {
        self.tab = Tab::Lighting;
        self.select_target("halo-key".into());
    }

    pub fn demo_scene_long(&mut self) {
        self.tab = Tab::Devices;
        self.select_target("halo-stage-left-background-practical".into());
    }

    pub fn demo_scene_long_collection(&mut self) {
        self.tab = Tab::Scenes;
        self.open_form(CollectionKind::Scenes);
        if let Some(form) = self.form.as_mut() {
            form.name = TextEdit::new("Long scene name for checking wrapping and clipping across the saved-looks surface");
            form.fixture_ids.insert("demo-halo-long".into());
            form.fixture_ids.insert("demo-t2c".into());
        }
    }

    pub fn demo_scene_network_unconfigured(&mut self) {
        self.demo_scene_empty();
        self.tab = Tab::Devices;
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.network.configured = false;
            snapshot.network.name.clear();
        }
        self.network_error = None;
        self.network_summary = None;
        self.scan_devices.clear();
        self.pair_target = None;
    }

    pub fn demo_scene_scan_devices(&mut self) {
        self.demo_scene_empty();
        self.tab = Tab::Devices;
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.network.configured = true;
            snapshot.network.name = "Studio preview".into();
        }
        self.scan_devices = vec![
            ScanDevice {
                device_ref: "preview-ref-key".into(),
                name: "Halo 60x · unprovisioned key".into(),
                rssi: Some(-48),
            },
            ScanDevice {
                device_ref: "preview-ref-fill".into(),
                name: "Halo 60x · unprovisioned fill".into(),
                rssi: Some(-61),
            },
        ];
        self.scan_cleanup = Some("Scan stopped · sample data".into());
        self.scan_warnings.clear();
        self.scan_error = None;
        self.pair_target = None;
        self.pair_error = None;
    }

    pub fn demo_scene_pair_confirm(&mut self) {
        self.demo_scene_scan_devices();
        if let Some(device) = self.scan_devices.first().cloned() {
            self.begin_pair(device);
            self.pair_name = TextEdit::new("New key light");
        }
    }

    pub fn demo_scene_pair_expired(&mut self) {
        self.demo_scene_scan_devices();
        if let Some(device) = self.scan_devices.first().cloned() {
            self.begin_pair(device);
        }
        self.pair_error = Some(
            "This scan reference is no longer valid. Scan again and choose the light from the fresh results.".into(),
        );
    }

    pub fn demo_scene_device_manage(&mut self) {
        self.tab = Tab::Devices;
        self.select_fixture("demo-halo-key");
        self.device_confirm = None;
    }

    pub fn demo_scene_device_remove_confirm(&mut self) {
        self.demo_scene_device_manage();
        self.ask_remove();
    }

    pub fn demo_scene_firmware_check(&mut self) {
        self.demo_firmware_base();
        self.firmware.check = Some(demo_firmware_check_result());
    }

    pub fn demo_scene_firmware_plan(&mut self) {
        self.demo_scene_firmware_check();
        self.demo_firmware_download_and_plan();
        self.firmware.confirm_install = false;
    }

    pub fn demo_scene_firmware_confirm(&mut self) {
        self.demo_scene_firmware_plan();
        self.firmware.confirm_install = true;
    }

    pub fn demo_scene_firmware_job(&mut self) {
        self.demo_scene_firmware_state("unconfirmed");
    }

    pub fn demo_scene_firmware_state(&mut self, state: &str) {
        self.demo_firmware_base();
        self.firmware.check = Some(demo_firmware_check_result());
        self.firmware.downloads = demo_firmware_downloads();
        self.firmware.downloads_key = self.firmware_key();
        self.firmware.job_id = Some("preview-firmware-job".into());
        let job = demo_firmware_job_state(state);
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.jobs = vec![job];
        }
    }

    fn demo_firmware_base(&mut self) {
        self.tab = Tab::Devices;
        self.select_fixture("demo-halo-key");
        self.firmware = FirmwarePanel::default();
        self.firmware.scope = FirmwareScope::Selected;
    }

    fn demo_firmware_download_and_plan(&mut self) {
        self.firmware.downloads = demo_firmware_downloads();
        self.firmware.downloads_key = self.firmware_key();
        self.firmware.plan = demo_firmware_plan_steps();
        self.firmware.plan_key = self.firmware_key();
        self.firmware.confirm_install = false;
    }
}

fn demo_firmware_check_result() -> Value {
    json!({
        "fixtures": [{
            "id": "demo-halo-key",
            "name": "Halo 60x · Key",
            "model": "Halo 60x",
            "state": "update_available",
            "update_available": true,
            "up_to_date": false,
            "metadata": {
                "versions": {
                    "control_hardware": "1.0",
                    "control_software": "1.2",
                    "driver_hardware": "1.0",
                    "driver_software": "1.1",
                    "ble_hardware": "0.0",
                    "ble_software": "2.0"
                },
                "complete": true,
                "unknown": []
            },
            "result": {
                "any_update_available": true,
                "checks": [
                    {"kind": "ctr", "current_version": "1.2", "remote_version": "1.3", "version_relation": "newer", "package_available": true, "update_available": true, "reason": "Sample preview data; this is not a live vendor check."},
                    {"kind": "dr", "current_version": "1.1", "remote_version": "1.1", "version_relation": "same", "package_available": true, "update_available": false, "reason": "Same sample version."}
                ]
            }
        }],
        "flashed": false,
        "ok": true,
        "summary": {"fixtures": 1, "errors": 0, "updates_available": 1, "unknown": 0}
    })
}

fn demo_firmware_downloads() -> Vec<Value> {
    vec![json!({
        "fixture_id": "demo-halo-key",
        "component": "ctr",
        "kind": "ctr",
        "version": "1.3",
        "primary": "preview/ctr-1.3.bin",
        "primary_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        "primary_size": 524288,
        "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        "size": 524288,
        "content_type": "application/octet-stream",
        "source_url": "preview",
        "installable": true,
        "product_code": "PREVIEW"
    })]
}

fn demo_firmware_plan_steps() -> Vec<Value> {
    vec![json!({
        "fixture_id": "demo-halo-key",
        "component": "ctr",
        "version": "1.3",
        "current_version": "1.2",
        "version_relation": "newer",
        "method": "firmwareUpdate",
        "params": {"confirm": true}
    })]
}

fn demo_firmware_job_state(state: &str) -> Value {
    let mut job = demo_firmware_job();
    job["state"] = Value::String(state.to_owned());
    let step = json!({
        "fixture_id": "demo-halo-key",
        "component": "ctr",
        "expected_version": "1.3",
        "response": {"accepted": true, "completed": true, "success": true},
        "verification": {"verified": true, "observed_version": "1.3", "expected_version": "1.3", "version_relation": "same"}
    });
    let check = json!({
        "fixture_id": "demo-halo-key",
        "component": "ctr",
        "expected_version": "1.3",
        "observed_version": "1.3",
        "verified": true
    });
    match state {
        "running" => {
            job["step"] = json!(1);
            job["result"]["steps"] = json!([{
                "fixture_id": "demo-halo-key",
                "component": "ctr",
                "expected_version": "1.3",
                "response": {"accepted": true, "completed": false, "success": null}
            }]);
            job["result"]["completed"] = json!(false);
            job["result"]["success"] = Value::Null;
            job["result"]["unattempted"] = json!(1);
            job["verification"] = Value::Null;
        }
        "succeeded" => {
            job["steps"] = json!(1);
            job["step"] = json!(1);
            job["result"]["steps"] = json!([step]);
            job["result"]["completed"] = json!(true);
            job["result"]["success"] = json!(true);
            job["result"]["unattempted"] = json!(0);
            job["verification"] = json!([check]);
        }
        "partial" => {
            job["result"]["steps"] = json!([step]);
            job["result"]["completed"] = json!(false);
            job["result"]["success"] = json!(false);
            job["result"]["unattempted"] = json!(1);
            job["verification"] = json!([check]);
        }
        "cancelled" => {
            job["step"] = json!(0);
            job["result"]["steps"] = json!([]);
            job["result"]["completed"] = json!(false);
            job["result"]["success"] = Value::Null;
            job["result"]["unattempted"] = json!(2);
            job["verification"] = Value::Null;
        }
        "failed" => {
            job["steps"] = json!(1);
            job["step"] = json!(1);
            job["result"]["steps"] = json!([{
                "fixture_id": "demo-halo-key",
                "component": "ctr",
                "expected_version": "1.3",
                "response": {"accepted": false, "completed": false, "success": false}
            }]);
            job["result"]["completed"] = json!(false);
            job["result"]["success"] = json!(false);
            job["result"]["unattempted"] = json!(0);
            job["verification"] = Value::Null;
        }
        _ => {}
    }
    job
}

fn demo_firmware_job() -> Value {
    json!({
        "id": "preview-firmware-job",
        "method": "firmwareUpdate",
        "state": "unconfirmed",
        "started_at": "2026-11-28T00:00:00+00:00",
        "steps": 2,
        "step": 1,
        "requires_version_verification": true,
        "result": {
            "steps": [{
                "fixture_id": "demo-halo-key",
                "component": "ctr",
                "expected_version": "1.3",
                "response": {"accepted": true, "completed": true, "success": true},
                "verification": {"verified": false, "observed_version": null, "expected_version": "1.3", "version_relation": "unknown"}
            }],
            "completed": false,
            "success": null,
            "unattempted": 1
        },
        "verification": [{"fixture_id": "demo-halo-key", "component": "ctr", "expected_version": "1.3", "observed_version": null, "verified": false}],
        "error": null
    })
}

pub fn arg_value(name: &str) -> Option<String> {
    let args = rune::extra_args();
    args.iter().position(|arg| arg == name).and_then(|index| args.get(index + 1)).cloned()
}

fn accelerator_for_carbon(display: &str) -> String {
    let trimmed = display.trim();
    if trimmed.contains('+') {
        return trimmed.to_owned();
    }
    let mut result = String::new();
    for character in trimmed.chars() {
        match character {
            '⌘' => result.push_str("Cmd+"),
            '⇧' => result.push_str("Shift+"),
            '⌥' => result.push_str("Option+"),
            '⌃' => result.push_str("Ctrl+"),
            other => result.push(other),
        }
    }
    result.trim_end_matches('+').to_owned()
}

fn new_id(kind: &str) -> String {
    let nanos = rune::time::SystemTime::now()
        .duration_since(rune::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("ui-{kind}-{nanos}")
}

/// A readable one-line summary of a result object's scalar fields and list sizes; nested
/// objects and long strings are left out rather than dumped.
fn summarize(value: &Value) -> String {
    let Some(map) = value.as_object() else { return String::new() };
    map.iter()
        .filter_map(|(key, value)| {
            let shown = match value {
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => (if *flag { "yes" } else { "no" }).to_owned(),
                Value::String(text) if text.chars().count() <= 40 => text.clone(),
                Value::Array(items) => items.len().to_string(),
                _ => return None,
            };
            Some(format!("{}: {shown}", key.replace('_', " ")))
        })
        .take(8)
        .collect::<Vec<_>>()
        .join(" · ")
}

fn round1(value: f32) -> f64 {
    (value * 10.0).round() as f64 / 10.0
}

fn default_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => compact(other),
    }
}
