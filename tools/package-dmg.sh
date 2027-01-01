#!/bin/zsh
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

root="${0:A:h:h}"
app="$root/build/Anulus.app"
output='' version='' developer_id='' notary_profile=''
skip_build=0 validate_only=0

usage() {
  cat <<'HELP'
Usage: package-dmg.sh [--skip-build] [--app PATH] [--output PATH]
                      [--version X.Y.Z] [--developer-id ID]
                      [--notary-profile NAME] [--validate-only] [--help]
Use --validate-only to check arguments, or pair it with --skip-build to inspect an app.
HELP
}

invalid() {
  print -ru2 -- "$1"
  usage >&2
  exit 2
}

while (( $# )); do
  case "$1" in
    --skip-build) skip_build=1; shift ;;
    --validate-only) validate_only=1; shift ;;
    --help|-h) usage; exit 0 ;;
    --app|--output|--version|--developer-id|--notary-profile)
      [[ -n "${2:-}" && "$2" != -* ]] || invalid "Missing value for $1"
      case "$1" in
        --app) app="$2" ;;
        --output) output="$2" ;;
        --version) version="$2" ;;
        --developer-id) developer_id="$2" ;;
        --notary-profile) notary_profile="$2" ;;
      esac
      shift 2 ;;
    *) invalid "Unknown argument: $1" ;;
  esac
done

if [[ -z "$version" ]]; then
  version="$(python3 -B -c 'import plistlib, sys; print(plistlib.load(open(sys.argv[1], "rb"))["CFBundleShortVersionString"])' "$root/apps/macos/Info.plist")"
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || invalid 'Expected a version of the form X.Y.Z'
[[ "$app" == *.app && "${app:t}" != .app ]] || invalid 'Expected an .app path'
[[ -z "$developer_id" || "$developer_id" == 'Developer ID Application: '?* ]] || invalid 'Expected a Developer ID Application identity'
[[ -z "$notary_profile" || -n "$developer_id" ]] || invalid 'Notarization requires --developer-id'
output="${output:-$root/build/Anulus-$version-arm64.dmg}"
[[ "$output" == *.dmg && "${output:t}" != .dmg ]] || invalid 'Expected a .dmg output path'
app="${app:a}"
output="${output:a}"

if (( validate_only && !skip_build )); then
  print -r -- "Validated DMG arguments for ${output:t}"
  exit 0
fi
[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || { print -u2 'DMG packaging requires Apple Silicon macOS'; exit 1; }

check_binary() {
  local binary="$1" build
  test -x "$binary"
  [[ "$(lipo -archs "$binary")" == arm64 ]] || { print -ru2 -- "Expected arm64: $binary"; return 1; }
  build="$(vtool -show-build "$binary")"
  if ! awk '$1 == "platform" && $2 == "MACOS" { macos = 1 } $1 == "minos" && $2 == "26.0" { minos = 1 } END { exit !(macos && minos) }' <<< "$build"; then
    print -ru2 -- "Expected macOS deployment target 26.0: $binary"
    return 1
  fi
  if strings -a "$binary" | grep -F '/Users/' >/dev/null; then
    print -ru2 -- "Local path found in $binary"
    return 1
  fi
}

check_app() {
  check_binary "$1/Contents/MacOS/Anulus"
  check_binary "$1/Contents/Helpers/anulus"
  test -s "$1/Contents/Resources/LICENSE"
  test -s "$1/Contents/Resources/workflow/skills/level2-core/SKILL.md"
  test -s "$1/Contents/Resources/workflow/roles/level1.md"
  test -s "$1/Contents/Resources/workflow/manifest.yaml"
  test -s "$1/Contents/Resources/workflow/protocol.md"
  codesign --verify --deep --strict "$1"
}

if (( !skip_build )); then
  "$root/tools/build-macos-app.sh" --release --sign-identity - --output "$app"
fi
check_app "$app"
if (( validate_only )); then
  print -r -- "Validated $app"
  exit 0
fi
[[ ! -d "$output" ]] || invalid 'The output path is a directory'

mkdir -p "${output:h}"
staging="$(mktemp -d "${output:h}/.anulus-dmg.XXXXXX")"
trap 'rm -rf -- "$staging"' EXIT
payload="$staging/payload"
staged_app="$payload/Anulus.app"
image="$staging/Anulus.dmg"
mkdir "$payload"
ditto --norsrc "$app" "$staged_app"
ln -s /Applications "$payload/Applications"

if [[ -n "$developer_id" ]]; then
  for item in "$staged_app/Contents/Helpers/anulus" "$staged_app"; do
    codesign --force --sign "$developer_id" --options runtime --timestamp "$item"
  done
else
  for item in "$staged_app/Contents/Helpers/anulus" "$staged_app"; do
    codesign --force --sign - "$item"
  done
fi
check_app "$staged_app"

# diskutil converts an existing image. Keep a direct hdiutil fallback.
if ! { hdiutil create -quiet -srcfolder "$payload" -volname Anulus -format UDRW "$staging/source.dmg" &&
       diskutil image create from --format UDZO "$staging/source.dmg" "$image" &&
       test -s "$image"; }; then
  hdiutil create -ov -srcfolder "$payload" -volname Anulus -format UDZO "$image"
fi
if [[ -n "$developer_id" ]]; then
  codesign --force --sign "$developer_id" --timestamp "$image"
fi
if [[ -n "$notary_profile" ]]; then
  xcrun notarytool submit "$image" --keychain-profile "$notary_profile" --wait
  xcrun stapler staple "$image"
  xcrun stapler validate "$image"
fi
hdiutil verify "$image"
python3 -B -c 'import os, sys; os.replace(*sys.argv[1:])' "$image" "$output"
print -r -- "Packaged $output"
