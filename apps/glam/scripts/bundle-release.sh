#!/bin/sh
# Run by release/mac.sh from apps/glam. External inputs are read-only.
set -eu
original=../../../amaran-rune
python=${GLAM_PYTHON:-.venv/bin/python}
if [ -z "${GLAM_PYTHON:-}" ] && [ ! -x "$python" ]; then
  python="$original/.venv/bin/python"
fi
if [ ! -x "$python" ] || ! "$python" -ISB -c '
import pathlib, sys
root = pathlib.Path(sys.base_prefix)
sys.exit(not (sys.version_info[:2] == (3, 11) and all((root / path).is_file() for path in
    ("bin/python3.11", "lib/libpython3.11.dylib", "include/python3.11/Python.h"))))
' 2>/dev/null; then
  echo 'Set GLAM_PYTHON to the Python executable of a relocatable Python 3.11 environment.' >&2
  exit 1
fi

vendor='/Applications/amaran Desktop.app'
sdk=${GLAM_SDK:-.runtime/vendor/PyMeshSDK.so}
if [ -z "${GLAM_SDK:-}" ] && [ ! -f "$sdk" ]; then
  sdk="$original/.runtime/vendor/PyMeshSDK.so"
  [ -f "$sdk" ] || sdk="$vendor/Contents/MacOS/PyMeshSDK/PyMeshSDK.so"
fi
if [ ! -f "$sdk" ] || [ ! -r "$sdk" ]; then
  echo 'Set GLAM_SDK to the extracted PyMeshSDK.so.' >&2
  exit 1
fi

if command -v cargo-gc >/dev/null 2>&1; then set -- cargo gc; else set -- cargo; fi
"$@" build --locked --release -p amaran-control --bin amaran-control-app --target-dir target

dest=target/bundle
mkdir -p "$dest"
stage=$(mktemp -d "$dest/.glam.XXXXXX")
trap 'rm -rf "$stage"' EXIT
# Use a distribution catalog, never a live profile.
catalog=.runtime/catalog
if [ ! -f "$catalog/fixture_config.json" ]; then
  catalog="$original/.runtime/catalog"
  [ -f "$catalog/fixture_config.json" ] || catalog="$vendor/Contents/Resources/config"
fi
PYTHONDONTWRITEBYTECODE=1 python3 -I scripts/bundle-macos.py --unsigned --skip-engine-check \
  --python "$python" --sdk "$sdk" --catalog "$catalog" --output "$stage/Glam.app"
# Keep the last bundle until its replacement has been fully assembled.
rm -rf "$dest/Glam.app"
mv "$stage/Glam.app" "$dest/Glam.app"
