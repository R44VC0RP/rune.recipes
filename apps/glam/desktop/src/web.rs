//! Glam in a browser: the same window on wasm32 + WebGPU, started on simulated lights
//! (`demo::web`, answered by `sim.rs` through `web_rpc.rs`). rune.recipes serves it at /glam/:
//! full window, laid out at the window's size (never under `MIN_SIZE`, drawn smaller when the
//! window is), and in place of its still on the home page (`?embed`), laid out at the app's own
//! `SIZE` and drawn scaled to fit, as the still shows it. What needs the Mac (pairing, firmware,
//! the Mesh SDK, Live View) is off and says why.

use std::cell::Cell;

use rune::{Cx, El};
use wasm_bindgen::prelude::*;

use crate::{App, MIN_SIZE, SIZE};

/// The faces Glam draws with, shared by every app on rune.recipes (relative to /glam/). The
/// window sets its mono text in Inter too, so no mono face is needed.
const FONTS: [&str; 3] = ["../fonts/full/Inter-Regular.ttf", "../fonts/full/Inter-Medium.ttf", "../fonts/full/Inter-SemiBold.ttf"];

thread_local! {
    static EMBEDDED: Cell<bool> = const { Cell::new(false) };
}

/// The page's entry: mounts on its `<canvas id="app">`, sized by the page's CSS.
#[wasm_bindgen(start)]
pub fn start() {
    let window = web_sys::window();
    let embedded = window.as_ref().and_then(|w| w.location().search().ok()).is_some_and(|q| q.contains("embed"));
    EMBEDDED.set(embedded);
    let spec = rune::AppSpec::<App> {
        min_size: Some(MIN_SIZE),
        scenes: crate::SCENES,
        setup: Some(crate::setup),
        poll: Some(crate::poll),
        on_key: Some(crate::on_key),
        families: ("Inter", "Inter"),
        ..rune::AppSpec::new("Glam", SIZE, init, view)
    };
    let mut app = rune::App::new(spec).canvas_id("app");
    for font in FONTS {
        app = app.font_url(font);
    }
    if let Err(error) = app.try_run() {
        web_sys::console::error_1(&error.into());
    }
}

fn init() -> App {
    let mut s = App::init();
    crate::demo::web(&mut s);
    s
}

/// Glam's view, zoomed so it lays out in the window it was made for: its own `SIZE` in place of
/// the still, else the page's size but never under `MIN_SIZE`.
fn view(s: &App, cx: &mut Cx<App>) -> El {
    // Read so the view runs again when the window resizes; the size itself is the canvas's, in CSS
    // pixels, the window's points before any zoom.
    let _ = cx.layout_size("window");
    if let Some((w, h)) = canvas_size() {
        let zoom = if EMBEDDED.get() { (w / SIZE.0).min(h / SIZE.1) } else { (w / MIN_SIZE.0).min(h / MIN_SIZE.1).min(1.0) };
        cx.zoom(zoom);
    }
    crate::view(s, cx)
}

fn canvas_size() -> Option<(f32, f32)> {
    let canvas = web_sys::window()?.document()?.get_element_by_id("app")?;
    let (w, h) = (canvas.client_width(), canvas.client_height());
    (w > 0 && h > 0).then_some((w as f32, h as f32))
}
