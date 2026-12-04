#!/bin/sh
# Builds rune.recipes into site/dist: the page as plain HTML (index.html, written from the catalog),
# the Rune app that draws the same page in the browser (app.js, app_bg.wasm, boot.js), the fonts
# both read, the apps' screenshots, the link card, the icons, robots.txt, sitemap.xml, llms.txt and
# the web manifest; and for each app whose recipe has a [web] table, its own build for the browser
# and page in <slug>/ (README.md, "Giving an app a live instance").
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
#    builder's folders kept out of panic messages. `wasm DIR` builds the cdylib of the crate in the
#    current folder and leaves app.js, app_bg.wasm and snippets/ in DIR.
wasm() {
    (
        export CARGO_PROFILE_RELEASE_OPT_LEVEL=z CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
            CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=debuginfo
        cargo_ build --locked --release --lib --target wasm32-unknown-unknown \
            --config "target.wasm32-unknown-unknown.rustflags=['--remap-path-prefix=$HOME=/home']"
    )
    meta=$(cargo metadata --format-version 1 --locked --no-deps)
    built=$(printf '%s' "$meta" | python3 -I -c 'import json, os, sys
m = json.load(sys.stdin)
lib = next(t["name"] for p in m["packages"] for t in p["targets"] if "cdylib" in t["kind"])
print(os.path.join(m["target_directory"], "wasm32-unknown-unknown", "release", lib.replace("-", "_") + ".wasm"))')
    mkdir -p "$1"
    "$bindgen" --target web --no-typescript --remove-name-section --out-dir "$1" --out-name app "$built"
    if command -v wasm-opt >/dev/null 2>&1; then
        wasm-opt -Oz --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
            --enable-reference-types --enable-mutable-globals --enable-multivalue --enable-exception-handling \
            "$1/app_bg.wasm" -o "$1/app_bg.opt.wasm"
        mv "$1/app_bg.opt.wasm" "$1/app_bg.wasm"
    else
        say "no wasm-opt: the wasm stays as wasm-bindgen wrote it (brew install binaryen)"
    fi
}
say "wasm"
wasm "$next"
cp web/boot.js "$next/"

# 3b. Each live app's own build (its recipe's [web] crate, at the app's own Rune rev) in <slug>/,
#     and what they share: the full Inter faces (the page's are cut and lack symbols apps draw),
#     IBM Plex Mono, and live.js, the loader of every app's page. Each app's Cargo.lock pins the
#     site's wasm-bindgen, so one CLI makes every app's glue.
python3 -I -c 'import json, sys
for a in json.load(open(sys.argv[1]))["apps"]:
    if a["live"]:
        print(a["slug"], a["live"]["crate"], sep="\t")' "$site/target/catalog.json" > "$site/target/live.tsv"
if [ -s "$site/target/live.tsv" ]; then
    mkdir -p "$next/fonts/full"
    cp "$rune/assets/web/Inter-Regular.ttf" "$rune/assets/web/Inter-Medium.ttf" "$rune/assets/web/Inter-SemiBold.ttf" "$next/fonts/full/"
    cp "$rune/assets/IBMPlexMono-Regular.ttf" "$rune/assets/IBMPlexMono-LICENSE.txt" "$next/fonts/"
    cp web/live.js "$next/"
fi
tab=$(printf '\t')
while IFS="$tab" read -r slug crate; do
    pinned=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/"/, "", $3); print $3 }' "$root/$crate/Cargo.lock")
    [ "$pinned" = "$version" ] || die "$slug: $crate/Cargo.lock has wasm-bindgen $pinned, the site's CLI is $version: cargo update --manifest-path $crate/Cargo.toml -p wasm-bindgen --precise $version"
    say "wasm: $slug ($crate)"
    (cd "$root/$crate" && wasm "$next/$slug")
done < "$site/target/live.tsv"

# 4. The same view natively, headless: the link card and the icons, rendered in next/ so it finds
#    the fonts.
say "native"
cargo_ build --locked --bin site
app="$site/target/debug/site"
(
    cd "$next"
    # At 2 s: his picture decodes on a worker, and at 1 s on a busy machine it can miss the card.
    "$app" --scene card --size 1200x630 --scale 1 --theme light --at 2 --snap og.png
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