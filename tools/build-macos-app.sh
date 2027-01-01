#!/bin/zsh
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

caller_pwd="$PWD"
repo_root="${0:A:h:h}"

config="release"
output_arg=""
sign_identity="${ANULUS_CODESIGN_IDENTITY:--}"

usage() {
  cat >&2 <<'EOF'
Usage: build-macos-app.sh [--release | --debug] [--sign-identity <identity>] [--output <path> | <output-path>]
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --debug)
      config="debug"
      shift
      ;;
    --release)
      config="release"
      shift
      ;;
    --sign-identity)
      if [[ $# -lt 2 || -z "$2" || "$2" == --* ]]; then
        usage
        exit 2
      fi
      sign_identity="$2"
      shift 2
      ;;
    --sign-identity=*)
      sign_identity="${1#--sign-identity=}"
      if [[ -z "$sign_identity" ]]; then
        usage
        exit 2
      fi
      shift
      ;;
    -o|--output)
      if [[ $# -lt 2 ]]; then
        usage
        exit 2
      fi
      output_arg="$2"
      shift 2
      ;;
    --output=*)
      output_arg="${1#--output=}"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    -*)
      echo "Unknown option: $1" >&2
      usage
      exit 2
      ;;
    *)
      if [[ -n "$output_arg" ]]; then
        usage
        exit 2
      fi
      output_arg="$1"
      shift
      ;;
  esac
done

if [[ -n "$output_arg" ]]; then
  case "$output_arg" in
    /*) app_dir="$output_arg" ;;
    *) app_dir="$caller_pwd/$output_arg" ;;
  esac
else
  app_dir="$repo_root/build/Anulus.app"
fi

app_dir="${app_dir:A}"
if [[ "$app_dir" != *.app || "${app_dir:t}" == ".app" ]]; then
  echo "Refusing unsafe output directory: $app_dir" >&2
  exit 2
fi
for protected_dir in / "${HOME:A}" "$repo_root"; do
  if [[ "$app_dir" == "$protected_dir" || "$protected_dir" == "$app_dir/"* ]]; then
    echo "Refusing unsafe output directory: $app_dir" >&2
    exit 2
  fi
done
if [[ -e "$app_dir" && ! -d "$app_dir" ]]; then
  echo "The output path is not a directory: $app_dir" >&2
  exit 2
fi

cd "$repo_root"

# 1. Build Rust FFI static archive, UniFFI Swift bindings, and bundled MCP CLI helper.
./tools/build-macos-ffi.sh

ffi_archive="$repo_root/target/release/libanulus_ffi.a"
helper_bin="$repo_root/target/release/anulus"
test -s "$ffi_archive"
test -x "$helper_bin"

# 2. Build the macOS Swift executable with strict warnings-as-errors.
ffi_linker_flags=(
  -Xlinker "$ffi_archive"
  -Xlinker -framework -Xlinker CoreFoundation
  -Xlinker -framework -Xlinker CoreServices
  -Xlinker -framework -Xlinker Security
  -Xlinker -liconv
)

swift_compile_flags=(-Xswiftc -warnings-as-errors -Xswiftc -file-prefix-map -Xswiftc "$repo_root=/anulus")
if [[ "$config" == release ]]; then
  swift_compile_flags+=(-Xswiftc -gnone)
fi
swift build --package-path apps/macos -c "$config" "${swift_compile_flags[@]}" "${ffi_linker_flags[@]}"
swift_bin_dir="$(swift build --package-path apps/macos -c "$config" --show-bin-path)"
swift_executable="$swift_bin_dir/Anulus"
test -x "$swift_executable"

# 3. Assemble and validate on the destination volume before publishing.
mkdir -p "${app_dir:h}"
staging_dir="$(mktemp -d "${app_dir:h}/.anulus-app.XXXXXX")"
trap 'rm -rf -- "$staging_dir"' EXIT
staged_app="$staging_dir/${app_dir:t}"
contents_dir="$staged_app/Contents"
macos_dir="$contents_dir/MacOS"
helpers_dir="$contents_dir/Helpers"
res_dir="$contents_dir/Resources"

mkdir -p "$macos_dir" "$helpers_dir" "$res_dir/workflow"

cp "$swift_executable" "$macos_dir/Anulus"
if [[ "$config" == release ]]; then
  strip -S "$macos_dir/Anulus"
fi
chmod 755 "$macos_dir/Anulus"

cp "$helper_bin" "$helpers_dir/anulus"
if [[ "$config" == release ]]; then
  strip -x "$helpers_dir/anulus"
fi
chmod 755 "$helpers_dir/anulus"

cp -R "$repo_root/workflow/skills" "$res_dir/workflow/skills"
cp -R "$repo_root/workflow/roles" "$res_dir/workflow/roles"
cp "$repo_root/workflow/manifest.yaml" "$res_dir/workflow/manifest.yaml"
cp "$repo_root/workflow/protocol.md" "$res_dir/workflow/protocol.md"
cp "$repo_root/LICENSE" "$res_dir/LICENSE"
test -s "$res_dir/workflow/skills/level2-core/SKILL.md"
test -s "$res_dir/workflow/roles/level1.md"
test -s "$res_dir/workflow/manifest.yaml"
test -s "$res_dir/workflow/protocol.md"
test -s "$res_dir/LICENSE"

xcrun xcstringstool compile apps/macos/Localizable.xcstrings \
  --output-directory "$res_dir" \
  --language en \
  --language zh-Hans \
  --serialization-format text

test -s "$res_dir/en.lproj/Localizable.strings"
test -s "$res_dir/zh-Hans.lproj/Localizable.strings"

if [[ "$config" == debug ]]; then
  cp "$repo_root/apps/macos/DebugShowcase.json" "$res_dir/DebugShowcase.json"
  test -s "$res_dir/DebugShowcase.json"
fi

./tools/build-app-icon.sh "$res_dir"

cp "$repo_root/apps/macos/Info.plist" "$contents_dir/Info.plist"
plutil -lint "$contents_dir/Info.plist" >/dev/null
printf 'APPL????' > "$contents_dir/PkgInfo"

# 4. Sign nested helper and bundle, then verify strictly.
if [[ "$sign_identity" == "-" ]]; then
  codesign --force --sign - "$helpers_dir/anulus"
  codesign --force --deep --sign - "$staged_app"
  codesign_summary="ad-hoc verified (--deep --strict)"
else
  codesign_args=(--force --sign "$sign_identity")
  if [[ "$sign_identity" == "Developer ID Application: "* ]]; then
    codesign_args+=(--options runtime --timestamp)
  fi
  codesign "${codesign_args[@]}" "$helpers_dir/anulus"
  codesign "${codesign_args[@]}" "$staged_app"
  codesign_summary="signed ($sign_identity, verified --deep --strict)"
fi
codesign --verify --deep --strict "$staged_app"

if [[ "$config" == release ]]; then
  python3 -B - "$macos_dir/Anulus" "$helpers_dir/anulus" "$res_dir" <<'PYTHON'
from pathlib import Path
import subprocess
import sys

binary = Path(sys.argv[1])
helper = Path(sys.argv[2])
res_dir = Path(sys.argv[3])

otool_out = subprocess.check_output(["otool", "-L", str(binary)], text=True)
if "ScreenCaptureKit" in otool_out:
    raise SystemExit("Release binary must not link ScreenCaptureKit")

strings_out = subprocess.check_output(["strings", "-a", str(binary)], text=True, errors="ignore")
for forbidden in ("--snapshot", "--inspect-scene", "SnapshotRunner"):
    if forbidden in strings_out:
        raise SystemExit(f"Release binary must not contain debug marker: {forbidden}")
if "/Users/" in strings_out:
    raise SystemExit(f"Local path found in {binary}")

helper_strings = subprocess.check_output(["strings", "-a", str(helper)], text=True, errors="ignore")
if "/Users/" in helper_strings:
    raise SystemExit(f"Local path found in {helper}")

if (res_dir / "DebugShowcase.json").exists():
    raise SystemExit("Release bundle must not include DebugShowcase.json")

for lang in ("en.lproj", "zh-Hans.lproj"):
    loc_file = res_dir / lang / "Localizable.strings"
    converted = subprocess.check_output(
        ["plutil", "-convert", "json", "-o", "-", str(loc_file)],
        text=True,
    )
    if "showcase." in converted:
        raise SystemExit(f"Release localization must not contain showcase.* keys: {loc_file}")
PYTHON
fi

# 5. Swap with an existing bundle in one filesystem operation. A failed swap
# leaves the old bundle in place. Exclusive rename protects a new destination.
python3 -B - "$staged_app" "$app_dir" <<'PYTHON'
import ctypes
import os
import stat
import sys

staged, destination = sys.argv[1:]
rename = ctypes.CDLL(None, use_errno=True).renamex_np
rename.argtypes = (ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint)
rename.restype = ctypes.c_int
try:
    previous = os.lstat(destination)
except FileNotFoundError:
    flag = 0x00000004  # RENAME_EXCL
else:
    if not stat.S_ISDIR(previous.st_mode):
        raise SystemExit("The output path must be a directory.")
    flag = 0x00000002  # RENAME_SWAP

if rename(os.fsencode(staged), os.fsencode(destination), flag) != 0:
    error = ctypes.get_errno()
    raise OSError(error, os.strerror(error), destination)
PYTHON

contents_dir="$app_dir/Contents"
macos_dir="$contents_dir/MacOS"
helpers_dir="$contents_dir/Helpers"
res_dir="$contents_dir/Resources"

cat <<EOF
Built Anulus.app ($config): $app_dir
  Executable: $macos_dir/Anulus
  Helper:     $helpers_dir/anulus
  Icons:      $res_dir/Assets.car, $res_dir/Anulus.icns
  L10n:       en.lproj, zh-Hans.lproj
  Skills:     $res_dir/workflow/skills
  Codesign:   $codesign_summary
EOF
