#!/bin/zsh
set -euo pipefail
cd "${0:A:h:h}"

rust_bin="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin"
if [[ $(uname -m) == arm64 && -x "$rust_bin/cargo" ]]; then
  export PATH="$rust_bin:$PATH"
fi
export MACOSX_DEPLOYMENT_TARGET=26.0
export CARGO_PROFILE_RELEASE_STRIP=none

# Preserve encoded caller flags and paths containing spaces.
rust_flags=()
if (( ${+CARGO_ENCODED_RUSTFLAGS} )); then
  if [[ -n "$CARGO_ENCODED_RUSTFLAGS" ]]; then
    rust_flags=("${(@ps:\x1f:)CARGO_ENCODED_RUSTFLAGS}")
  fi
else
  rust_flags=(${=RUSTFLAGS:-})
fi
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
rust_flags+=("--remap-path-prefix=${cargo_home:a}=/cargo"
             "--remap-path-prefix=$PWD=/anulus")
if [[ "${cargo_home:A}" != "${cargo_home:a}" ]]; then
  rust_flags+=("--remap-path-prefix=${cargo_home:A}=/cargo")
fi
export CARGO_ENCODED_RUSTFLAGS="${(pj:\x1f:)rust_flags}"
unset RUSTFLAGS

# Keep the archive and the executable at known paths for the Swift package.
cargo build --release --locked --target-dir target -p anulus-ffi -p anulus-cli

bindgen_tmp="$(mktemp -d "${TMPDIR:-/tmp}/anulus-bindgen.XXXXXX")"
trap 'rm -rf -- "$bindgen_tmp"' EXIT

cargo run --release --locked --target-dir target -p anulus-ffi --features bindgen --bin anulus-bindgen -- generate \
  --library target/release/libanulus_ffi.dylib --language swift \
  --config crates/anulus-ffi/uniffi.toml --out-dir "$bindgen_tmp"

rm -rf apps/apple/Generated/bindings
mkdir -p apps/apple/Generated/AnulusCore apps/apple/Generated/AnulusFFI

update_if_changed() {
  local src="$1"
  local dst="$2"
  if [[ -f "$dst" ]] && cmp -s "$src" "$dst"; then
    return 0
  fi
  local tmp_dst="${dst}.tmp.$$"
  cp "$src" "$tmp_dst"
  mv -f "$tmp_dst" "$dst"
}

update_if_changed "$bindgen_tmp/AnulusCore.swift" apps/apple/Generated/AnulusCore/AnulusCore.swift
update_if_changed "$bindgen_tmp/AnulusFFI.h" apps/apple/Generated/AnulusFFI/AnulusFFI.h
update_if_changed "$bindgen_tmp/AnulusFFI.modulemap" apps/apple/Generated/AnulusFFI/module.modulemap
