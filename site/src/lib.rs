//! rune.recipes: the page listing the apps made with Rune, drawn by Rune. In a browser it is a web
//! document (the browser scrolls Rune's semantic mirror of it, the canvas draws the band in view),
//! over the static HTML `page.py` writes from the same catalog. Natively the same view opens in a
//! window, and renders headless: the page's snaps, its link card and its icon.

use std::sync::LazyLock;

use rune::{AppSpec, Cx, El, Image, ImageCache, Waker};

mod art;
mod bridge;
pub mod catalog;
mod tokens;
mod view;

use catalog::Catalog;

/// `catalog.json`, written by `catalog.py` from `recipes/*.toml`.
pub static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| serde_json::from_str(include_str!(env!("RUNE_RECIPES_CATALOG"))).expect("catalog.json, as catalog.py writes it"));

/// The faces the page draws with, beside it; the static page's `@font-face` reads the same files.
pub const FONTS: [&str; 2] = ["fonts/Inter-Regular.ttf", "fonts/Inter-Medium.ttf"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Page,
    Card,
    Icon,
}

pub struct State {
    mode: Mode,
    /// Each app's screenshot, and its dark version, by the catalog's order; `None` for an app
    /// without one.
    shots: Vec<Option<(Image, Option<Image>)>>,
    /// The author's picture, for the header and the card.
    picture: Option<Image>,
    images: Option<ImageCache>,
    /// The live app running in place of its still (`bridge`), by the catalog's order.
    open: Option<usize>,
    /// The page's width, as last laid out: a narrow page opens a live app full window instead.
    width: f32,
}

fn init() -> State {
    State { mode: Mode::Page, shots: Vec::new(), picture: None, images: None, open: None, width: 0.0 }
}

/// The screenshots are asked for at once: there are few, and the page shows them all.
fn setup(s: &mut State, waker: Waker) {
    let cache = ImageCache::new(waker);
    let file = |src: &str| cache.file(src, 700.0, 2.0);
    s.shots = CATALOG.apps.iter().map(|a| a.shot.as_ref().map(|shot| (file(&shot.src), shot.dark.as_deref().map(file)))).collect();
    s.picture = Some(file(&CATALOG.site.author.picture));
    s.images = Some(cache);
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    match s.mode {
        Mode::Page => view::page(s, cx),
        Mode::Card => art::card(s, cx),
        Mode::Icon => art::icon(cx),
    }
}

const SCENES: &[(&str, fn(&mut State))] = &[("card", |s| s.mode = Mode::Card), ("icon", |s| s.mode = Mode::Icon)];

pub fn spec() -> AppSpec<State> {
    AppSpec { scenes: SCENES, setup: Some(setup), families: ("Inter", "Inter"), ..AppSpec::new(&CATALOG.site.title, (1200.0, 900.0), init, view) }
}

/// The page as an app: a web document, with the page's own font files (read from beside it).
pub fn app() -> rune::App<State> {
    rune::App::new(spec()).web_document().font_url(FONTS[0]).font_url(FONTS[1])
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    #[cfg(target_arch = "wasm32")]
    if let Err(error) = app().try_run() {
        log_error(&error);
    }
    #[cfg(not(target_arch = "wasm32"))]
    app().run();
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    pub(crate) fn log_error(message: &str);
}