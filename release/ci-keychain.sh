#!/bin/bash
# Import the release identity on an ephemeral macOS Actions runner.
set +x
set -euo pipefail
umask 077

dir=$(mktemp -d "${RUNNER_TEMP:?}/rune-release.XXXXXXXX")
# Only this non-secret path persists between steps. Register it before importing
# so the workflow's always() cleanup also handles a partially completed import.
printf 'RELEASE_TEMP=%s\n' "$dir" >> "${GITHUB_ENV:?}"
keychain="$dir/signing.keychain-db"
p12="$dir/signing.p12"
trap 'rm -f "$p12"' EXIT
printf '%s' "${APPLE_SIGNING_CERTIFICATE:?Missing signing certificate}" | /usr/bin/base64 -D > "$p12"

# Capture the original order before create-keychain can add its own entry.
# security prints one quoted path per line; paths can contain spaces.
original=$(security list-keychains -d user)
keychains=()
while read -r path; do
  path=${path#\"}
  path=${path%\"}
  [[ -z $path ]] || keychains+=("$path")
done <<< "$original"
keychains+=("$keychain")

password=$(openssl rand -hex 32)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$p12" -k "$keychain" -P "$APPLE_SIGNING_CERTIFICATE_PASSWORD" -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "${keychains[@]}"
# delete-keychain in the workflow also removes this entry from the search list.
