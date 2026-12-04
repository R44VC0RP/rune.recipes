//! Ronin in a browser: the same app on wasm32 + WebGPU, started from the `web` scene
//! (`model::scene_web`). rune.recipes serves it at /ronin/: full window, laid out at the window's
//! size (never under `MIN_SIZE`, drawn smaller when the window is), and in place of its still on
//! the home page (`?embed`), laid out at the app's own `SIZE` and drawn scaled to fit, as the still
//! shows it. What needs the machine works as a page can: the gimbal is simulated
//! (`web_engine.rs`), Save hands the program over as a download and Open reads one through the
//! browser's file picker.

use std::cell::Cell;

use rune::{Cx, El};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::model::App;
use crate::{MIN_SIZE, SCENES, SIZE};

/// The faces Ronin draws with, shared by every app on rune.recipes (relative to /ronin/).
const FONTS: [&str; 4] = [
    "../fonts/full/Inter-Regular.ttf",
    "../fonts/full/Inter-Medium.ttf",
    "../fonts/full/Inter-SemiBold.ttf",
    "../fonts/IBMPlexMono-Regular.ttf",
];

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
        scenes: SCENES,
        setup: Some(App::setup),
        poll: Some(App::poll),
        on_key: Some(App::on_key),
        // SF Mono, the window's mono face, isn't the browser's to load.
        families: ("Inter", "IBM Plex Mono"),
        ..rune::AppSpec::new("Ronin", SIZE, init, view)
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
    crate::model::scene_web(&mut s);
    s
}

/// Ronin's view, zoomed so it lays out in the window it was made for: its own `SIZE` in place of
/// the still, else the page's size but never under `MIN_SIZE`.
fn view(s: &App, cx: &mut Cx<App>) -> El {
    // Read so the view runs again when the window resizes; the size itself is the canvas's, in CSS
    // pixels, the window's points before any zoom.
    let _ = cx.layout_size("window");
    if let Some((w, h)) = canvas_size() {
        let zoom = if EMBEDDED.get() { (w / SIZE.0).min(h / SIZE.1) } else { (w / MIN_SIZE.0).min(h / MIN_SIZE.1).min(1.0) };
        cx.zoom(zoom);
    }
    crate::view::view(s, cx)
}

fn canvas_size() -> Option<(f32, f32)> {
    let canvas = web_sys::window()?.document()?.get_element_by_id("app")?;
    let (w, h) = (canvas.client_width(), canvas.client_height());
    (w > 0 && h > 0).then_some((w as f32, h as f32))
}

/// Save: `bytes` handed to the browser as a download named `name`.
pub fn download(name: &str, mime: &str, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: JsValue| e.as_string().unwrap_or_else(|| format!("{e:?}"));
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options).map_err(fail)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(fail)?;
    let link: web_sys::HtmlAnchorElement = document.create_element("a").map_err(fail)?.unchecked_into();
    link.set_href(&url);
    link.set_download(name);
    link.click();
    // The download has the blob by the time this runs.
    let revoke = Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 30_000);
    Ok(())
}

/// Open: the browser's file picker, then the picked file's name and text, read off the window's
/// turn. The page's own `<input type="file">`, clicked within the press or key that asked, as
/// browsers require (`Tx::pick_file` answers "cancelled" in an app mounted with `canvas_id`).
pub fn open(accept: &str, done: impl FnOnce(String, Result<String, String>) + 'static) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
    let Some(body) = document.body() else { return };
    let Ok(input) = document.create_element("input") else { return };
    let input: web_sys::HtmlInputElement = input.unchecked_into();
    input.set_type("file");
    input.set_accept(accept);
    input.set_hidden(true);
    let picked = input.clone();
    let changed = Closure::once_into_js(move || {
        if let Some(file) = picked.files().and_then(|files| files.get(0)) {
            let name = file.name();
            let text = file.text();
            wasm_bindgen_futures::spawn_local(async move {
                let text = match wasm_bindgen_futures::JsFuture::from(text).await {
                    Ok(t) => t.as_string().ok_or_else(|| format!("{name} isn't text")),
                    Err(e) => Err(e.as_string().unwrap_or_else(|| format!("the browser couldn't read {name}"))),
                };
                done(name, text);
            });
        }
        picked.remove();
    });
    input.set_onchange(Some(changed.unchecked_ref()));
    let gone = input.clone();
    let cancelled = Closure::once_into_js(move || gone.remove());
    let _ = input.add_event_listener_with_callback("cancel", cancelled.unchecked_ref());
    let _ = body.append_child(&input);
    input.click();
}
