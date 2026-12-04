//! Ronin: connect to a DJI Ronin-SC, watch its live pan, tilt and roll, and build, save and play
//! keyframe programs. The programs are the same JSON files `roninctl play` runs.
//!
//! `ronin [program.json]` opens the window; headless, `ronin --snap out.png --scene demo`
//! renders it without Bluetooth (scenes: demo, playing, offline, error).

mod engine;
mod model;
mod view;

use model::App;
use rune::{AppSpec, Chrome};

/// A named state for headless snapshots.
type Scene = (&'static str, fn(&mut App));

const SCENES: &[Scene] =
    &[("demo", model::scene_demo), ("playing", model::scene_playing), ("offline", model::scene_offline), ("error", model::scene_error)];

/// A plain launch outside an app bundle (`cargo run`, a terminal, an agent) re-launches itself so
/// macOS asks about Ronin's Bluetooth use rather than the host's. Bundles and headless runs don't.
fn should_own_permission() -> bool {
    let in_bundle = std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"));
    let headless = std::env::args().skip(1).any(|a| a.starts_with("--"));
    !in_bundle && !headless
}

fn main() {
    if should_own_permission() {
        ronin_core::responsible::own_permission();
    }
    // The traffic lights centred on the toolbar inside the framed pane.
    let chrome = Chrome { full_size_content: true, traffic_lights: Some((16.0, 25.0)), drag_regions: true };
    rune::App::new(AppSpec {
        min_size: Some((1000.0, 640.0)),
        scenes: SCENES,
        setup: Some(App::setup),
        poll: Some(App::poll),
        on_key: Some(App::on_key),
        ..AppSpec::new("Ronin", (1100.0, 720.0), App::init, view::view)
    })
    .chrome(chrome)
    .run();
}
