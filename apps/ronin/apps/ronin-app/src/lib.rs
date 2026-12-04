//! Ronin: connect to a DJI Ronin-SC, watch its live pan, tilt and roll, and build, save and play
//! keyframe programs. The programs are the same JSON files `roninctl play` runs.
//!
//! `ronin [program.json]` opens the window; headless, `ronin --snap out.png --scene demo`
//! renders it without Bluetooth (scenes: demo, playing, offline, error, web).
//!
//! The app is this library: `main.rs` runs it in a window, and `../../../web` builds it for the
//! browser (wasm32 + WebGPU, `web.rs`) for rune.recipes, where the gimbal is simulated
//! (`web_engine.rs`, the Bluetooth engine's twin).

#[cfg_attr(target_arch = "wasm32", path = "web_engine.rs")]
mod engine;
mod model;
mod view;
#[cfg(target_arch = "wasm32")]
mod web;

use model::App;

/// The window's size when it opens, and the smallest it can be, in points. The browser build lays
/// the app out at `SIZE` too when it shows in place of its still (`web.rs`).
pub const SIZE: (f32, f32) = (1100.0, 720.0);
pub const MIN_SIZE: (f32, f32) = (1000.0, 640.0);

/// A named state for headless snapshots.
type Scene = (&'static str, fn(&mut App));

const SCENES: &[Scene] = &[
    ("demo", model::scene_demo),
    ("playing", model::scene_playing),
    ("offline", model::scene_offline),
    ("error", model::scene_error),
    ("web", model::scene_web),
];

/// A plain launch outside an app bundle (`cargo run`, a terminal, an agent) re-launches itself so
/// macOS asks about Ronin's Bluetooth use rather than the host's. Bundles and headless runs don't.
#[cfg(not(target_arch = "wasm32"))]
fn should_own_permission() -> bool {
    let in_bundle = std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"));
    let headless = std::env::args().skip(1).any(|a| a.starts_with("--"));
    !in_bundle && !headless
}

/// The window.
#[cfg(not(target_arch = "wasm32"))]
pub fn run() {
    use rune::{AppSpec, Chrome};

    if should_own_permission() {
        ronin_core::responsible::own_permission();
    }
    // The traffic lights centred on the toolbar inside the framed pane.
    let chrome = Chrome { full_size_content: true, traffic_lights: Some((16.0, 25.0)), drag_regions: true };
    rune::App::new(AppSpec {
        min_size: Some(MIN_SIZE),
        scenes: SCENES,
        setup: Some(App::setup),
        poll: Some(App::poll),
        on_key: Some(App::on_key),
        ..AppSpec::new("Ronin", SIZE, App::init, view::view)
    })
    .chrome(chrome)
    .run();
}
