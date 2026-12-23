<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.svg">
    <img src="docs/images/hero-light.svg" alt="Anulus — Native host for orchestrating local CLI agents" width="100%">
  </picture>
</p>
<p align="center"><a href="README.zh-CN.md">简体中文</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/workspace-dark.png">
    <img src="docs/images/workspace-light.png" alt="Anulus main workbench showing the workspace tree, streaming conversation with an inline approval and native Mermaid diagram, and file tree" width="100%">
  </picture>
</p>
<p align="center"><sub>Demo workspace showing the three-pane native workbench, structured streaming turns, and a rendered Mermaid diagram.</sub></p>

Anulus is a desktop and terminal host for running multiple official CLI agents alongside local files. It keeps planning decisions, live sessions, file inspection, approvals, and execution statistics in one native interface without wrapping sessions in terminal emulators or embedded web views.

As a single-user local interactive client, Anulus launches unmodified official CLI binaries directly over their public stdio protocols (ACP and Codex `app-server`). It does not extract credentials, relay API traffic through a proxy service, or bypass provider limits and approval prompts.

## Orchestration

Anulus organizes work into three directory tiers backed by two local state files: `plan.yaml` stores human-readable goals, schedules, and decisions, while `runs/<host>.jsonl` is an append-only execution ledger sharded by hostname to avoid sync conflicts.

- **Level 1 workspace** (`level1`): Any empty folder works; used for daily conversation, global status summaries, and workflow guidance.
- **Level 2 workspace** (`level2`): One folder per domain or project storing `plan.yaml`, briefs, and run ledgers; used for planning, dispatch, and verification review.
- **Level 3 workspace** (`level3`): Points to an actual code repository or deliverable directory for execution and read-only verification.

Any workspace can run standalone manual sessions at any time. Larger tasks use the replaceable built-in [Workflow v2](workflow/README.md) suite (`L1` / `L2` / `L3` / `VERIFY`), which supports single and parallel batch dispatch, mid-execution `gap_blocked` pauses with in-place `anulus_reply`, automatic heterogeneous verification (`auto_verify`), and one-hop cross-workspace `L2 ↔ L2` handoffs. Automatic verification is enabled by default and can be skipped via Settings or `skip_auto_verify` in `config.toml` while keeping explicit manual `VERIFY` dispatches; configuration edits hot-reload in place without interrupting running sessions.

The host enforces directory read/write locks, a global clean-worktree gate (`ERR_DIRTY_WORKTREE`), dual read-only checks (engine sandbox plus host path and Git state checks), monotonic brief versions, and cycle/retry circuit breakers; `L2_HANDOFF` write dispatches automatically create a sibling `git worktree` for Git repositories, use directory write locks for non-Git directories, and can complete lightweight non-code handoffs directly. See [process.md](workflow/process.md) for the role-flow diagram and [protocol.md](workflow/protocol.md) for the full schema, state derivation, and error codes.

## Workbench

Native clients run on macOS 26.0+ (AppKit / SwiftUI) and Linux (GTK4 / libadwaita) with no WebView:

- **Workspace navigation**: Tiered workspace tree, active and historical sessions, active child session badges, parallel batch progress, and live awaiting-approval indicators.
- **Structured conversation**: Streaming Markdown, syntax-highlighted code blocks, 22 native Rust Mermaid diagram kinds (`anulus-diagram`), collapsible thought and tool traces, built-in subagent cards, live step checklists, inline tool approvals, native interactive question forms (single-select, multi-select, free text, and masked secret inputs that are never skipped by auto-approve mode), live model/thought-level switching, and cold session resume.
- **File inspector**: Directory tree with lazy expansion, Markdown and image previews, syntax-highlighted source viewing and editing, external editor launch, and file manager reveal.
- **Background retention**: Closing the window hides Anulus to the macOS menu bar or Linux system tray so active sessions continue running.

## Routing

Anulus connects to local ACP tools and native Codex `app-server` CLIs, with 13 built-in presets (Antigravity, Oh My Pi, Codex, Claude Code, OpenCode, Hermes, Pi, Gemini CLI, GitHub Copilot, Kimi CLI, Qwen Code, Goose, Kiro CLI). It discovers installed tools by read-only scanning common user directories and supports on-demand connection testing in Settings (an `initialize` handshake only, including unsaved drafts).

In `config.toml`, only two fallback routes are required by the protocol: `general` (default execution) and `verify` (default verification). Additional routes such as `fast`, `code`, `analysis`, `writing`, or custom names can be added, renamed, or removed freely, with optional `[profile_descriptions]` surfaced to `L2` inside `anulus_status`.

Verification routing skips candidates from the executor's model family whenever a known heterogeneous candidate is configured, falling back to another tool when model families are unknown. Available models and thought levels are cached passively from live sessions and can also be probed explicitly on demand. Optional process-local proxy rules match by tool (`engines`), model family (`model_families`), or model prefix (`models`).

## Statistics

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/stats-dark.png">
    <img src="docs/images/stats-light.png" alt="Anulus Statistics overview window with token composition and role share donut charts" width="100%">
  </picture>
</p>
<p align="center"><sub>Demo ledger data rendered in the standalone Statistics overview window.</sub></p>

Statistics merge `runs/*.jsonl` across hosts and deduplicate events by `event_id`. Usage totals cover both `L1` / `L2` interactive turns (recorded as `interactive_turn` when reported by the engine) and dispatched jobs across four token categories (`Input` / `Cache` / `Output` / `Reasoning`) and four role shares (`L1` / `L2` / `L3` / `Verify`). Delivery quality metrics such as first-pass rate, rework attribution, and verification outcomes exclude interactive turns.

The standalone Statistics window provides five modules: Overview, Usage, Quality, Activity, and Runs, with filters and JSON / CSV / Markdown export.

## CLI

The `anulus` binary exposes five public subcommands, and `anulus run` reuses the same host runtime, dispatch flow, approvals, interactive questions, verification, and receipt protocol as the desktop app:

| Command | Purpose |
| --- | --- |
| `anulus run <config.toml> --workspace <id>` | Start an interactive terminal session against a configured `level1` or `level2` workspace (supports `--engine`, `--profile`, `--model`, `--thought`, `--permission`, `--resume`, `--title`, `--skills-root`). |
| `anulus record <config.toml> --workspace <id> --task <task_id> --event <kind>` | Append a manual task or verification outcome to `runs/<host>.cli.jsonl` outside the host runtime (supports model, duration, report, artifact, and token options). |
| `anulus stats <config.toml>` | Merge cross-host ledgers and print aggregated statistics with `--format json\|csv\|markdown`, `--workspace <id>`, and `--host <name>`. |
| `anulus check-config <config.toml>` | Validate workspace topology, tool definitions, routing profiles, proxy rules, and path constraints. |
| `anulus mcp` | Stdio MCP server mounted automatically into managed sessions, exposing seven host tools: `anulus_dispatch`, `anulus_reply`, `anulus_report_outcome`, `anulus_record_event`, `anulus_status`, `anulus_handoff`, and `anulus_ack_receipt`. When run outside a host (`ANULUS_BUS_ADDR` unset or empty), it completes handshakes silently with an empty tool list and rejects calls with `ERR_UNAUTHORIZED`. |

## Installation

Packages for `v0.3.0` are published on [GitHub Releases](https://github.com/groundgrounder/Anulus/releases). The release pipeline builds six assets:

- `Anulus-0.3.0-arm64.dmg`
- `anulus-cli-0.3.0-arm64.tar.gz`
- `anulus-linux_0.3.0_amd64.deb`
- `anulus-linux-0.3.0-1.x86_64.rpm`
- `anulus-linux-0.3.0-x86_64-linux.tar.gz`
- `anulus-cli-0.3.0-x86_64-linux.tar.gz`

### macOS

Requires macOS 26.0 or newer on Apple silicon. Release builds use ad-hoc signing; after dragging `Anulus.app` into `/Applications`, clear the quarantine attribute on first launch:

```sh
xattr -dr com.apple.quarantine /Applications/Anulus.app
```

### Linux

Prebuilt packages target `x86_64` on Debian 13+ / Fedora 43+ / NixOS. With Nix flakes enabled, run or install directly:

```sh
nix run github:groundgrounder/Anulus
nix profile add github:groundgrounder/Anulus
```

### Configuration

Create an empty folder and set it as the level 1 workspace via the Settings UI or a minimal `config.toml` containing only `[level1]`, then start a standalone session in any workspace. To learn the built-in workflow or set up a first project, open a session in the **level 1 workspace** and ask the agent to explain usage from the bundled specs or initialize a level 2 project directory and `plan.yaml`.

Save a minimal `config.toml`. For full options including `adapter`, `protocol_read_only_args`, `[profile_descriptions]`, `[[family_rules]]`, and `[proxy]`, see [example.toml](crates/anulus-core/src/config/example.toml):

```toml
home_mode = "native"
evidence_root = "~/artifacts"

[level1]
id = "root"
path = "~/work"

[[level2]]
id = "app/core"
path = "~/work/app"

[[level3]]
id = "app/core/repo"
path = "~/code/app"
level2 = "app/core"

[engines.codex]
program = "codex"
protocol = "codex"
protocol_args = ["app-server", "--stdio"]
default_family = "openai"

[profiles]
general = [{ engine = "codex" }]
verify = [{ engine = "codex" }]
```

Validate the configuration and start either the terminal or desktop host:

```sh
anulus check-config config.toml
anulus run config.toml --workspace app/core
```

<details>
<summary>Build from source</summary>

```sh
# Linux (inside nix develop on x86_64-linux)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
./tools/test-linux.sh
cargo build --workspace --locked

# macOS (Apple silicon)
./tools/test-macos.sh
./tools/build-macos-app.sh --release

# Public repository check
python3 -B tools/check-public-tree.py
```

</details>

## License

Anulus is licensed under the GNU AGPL-3.0-only license; see [LICENSE](LICENSE). Contributions are accepted under AGPL-3.0-only without a CLA.

The name comes from Christiaan Huygens's 1659 Latin description of Saturn's ring, *Annulo cingitur, tenui, plano, nusquam cohaerente* ("It is surrounded by a thin, flat ring, nowhere touching").
