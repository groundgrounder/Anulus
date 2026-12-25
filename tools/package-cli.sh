#!/bin/zsh
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

root="${0:A:h:h}"
binary="$root/target/release/anulus"
output='' version=''
skip_build=0 validate_only=0 custom_binary=0

usage() {
  cat <<'HELP'
Usage: package-cli.sh [--skip-build [--binary PATH]] [--output PATH]
                      [--version X.Y.Z] [--validate-only] [--help]
Use --validate-only to check arguments, or pair it with --skip-build to inspect a binary.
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
    --binary|--output|--version)
      [[ -n "${2:-}" && "$2" != -* ]] || invalid "Missing value for $1"
      case "$1" in
        --binary) binary="$2"; custom_binary=1 ;;
        --output) output="$2" ;;
        --version) version="$2" ;;
      esac
      shift 2 ;;
    *) invalid "Unknown argument: $1" ;;
  esac
done

(( !custom_binary || skip_build )) || invalid '--binary requires --skip-build'
if [[ -z "$version" ]]; then
  version="$(python3 -B -c 'import plistlib, sys; print(plistlib.load(open(sys.argv[1], "rb"))["CFBundleShortVersionString"])' "$root/apps/macos/Info.plist")"
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || invalid 'Expected a version of the form X.Y.Z'
prefix="anulus-cli-$version-arm64"
output="${output:-$root/build/$prefix.tar.gz}"
[[ "$output" == *.tar.gz && "${output:t}" != .tar.gz ]] || invalid 'Expected a .tar.gz output path'
output="${output:a}"

if (( validate_only && !skip_build )); then
  print -r -- "Validated macOS CLI arguments for ${output:t}"
  exit 0
fi
[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || { print -u2 'CLI packaging requires Apple Silicon macOS'; exit 1; }
if (( !skip_build )); then
  # The FFI builder shares the CLI target with the app and remaps source paths.
  "$root/tools/build-macos-ffi.sh"
fi
test -x "$binary"
[[ "$(lipo -archs "$binary")" == arm64 ]] || { print -u2 'Expected an arm64 CLI'; exit 1; }
build="$(vtool -show-build "$binary")"
if ! awk '$1 == "platform" && $2 == "MACOS" { macos = 1 } $1 == "minos" && $2 == "26.0" { minos = 1 } END { exit !(macos && minos) }' <<< "$build"; then
  print -u2 'Expected macOS deployment target 26.0'
  exit 1
fi

if (( validate_only )); then
  staging="$(mktemp -d)"
else
  [[ ! -d "$output" ]] || invalid 'The output path is a directory'
  mkdir -p "${output:h}"
  staging="$(mktemp -d "${output:h}/.anulus-cli.XXXXXX")"
fi
trap 'rm -rf -- "$staging"' EXIT
payload="$staging/$prefix"
packaged_cli="$payload/bin/anulus"
mkdir -p "$payload/bin" "$payload/share/anulus"
install -m 755 "$binary" "$packaged_cli"
strip -x "$packaged_cli"
codesign --force --sign - "$packaged_cli"
codesign --verify --strict "$packaged_cli"
if strings -a "$packaged_cli" | grep -F '/Users/' >/dev/null; then
  print -u2 'Local path found in the packaged CLI'
  exit 1
fi
cp -R "$root/workflow/skills" "$payload/share/anulus/skills"
cp -R "$root/workflow/roles" "$payload/share/anulus/roles"
cp "$root/workflow/manifest.yaml" "$payload/share/anulus/manifest.yaml"
cp "$root/workflow/protocol.md" "$payload/share/anulus/protocol.md"
cp "$root/LICENSE" "$payload/LICENSE"
test -s "$payload/share/anulus/skills/level2-core/SKILL.md"
test -s "$payload/share/anulus/roles/level1.md"
test -s "$payload/share/anulus/manifest.yaml"
test -s "$payload/share/anulus/protocol.md"
test -s "$payload/LICENSE"

if (( validate_only )); then
  print -r -- "Validated $binary"
  exit 0
fi
COPYFILE_DISABLE=1 tar -czf "$staging/package.tar.gz" -C "$staging" "$prefix"
python3 -B -c 'import os, sys; os.replace(*sys.argv[1:])' "$staging/package.tar.gz" "$output"
print -r -- "Packaged $output"
