#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$root"

case "$#:${1:-}" in
  1:--help|1:-h) printf 'Usage: build-linux.sh [--nix]\n'; exit 0 ;;
  1:--nix) exec nix develop --command bash "$root/tools/build-linux.sh" ;;
  0:) ;;
  *) printf 'Usage: build-linux.sh [--nix]\n' >&2; exit 2 ;;
esac

if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 ]]; then
  printf 'Linux packages require an x86_64 Linux build environment\n' >&2
  exit 1
fi

cargo_home="$(realpath -ms -- "${CARGO_HOME:-$HOME/.cargo}")"
cargo_home_physical="$(realpath -m -- "$cargo_home")"
rust_flags=()
if [[ ${CARGO_ENCODED_RUSTFLAGS+x} ]]; then
  IFS=$'\x1f' read -r -a rust_flags <<< "$CARGO_ENCODED_RUSTFLAGS"
else
  IFS=' ' read -r -a rust_flags <<< "${RUSTFLAGS:-}"
fi
rust_flags+=("--remap-path-prefix=$cargo_home=/cargo" "--remap-path-prefix=$root=/anulus")
if [[ "$cargo_home_physical" != "$cargo_home" ]]; then
  rust_flags+=("--remap-path-prefix=$cargo_home_physical=/cargo")
fi
export CARGO_ENCODED_RUSTFLAGS="$(IFS=$'\x1f'; printf '%s' "${rust_flags[*]}")"
unset RUSTFLAGS

target_dir="${CARGO_TARGET_DIR:-$root/target}"
cargo build --release --locked --target-dir "$target_dir" -p anulus-cli
cargo build --release --locked --no-default-features --target-dir "$target_dir" -p anulus-gtk
out="$root/build/linux/bin"
mkdir -p "$out"
staging="$(mktemp -d "$out/.anulus-build.XXXXXX")"
trap 'rm -rf -- "$staging"' EXIT

for binary in anulus anulus-gtk; do
  install -m 755 "$target_dir/release/$binary" "$staging/$binary"
  if command -v patchelf >/dev/null; then
    rpath="$(patchelf --print-rpath "$staging/$binary")"
    IFS=: read -r -a entries <<< "$rpath"
    clean=()
    for entry in "${entries[@]}"; do
      case "$entry" in
        /home/*|/Users/*) ;;
        *) clean+=("$entry") ;;
      esac
    done
    clean_rpath="$(IFS=:; printf '%s' "${clean[*]}")"
    if [[ "$clean_rpath" != "$rpath" ]]; then
      if [[ -n "$clean_rpath" ]]; then
        patchelf --set-rpath "$clean_rpath" "$staging/$binary"
      else
        patchelf --remove-rpath "$staging/$binary"
      fi
    fi
  fi
done
for binary in anulus anulus-gtk; do
  mv -fT -- "$staging/$binary" "$out/$binary"
done
printf 'Built Linux CLI and GTK executables in %s\n' "$out"
