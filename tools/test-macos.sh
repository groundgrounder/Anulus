#!/bin/zsh
set -euo pipefail
cd "${0:A:h:h}"

rust_bin="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin"
if [[ $(uname -m) == arm64 && -x "$rust_bin/cargo" ]]; then
  export PATH="$rust_bin:$PATH"
fi
cargo test --locked -p anulus-agent -p anulus-core -p anulus-cli -p anulus-diagram -p anulus-ffi
./tools/build-macos-ffi.sh

test_cmd=(
  swift test --package-path apps/apple -Xswiftc -warnings-as-errors
  -Xlinker "$PWD/target/release/libanulus_ffi.a"
  -Xlinker -framework -Xlinker CoreFoundation
  -Xlinker -framework -Xlinker CoreServices
  -Xlinker -framework -Xlinker Security
  -Xlinker -liconv
)
python3 -B - "${test_cmd[@]}" <<'PY'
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
