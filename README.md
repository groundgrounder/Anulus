# Anulus

Anulus is a Linux host for structured CLI agents. This workspace includes the
`anulus-agent` protocol runtime (ACP and Codex `app-server` over stdio), the
`anulus-core` orchestrator, the `anulus-diagram` native Mermaid renderer, the
`anulus-gtk` desktop app, the `anulus` CLI, and the
[bundled workflow specification](workflow/README.md).

`anulus-core` exposes shared roles, configuration, model routing, the execution
ledger, statistics, protocol guards, cross-workspace `L2 ↔ L2` handoffs
(`anulus_handoff` with one-hop isolation and automatic sibling `git worktree`
creation), and a global clean-worktree gate (`ERR_DIRTY_WORKTREE`) for write
dispatches. The [example configuration](crates/anulus-core/src/config/example.toml)
shows how to declare structured ACP / Codex engines, workspace roots, and
evidence paths.

## Develop

Use `nix develop` on x86-64 Linux. Isolated ACP read-only jobs use Linux
Landlock ABI 3 or newer by default, Codex read-only jobs use protocol-level
`read-only` sandboxing, and `home_mode = "native"` passes each engine's
configured `protocol_read_only_args` / `read_only_args` alongside host
workspace locks unless `enforce_landlock = true` is set. Keep governance report
and evidence directories outside the execution checkout.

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
`target/debug/anulus-gtk --config config.toml`. The desktop app renders
structured agent sessions natively in the middle pane (streaming text,
Markdown/code/table/Mermaid blocks, collapsible thought and tool traces, inline
approvals, and cold session resume), pairs them with the workspace tree and
right-pane file preview/editor, and discovers `anulus` beside its executable or
on `PATH`. Set the optional `external_editor` array in the configuration to
pass files to an external editor, for example
`external_editor = ["editor", "--wait"]`.

The test script starts a private X11 display. Run the desktop smoke test after
building the workspace to exercise the structured chat, approvals, handoffs,
and preview flows in light and dark modes:

```sh
./tools/test-linux.sh --exec python3 -B crates/anulus-gtk/tests/desktop.py --output /tmp/anulus-desktop
```

## Use the CLI

Build with `cargo build -p anulus-cli --locked`. From a host-managed structured
session, `anulus mcp` is mounted over stdio MCP (`mcpServers` in ACP or
`config.mcp_servers` in Codex `app-server`) and uses the session environment to
connect to its private host socket. Two commands work with a local
configuration file directly:

```sh
anulus check-config config.toml
anulus stats config.toml --format markdown --workspace app/core
```

The example configuration includes optional process-local proxy rules, an
explicit `adapter` field (`agy`, `codex`, `omp`, or `generic`) with structured
`protocol` (`acp` or `codex`, inferred automatically for known adapters), and
`home_mode` (`isolated` for offline tests or `native` to inherit the user's
`$HOME` and CLI logins directly in the real project working directory without
modifying global configs). When `anulus mcp` runs outside an Anulus host (with
`ANULUS_BUS_ADDR` unset or empty), it completes MCP handshakes silently with an
empty tool list and rejects tool calls with `ERR_UNAUTHORIZED`.
