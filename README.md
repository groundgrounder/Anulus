# Anulus

Anulus is a Linux host for CLI agents. This workspace includes the `anulus-core`
runtime, the `anulus-gtk` desktop app, the `anulus` CLI, a local MCP and PTY
diagnostic tool, and the [bundled workflow specification](workflow/README.md).
Engines can opt into ACP or Codex app-server over stdio for structured turns,
approvals and usage. The existing PTY path continues to support terminal sessions.

`anulus-core` exposes shared roles, configuration, model routing, the execution
ledger, statistics, protocol guards, cross-workspace `L2 ↔ L2` handoffs
(`anulus_handoff` with one-hop isolation and automatic sibling `git worktree`
creation), and a global clean-worktree gate (`ERR_DIRTY_WORKTREE`) for write
dispatches. The [example configuration](crates/anulus-core/src/config/example.toml)
shows how to declare workspace and evidence roots. Task paths are resolved
within those roots.

## Develop

Use `nix develop` on x86-64 Linux. Isolated read-only jobs use Linux Landlock
ABI 3 or newer by default, while `home_mode = "native"` passes each engine's
configured `read_only_args` alongside host workspace locks unless
`enforce_landlock = true` is set. Keep governance report and evidence
directories outside the execution checkout.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
./tools/test-linux.sh
cargo build --workspace --locked
python3 -B tools/check-public-tree.py
```

## Use the desktop app

```sh
nix run .#anulus-gtk -- --config config.toml
```

During development, build the workspace and run
`target/debug/anulus-gtk --config config.toml`. The desktop discovers `anulus`
beside its executable or on `PATH`. Set the optional `external_editor` array
in the configuration to pass files to an editor, for example
`external_editor = ["editor", "--wait"]`.

The test script starts a private X11 display. Run the desktop smoke test after
building the workspace to capture the light and dark windows.

```sh
./tools/test-linux.sh --exec python3 -B crates/anulus-gtk/tests/desktop.py --output /tmp/anulus-desktop
```

## Use the CLI

Build with `cargo build -p anulus-cli --locked`. From a host-managed
engine, `anulus mcp` uses the session environment to connect the engine's
stdio JSON-RPC stream to its private host socket. Two commands work with
a local configuration file directly.

```sh
anulus check-config config.toml
anulus stats config.toml --format markdown --workspace app/core
```

The example configuration includes optional process-local proxy rules, an
explicit `adapter` field (`agy`, `codex`, `omp`, or `generic`) to decouple
custom engine names from protocol adapters, and `home_mode` (`isolated` for
offline tests or `native` to inherit the user's `$HOME` and CLI logins directly
in the real project working directory without modifying global configs). When
`anulus mcp` runs outside an Anulus host (with `ANULUS_BUS_ADDR` unset or
empty), it completes MCP handshakes silently with an empty tool list and
rejects tool calls with `ERR_UNAUTHORIZED`.

## Test a local MCP connection

Build with `cargo build -p anulus-spike`. Create a private directory and a
registration file with mode 0600. The JSON file contains a list of session
records, each with `session_id`, `role`, `workspace`, and `token` strings.
Generate an independent token for every session with `secrets.token_hex(32)`
from Python. The log and socket paths must be fresh.

```sh
target/debug/anulus-spike bus "$probe_dir/bus.sock" \
  "$probe_dir/registrations.json" "$probe_dir/bus.jsonl"
```

Register the absolute path to `target/debug/anulus-spike` as a stdio MCP
command with argument `mcp`. Pass the registered values as
`ANULUS_SESSION_ID`, `ANULUS_ROLE`, `ANULUS_WORKSPACE`, and
`ANULUS_SESSION_TOKEN` in the MCP process environment. Set
`ANULUS_BUS_ADDR=unix://<absolute-socket-path>`. A call to
`anulus_spike_ping` returns the verified session identity and appends a bus
event. Keep the registrations and tokens private.

## Capture a terminal session

Run `target/debug/anulus-spike pty <capture-prefix> -- <program> [args...]`
from the desired working directory. Use a fresh capture prefix in a private
directory. The process records raw child output in `<capture-prefix>.raw`
and timing, snapshots, and exit status in `<capture-prefix>.jsonl`.
Send one control per line to stdin.

```json
{"op":"snapshot","name":"ready"}
{"op":"paste","bracketed":true,"text":"Reply only OK."}
{"op":"write","text":"\r"}
{"op":"snapshot","name":"after-submit"}
{"op":"stop"}
```

Send the controls at the times you want to measure. The paste operation
accepts one UTF-8 line. A snapshot includes the visible screen, cursor
position, and whether the child requested bracketed paste. Terminal
captures can contain sensitive data.
