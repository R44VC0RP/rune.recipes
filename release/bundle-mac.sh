#!/bin/bash
# release/bundle-mac.sh <slug> — build the recipe's unsigned app under its target/bundle/.
# release/mac.sh sets RELEASE_CHANNEL and signs and packages the resulting bundle.
set -eu
[[ $# == 1 ]] || { echo 'usage: release/bundle-mac.sh <slug>' >&2; exit 2; }
root=$(cd "$(dirname "$0")/.." && pwd)
export RELEASE_CHANNEL="${RELEASE_CHANNEL:-stable}"
exec python3 -I "$root/release/mac-metadata.py" bundle "$root" "$1"
