//! Glam: native Rune interface for the standalone amaran lighting engine.

mod app;
mod camera;
mod camera_service;
mod demo;
mod icons;
mod model;
mod rpc;
mod shortcuts;
mod theme;
mod ui;

use rune::{AppSpec, Key, KeyEvent, Tx};
use app::{App, Tab};

const SCENES: &[(&str, fn(&mut App))] = &[
    ("lighting", |s: &mut App| {
        s.tab = Tab::Lighting;
        s.target = "all".into();
    }),
    ("devices", |s: &mut App| s.tab = Tab::Devices),
    ("live", |s: &mut App| s.tab = Tab::LiveView),
    ("scenes", |s: &mut App| s.tab = Tab::Scenes),
    ("groups", |s: &mut App| s.tab = Tab::Groups),
    ("presets", |s: &mut App| s.tab = Tab::Presets),
    ("quick", |s: &mut App| s.tab = Tab::QuickActions),
    ("workspace", |s: &mut App| s.tab = Tab::Workspace),
    ("sdk", |s: &mut App| s.tab = Tab::Sdk),
    ("settings", |s: &mut App| s.tab = Tab::Settings),
    ("empty", |s: &mut App| s.demo_scene_empty()),
    ("error", |s: &mut App| s.demo_scene_error()),
    ("pending", |s: &mut App| s.demo_scene_pending()),
    ("live-permission", |s: &mut App| s.demo_scene_live_permission()),
    ("t2c", |s: &mut App| s.demo_scene_t2c()),
    ("halo", |s: &mut App| s.demo_scene_halo()),
    ("long", |s: &mut App| s.demo_scene_long()),
    ("long-collection", |s: &mut App| s.demo_scene_long_collection()),
    ("network-unconfigured", |s: &mut App| s.demo_scene_network_unconfigured()),
    ("scan-devices", |s: &mut App| s.demo_scene_scan_devices()),
    ("pair-confirm", |s: &mut App| s.demo_scene_pair_confirm()),
    ("pair-expired", |s: &mut App| s.demo_scene_pair_expired()),
    ("device-manage", |s: &mut App| s.demo_scene_device_manage()),
    ("device-remove", |s: &mut App| s.demo_scene_device_remove_confirm()),
    ("firmware-check", |s: &mut App| s.demo_scene_firmware_check()),
    ("firmware-plan", |s: &mut App| s.demo_scene_firmware_plan()),
    ("firmware-confirm", |s: &mut App| s.demo_scene_firmware_confirm()),
    ("firmware-job", |s: &mut App| s.demo_scene_firmware_job()),
    ("firmware-running", |s: &mut App| s.demo_scene_firmware_state("running")),
    ("firmware-succeeded", |s: &mut App| s.demo_scene_firmware_state("succeeded")),
    ("firmware-partial", |s: &mut App| s.demo_scene_firmware_state("partial")),
    ("firmware-cancelled", |s: &mut App| s.demo_scene_firmware_state("cancelled")),
    ("firmware-failed", |s: &mut App| s.demo_scene_firmware_state("failed")),
];

fn view(s: &App, cx: &mut rune::Cx<App>) -> rune::El {
    ui::view(s, cx)
}

fn setup(s: &mut App, waker: rune::Waker) {
    s.setup(waker);
}

fn poll(s: &mut App, t: f64, tx: &mut Tx) -> bool {
    s.poll(t, tx)
}

/// Keys the app handles before a focused text field sees them. The open dropdown comes first,
/// then Tab between form fields, then Escape closing the innermost layer, then arrow keys
/// walking the Lighting target.
fn on_key(s: &mut App, key: &KeyEvent, tx: &mut Tx) -> bool {
    if s.open.is_some() {
        return s.menu_key(key, tx);
    }
    match key.key {
        Key::Tab if s.form.is_some() => s.focus_next_field(key.mods.shift),
        Key::Escape => {
            if s.confirm_delete.is_some() {
                s.confirm_delete = None;
            } else if s.device_confirm.is_some() {
                s.cancel_device_confirm();
            } else if s.firmware.confirm_install {
                s.firmware_cancel_install();
            } else if s.pair_target.is_some() && !s.is_pending("devices.pair") {
                s.cancel_pair();
            } else if s.form.is_some() {
                s.form = None;
            } else if s.notice.is_some() {
                s.notice = None;
            } else {
                return false;
            }
            true
        }
        Key::Up | Key::Down if s.tab == Tab::Lighting && s.form.is_none() && !s.text_focused() => {
            s.step_target(if key.key == Key::Down { 1 } else { -1 });
            tx.instant();
            true
        }
        _ => false,
    }
}

fn main() {
    rune::set_app_id("dev.vogel.glam");
    rune::run(AppSpec {
        title: "Glam",
        size: (1320.0, 860.0),
        min_size: Some((880.0, 600.0)),
        init: App::init,
        view,
        scenes: SCENES,
        fonts: &[],
        families: ("Inter", "Inter"),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
    });
}
