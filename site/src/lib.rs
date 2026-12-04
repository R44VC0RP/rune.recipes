//! rune.recipes: the page listing the apps made with Rune, drawn by Rune. In a browser it is a web
//! document (the browser scrolls Rune's semantic mirror of it, the canvas draws the band in view),
//! over the static HTML `page.py` writes from the same catalog. Natively the same view opens in a
//! window, and renders headless: the page's snaps, its link card and its icon.

use std::sync::LazyLock;

use rune::{AppSpec, Cx, El, Image, ImageCache, Tx, Waker};

mod art;
mod bridge;
pub mod catalog;
mod icons;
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
    /// Every app icon at rest and hot, at the page's size and 4x it, to judge their drawing.
    Icons,
}

pub struct State {
    mode: Mode,
    /// Each app's screenshot, and its dark version, by the catalog's order; `None` for an app
    /// without one.
    shots: Vec<Option<(Image, Option<Image>)>>,
    /// The author's picture, for the header and the card.
    picture: Option<Image>,
    images: Option<ImageCache>,
    /// The page's width, as last laid out: a narrow page opens a live app full window instead.
    width: f32,
    /// The entry under the pointer, and the one holding keyboard focus (`poll`): either makes
    /// its icon hot.
    hover: Option<usize>,
    focus: Option<usize>,
    /// Each entry's turns hot, by the catalog's order.
    plays: Vec<u32>,
    /// The live app whose still is under the pointer.
    still: Option<usize>,
}

impl State {
    fn hot(&self, i: usize) -> bool {
        self.hover == Some(i) || self.focus == Some(i)
    }

    /// The entries under the pointer and in focus are now `hover` and `focus`; each that turns
    /// hot counts a play.
    fn heat(&mut self, hover: Option<usize>, focus: Option<usize>) {
        let was: Vec<bool> = (0..self.plays.len()).map(|i| self.hot(i)).collect();
        (self.hover, self.focus) = (hover, focus);
        for (i, was) in was.into_iter().enumerate() {
            if !was && self.hot(i) {
                self.plays[i] = self.plays[i].wrapping_add(1);
            }
        }
    }
}

fn init() -> State {
    let n = CATALOG.apps.len();
    State { mode: Mode::Page, shots: Vec::new(), picture: None, images: None, width: 0.0, hover: None, focus: None, plays: vec![0; n], still: None }
}

/// Keyboard focus moving into an entry makes its icon hot, as the pointer does. In a window,
/// Rune tells no element when focus enters it, so each frame reads where focus is (a Tab draws
/// the moved ring, so a frame follows every move). In a browser the browser moves focus through
/// the page's mirror, which Rune doesn't see: `boot.js` says which entry has it
/// (`focus_entry`). At rest nothing runs.
fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    #[cfg(target_arch = "wasm32")]
    let Some(focus) = FOCUS.take() else { return false };
    #[cfg(not(target_arch = "wasm32"))]
    let focus = if tx.focus_visible() { tx.focused().and_then(view::entry_of) } else { None };
    if focus == s.focus {
        return false;
    }
    s.heat(s.hover, focus);
    // Input moved it, though no handler of ours heard that input.
    tx.animated();
    true
}

// The entry the browser's keyboard focus moved into (`None` when out of every entry), until
// `poll` takes it, and the waker that runs a frame for it.
#[cfg(target_arch = "wasm32")]
thread_local! {
    static FOCUS: std::cell::Cell<Option<Option<usize>>> = const { std::cell::Cell::new(None) };
    static WAKE: std::cell::RefCell<Option<Waker>> = const { std::cell::RefCell::new(None) };
}

/// `boot.js`: keyboard focus is now in the entry for `slug` (`""`: in none).
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(js_name = focusEntry)]
pub fn focus_entry(slug: &str) {
    FOCUS.set(Some(CATALOG.apps.iter().position(|a| a.slug == slug)));
    WAKE.with_borrow(|wake| if let Some(wake) = wake { wake() });
}

/// The screenshots are asked for at once: there are few, and the page shows them all.
fn setup(s: &mut State, waker: Waker) {
    #[cfg(target_arch = "wasm32")]
    WAKE.set(Some(waker.clone()));
    let cache = ImageCache::new(waker);
    let file = |src: &str| cache.file(src, 700.0, 2.0);
    // His picture first: it is small, and the card (`build.sh`) must not wait on the stills.
    s.picture = Some(file(&CATALOG.site.author.picture));
    s.shots = CATALOG.apps.iter().map(|a| a.shot.as_ref().map(|shot| (file(&shot.src), shot.dark.as_deref().map(file)))).collect();
    s.images = Some(cache);
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    match s.mode {
        Mode::Page => view::page(s, cx),
        Mode::Card => art::card(s, cx),
        Mode::Icon => art::icon(cx),
        Mode::Icons => art::icons(cx),
    }
}

const SCENES: &[(&str, fn(&mut State))] = &[("card", |s| s.mode = Mode::Card), ("icon", |s| s.mode = Mode::Icon), ("icons", |s| s.mode = Mode::Icons)];

pub fn spec() -> AppSpec<State> {
    AppSpec { scenes: SCENES, setup: Some(setup), poll: Some(poll), families: ("Inter", "Inter"), ..AppSpec::new(&CATALOG.site.title, (1200.0, 900.0), init, view) }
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