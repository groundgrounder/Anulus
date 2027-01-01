<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-zh-dark.svg">
    <img src="docs/images/hero-zh-light.svg" alt="Anulus — 面向本机 CLI Agent 的原生多工具编排宿主" width="100%">
  </picture>
</p>
<p align="center"><sub><i>Annulo cingitur, tenui, plano, nusquam cohaerente.</i>（「它被一道薄而平、处处不相接触的环所围绕。」— 惠更斯，1659）</sub></p>
<p align="center"><a href="README.md">English</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/workspace-zh-dark.png">
    <img src="docs/images/workspace-zh-light.png" alt="Anulus 主工作台，展示三级工作区树、带行内审批与原生 Mermaid 图表的流式对话，以及文件树" width="100%">
  </picture>
</p>
<p align="center"><sub>演示工作区：三栏原生工作台、结构化流式对话和原生 Mermaid 图表渲染。</sub></p>

Anulus 是一个面向本机 CLI Agent 的原生桌面与终端宿主（支持 macOS 26.0+ 和 Linux）。它将对话会话、文件浏览、交互审批、规划决策和运行统计集中到原生界面中，无需把会话放入终端模拟器或嵌入式 WebView。

作为本机单用户交互客户端，Anulus 通过公开的 stdio 协议（ACP 和 Codex `app-server`）直接运行本机已安装并登录的未修改官方 CLI 可执行文件。程序不提取凭据，不代理转发 API 流量，也不绕过服务限额或审批提示。

## 快速开始

按以下 4 步即可发出第一条消息：

1. **准备一个 CLI 工具**。 Anulus 本身不内置模型或 API 密钥。请先在终端安装并登录至少一个支持的官方 CLI 工具（例如 Codex、Claude Code / `claude-agent-acp`、OpenCode 或 Gemini CLI）。

2. **安装 Anulus**。 公开版本 `v0.5.2` 的安装包发布于 [GitHub Releases](https://github.com/groundgrounder/Anulus/releases)，共包含 6 个产物文件：
   - `Anulus-0.5.2-arm64.dmg`
   - `anulus-cli-0.5.2-arm64.tar.gz`
   - `anulus-linux_0.5.2_amd64.deb`
   - `anulus-linux-0.5.2-1.x86_64.rpm`
   - `anulus-linux-0.5.2-x86_64-linux.tar.gz`
   - `anulus-cli-0.5.2-x86_64-linux.tar.gz`

   **macOS**（要求 macOS 26.0+ 及 Apple 芯片）发布包采用 ad-hoc 签名；将 `Anulus.app` 拖入 `/Applications` 后，首次启动前执行以下命令放行：

   ```sh
   xattr -dr com.apple.quarantine /Applications/Anulus.app
   ```

   **Linux**（`x86_64`，Debian 13+ / Fedora 43+ / NixOS）除安装上述发布包外，启用 Nix flakes 后也可直接运行或安装：

   ```sh
   nix run github:groundgrounder/Anulus
   nix profile add github:groundgrounder/Anulus
   ```

3. **首次启动并添加工具（图形界面）**。 若 `~/.config/anulus/config.toml` 尚不存在，启动 Anulus 会直接进入欢迎引导页（也可通过 `--config` 或 `$XDG_CONFIG_HOME/anulus/config.toml` 指定其他路径，macOS 同时支持 `ANULUS_CONFIG`）。选择或保留默认工作目录（`~/anulus-workspace`），点击 **「开始使用」**；应用会自动写入包含 `home_mode = "native"`（继承本机现有 CLI 登录态）和 `[level1]` 的默认 `~/.config/anulus/config.toml`，就地重载宿主并自动打开 **「设置 → 工具」**。从 **「本机已安装」** 列表直接添加已检测到的工具（或点击 `+` 从 13 项内置预设中选择），点击 **「测试连接」** 确认启动 `initialize` 握手后，点击 **「保存」** 即时热生效。

4. **发出第一条消息**。 回到主窗口点击 **「新建会话」**，选定工作区和工具即可开始对话，在文件预览区查看或编辑文件，并处理行内审批与提问。日常单会话无需配置三层工作区；需要多项目规划、任务派发和独立验收时，再到 **「设置 → 工作区」** 和 **「设置 → 路由」** 添加二级/三级目录与 `general` / `verify` 路由，或在一级工作区新建会话，让 Agent 结合内置 [Workflow v2](workflow/README.md) 引导初始化项目目录与 `plan.yaml`。

<details>
<summary>终端 / 手动配置（可选）</summary>

保存一份最小 `~/.config/anulus/config.toml`：

```toml
home_mode = "native"
[level1]
id = "root"
path = "~/anulus-workspace"
```

校验配置并启动终端会话：

```sh
anulus check-config ~/.config/anulus/config.toml
anulus tui ~/.config/anulus/config.toml
anulus run ~/.config/anulus/config.toml --workspace root
```

完整配置项（含 `[[level2]]`、`[[level3]]`、`[engines.*]`、`[profiles]`、`adapter`、`protocol_read_only_args`、`[profile_descriptions]`、`[[family_rules]]`、`[proxy]`、`[host]` 和 `[tui]`）见 [example.toml](crates/anulus-core/src/config/example.toml)。

</details>

<details>
<summary>从源码构建</summary>

```sh
# Linux（x86_64-linux 的 nix develop 环境）
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
./tools/test-linux.sh
cargo build --workspace --locked

# macOS（Apple 芯片）
./tools/test-macos.sh
./tools/build-macos-app.sh --release

# 公开仓库检查
python3 -B tools/check-public-tree.py
```

</details>

## 工作台

macOS 26.0+（AppKit / SwiftUI）和 Linux（GTK4 / libadwaita）均提供原生桌面客户端，同时内置纯 Rust 全屏终端工作台 `anulus tui`，无 WebView：

- **工作区导航**：呈现三层工作区树、活跃会话、历史会话、活跃子会话计数、并行批进度和待确认状态灯。
- **结构化对话**：流式渲染 Markdown、语法高亮代码块、22 类原生 Rust Mermaid 图表（`anulus-diagram`）、可折叠思考和工具轨迹、内置子代理卡片、实时步骤清单、行内审批、原生交互提问表单（单选、多选、自由输入与密码掩码，不受自动放行模式跳过）、模型和思考档位切换，以及冷恢复。
- **文件预览**：提供延迟展开的目录树、Markdown 和图片预览、语法高亮源码阅读/编辑，并支持外部编辑器打开和文件管理器定位。
- **终端工作台**：内置纯 Rust 全屏客户端（`anulus tui`），采用无四面闭合框线的三断点自适应布局，内置 10 套明暗预设、`ansi` 16 色和 Helix 风格 `themes/*.toml` 自定义主题，固定默认英文界面并支持 `English / 简体中文` 切换；支持 Kitty `U+10EEEE` 2× Mermaid 内联图形与纯字符 SSH 回退、目录树、语法高亮预览、轻量源码编辑以及 `$VISUAL` / `$EDITOR` 挂起恢复，并提供快速跳转、运行统计、设置弹层和可选 Vim 键位。
- **共享宿主同步**：桌面端和 `anulus tui` 默认通过按需自动拉起的本机单实例共享宿主守护进程（`anulus daemon`）实时共享活跃会话、流式增量、行内审批和交互提问表单。关闭主窗口会将桌面端隐藏到 macOS 菜单栏或 Linux 系统托盘，关闭或分离任一端默认保持活跃会话继续运行。

## 编排机制

任意工作区都可以随时开启手动单会话；复杂任务再启用三层工作区与内置可替换的 [Workflow v2](workflow/README.md) 套件（`L1` / `L2` / `L3` / `VERIFY`）。宿主持久维护两份本地状态文件：`plan.yaml` 保存目标、排期和决策，`runs/<host>.jsonl` 是按主机名分片的只追加账本，避免多机同步冲突。

- **一级工作区**（`level1`）：新建一个空文件夹即可，用于日常对话、全局状态汇总和工作流引导。
- **二级工作区**（`level2`）：按领域或项目建立，存放 `plan.yaml`、任务书和运行账本，用于方案讨论、派发和验收。
- **三级工作区**（`level3`）：指向实际代码仓库或成品目录，供执行和只读验收使用。

Workflow v2 支持单发和并行批派发、执行中途 `gap_blocked` 暂停及 `anulus_reply` 原位回复、自动独立异构验收（`auto_verify`），以及跨工作区单跳 `L2 ↔ L2` 交接。自动独立验收默认开启，可在设置或 `config.toml` 中开启 `skip_auto_verify` 按需跳过，并保留显式手动派发 `VERIFY`；配置修改后支持就地热重载，不中断运行中会话。

宿主强制执行目录读写锁、全局脏工作树门禁（`ERR_DIRTY_WORKTREE`）、只读双重约束（工具沙盒加宿主路径和 Git 状态校验）、任务书版本单调递增，以及环路和重试熔断；`L2_HANDOFF` 写派发对 Git 仓库自动创建同级 `git worktree`，对非 Git 目录改用目录写锁，并支持非代码轻量交接直接办结。角色流转图见 [process.md](workflow/process.md)，完整契约、状态派生和错误码见 [protocol.md](workflow/protocol.md)。

## 模型路由

Anulus 接入本机 ACP 工具和原生 Codex `app-server`，内置 13 项主流预设（Antigravity、Oh My Pi、Codex、Claude Code、OpenCode、Hermes、Pi、Gemini CLI、GitHub Copilot、Kimi CLI、Qwen Code、Goose、Kiro CLI），支持只读扫描常见用户目录自动发现，并可在设置中按需测试连接（仅执行 `initialize` 握手，支持未保存草稿）。

协议在 `config.toml` 中仅要求两条必选兜底路由：`general`（默认执行）和 `verify`（默认验收）。其余专项路由（如 `fast`、`code`、`analysis`、`writing` 或自定义名称）均可自由增删改名，并可通过可选的 `[profile_descriptions]` 在 `anulus_status` 中供 `L2` 选型参考。

验收路由会跳过执行方同模型家族的候选；当执行方模型家族未知时，回退为跨工具选择。可用模型和思考档位来自会话被动缓存，也支持手动按需探测。可选的进程级代理规则支持按工具（`engines`）、模型家族（`model_families`）或模型前缀（`models`）匹配。

## 运行统计

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/stats-zh-dark.png">
    <img src="docs/images/stats-zh-light.png" alt="Anulus 运行统计总览窗口，展示 Token 构成和角色占比环形饼图" width="100%">
  </picture>
</p>
<p align="center"><sub>演示账本数据：独立统计窗口的总览页面。</sub></p>

统计模块跨主机合并 `runs/*.jsonl` 并按 `event_id` 去重。用量汇总同时覆盖 `L1` / `L2` 交互回合（工具上报真实用量时自动记为 `interactive_turn`）和派发作业，按四项 Token 构成（`输入` / `缓存` / `输出` / `推理`）和四项角色占比（`一级` / `二级` / `三级` / `验收`）呈现。一次通过率、返工归因和验收去向等交付质量指标则排除日常交互对话。

独立统计窗口包含五个模块：总览、用量、质量、节律、明细，并支持多维筛选以及 JSON / CSV / Markdown 导出。

## 命令行

`anulus` 二进制提供 7 个公开子命令；`anulus tui` 和 `anulus run` 均与桌面端复用同一套宿主运行时、派发、审批、交互提问、验收和回执协议：

| 命令 | 用途 |
| --- | --- |
| `anulus tui [config.toml]` | 启动全屏终端工作台，支持 `--lang <en\|zh>`、`--theme <name\|ansi\|path.toml>`、`--keymap <default\|vim>`、`--proto <auto\|kitty_unicode\|ascii>`、`--no-mouse`、`--standalone`、`--workspace <id>`、`--session <id>`、`--skills-root <dir>` 和 `--dump-frame <COLS>x<ROWS>`。 |
| `anulus daemon <serve\|status\|stop> [config.toml]` | 管理本机单实例共享宿主守护进程：`serve` 负责启动服务（支持 `--data-dir`、`--home-dir`、`--host-id`、`--skills-root`、`--path-env`、`--idle-timeout-ms`），`status` 和 `stop` 负责状态查询和停止（支持 `--data-dir`、`--home-dir`、`--json`）。 |
| `anulus run <config.toml> --workspace <id>` | 针对已配置的 `level1` 或 `level2` 工作区启动交互式终端会话，支持 `--engine`、`--profile`、`--model`、`--thought`、`--permission`、`--resume`、`--title` 和 `--skills-root`。 |
| `anulus record <config.toml> --workspace <id> --task <task_id> --event <kind>` | 在宿主之外手动将任务或验收结果追加到 `runs/<host>.cli.jsonl`，支持模型、耗时、报告、产物版本和 Token 选项。 |
| `anulus stats <config.toml>` | 合并跨主机账本并输出聚合统计，支持 `--format json\|csv\|markdown`、`--workspace <id>` 和 `--host <name>`。 |
| `anulus check-config <config.toml>` | 校验工作区拓扑、工具定义、模型路由、代理规则和路径约束。 |
| `anulus mcp` | 由宿主自动挂载的 stdio MCP 服务，暴露 7 个工具：`anulus_dispatch`、`anulus_reply`、`anulus_report_outcome`、`anulus_record_event`、`anulus_status`、`anulus_handoff` 和 `anulus_ack_receipt`。在宿主之外独立运行（未设置或空置 `ANULUS_BUS_ADDR`）时，程序进入静默模式，正常完成握手并返回空工具列表，工具调用则返回 `ERR_UNAUTHORIZED`。 |

## 许可证

Anulus 采用 GNU AGPL-3.0-only 许可证，详见 [LICENSE](LICENSE)。外部贡献按 AGPL-3.0-only 接收，无需签署 CLA。
