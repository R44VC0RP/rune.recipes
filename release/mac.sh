#!/bin/bash
# Usage: [RELEASE_SKIP_NOTARIZE=1] release/mac.sh <slug> [stable|dev]   (macOS, Python 3.11+)
# The channel defaults to stable and is exported to the bundle command as RELEASE_CHANNEL.
# Produces the installer DMG and arm64 update ZIP in dist/release/<slug>/<version>/.
# recipes/<slug>.toml: name names the artifacts; path is the app's repo-relative directory.
# [macos] keys (paths are relative to the app's directory):
#   bundle_command   Custom shell command to build the bundle; omit to use bundle-mac.sh.
#   bundle_dir       Required with bundle_command: directory in which it leaves the .app.
#   app              Filename for a custom bundle; the shared bundler uses <name>.app.
#   package          Required without bundle_command: Cargo package to build --locked --release.
#   binary           Shared bundler: Cargo binary target/executable (default: package).
#   icon             Shared bundler: optional .icns or square PNG of at least 1024 pixels.
#   min_macos        Shared bundler: MACOSX_DEPLOYMENT_TARGET and LSMinimumSystemVersion (default: "13.0").
#   agent            Shared bundler: optional boolean LSUIElement for menu-bar apps.
#   [macos.usage]    Shared bundler: optional prompt strings keyed by ^NS[A-Za-z]+UsageDescription$.
#   bundle_id        Required Info.plist and code-signature identifier.
#   entitlements     Optional plist for the main app only; never inherited by nested code.
#   requirement      Optional codesign requirement the finished app must satisfy.
#   version_manifest Cargo package manifest; version.workspace=true inherits workspace.package.version.
#                    For generated plists, the numeric version core supplies CFBundleVersion.
# RELEASE_SIGN_IDENTITY overrides the Developer ID identity (team 9G68SMNHEU).
# Notarization uses APPLE_NOTARY_KEY (.p8 path), APPLE_NOTARY_KEY_ID and APPLE_NOTARY_ISSUER_ID.
set +x
set -euo pipefail

die() { printf 'mac.sh: %s\n' "$*" >&2; exit 1; }
[[ ( $# == 1 || $# == 2 ) && $1 =~ ^[a-z0-9][a-z0-9-]*$ ]] || die "usage: release/mac.sh <slug> [stable|dev]"
slug=$1
channel=${2-stable}
[[ $channel == stable || $channel == dev ]] || die "channel must be stable or dev"
root=$(cd "$(dirname "$0")/.." && pwd)
metadata="$root/release/mac-metadata.py"
[[ -f "$root/recipes/$slug.toml" ]] || die "no recipe for $slug"
team=9G68SMNHEU
identity=${RELEASE_SIGN_IDENTITY:-"Developer ID Application: Ryan Vogel ($team)"}
skip=${RELEASE_SKIP_NOTARIZE:-0}
[[ $skip == 1 || $skip == 0 ]] || die "RELEASE_SKIP_NOTARIZE must be 0 or 1"
if [[ $skip == 0 ]]; then
  missing=()
  for key in APPLE_NOTARY_KEY APPLE_NOTARY_KEY_ID APPLE_NOTARY_ISSUER_ID; do
    [[ -n ${!key:-} ]] || missing+=("$key")
  done
  if (( ${#missing[@]} )); then
    printf 'mac.sh: missing notarization credentials: %s\n' "${missing[*]}" >&2
    exit 3
  fi
  [[ -f $APPLE_NOTARY_KEY && -r $APPLE_NOTARY_KEY ]] || die "APPLE_NOTARY_KEY is not a readable file"
fi

parent="$root/dist/release/$slug"
mkdir -p "$parent"
work=$(mktemp -d "$parent/.work.XXXXXX")
lock="$root/dist/release/.mac.lock"
locked=0
cleanup() {
  rm -rf "$work"
  if [[ $locked == 1 ]]; then rm -f "$lock"; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
python3 "$metadata" recipe "$root" "$slug" > "$work/recipe"
{
  IFS= read -r name
  IFS= read -r project
  IFS= read -r app_file
  IFS= read -r bundle_id
  IFS= read -r bundle_command
  IFS= read -r bundle_dir
  IFS= read -r entitlements
  IFS= read -r requirement_file
  IFS= read -r version
} < "$work/recipe"

shlock -f "$lock" -p "$$" || die "another macOS release is running"
locked=1
commit=$(git -C "$root" rev-parse --verify HEAD)
printf 'Building %s %s (%s)\n' "$name" "$version" "$channel"
(
  cd "$project"
  unset APPLE_NOTARY_KEY APPLE_NOTARY_KEY_ID APPLE_NOTARY_ISSUER_ID
  export RELEASE_CHANNEL="$channel"
  if [[ -n $bundle_command ]]; then
    /bin/sh -ec "$bundle_command"
  else
    "$root/release/bundle-mac.sh" "$slug"
  fi
) || die "bundle command failed for $slug"
source_app="$project/$bundle_dir/$app_file"
[[ -d $source_app ]] || die "bundle command did not produce $source_app"

mkdir "$work/image" "$work/artifacts"
app="$work/image/$app_file"
ditto "$source_app" "$app"
plist="$app/Contents/Info.plist"
[[ $(plutil -extract CFBundleIdentifier raw -o - "$plist") == "$bundle_id" ]] ||
  die "$app_file CFBundleIdentifier does not match $bundle_id"
[[ $(plutil -extract CFBundleShortVersionString raw -o - "$plist") == "$version" ]] ||
  die "$app_file CFBundleShortVersionString does not match $version"
executable=$(plutil -extract CFBundleExecutable raw -o - "$plist") || die "$app_file has no executable"
# Input first: the lipo on GitHub's macos-15 runners rejects the options-first order.
lipo "$app/Contents/MacOS/$executable" -verify_arch arm64 || die "$app_file executable is not arm64"

sign_code() {
  codesign --force --sign "$identity" --timestamp --options runtime "$@" ||
    die "code signing failed: ${*: -1}"
}

# Never follow symlinks (notably Versions/Current). Sign Mach-Os, then their
# enclosing code bundles, including code in Resources. Relocatable objects,
# archives and other build inputs are sealed as resources, not executable code.
find "$app" -depth -mindepth 1 \( -type f -o -type d \) -print0 > "$work/contents"
while IFS= read -r -d '' entry; do
  if [[ -f $entry ]]; then
    [[ $entry != "$app/Contents/MacOS/$executable" ]] || continue
    kind=$(file -b "$entry")
    case "$kind" in
      *Mach-O*executable*)
        # Keep an explicitly signed helper's identity, not the linker's temporary
        # ad-hoc identifier. For a new helper codesign uses its embedded Info.plist.
        if prior=$(codesign -dv --verbose=2 "$entry" 2>&1) && [[ $prior != *linker-signed* ]]; then
          sign_code --preserve-metadata=identifier "$entry"
        else
          sign_code "$entry"
        fi ;;
      *Mach-O*"dynamically linked shared library"*|*Mach-O*bundle*) sign_code "$entry" ;;
    esac
  elif [[ $entry == *.framework ]]; then
    if [[ -d $entry/Versions ]]; then
      for framework_version in "$entry"/Versions/*; do
        [[ -d $framework_version && ! -L $framework_version ]] || continue
        sign_code --bundle-version "${framework_version##*/}" "$entry"
      done
    else
      sign_code "$entry"
    fi
  elif [[ -f $entry/Contents/Info.plist ]] &&
       plutil -extract CFBundleExecutable raw -o /dev/null "$entry/Contents/Info.plist" 2>/dev/null; then
    sign_code "$entry"
  fi
done < "$work/contents"
if [[ -n $entitlements ]]; then
  sign_code --entitlements "$entitlements" "$app"
else
  sign_code "$app"
fi

# Require Apple's Developer ID Application certificate extension and our team,
# in addition to checking the signature and (for the app) the recipe identifier.
requirement="anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$team\""
codesign --verify --deep --strict "$app" || die "$app_file failed deep signature verification"
codesign --verify --strict -R="$requirement" "$app" || die "$app_file failed Developer ID/team verification"
details=$(codesign -dv --verbose=4 "$app" 2>&1) || die "cannot inspect $app_file signature"
grep -Fxq "Identifier=$bundle_id" <<< "$details" || die "$app_file signed identifier mismatch"
grep -Eq '^CodeDirectory .*\([^)]*runtime[^)]*\)' <<< "$details" || die "$app_file missing hardened runtime"
grep -Eq '^Timestamp=.+' <<< "$details" || die "$app_file missing secure timestamp"
codesign -d --extract-certificates="$work/cert" "$app" || die "cannot extract signing certificate"
fingerprint=$(shasum -a 1 "$work/cert0" | cut -d' ' -f1 | tr 'a-f' 'A-F')

notarize() {
  local file=$1 label=$2 status
  printf 'Submitting %s for notarization\n' "$label" >&2
  # Keep tool diagnostics private; never echo credential values or key paths.
  xcrun notarytool submit "$file" --key "$APPLE_NOTARY_KEY" --key-id "$APPLE_NOTARY_KEY_ID" \
    --issuer "$APPLE_NOTARY_ISSUER_ID" --wait --output-format plist > "$work/notary.plist" \
    2>"$work/notary.stderr" || die "notarytool submission failed for $label"
  submission_id=$(plutil -extract id raw -o - "$work/notary.plist") || die "no notarization ID for $label"
  status=$(plutil -extract status raw -o - "$work/notary.plist") || die "no notarization status for $label"
  [[ $status == Accepted ]] || die "$label notarization $status (submission $submission_id)"
  printf 'Accepted %s: %s\n' "$label" "$submission_id"
}
staple() {
  xcrun stapler staple "$1" || die "stapling failed: $1"
  xcrun stapler validate "$1" || die "stapled ticket validation failed: $1"
}

app_id='' dmg_id=''
if [[ $skip == 0 ]]; then
  ditto -c -k --sequesterRsrc --keepParent "$app" "$work/app.zip"
  notarize "$work/app.zip" "$app_file"
  app_id=$submission_id
  staple "$app"
  spctl --assess --type execute --verbose=2 "$app" || die "Gatekeeper rejected $app_file"
fi

if [[ -n $requirement_file ]]; then
  app_requirement=$(<"$requirement_file")
  # A skipped submission has no ticket. Drop only the final " and notarized"
  # clause for that build; the updater's identifier and certificate checks still apply.
  if [[ $skip == 1 ]]; then app_requirement=${app_requirement%" and notarized"}; fi
  [[ -n $app_requirement ]] || die "empty signing requirement: $requirement_file"
  codesign --verify --strict -R="$app_requirement" "$app" ||
    die "$app_file failed its recipe signing requirement: $requirement_file"
fi

zip="$work/artifacts/$name-$version-macos-arm64.zip"
ditto -c -k --sequesterRsrc --keepParent "$app" "$zip" || die "failed to create ${zip##*/}"
ln -s /Applications "$work/image/Applications"
dmg="$work/artifacts/$name.dmg"
hdiutil create -quiet -fs HFS+ -format UDZO -volname "$name" -srcfolder "$work/image" "$dmg" ||
  die "hdiutil failed to create $name.dmg"
codesign --force --timestamp --sign "$identity" "$dmg" || die "failed to sign $name.dmg"
if [[ $skip == 0 ]]; then
  notarize "$dmg" "$name.dmg"
  dmg_id=$submission_id
  staple "$dmg"
  spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg" ||
    die "Gatekeeper rejected $name.dmg"
fi
codesign --verify --strict -R="$requirement" "$dmg" || die "$name.dmg failed Developer ID/team verification"
python3 "$metadata" finish "$dmg" "$zip" "$parent/$version" "$slug" "$name" "$version" "$bundle_id" \
  "$commit" "$fingerprint" "$team" "$app_id" "$dmg_id" "$channel"
if [[ $skip == 1 ]]; then
  printf 'Signed, NOT notarized (RELEASE_SKIP_NOTARIZE=1): %s and %s\n' "$parent/$version/$name.dmg" "${zip##*/}"
else
  printf 'Signed, notarized and stapled: %s and %s\n' "$parent/$version/$name.dmg" "${zip##*/}"
fi
