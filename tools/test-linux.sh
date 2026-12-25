#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"

usage() {
  printf 'Usage: %s [--exec command [arguments...] | -- <test-filter...> | --all-gates]\n' "$0" >&2
}

run_isolated() (
  set -euo pipefail
  unset WAYLAND_DISPLAY XAUTHORITY DISPLAY DBUS_SESSION_BUS_ADDRESS
  export GDK_BACKEND=x11 ANULUS_GTK_ISOLATED_TEST=1
  export GSETTINGS_BACKEND=memory GTK_A11Y=none GIO_USE_VFS=local GSK_RENDERER=cairo
  export GDK_DISABLE=gl,vulkan
  export XDG_DATA_DIRS="${ANULUS_TEST_DATA_DIRS:-/usr/share}"
  base_tmp="${TMPDIR:-/tmp}"
  if [[ "$base_tmp" == */nix-shell.* && -w "${base_tmp%/*}" ]]; then
    base_tmp="${base_tmp%/*}"
  fi
  isolation=$(mktemp -d "$base_tmp/anl.XXXX")
  trap 'rm -rf -- "$isolation"' EXIT
  export XDG_CONFIG_HOME="$isolation/c" XDG_DATA_HOME="$isolation/d"
  export XDG_CACHE_HOME="$isolation/k" XDG_RUNTIME_DIR="$isolation/r"
  mkdir -m 700 -- "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"
  cat > "$isolation/bus.conf" <<DBUS
<busconfig>
  <type>session</type>
  <listen>unix:path=$isolation/b</listen>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>
DBUS
  xvfb-run -a -s '-screen 0 1600x1000x24 -nolisten tcp' \
    dbus-run-session --config-file="$isolation/bus.conf" -- "$@"
)

if [[ ${1:-} == --exec && $# -gt 1 ]]; then
  shift
  run_isolated "$@"
elif [[ ${1:-} == -- && $# -gt 1 ]]; then
  shift
  run_isolated cargo test -p anulus-gtk --features automation --locked -- "$@"
elif [[ ${1:-} == --all-gates && $# -eq 1 ]]; then
  cd "$root"
  printf '==> Gate 1/3: Linux copy lint, production clippy & --no-default-features compile check\n'
  python3 -B "$root/tools/check-linux-copy.py"
  cargo clippy -p anulus-gtk --no-default-features --locked --all-targets -- -D warnings
  cargo test -p anulus-gtk --no-default-features --no-run --locked

  printf '==> Gate 2/3: isolated Xvfb unit tests (--features automation + GtkLogGuard)\n'
  run_isolated cargo test -p anulus-gtk --features automation --locked

  printf '==> Gate 3/3: isolated Xvfb desktop.py --chat-v2-only smoke\n'
  if command -v xdotool >/dev/null 2>&1; then
    cargo build -p anulus-cli --locked
    cargo build -p anulus-gtk --features automation --locked
    desktop_out=$(mktemp -d "${TMPDIR:-/tmp}/anl-desk.XXXX")
    trap 'rm -rf -- "$desktop_out"' EXIT
    run_isolated python3 -B "$root/crates/anulus-gtk/tests/desktop.py" \
      --chat-v2-only --output "$desktop_out"
  else
    printf 'Skipping desktop.py smoke: xdotool not found in PATH\n'
  fi
elif (( $# == 0 )); then
  run_isolated cargo test --workspace --locked
else
  usage
  exit 2
fi
