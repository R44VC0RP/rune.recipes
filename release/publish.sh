#!/bin/bash
# Usage: release/publish.sh <slug> <stable|dev> [--local]   (Python 3.11+)
# Publishes the recipe version built by mac.sh to its build channel only. Remote R2 requires a notarized
# release and CLOUDFLARE_API_TOKEN; the account is pinned by worker/wrangler.jsonc.
# --local uses worker/.wrangler/state. Only there, RELEASE_ALLOW_UNNOTARIZED=1
# permits a signed build produced with RELEASE_SKIP_NOTARIZE=1.
# Use a single remote publisher per app across hosts: Wrangler object put has
# no conditional-write flag. Runs from the same checkout lock both channels.
set +x
set -euo pipefail

usage() { echo 'usage: release/publish.sh <slug> <stable|dev> [--local]' >&2; exit 2; }
[[ $# == 2 || $# == 3 ]] || usage
[[ $1 =~ ^[a-z][a-z0-9-]{0,31}$ && ( $2 == stable || $2 == dev ) ]] || usage
[[ $# == 2 || $3 == --local ]] || usage
mode=${3:---remote}
if [[ ${RELEASE_ALLOW_UNNOTARIZED:-0} == 1 && $mode != --local ]]; then
  echo 'publish.sh: RELEASE_ALLOW_UNNOTARIZED=1 is allowed only with --local' >&2
  exit 1
fi
here=$(cd "$(dirname "$0")" && pwd)
# mac-metadata.py's recipe output ends in the resolved Cargo package.version.
recipe=$(python3 "$here/mac-metadata.py" recipe "$here/.." "$1")
exec python3 "$here/publish.py" "$1" "$2" "$mode" "${recipe%%$'\n'*}" "${recipe##*$'\n'}"
