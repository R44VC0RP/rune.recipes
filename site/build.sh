#!/bin/sh
# Builds rune.recipes into site/dist: the page as plain HTML (index.html, written from the catalog),
# the Rune app that draws the same page in the browser (app.js, app_bg.wasm, boot.js), the fonts
# both read, the apps' screenshots, the link card, the icons, robots.txt, sitemap.xml, llms.txt and
# the web manifest.
#
# usage: site/build.sh
#
# Needs python3 (3.11 or newer), Rust with the wasm32-unknown-unknown target, the wasm-bindgen CLI
# at Cargo.lock's version (cargo install wasm-bindgen-cli --version <it> --locked), and a GPU for
# the headless renders of the card and icons. Shrinks the wasm with binaryen's wasm-opt when it's
# installed.
set -eu
site=$(cd "$(dirname "$0")" && pwd -P)
root=$(dirname "$site")
cd "$site"

say() { printf 'build: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }
# Cargo through cargo-gc where it's installed, so target/ stays near one build's size.
cargo_() { if command -v cargo-gc >/dev/null 2>&1; then cargo gc "$@"; else cargo "$@"; fi; }

python3 -c 'import sys; sys.exit(sys.version_info < (3, 11))' || die "python3 3.11 or newer is needed (tomllib)"
version=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/"/, "", $3); print $3 }' Cargo.lock)
bindgen=$(command -v wasm-bindgen || echo "${CARGO_HOME:-$HOME/.cargo}/bin/wasm-bindgen")
[ "$("$bindgen" --version 2>/dev/null)" = "wasm-bindgen $version" ] || die "needs wasm-bindgen $version: cargo install wasm-bindgen-cli --version $version --locked"

# Everything is made in target/site-next and replaces dist/ at the end, so dist/ is always one
# whole build.
next="$site/target/site-next"
rm -rf "$next"
mkdir -p "$next/fonts"

# 1. The catalog: recipes/*.toml as one JSON, compiled into the app (.cargo/config.toml) and read by
#    page.py. The screenshots go beside the page.
python3 -I catalog.py "$root" "$site/target/catalog.json" "$next/shots"

# 2. The fonts: Inter, cut to Latin, Greek and Cyrillic, from the Rune this build pins.
rune=$(cargo metadata --format-version 1 --locked | python3 -I -c 'import json, os, sys; m = json.load(sys.stdin); print(os.path.dirname(next(p["manifest_path"] for p in m["packages"] if p["name"] == "rune")))')
cp "$rune/assets/web/first/Inter-Regular.ttf" "$rune/assets/web/first/Inter-Medium.ttf" "$next/fonts/"
cp "$rune/assets/Inter-LICENSE.txt" "$next/fonts/"

# 3. The app for the browser, small: the release profile's numbers for this build alone, and the
#    builder's folders kept out of panic messages.
say "wasm"
CARGO_PROFILE_RELEASE_OPT_LEVEL=z CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=debuginfo \
    cargo_ build --locked --release --lib --target wasm32-unknown-unknown \
    --config "target.wasm32-unknown-unknown.rustflags=['--remap-path-prefix=$HOME=/home']"
"$bindgen" --target web --no-typescript --remove-name-section --out-dir "$next" --out-name app target/wasm32-unknown-unknown/release/site.wasm
if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -Oz --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
        --enable-reference-types --enable-mutable-globals --enable-multivalue --enable-exception-handling \
        "$next/app_bg.wasm" -o "$next/app_bg.opt.wasm"
    mv "$next/app_bg.opt.wasm" "$next/app_bg.wasm"
else
    say "no wasm-opt: the wasm stays as wasm-bindgen wrote it (brew install binaryen)"
fi
cp web/boot.js "$next/"

# 4. The same view natively, headless: the link card and the icons, rendered in next/ so it finds
#    the fonts.
say "native"
cargo_ build --locked --bin site
app="$site/target/debug/site"
(
    cd "$next"
    "$app" --scene card --size 1200x630 --scale 1 --theme light --at 1 --snap og.png
    for icon in favicon-32.png:32 apple-touch-icon.png:180 icon-192.png:192 icon-512.png:512; do
        "$app" --scene icon --size "${icon#*:}x${icon#*:}" --scale 1 --at 1 --snap "${icon%:*}"
    done
) >/dev/null

# 5. The page itself, and robots.txt, sitemap.xml, llms.txt and the manifest.
python3 -I page.py "$site/target/catalog.json" web/index.html "$next"

rm -rf "$site/target/site-old"
[ -d dist ] && mv dist "$site/target/site-old"
mv "$next" dist
rm -rf "$site/target/site-old"

find dist -type f | sort | while read -r f; do
    if command -v brotli >/dev/null 2>&1; then
        printf '%10d %10d  %s\n' "$(wc -c < "$f")" "$(brotli -c -q 11 "$f" | wc -c)" "${f#dist/}"
    else
        printf '%10d  %s\n' "$(wc -c < "$f")" "${f#dist/}"
    fi
done
command -v brotli >/dev/null 2>&1 && say "bytes, then brotli -q 11 bytes"
say "done: $site/dist"