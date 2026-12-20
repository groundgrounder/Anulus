#!/usr/bin/env bash
set -euo pipefail

unset WAYLAND_DISPLAY XAUTHORITY DISPLAY DBUS_SESSION_BUS_ADDRESS
export GDK_BACKEND=x11 ANULUS_GTK_ISOLATED_TEST=1
export GSETTINGS_BACKEND=memory GTK_A11Y=none GIO_USE_VFS=local GSK_RENDERER=cairo
export GDK_DISABLE=gl,vulkan
export XDG_DATA_DIRS="${ANULUS_TEST_DATA_DIRS:-/usr/share}"
isolation=$(mktemp -d)
trap 'rm -rf -- "$isolation"' EXIT
export XDG_CONFIG_HOME="$isolation/config" XDG_DATA_HOME="$isolation/data"
export XDG_CACHE_HOME="$isolation/cache" XDG_RUNTIME_DIR="$isolation/runtime"
mkdir -m 700 -- "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"

if [[ ${1:-} == --exec && $# -gt 1 ]]; then
  shift
elif (( $# == 0 )); then
  set -- cargo test --workspace --locked
else
  printf 'Usage: %s [--exec command [arguments...]]\n' "$0" >&2
  exit 2
fi
cat > "$isolation/bus.conf" <<DBUS
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=$isolation/runtime</listen>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>
DBUS
xvfb-run -a -s '-screen 0 1600x1000x24 -nolisten tcp' dbus-run-session --config-file="$isolation/bus.conf" -- "$@"
