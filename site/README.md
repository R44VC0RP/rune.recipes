# site

The rune.recipes page. It's a Rune app (`src/`) that runs in the browser on wasm32 and WebGPU.
Under it is a plain HTML page that `page.py` writes from the same catalog. Readers without
WebGPU or JavaScript, link previews, search engines and agents read the HTML. Where WebGPU is
available, the app draws the same page and hides the HTML copy once its first frame is up.

## Build

```sh
site/build.sh
```

It writes `site/dist/`, ready to serve as static files:

- `index.html`: the whole page as HTML, with its title, description, canonical URL and Open Graph
  and X card tags.
- `boot.js`, `app.js` and `app_bg.wasm`: the Rune app and its loader.
- `fonts/`: Inter, read by both the HTML and the app.
- `shots/`: each app's screenshot.
- `og.png` (1200x630), `favicon-32.png`, `apple-touch-icon.png`, `icon-192.png` and
  `icon-512.png`: rendered headless by the same app.
- `robots.txt`, `sitemap.xml`, `llms.txt` and `manifest.webmanifest`.
- For each live app (below): `<slug>/`, its own build (`app.js`, `app_bg.wasm`) and page, and
  what they share: `live.js`, the full Inter faces in `fonts/full/` and IBM Plex Mono.

The build needs python3 3.11 or newer, Rust with the `wasm32-unknown-unknown` target, the
`wasm-bindgen` CLI at `Cargo.lock`'s version (every live app's lock pins the same), and a GPU
for the headless renders.
`wasm-opt` (binaryen) is optional and makes the wasm smaller.

## Data

`catalog.py` turns `recipes/*.toml` into `target/catalog.json`. The app compiles that file in,
and `page.py` writes the HTML from it, so adding an app is a matter of adding its TOML. An app's
screenshot comes from its entry's optional `screenshot` path. Without one, the build uses the
first local image in the app's README, then the first image in its `shots/`, `docs/images/` or
`docs/` folder; an app with a `[web]` table shows its still instead (see below). Ryan's picture in
the header, the live pages' bar and the link card is `assets/ryanvogel.jpg`: replace that one
square image (at least 128 px) to change it, and the build writes the page's copy. An entry's
optional `icon` names the drawing beside the app's name: `waveform`, `record`, `branch`,
`light` or `gimbal` (`src/icons.rs`, and the same SVG in `page.py`); without one an app gets a
plain window, and an unknown name stops the build. An app gets a Download button when the release feed has a stable DMG for it
(`release/publish.sh` writes the feed; the build reads it over the network, and `SITE_OFFLINE=1`
skips that), or when its entry has an explicit `download` URL.

## Look at it natively

After a build, run the same view in a window, or render it headless, from `site/dist`:

```sh
cd site/dist && ../target/debug/site
../target/debug/site --snap page.png --size 1280x900 --theme dark --at 2
```

## Giving an app a live instance

An app whose recipe has a `[web]` table runs live on the site. Its home-page entry shows a still
of its window, and from 768 pt wide the app itself runs there, with no click (`web/boot.js`):
its own build in an iframe of `/<slug>/?embed` laid over the still's box.
- **Start and release.** An app starts once its box is within 0.75 viewport heights of the
  viewport and is released (iframe removed, still back) beyond 2; at most 3 run at once, the
  nearest first.
- **No flash.** The page's HTML copy of each still (and of the author's picture) stays laid over
  the Rune page's boxes, so no box shows a placeholder while the Rune page's own copy decodes.
  The iframe stays invisible until its app has drawn its first frame (`live.js` tells the page),
  which is the still.
- **Quiet start.** Nothing starts on its own beyond the app drawing: no focus is taken, no page
  scroll, no sound until the visitor presses something.
- **Wheel.** The wheel scrolls the page over a running app, as over a picture, until the visitor
  presses in the app; then the app has it until the pointer leaves, Escape, or focus goes
  elsewhere (Traps, below).
- **No live app.** Below 768 pt, and where the browser asks for less data, the still stays; on a
  phone it opens `/<slug>/`, which runs the app full window, and asking for less data a press
  runs it in place. *Full window* links to `/<slug>/` everywhere.

`/<slug>/` is a plain page (still, text, links) without WebGPU or JavaScript. Howl is the worked
example: `apps/howl/src/{lib,web,web_audio}.rs`, `apps/howl/web/`, `recipes/howl.toml`.

Touch only your app's folder and its recipe; `site/build.sh` picks it up from the recipe.

1. **Make the app a library.** Move all of `src/main.rs` but `fn main` into `src/lib.rs`, and
   rename `main` to `pub fn run()` behind `#[cfg(not(target_arch = "wasm32"))]`. `main.rs` becomes
   `fn main() { app::run() }`. Put the window's size in `pub const SIZE` and `MIN_SIZE`, used by
   `run()` and the web entry. An app that already has a library crate (Graft, Ronin) points
   the web crate at that crate instead.
2. **Keep the window exactly as it was.** Everything that differs in a browser sits behind
   `cfg(target_arch = "wasm32")`: `#[cfg(target_arch = "wasm32")] mod web;`, a twin module swapped
   in with `#[cfg_attr(target_arch = "wasm32", path = "web_audio.rs")] mod audio;` (same public
   items), and `#[cfg(not(target_arch = "wasm32"))]` on what only the window uses (menus, close
   and quit handlers, path dialogs, `run`). Check with `cargo check --locked` and
   `RELEASE_SKIP_NOTARIZE=1 release/mac.sh <slug>`.
3. **Replace what needs the machine with something honest.** Nothing may ask for a permission.
   - An input such as a microphone, camera or device: simulate it, and name it so in the UI
     (Howl's input is "Simulated input").
   - Save: write the file into memory and hand it over as a download (Blob plus
     `<a download>`; see `web.rs` `download`).
   - Open: the page's own `<input type="file">`, clicked in the press or key handler, then read
     the file with `wasm_bindgen_futures` and land it with `AppHandle::update`. Don't use
     `Tx::pick_file`: at Rune `1f3a963`, in an app mounted with `canvas_id`, it answered
     "cancelled" before any picker showed. Path dialogs (`open_file`, `save_file`) are refused
     on the web.
   - Hardware, Bluetooth, a network service: show the demo state, and disable what can't act,
     saying why.
   - Audio out: Web Audio (`web_audio.rs`). Start it from a press or key; that counts as the
     user gesture browsers require.
4. **Add a `web` scene** to the app's scene list (`--scene web`): demo content as the site shows
   it. The web entry starts from the same function (`demo::web`), so the still and the live app
   match.
5. **Make the web crate**, `apps/<slug>/web/`. Copy `apps/howl/web/Cargo.toml`:
   - `[lib] path = "../src/lib.rs"`, `crate-type = ["cdylib"]`.
   - The app's Rune rev with `default-features = false`, plus the app's other pure-Rust
     dependencies. That rev must be Rune `1d042078a` or later, even if the native app stays on an
     older one (Ronin's web crate does exactly this). Before it, at `bc05f817`, the web host
     hands the app pointer positions without the view's zoom. The home page draws the app zoomed
     to fit its still's box, so every click there lands off target, while full window looks fine.
   - Under wasm32 only: `js-sys`, `wasm-bindgen`, `wasm-bindgen-futures`, and `web-sys` with
     the features you use. The window-only dependencies go under `cfg(not(target_arch =
     "wasm32"))`.
   - An empty `[workspace]`, and the app's `[patch.crates-io]` block.

   Seed the lock with `cp ../Cargo.lock .`. Its `wasm-bindgen` must be the site's (0.2.130);
   otherwise run `cargo update -p wasm-bindgen --precise 0.2.130`.
6. **Export the entry** in `web.rs`: `#[wasm_bindgen(start)] pub fn start()`, which builds the
   `AppSpec` as `run()` does and calls `rune::App::new(spec).canvas_id("app").font_url(...)
   .try_run()`.
   - Fonts: `../fonts/full/Inter-Regular.ttf`, `Inter-Medium.ttf`, `Inter-SemiBold.ttf`
     and `../fonts/IBMPlexMono-Regular.ttf`, with `families: ("Inter", "IBM Plex Mono")`.
   - Wrap the app's view to zoom. With `?embed` it lays out at `SIZE`, scaled to the box;
     full window it lays out at the window's size, zoomed below 1 only under `MIN_SIZE`. Copy
     `view` and `canvas_size` from `web.rs`.
   - Build it with no warnings:
     `cd apps/<slug>/web && cargo gc build --release --lib --target wasm32-unknown-unknown`.
7. **Render the still** from the `web` scene at 2x `SIZE`, into the app's folder:
   `site/stills.sh <slug>` runs the recipe's `still_command`. Commit the PNG. For an app with
   light and dark appearances, set `still_light` and `still_dark` and render each with
   `--theme light` and `--theme dark`.
8. **Declare it in the recipe:**

   ```toml
   [web]
   crate = "web"               # the web crate's folder, in the app's folder
   size = [1100, 580]          # the window's design size in points (SIZE); stills are 2x this
   still = "docs/still.png"    # or still_light and still_dark
   still_alt = "Howl's window: ..."   # what the still shows
   still_command = "cargo run -- --scene web --size 1100x580 --scale 2 --snap docs/still.png"
   note = "Its input is simulated: it opens on a take recorded ahead of time."   # what's simulated
   ```

   `note` is one sentence for the app's page, after "This page runs <name> itself in browsers
   with WebGPU." Without one the page says that anything it would need from your computer is
   simulated.

9. **Build and look.** Run `SITE_OFFLINE=1 site/build.sh` and serve `site/dist` on loopback.
   Then check:
   - On the home page the app takes over from its still by itself with no flash, and its controls
     work there, zoomed to the box (click a few small ones: they must land where you click), not
     only full window.
   - Scrolling and resizing keep it over the still, scrolling far away releases it, and coming
     back starts it again.
   - `/<slug>/` runs full window, and phone width opens `/<slug>/`.
   - The console stays empty, and the page works with JavaScript off.

Traps:

- The home page's Inter is cut to Latin and lacks symbols apps draw (Howl's `∞`); apps load
  the full faces from `fonts/full/`.
- SF Mono, the window's default mono face, can't load in a browser, so mono text differs
  slightly between the still (SF Mono) and the live app (IBM Plex Mono).
- `Cx::layout_size` reports unzoomed points: compute the zoom from the canvas's CSS size, not
  from a layout read, or it compounds on every run.
- Headless snaps decode images on a worker; pass `--at 2` so they land.
- `AppHandle::update` closures must be `Send`; `std::time::Instant::now()` panics in wasm (use
  `rune::time::Instant`); there are no threads.
- Browsers keep some chords: Cmd+N, Cmd+W and Cmd+T never reach the app.
- Rune takes every wheel over its canvas, whether anything scrolls or not, and doesn't tell the
  page which ones it used. So in place on the home page (`live.js`), the wheel scrolls the page
  until the visitor presses in the app. Then it goes to the app, and a wheel after which the app
  draws no frame (nothing moved) hands the rest of that gesture back to the page. Full window,
  the app has it always.
- The first frame must be the still: an app whose `web` scene or demo changes needs its still
  rendered again (`site/stills.sh <slug>`), or the page cross-fades from one to the other.
- The Worker serves `/<slug>/` from `site/dist/<slug>/index.html` as static assets; nothing to
  change there.