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

The build needs python3 3.11 or newer, Rust with the `wasm32-unknown-unknown` target, the
`wasm-bindgen` CLI at `Cargo.lock`'s version, and a GPU for the headless renders.
`wasm-opt` (binaryen) is optional and makes the wasm smaller.

## Data

`catalog.py` turns `recipes/*.toml` into `target/catalog.json`. The app compiles that file in,
and `page.py` writes the HTML from it, so adding an app is a matter of adding its TOML. An app's
screenshot comes from its entry's optional `screenshot` path. Without one, the build uses the
first local image in the app's README, then the first image in its `shots/`, `docs/images/` or
`docs/` folder. An app gets a Download button when the release feed has a stable DMG for it
(`release/publish.sh` writes the feed; the build reads it over the network, and `SITE_OFFLINE=1`
skips that), or when its entry has an explicit `download` URL.

## Look at it natively

After a build, run the same view in a window, or render it headless, from `site/dist`:

```sh
cd site/dist && ../target/debug/site
../target/debug/site --snap page.png --size 1280x900 --theme dark --at 2
```