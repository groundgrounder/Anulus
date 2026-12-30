#!/bin/zsh
set -euo pipefail
cd "${0:A:h:h}"

cleanup_paths=()
cleanup() {
  local p
  for p in "${cleanup_paths[@]}"; do
    [[ -n "$p" ]] && rm -rf -- "$p"
  done
}
trap cleanup EXIT

# macOS sockaddr_un.sun_path is limited to 104 bytes; keep TMPDIR short when
# invoked from nested sandbox environments whose TMPDIR already nears SUN_LEN.
if [[ -n "${TMPDIR:-}" && ${#TMPDIR} -gt 50 ]]; then
  short_tmp="$(mktemp -d /tmp/anl-t.XXXXXX)"
  cleanup_paths+=("$short_tmp")
  export TMPDIR="$short_tmp"
fi

rust_bin="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin"
if [[ $(uname -m) == arm64 && -x "$rust_bin/cargo" ]]; then
  export PATH="$rust_bin:$PATH"
fi

cargo test --locked -p anulus-agent -p anulus-core -p anulus-cli -p anulus-diagram -p anulus-ffi -p anulus-tui
./tools/build-macos-ffi.sh

run_swift_test_pty() {
  python3 -B - "$@" <<'PY'
import os
import pty
import re
import sys

chunks = []

def read_master(fd):
    data = os.read(fd, 4096)
    if data:
        chunks.append(data)
    return data

status = os.waitstatus_to_exitcode(pty.spawn(sys.argv[1:], read_master))
if status:
    sys.exit(status if status > 0 else 128 - status)
output = b"".join(chunks).decode("utf-8", errors="replace")
plain = re.sub(r"\x1b\[[0-9;?]*[ -/]*[@-~]", "", output)
if not re.search(r"Test run with [1-9]\d* tests? in [1-9]\d* suites? passed", plain):
    sys.exit("Swift Testing exited without a completed test summary")
PY
}

ffi_linker_flags=(
  -Xlinker "$PWD/target/release/libanulus_ffi.a"
  -Xlinker -framework -Xlinker CoreFoundation
  -Xlinker -framework -Xlinker CoreServices
  -Xlinker -framework -Xlinker Security
  -Xlinker -liconv
)

run_swift_test_pty \
  swift test --package-path apps/apple -Xswiftc -warnings-as-errors "${ffi_linker_flags[@]}"

python3 -B tools/check-tui-copy.py
python3 -B tools/check-macos-copy.py

l10n_tmp="$(mktemp -d "${TMPDIR:-/tmp}/anulus-l10n.XXXXXX")"
cleanup_paths+=("$l10n_tmp")
xcrun xcstringstool compile apps/macos/Localizable.xcstrings \
  --output-directory "$l10n_tmp" \
  --language en \
  --language zh-Hans \
  --serialization-format text

swift build --package-path apps/macos -Xswiftc -warnings-as-errors "${ffi_linker_flags[@]}"

run_swift_test_pty \
  swift test --package-path apps/macos --no-parallel -Xswiftc -warnings-as-errors "${ffi_linker_flags[@]}"

./tools/smoke-macos-app.sh
