//! Howl in a browser: the same app on wasm32 + WebGPU, started from the demo take
//! (`demo::web`). rune.recipes serves it at /howl/: full window, laid out at the window's size
//! (never under `MIN_SIZE`, drawn smaller when the window is), and in place of its still on the
//! home page (`?embed`), laid out at the app's own `SIZE` and drawn scaled to fit, as the still
//! shows it. What needs the machine works as a page can: playback through Web Audio, a simulated
//! input (`web_audio.rs`), Save as a download and Open through the browser's file picker.

use std::cell::{Cell, RefCell};

use rune::{AppHandle, Cx, El, Tx};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::buf::{self, Doc};
use crate::{App, MIN_SIZE, SIZE};

/// The faces Howl draws with, shared by every app on rune.recipes (relative to /howl/).
const FONTS: [&str; 4] = ["../fonts/full/Inter-Regular.ttf", "../fonts/full/Inter-Medium.ttf", "../fonts/full/Inter-SemiBold.ttf", "../fonts/IBMPlexMono-Regular.ttf"];

thread_local! {
    static HANDLE: RefCell<Option<AppHandle<App>>> = const { RefCell::new(None) };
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
        setup: Some(crate::setup),
        poll: Some(crate::poll),
        on_key: Some(crate::on_key),
        // SF Mono, the window's mono face, isn't the browser's to load.
        families: ("Inter", "IBM Plex Mono"),
        ..rune::AppSpec::new("Howl", SIZE, init, view)
    };
    let mut app = rune::App::new(spec).canvas_id("app").color_scheme(rune::ColorScheme::Dark);
    for font in FONTS {
        app = app.font_url(font);
    }
    HANDLE.with(|h| *h.borrow_mut() = Some(app.handle()));
    if let Err(error) = app.try_run() {
        web_sys::console::error_1(&error.into());
    }
}

fn init() -> App {
    let mut s = App::init();
    crate::demo::web(&mut s);
    s
}

/// Howl's view, zoomed so it lays out in the window it was made for: its own `SIZE` in place of
/// the still, else the page's size but never under `MIN_SIZE`.
fn view(s: &App, cx: &mut Cx<App>) -> El {
    // Read so the view runs again when the window resizes; the size itself is the canvas's, in CSS
    // pixels, the window's points before any zoom.
    let _ = cx.layout_size("window");
    if let Some((w, h)) = canvas_size() {
        let zoom = if EMBEDDED.get() { (w / SIZE.0).min(h / SIZE.1) } else { (w / MIN_SIZE.0).min(h / MIN_SIZE.1).min(1.0) };
        cx.zoom(zoom);
    }
    crate::view::app(s, cx)
}

fn canvas_size() -> Option<(f32, f32)> {
    let canvas = web_sys::window()?.document()?.get_element_by_id("app")?;
    let (w, h) = (canvas.client_width(), canvas.client_height());
    (w > 0 && h > 0).then_some((w as f32, h as f32))
}

/// Save and Save As: the recording as a WAV download, named as the window names it.
pub fn save(s: &mut App, tx: &mut Tx) {
    let mut name = s.doc.name();
    if !name.to_lowercase().ends_with(".wav") {
        name.push_str(".wav");
    }
    match buf::wav_bytes(s.doc.rate, &s.doc.buf.ch, s.depth).and_then(|bytes| download(&name, &bytes)) {
        Ok(()) => {
            s.doc.path = Some(name.into());
            s.doc.dirty = false;
            s.notice = None;
            s.resume(tx);
        }
        Err(e) => s.notice = Some(format!("Couldn't save: {e}")),
    }
}

fn download(name: &str, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: JsValue| e.as_string().unwrap_or_else(|| format!("{e:?}"));
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type("audio/wav");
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

/// Open: the browser's file picker, then the file's bytes, read off the UI thread's turn. The
/// page's own `<input type="file">`: at this Rune rev `Tx::pick_file`, in an app mounted with
/// `canvas_id`, answers "cancelled" before any picker shows. It runs within the press or key that asked, as browsers require.
pub fn open(_: &mut Tx) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
    let Some(body) = document.body() else { return };
    let Ok(input) = document.create_element("input") else { return };
    let input: web_sys::HtmlInputElement = input.unchecked_into();
    input.set_type("file");
    input.set_accept(".wav,.wave,audio/wav,audio/x-wav");
    input.set_hidden(true);
    let picked = input.clone();
    let changed = Closure::once_into_js(move || {
        if let Some(file) = picked.files().and_then(|files| files.get(0)) {
            read(file.name(), file.into());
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

fn read(name: String, blob: web_sys::Blob) {
    wasm_bindgen_futures::spawn_local(async move {
        let bytes = match wasm_bindgen_futures::JsFuture::from(blob.array_buffer()).await {
            Ok(buffer) => Ok(js_sys::Uint8Array::new(&buffer).to_vec()),
            Err(e) => Err(e.as_string().unwrap_or_else(|| "the browser couldn't read it".into())),
        };
        HANDLE.with(|h| {
            if let Some(handle) = h.borrow().as_ref() {
                handle.update(move |s, tx| {
                    opened(s, name, bytes);
                    tx.instant();
                });
            }
        });
    });
}

fn opened(s: &mut App, name: String, bytes: Result<Vec<u8>, String>) {
    s.halt();
    match bytes.and_then(|b| buf::load_wav_bytes(&b)) {
        Ok((rate, ch)) => {
            // A new Doc counts its changes from 0 again; the view's caches key on the count.
            let rev = s.doc.rev + 1;
            s.doc = Doc::with(rate, ch, Some(name.into()));
            s.doc.rev = rev;
            s.playhead = 0;
            s.sel = None;
            s.fit = true;
            s.notice = None;
        }
        Err(e) => s.notice = Some(format!("Couldn't open {name}: {e}")),
    }
}