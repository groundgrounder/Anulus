#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

caller_pwd="$PWD"
repo_root="$(cd "$(dirname "$0")/.." && pwd)"

if [[ $# -gt 1 ]]; then
  echo "Usage: $0 [destination-dir]" >&2
  exit 2
fi

if [[ $# -eq 1 ]]; then
  case "$1" in
    /*) destination="$1" ;;
    *) destination="$caller_pwd/$1" ;;
  esac
else
  destination="$repo_root/build/Anulus.app/Contents/Resources"
fi

mkdir -p "$destination" "$repo_root/build/app-icon"
destination="$(cd "$destination" && pwd)"

xcrun actool "$repo_root/apps/macos/Resources/AppIcon/Anulus.icon" \
  --compile "$destination" \
  --platform macosx \
  --minimum-deployment-target 26.0 \
  --app-icon Anulus \
  --output-partial-info-plist "$repo_root/build/app-icon/Info.plist" \
  --warnings \
  --errors \
  --output-format human-readable-text

test -s "$destination/Assets.car"
test -s "$destination/Anulus.icns"
