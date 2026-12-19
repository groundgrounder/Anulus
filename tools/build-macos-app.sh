#!/bin/zsh
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

caller_pwd="$PWD"
repo_root="${0:A:h:h}"

config="release"
output_arg=""

usage() {
  cat >&2 <<'EOF'
Usage: build-macos-app.sh [--release | --debug] [--output <path> | <output-path>]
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

if [[ -z "$app_dir" || "$app_dir" == "/" || "$app_dir" == "$HOME" ]]; then
  echo "Refusing unsafe output directory: $app_dir" >&2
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

swift build --package-path apps/macos -c "$config" -Xswiftc -warnings-as-errors "${ffi_linker_flags[@]}"
swift_bin_dir="$(swift build --package-path apps/macos -c "$config" --show-bin-path)"
swift_executable="$swift_bin_dir/Anulus"
test -x "$swift_executable"

# 3. Assemble Anulus.app matching RuntimeLocator and L10n bundle contracts.
contents_dir="$app_dir/Contents"
macos_dir="$contents_dir/MacOS"
helpers_dir="$contents_dir/Helpers"
res_dir="$contents_dir/Resources"

rm -rf "$app_dir"
mkdir -p "$macos_dir" "$helpers_dir" "$res_dir/workflow"

cp "$swift_executable" "$macos_dir/Anulus"
chmod 755 "$macos_dir/Anulus"

cp "$helper_bin" "$helpers_dir/anulus"
chmod 755 "$helpers_dir/anulus"

cp -R "$repo_root/workflow/skills" "$res_dir/workflow/skills"

xcrun xcstringstool compile apps/macos/Localizable.xcstrings \
  --output-directory "$res_dir" \
  --language en \
  --language zh-Hans \
  --serialization-format text

test -s "$res_dir/en.lproj/Localizable.strings"
test -s "$res_dir/zh-Hans.lproj/Localizable.strings"

./tools/build-app-icon.sh "$res_dir"

cp "$repo_root/apps/macos/Info.plist" "$contents_dir/Info.plist"
plutil -lint "$contents_dir/Info.plist" >/dev/null
printf 'APPL????' > "$contents_dir/PkgInfo"

# 4. Ad-hoc sign nested helper and bundle, then verify strictly.
codesign --force --sign - "$helpers_dir/anulus"
codesign --force --deep --sign - "$app_dir"
codesign --verify --deep --strict "$app_dir"

cat <<EOF
Built Anulus.app ($config): $app_dir
  Executable: $macos_dir/Anulus
  Helper:     $helpers_dir/anulus
  Icons:      $res_dir/Assets.car, $res_dir/Anulus.icns
  L10n:       en.lproj, zh-Hans.lproj
  Skills:     $res_dir/workflow/skills
  Codesign:   ad-hoc verified (--deep --strict)
EOF
