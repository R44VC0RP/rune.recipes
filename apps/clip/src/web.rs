//! Clip in a browser: the review window, the app's own code on wasm32 + WebGPU, on the demo take
//! (`demo.rs`) and starting as `demo::web` sets it up. rune.recipes serves it at /clip/: full
//! window, laid out at the window's size (never under the review's `MIN_SIZE`, drawn smaller when
//! the window is), and in place of its still on the home page (`?embed`), laid out at the review's own
//! `SIZE` and drawn scaled to fit, as the still shows it.
//!
//! The browser has no screen to record, no menu bar, hotkey, home window, clipboard of files or
//! encoder: the take is simulated and says so, Copy and GIF are off and say why (`review.rs`),
//! Discard opens the take again, and settings last for the visit. Nothing asks for a permission
//! or reaches the network.

use std::cell::Cell;
use std::time::Duration;

use rune::{Cx, El, KeyEvent, Tx, el};
use wasm_bindgen::prelude::*;

use crate::review::{self, Review};
use crate::settings::Settings;
use crate::{Phase, SIZE};

/// The faces the review draws with, shared by every app on rune.recipes (relative to /clip/).
const FONTS: [&str; 4] = ["../fonts/full/Inter-Regular.ttf", "../fonts/full/Inter-Medium.ttf", "../fonts/full/Inter-SemiBold.ttf", "../fonts/IBMPlexMono-Regular.ttf"];

/// The narrowest and shortest the review lays out whole, its actions and sidebar beside the
/// take; a smaller page draws it zoomed out. The window's own minimum (`MIN_SIZE`) is the home
/// window's, which the browser doesn't show.
const MIN_SIZE: (f32, f32) = (760.0, 600.0);

thread_local! {
    static EMBEDDED: Cell<bool> = const { Cell::new(false) };
}

/// What the review needs of the app (`app.rs`'s `Clip` in the window).
pub struct Clip {
    pub phase: Phase,
    pub settings: Settings,
    pub review: Option<Review>,
}

impl Clip {
    /// Copy and GIF: exporting needs the Mac app; the review shows them off, with why.
    pub fn export(&mut self, _gif: bool) {}

    /// Discard: the Mac app closes the review and waits for the next take; here the take opens
    /// again, as a new review would, with the settings kept.
    pub fn close_review(&mut self, tx: &mut Tx) {
        self.review = Some(Review::demo());
        tx.instant();
    }
}

/// The page's entry: mounts on its `<canvas id="app">`, sized by the page's CSS.
#[wasm_bindgen(start)]
pub fn start() {
    let embedded = web_sys::window().and_then(|w| w.location().search().ok()).is_some_and(|q| q.contains("embed"));
    EMBEDDED.set(embedded);
    let spec = rune::AppSpec::<Clip> {
        min_size: Some(MIN_SIZE),
        poll: Some(poll),
        on_key: Some(on_key),
        // SF Mono, the window's mono face, isn't the browser's to load.
        families: ("Inter", "IBM Plex Mono"),
        ..rune::AppSpec::new("Clip", SIZE, init, view)
    };
    let mut app = rune::App::new(spec).canvas_id("app").color_scheme(rune::ColorScheme::Dark);
    for font in FONTS {
        app = app.font_url(font);
    }
    if let Err(error) = app.try_run() {
        web_sys::console::error_1(&error.into());
    }
}

fn init() -> Clip {
    let mut s = Clip { phase: Phase::Review, settings: Settings::default(), review: None };
    crate::demo::web(&mut s);
    s
}

/// The review, zoomed so it lays out in the window it was made for: its own `SIZE` in place of
/// the still, else the page's size but never under `MIN_SIZE`.
fn view(s: &Clip, cx: &mut Cx<Clip>) -> El {
    // Read so the view runs again when the window resizes; the size itself is the canvas's, in
    // CSS pixels, the window's points before any zoom.
    let _ = cx.layout_size("window");
    if let Some((w, h)) = canvas_size() {
        let zoom = if EMBEDDED.get() { (w / SIZE.0).min(h / SIZE.1) } else { (w / MIN_SIZE.0).min(h / MIN_SIZE.1).min(1.0) };
        cx.zoom(zoom);
    }
    match &s.review {
        Some(r) => review::view(s, r, cx),
        None => el(),
    }
}

fn canvas_size() -> Option<(f32, f32)> {
    let canvas = web_sys::window()?.document()?.get_element_by_id("app")?;
    let (w, h) = (canvas.client_width(), canvas.client_height());
    (w > 0 && h > 0).then_some((w as f32, h as f32))
}

/// The take moves on with the page's frame clock; while it plays, the next frame is asked for.
fn poll(s: &mut Clip, now: f64, tx: &mut Tx) -> bool {
    let Some(r) = &s.review else { return false };
    r.player.tick(now);
    if r.follow(&s.settings) {
        tx.wake_after(Duration::from_millis(16));
    }
    r.frame_radius_stale(&s.settings)
}

fn on_key(s: &mut Clip, ev: &KeyEvent, tx: &mut Tx) -> bool {
    review::on_key(s, ev, tx)
}