#!/bin/sh
# Renders the demo take's pictures (assets/demo/*.png) with examples/demo_sprites.rs, headless
# at 2×, in Rune's Inter and IBM Plex Mono. Run from anywhere; needs a GPU.
set -eu
cd "$(dirname "$0")/.."
rune=$(cargo metadata --format-version 1 --locked | python3 -I -c 'import json, os, sys; m = json.load(sys.stdin); print(os.path.dirname(next(p["manifest_path"] for p in m["packages"] if p["name"] == "rune")))')
export CLIP_DEMO_FONTS="$rune/assets"
cargo build --locked --example demo_sprites
bin=target/debug/examples/demo_sprites
mkdir -p assets/demo
snap() { "$bin" --scene "$1" --size "$2" --scale 2 --at 1 --snap "assets/demo/$1.png" >/dev/null; }
# The windows' and the menu bar's sizes, from src/demo/layout.rs.
read -r notes terminal menu <<EOF
$("$bin" --sizes)
EOF
for s in notes-0 notes-1; do snap "$s" "$notes"; done
for s in terminal-0 terminal-1 terminal-2; do snap "$s" "$terminal"; done
for s in menu-notes menu-terminal; do snap "$s" "$menu"; done
# Fewer colours, the same look: the take decodes them into the wasm and the Mac app alike.
if command -v pngquant >/dev/null 2>&1; then pngquant --force --skip-if-larger --quality 90-100 --ext .png assets/demo/*.png; fi
ls -l assets/demo