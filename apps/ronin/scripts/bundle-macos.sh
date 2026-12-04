#!/bin/sh
# Builds dist/Ronin.app: the Rune app, with roninctl beside it in Contents/MacOS. Opened from
# Finder or `open`, macOS asks for Bluetooth permission for Ronin itself.
#
# RONIN_SIGN_IDENTITY="Developer ID Application: …" signs with that identity, which keeps the
# Bluetooth permission across rebuilds; without it the bundle is signed ad hoc.
set -eu
cd "$(dirname "$0")/.."
if command -v cargo-gc >/dev/null 2>&1; then
  cargo gc build --release -p ronin-app -p roninctl
else
  cargo build --release -p ronin-app -p roninctl
fi
app=dist/Ronin.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp apps/ronin-app/Info.plist "$app/Contents/Info.plist"
cp target/release/ronin target/release/roninctl "$app/Contents/MacOS/"
identity="${RONIN_SIGN_IDENTITY:--}"
codesign --force --sign "$identity" "$app/Contents/MacOS/roninctl"
codesign --force --sign "$identity" "$app"
echo "$app"
