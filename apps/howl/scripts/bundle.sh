#!/bin/sh
# Builds dist/Howl.app: release binary, icon, Info.plist (with the microphone prompt's text),
# signed with the hardened runtime and the audio-input entitlement so macOS lets it record.
#
#   scripts/bundle.sh            build and sign
#   HOWL_SIGN=- scripts/bundle.sh   ad-hoc signature (macOS may then refuse the microphone)
set -eu
cd "$(dirname "$0")/.."

APP=dist/Howl.app
SIGN="${HOWL_SIGN:-Developer ID Application}"

if command -v cargo-gc >/dev/null 2>&1; then cargo gc build --release; else cargo build --release; fi

# The icon's source is assets/icon.svg; the .icns is rebuilt from it when the tools are here.
if command -v rsvg-convert >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
    SET="$(mktemp -d)/Howl.iconset"
    mkdir -p "$SET"
    for size in 16 32 128 256 512; do
        rsvg-convert -w "$size" -h "$size" assets/icon.svg -o "$SET/icon_${size}x${size}.png"
        rsvg-convert -w "$((size * 2))" -h "$((size * 2))" assets/icon.svg -o "$SET/icon_${size}x${size}@2x.png"
    done
    iconutil -c icns "$SET" -o assets/Howl.icns
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/howl "$APP/Contents/MacOS/Howl"
cp assets/Howl.icns "$APP/Contents/Resources/Howl.icns"
cp assets/Info.plist "$APP/Contents/Info.plist"
codesign --force --options runtime --entitlements assets/Howl.entitlements --sign "$SIGN" "$APP"
codesign --verify --strict "$APP"
echo "Built $APP"
