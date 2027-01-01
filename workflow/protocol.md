# Anulus × Workflow v2 双通道协议契约

> **状态：正式版（`v2.0.0` · 纯结构化协议 ACP / Codex app-server 与原生对话界面）**。本文件是工作流 v2 与 `anulus-core` 之间的唯一接口规范，随 Anulus 仓库同版本演进。

## 1. 双通道与双面分工

派发子作业使用宿主提供的专属 `$TMPDIR`。一次性文件、复现沙盒与只读临时 `CARGO_TARGET_DIR` 放在此目录。结单前将需留存证据写入 `ANULUS_EVIDENCE_DIR` 并清理本次创建的临时路径；`gap_blocked` 挂起期间可留存缓存供恢复。不得删除其他作业或宿主创建的 `/tmp/` 路径，包括 `anulus-bus-*` 与 `anulus-pasted-images/`。宿主在子进程退出且作业进入终态后回收派发目录。

### 两种运行模式

- **宿主模式**。通过 `Anulus.app` 或 `anulus run <config.toml> --workspace <id>` 启动本机交互会话。两种入口共用角色、派发、审批、验收和回执协议。终端以 `y` 或 `n` 回答审批，`/status` 查看作业、锁与未送达回执，`/cancel` 取消当前回合，`/dismiss <receipt_id>` 标记本区回执已处理，`/quit`、`/exit` 或 EOF 关闭宿主及其会话。`--resume <session_id>` 恢复同一数据目录中的会话。
- **纯终端模式**。在宿主之外手动执行任务和验收，用 `anulus record <config.toml> --workspace <id> --task <task_id> --event <kind>` 记录已知的结果。可显式补充模型、版本、报告、耗时和用量等字段，完整选项见 `anulus record --help`。事件追加到工作区的 `runs/<host>.cli.jsonl`，由 `anulus stats` 与宿主分片合并并按 `event_id` 去重。纯终端模式不启动引擎、总线或验收会话。

- **通道 A · 结构化会话与交互**。宿主统一经 `anulus-agent` 通过无伪终端（zero-PTY）有界 stdio JSON-RPC 与引擎交互，支持 `protocol = "acp"`（ACP）与 `protocol = "codex"`（Codex `app-server`）两种协议（已知 `agy`/`omp` 自动推断 `acp`，`codex` 自动推断 `codex`，`generic` 须显式声明 `protocol`），收发结构化回合、流式正文/思考/工具事件、原生审批请求与退出结果，并在桌面端原生对话界面中呈现。
- **通道 B · 内置 MCP / 本地 IPC**。Agent 通过 MCP 单发、并行派发、热答复和结单。结构化会话通过 ACP `mcpServers` 或 Codex `config.mcp_servers` 挂载 `anulus mcp` 并连接宿主私有 `unix://` 本地套接字总线。宿主不将 `ANULUS_SESSION_TOKEN` 写入引擎主进程环境变量或持久化配置文件，仅经会话级内存 MCP stdio 配置转交 `anulus mcp` 子进程。
- **状态双面分离**：
  - **`plan.yaml`（规划与决策面）**：由人与 L2 维护，只存目标、排期、处置、`decision_log` 与 `open_questions`。多项目二级工作区除根级 `plan.yaml` 外，亦自动扫描相对深度 1–2 层非隐藏普通子目录中的 `<subproject>/plan.yaml`（跳过目录符号链接与 `prompts`/`reports`/`handoffs`/`runs`/`evidence`/`codex`/`archive`/`node_modules`/`target`/`build`/`dist`/`vendor` 等非项目目录）；解析采用宽容模式并提取 1-based 行号供桌面端定位。
  - **`runs/<host>.jsonl`（运行与审计账本）**：由 `anulus-core` 只追加写入，按主机名分片避免多机文件同步冲突；记录全部派发、并行批、热答复、交付、验收、人工签收与轻量完结事件。读取侧自动只读合并已发现子目录下既有的 `<subproject>/runs/*.jsonl`（跳过符号链接目录，按 `event_id` 去重），新事件仍统一追加至工作区根级配置模板（`runs/<host>.jsonl`）。
  - **多项目子目录产物路径**：`anulus_dispatch` 在默认 `<configured_dir>/<file>.<ext>` 外，亦允许 1–3 段非隐藏普通相对子项目前缀（如 `alpha/prompts/TASK-01-v1.md`、`beta/codex/prompts/TASK-01-v1.md`），未显式传入 `report_path` 时自动派生至同子项目 `reports/`（`VERIFY` 亦继承 `parent.report_path` 的子项目前缀）；`anulus_handoff` 允许 `handoffs/*.md` 及 1–2 段非隐藏普通子项目前缀下的 `<subproject>/handoffs/*.md`。所有路径仍严禁 `..`、根级直写、非普通文件及任何符号链接重定向/逃逸。

## 2. 宿主注入环境变量

Anulus 仅通过会话级内存 MCP stdio 配置向 `anulus mcp` 子进程注入身份与路径（严禁将 `ANULUS_SESSION_TOKEN` 等任何会话密钥写入引擎主进程环境变量或持久配置文件；在 `home_mode = "native"` 真实桌面模式下直接继承用户 `$HOME`、登录态与真实项目工作目录 `execution_cwd`，不复制认证文件、不挂接 Keyring 代理、不改换项目 `cwd`）。跨引擎默认经共享 stdio MCP 桥接（`anulus mcp`）连接宿主私有 Unix domain socket 总线；服务端以已登记的 `(session_id, role, workspace, token)` 四元组做常数时间联合鉴权，不信任客户端自报字段。当用户在 Anulus 外部独立运行 CLI（未设置或空置 `ANULUS_BUS_ADDR`）时，`anulus mcp` 自动进入外部静默模式：`initialize` 与 `ping` 正常握手，**`tools/list` 返回空列表 `{"tools": []}`**，`tools/call` 仍返回 `ERR_UNAUTHORIZED`。

| 变量名 | 适用角色 | 示例 / 说明 |
|---|---|---|
| `ANULUS_BUS_ADDR` | 全部 | `unix:///run/user/1000/anulus.sock`（仅 `unix://` 绝对路径本地套接字，父目录 `0700`、socket `0600`）；未设置或空置时 `anulus mcp` 进入外部静默模式（`tools/list` 返空数组） |
| `ANULUS_SESSION_ID` | 全部 | `sess_01jf...`；宿主登记的当前会话唯一 ID（底层 CLI 引擎自身会话 ID 另记为 `engine_session_id`） |
| `ANULUS_SESSION_TOKEN` | 全部 | 每会话独立生成的 256-bit 随机十六进制凭证（64 hex chars），随会话退出撤销；**严禁写入引擎主进程环境、持久配置、提示词、日志或运行账本** |
| `ANULUS_ROLE` | 全部 | `L1` \| `L2_INTERACTIVE` \| `L2_HANDOFF` \| `L3` \| `VERIFY` |
| `ANULUS_WORKSPACE` | 全部 | `app/core`；当前绑定的逻辑工作区/项目标识 |
| `ANULUS_ACCESS_MODE` | 全部 | `write` \| `read_only`；当前会话的写入范围（`VERIFY` 恒为 `read_only`） |
| `ANULUS_EXECUTION_CWD` | 全部 | 当前会话绑定执行目录的绝对路径 |
| `ANULUS_MCP_PROGRAM` | 全部 | 宿主挂载 `anulus mcp` 子进程时使用的 `anulus` 可执行文件路径 |
| `ANULUS_JOB_ID` | `L2_HANDOFF` / `L3` / `VERIFY` | `job_01jf...`；被派发作业 ID（顶层交互会话或手动新建会话为空） |
| `ANULUS_BATCH_ID` | `L3` / `VERIFY` | `batch_01jf...`；并行复数派发时的批次分组 ID（单发为空） |
| `ANULUS_CALL_CHAIN` | 全部 | `["docs/site","app/core"]`；只读调用链快照 |
| `ANULUS_SKILL_PATH` | 全部 | 宿主按角色直指的 `SKILL.md` 源路径（消除工作区副本漂移） |
| `ANULUS_BRIEF_PATH` | `L3` / `VERIFY` | 本次任务书路径（如 `prompts/TASK-01-v1.md`） |
| `ANULUS_REPORT_PATH` | `L3` / `VERIFY` | L3 交付报告路径（`L3` 写入、`VERIFY` 只读） |
| `ANULUS_VERIFY_REPORT_PATH` | `VERIFY` | 验收记录路径（`VERIFY` 写入，如 `reports/TASK-01-v1-verify.md` 或配置模板） |
| `ANULUS_EVIDENCE_DIR` | `L3` / `VERIFY` | 本次重型证据目录（由用户 `config.toml` 的 `evidence_dir_template` 展开，支持将二进制大产物分流到独立目录） |
| `ANULUS_HANDOFF_PATH` | `L2_HANDOFF` | 发起方现象报告的只读绝对路径（位于发起方 `handoffs/*.md`；宿主与目标方均严禁改写原件） |
| `ANULUS_HANDOFF_KIND` | `L2_HANDOFF` | `bug_report` \| `delivery_request`；跨区转交类型 |
| `ANULUS_HANDOFF_ORIGIN` | `L2_HANDOFF` | 发起方二级工作区逻辑 ID |

## 3. 角色权限矩阵（宿主硬执行）

| `ANULUS_ROLE` | `anulus_dispatch` | `anulus_reply` | `anulus_record_event` | `anulus_handoff` | `anulus_report_outcome` | `anulus_status` | `anulus_ack_receipt` | `anulus_open_session` |
|---|---|---|---|---|---|---|---|---|
| `L1` | **拒绝** | **拒绝** | **拒绝** | **拒绝** | **拒绝** | 允许（全局只读，含活跃作业与锁占用） | 拒绝 | 允许（前台唤起本机或已配置 peer 的 `L2_INTERACTIVE`） |
| `L2_INTERACTIVE` | 允许（本线单发/并行复数 `L3`、`VERIFY`） | 允许（本线挂起 L3） | 允许（本线轻量/签收） | 允许（他区 `L2_HANDOFF`） | 不适用 | 允许（含己方出站 Handoff） | 允许（本工作区） | **拒绝** |
| `L2_HANDOFF` | 允许（本线，Git 仓双轨强制 worktree、非 Git `level3` 写锁保护 + 返工与总写派发轮次护栏） | 允许（开工前或执行中途缺口，受轮次护栏约束） | 允许（**仅限 `light_done`**；拒绝 `human_signed_off` / `manual_override`） | **拒绝**（最多 1 跳） | **必需**（原路回执发起方） | 允许 | 拒绝 | **拒绝** |
| `L3` | 拒绝 | 拒绝 | 拒绝 | 拒绝 | **必需**（回复派发方） | 允许（仅本作业） | 拒绝 | **拒绝** |
| `VERIFY` | 拒绝 | 拒绝 | 拒绝 | 拒绝 | **必需**（回复派发方） | 允许（仅本作业） | 拒绝 | **拒绝** |

> **L1 文件访问与前台接力说明**：L1 定位为日常总管，可在工作区文件系统中直接读写二三级工作区文件；动手前应调用 `anulus_status` 查看当前活跃作业与目录锁占用，避开正在施工的目录。协议层仍严禁任何 `L3`/`VERIFY`/`L2_HANDOFF` 调度或派发调用，仅允许在用户明确要求或确认进入某业务线时调用 `anulus_open_session` 开启普通前台 `L2_INTERACTIVE` 会话。

## 4. 逻辑模型画像、可选用途说明与性价比异构验收链（`profile`）

本地 `config.toml` 的 `[profiles]` 将语义画像映射到有序候选链 `{ engine, model?, model_family?, thought_level? }`。留空 `model` 会跟随引擎默认模型，也可用 `model_override` 临时指定模型 ID。`model_family` 可显式指定，也可按前缀规则或引擎默认值推断。`thought_level` 可选，使用引擎的思考强度 ID。

可选顶层表 `[profile_descriptions]` 为路由提供单行用途说明（`<profile> = "说明"`，首尾裁剪、严禁换行且不超过 280 字符；空串忽略，全空时不写出该表）。仅 `general`（默认执行）与 `verify`（默认验收）是协议级必选兜底路由。`fast`、`code`、`writing`、`analysis` 与自定义路由可由用户自由增删改。非叶角色调用 `anulus_status` 时，宿主返回经脱敏的 `profile_descriptions`：已配置路由优先输出自定义说明，未自定义时回落已知路由的默认说明；未配置说明仅保留 `general` 与 `verify`；字段同步纳入状态帧预算裁剪保护。

| `profile` | 默认适用场景 |
|---|---|
| `fast` | 边界清晰的局部小改（1–4 文件）、文案配置调整与定向小返工 |
| `general` | 日常默认主力：常规开发、UI/多模态任务、跨领域事务与兜底 |
| `code` | 高难度代码实现：复杂跨模块开发、重度重构、疑难调试与完整回归 |
| `writing` | 长文起草、方案文档、编辑与文风润色 |
| `analysis` | 高难度只读分析与审计：复杂架构设计与疑难根因定位（不用于写代码） |
| `verify` | 独立异构只读验收 |

默认选型遵循“日常主力 + 轻活下放 + 难活升级”：`general` 作为日常默认主力（含常规开发、UI/多模态任务、跨领域事务与兜底）；边界清晰的局部小改（1–4 文件）与定向小返工优先下放 `fast`；高难度跨模块开发、重度重构、疑难调试与完整回归升级 `code`；高难度架构设计、疑难根因定位与深度只读审计升级 `analysis`（不用于写代码）；长文起草、方案文档与文风润色走 `writing`。实际派发仍以 `anulus_status` 返回的本机 `available_stacks` 与 `profile_descriptions` 为准。

宿主先查找同名配置。执行画像兼容 `fast` ↔ `cheap`、`general` ↔ `default`、`code` ↔ `code_strict`，以及 `analysis` ↔ `deep` ↔ `hardcore`。三种分析名称缺配时依次尝试另外两种名称、`general` 与 `default`。其他已知执行画像缺配时尝试 `general`，再尝试 `default`。L2 依据 `anulus_status` 返回的 `available_stacks` 与 `profile_descriptions` 选路。

验收默认用 `verify`。严格任务配置了 `verify_strict` 时沿用该档，标准任务配置了 `verify_standard` 时沿用该档。`verify` 缺配时依次查找 `verify_cross` 和 `verify_standard`。`verify_cross` 缺配时查找 `verify`，`verify_standard` 和 `verify_strict` 缺配时依次查找 `verify` 和 `verify_cross`。

**执行路由与验收路由的候选选型差异**：
- **执行路由**（`L3` 等执行会话）：默认选用候选链中的**首位有效候选**（仅在配置无效或引用引擎缺失时顺延检查后续项，不会因运行时额度耗尽自动故障切换）。
- **验收路由**（`VERIFY` 独立验收）：按候选顺序跳过与 L3 同模型家族的条目，L3 家族已知时优先选择链中首个已知且不同家族的候选，随后才尝试首个家族未知且引擎不同的候选；L3 家族未知时选择首个不同引擎的候选。调用方可用 `stack_override` 提供有序候选链。

## 5. 运行账本格式与多口径自动统计（`runs/<host>.jsonl`）

每行一条不可变 JSON 事件，默认位于项目治理目录 `runs/<host>.jsonl`（路径模板在 `config.toml` 可配）。读取侧由程序自动合并所有工作区的 `runs/*.jsonl`、按 `event_id` 去重并按 `ts` 排序，基于单一事实账本支持多维度切片聚合与导出（JSON / CSV / Markdown，不再由 L1 人工翻日志统计）：

- **按 `model_family`（默认总览）**：跨小版本连续统计不碎片化，可展开下钻各真实 `model` 版本明细以定位新版本退步；
- **按 `model`（真实模型名称）**：精准对比具体版本或双盲试跑表现；
- **按 `engine`（工具）**：观察各 CLI 工具层的耗时、返工与环境异常比例；
- **按 `profile` / `workspace`**：辅助评估并调优本地 `config.toml` 路由链。

```json
{
  "ts": "2026-12-15T10:30:00+08:00",
  "event_id": "evt_01jf...",
  "host": "workstation-a",
  "task_id": "CORE-01",
  "job_id": "job_01jf...",
  "batch_id": null,
  "parent_job_id": null,
  "session_id": "sess_01jf...",
  "engine_session_id": "01a27064-...",
  "role": "VERIFY",
  "access_mode": "read_only",
  "brief_version": "v1",
  "event": "verify_passed",
  "engine": "engine-b",
  "model": "model-id-example",
  "model_family": "family-b",
  "profile": "verify",
  "artifact_version": "a1b2c3d",
  "report_path": "reports/CORE-01-v1-verify.md",
  "reason_code": "ok",
  "duration_sec": 74,
  "exit_code": 0,
  "signal": null,
  "usage": {
    "input_tokens": null,
    "output_tokens": null,
    "cache_read_tokens": null,
    "cache_write_tokens": null,
    "reasoning_tokens": null,
    "cost_usd": null,
    "cost_estimated": false
  },
  "summary": "A1–A6 独立复验全部通过"
}
```
> 底层可观测性口径：`model`、`engine_session_id` 与 `usage` 一律由结构化协议适配器从真实回合事件流中提取（缺失时置 `null`，严禁根据请求参数、展示名、环境变量或 provider 猜测填充）；`usage` 保留缓存读写与推理 token 原始细项（JSON / CSV / Markdown 统计导出均包含 `cache_write_tokens` 列，且 CSV 导出自动中和公式前导符），并将引擎估算费用（`cost_estimated: true`）与真实账单区分记录，不影响核心耗时与返工质量统计。

**事件类型 `event`**：`dispatched` | `replied` | `aborted` | `delivered` | `gap_blocked` | `external_blocked` | `verify_started` | `verify_passed` | `verify_rework` | `needs_human` | `human_signed_off` | `light_done` | `manual_override` | `handoff_started` | `handoff_delivered` | `handoff_escalated` | `failed` | `interactive_turn`。

宿主在 `L1` 或 `L2_INTERACTIVE` 会话的回合结束时自动追加 `interactive_turn`，条件是引擎上报了真实的回合用量。每条事件独立计入 Token、费用、耗时、角色占比、节律和明细。`task_id` 取会话 ID，`job_id`、`profile` 和 `summary` 留空。任务派生状态、派发运行数和质量指标均跳过此事件。该事件只接受宿主自动记录。

**任务派生状态**（结合 `runs/*.jsonl` 最新事件与当前活跃结构化会话）：
- 无事件 → `待执行`
- `dispatched` / `replied` / `verify_started`（未结单）→ `执行中`（若存在原生待决审批请求则叠加「待确认」状态灯）
- `delivered`（尚未启动或完成验收）→ `待验收`
- `verify_rework` → `返工`
- `needs_human` → `待人工签收`（客观标记无法自动验证项，不强制中断 L2 推进）
- `gap_blocked` / `external_blocked` / `aborted` / `failed` → `受阻`
- `verify_passed` / `human_signed_off` / `light_done` / `manual_override` → `已完成`

**离线可读轻抬头**：宿主在派发校验任务书、或收到带 `report_path` 的结单回执时，若该文件首行尚未包含抬头，自动在顶部补齐一行：
```text
# 任务书
> {task_id} · {brief_version} · {tier} · {YYYY-MM-DD}
# 交付报告 / 验收记录
> {task_id} · {brief_version} · {artifact_version} · {YYYY-MM-DD} · {status}
```

## 6. MCP 工具接口

接入宿主总线时，`initialize.instructions` 按角色提供会话契约与规范路径，`tools/list` 的工具与参数描述保留关键约束。上下文压缩后，通过 `anulus_status.caller.skill_path` 找回 `ANULUS_SKILL_PATH` 并重读角色规范。外部静默模式省略 `instructions`，工具列表为空。

### 6.1 `anulus_dispatch`（支持单发与并行复数派发）

由 `L2_INTERACTIVE` 或 `L2_HANDOFF` 调用，拉起纯净 `L3` 或 `VERIFY` 结构化会话。是否直接启动还是先弹出确认条由用户设置开关决定（默认直接启动）。

直接启动和审批派发均先检查任务书，验证通过后才建 worktree、加锁、写账本或排队审批。宿主要求现有 UTF-8 常规文件，忽略开头的轻抬头与空白行后须有正文。只有标题视为空正文。初始 `L3` 须包含范围、交付物或可改白名单，以及可核验的验收要素。返工 `L3` 须包含差距、复现或修复要素，以及重验、验收或继承要素。`VERIFY` 只检查文件与正文。结构门禁识别中英文关键词，不要求固定标题。失败返回 `ERR_INVALID_ARGUMENT`，列出缺项并附调用方的规范路径。

**输入参数**：
```json
{
  "role": "L3 | VERIFY",
  "task_id": "CORE-01",
  "brief_version": "v1",
  "tier": "standard | strict",
  "brief_path": "prompts/CORE-01-v1.md",
  "report_path": "reports/CORE-01-v1.md",
  "execution_cwd": "../repos/app-core-task-01",
  "target_workspace": "app/core",
  "access_mode": "write | read_only",
  "profile": "code",
  "stack_override": [],
  "model_override": null,
  "proxy_override": "follow_rules",
  "kind": "initial | rework | verify",
  "auto_verify": true,
  "verify_profile": "verify",
  "batch_id": null,
  "notify_mode": "each | on_batch_complete",
  "parent_job_id": null,
  "target_host": null,
  "verify_host": null,
  "summary": "实现配置加载、结构化会话与运行账本"
}
```
- `target_host` 与 `verify_host`：均可选。省略 `target_host` 或等于本机 `host_id` 时走本机派发；指定已配置 `[peers.<id>]` 时走 Daemon-to-Daemon 跨机派发（先完成全部本地护栏与脏工作树校验，再按 `repo_id` 经增量 `git bundle` 同步至目标机隔离 worktree；写仓 `L3` 的新提交回流为本地 `refs/heads/remote/<task_id>-<brief_version>` 分支，绝不覆写既有分支、绝不修改 `main`、绝不执行 `git push`）。`auto_verify=true` 时默认在同一 `target_host` 衔接异构 `VERIFY`，可通过 `verify_host` 显式覆盖验收主机。
- `target_workspace`：可选，用于存在多个或嵌套 `level3` 工作区时显式指定目标逻辑工作区 ID；`report_path` 可显式指定符合目录与后缀约束的报告路径；`parent_job_id` 可选，供手动 `VERIFY` 绑定到指定 L3 交付作业。
- `model_override`、`stack_override` 与 `proxy_override`：`model_override` 临时覆写所选路由的模型 ID（用于 `VERIFY` 时仍先应用覆写再做异构校验）；`stack_override` 提供有序候选链 `{ engine, model?, model_family?, thought_level? }`，ACP 会在引擎提供对应档位时应用 `thought_level`，Codex 会将其作为 `turn/start` 的 `effort`；`proxy_override` 支持 `"follow_rules"`（默认）、`"force_disable"` 或 `{"force_enable": "<profile>" | null}`。
- `access_mode`：默认 `write`（`VERIFY` 强制 `read_only`）。**读写分离锁**：同一执行目录允许多个 `read_only` 作业共享读锁并行（如双盲全量测试、多模型盲审）；`write` 作业独占目标目录写锁，并发写任务须分配各自独立的 `git worktree` 或目录。
- **全局写派发脏工作树门禁（`ERR_DIRTY_WORKTREE`）**：对任意角色发起的 `access_mode="write"` 派发，若目标 `execution_cwd` 位于 Git 工作树内且 `git status --porcelain=v1 --untracked-files=normal` 非空（存在未提交的跟踪修改、暂存修改或未忽略新文件），宿主一律拦截并返回 `ERR_DIRTY_WORKTREE`；`read_only`（含 `VERIFY`）与非 Git 目录不拦。
- **`L2_HANDOFF` 双轨强制 `git worktree` 隔离、非 Git `level3` 写锁直派与总写派发上限**：`level3` 支持单个独立 Git 仓库根目录、包含多个独立 Git 子仓的容器根目录（容器内按 `execution_cwd` 所在子仓根执行隔离，严禁借父仓子目录或外部 linked worktree 逃逸出 `level3`），以及纯非 Git `level3` 目录（如媒体/业务/创作重资产目录）。`L2_HANDOFF` 发起 `access_mode="write"` 派发时绝不允许直接在 Git 主仓目录施工：
  1. **轨道 1（Git 自动隔离）**：传入已注册 `level3` 单仓根或容器内子仓路径（非 linked worktree）且位于 Git 仓库内时，宿主校验所在子仓根为干净 Git 仓且存在有效 `HEAD`（脏、无 `HEAD`、损坏 `.git` 或指向外部父仓子目录均返回 `ERR_DIRTY_WORKTREE`），在启动作业时自动于该子仓同级目录创建 `<repo>-handoff-<slug>` 与独立分支 `handoff/<slug>`，映射子目录偏移并返回实际 `execution_cwd` 与 `worktree_branch`；若在拉起引擎进程前失败则回滚清理该空 worktree 与分支；
  2. **轨道 2（Git 兼容预建）**：传入该单仓或容器内任一子仓的既有合法 linked worktree（含返工 `v2` 复用）时，校验干净后直接放行；
  3. **纯非 Git `level3` 直派**：当 `execution_cwd` 不在 Git 工作树内时，宿主核验其位于已注册 `level3` 根目录内且从 `execution_cwd` 向上至 `level3` 根（含两端）均不存在 `.git` 标记（防损坏 `.git` 绕过；否则返 `ERR_DIRTY_WORKTREE`），不建 worktree（`worktree_branch` 为 `null`），沿用既有目录互斥写锁、`handoff_retry_limit` 与 `auto_verify` 护栏；
  4. **结单保留原则**：无论 `delivered`、`escalated` 或 `failed`，宿主严禁自动合入 `main`、严禁自动删除已产生提交的 worktree 或分支；
  5. **单次 Handoff 总写派发上限**：除单任务返工与 `gap_blocked` 热答复受 `handoff_retry_limit`（默认 `2`）约束外，单次 `L2_HANDOFF` 会话内允许发起的 `L3` 写派发总数上限为 `handoff_retry_limit + 1`（默认最多 `3` 次），防止切换 `task_id` 绕过上限无限空转；触顶返回 `ERR_RETRY_LIMIT`。
- `batch_id` 与 `notify_mode`：L2 并行启动复数 L3 时可传入相同 `batch_id` 分组（并在侧栏汇总展示进度）。`notify_mode="each"`（默认）谁先结单先回注；`notify_mode="on_batch_complete"` 时，宿主在整批所有作业均结单后一次性打包汇总唤醒 L2。
- `auto_verify`：仅对 `role="L3"` 生效。未显式传入时，仅在 `access_mode="write"` 的 L3 上默认 `true`（L3 提交 `delivered` 后宿主直接按 `verify_profile` 的性价比异构链衔接隔离 `VERIFY`，验收完一次性唤醒 L2），`access_mode="read_only"` 的 L3 默认 `false`（只读类 L3 如需自动衔接验收可显式设为 `true`）。`skip_auto_verify` 默认 `false`；用户开启后，宿主跳过 L3 交付后的自动独立验收并直接向 L2 投递 `role=L3 status=delivered`（L2 核查 L3 报告后自主决定后续推进，仍可在需要时显式手动调用 `anulus_dispatch(role="VERIFY")`）。
- 宿主校验 `brief_version` 单调递增（`initial` 须为 `v1`，`rework` 须为上一版 `+1`；同一 `batch_id` 下并行多路可共用同一 `brief_version` 但各自独立 `report_path`），防止误覆写历史任务书。

**返回（立即返回，不阻塞）**：
```json
{
  "ok": true,
  "job_id": "job_01jf...",
  "batch_id": null,
  "status": "awaiting_approval | running",
  "engine": "engine-b",
  "model": null,
  "requested_model": "model-id-example",
  "session_id": "sess_01jf...",
  "engine_session_id": null,
  "usage": null,
  "execution_cwd": "/path/to/repo-handoff-fix-01-a1b2c3d4",
  "worktree_branch": "handoff/fix-01-a1b2c3d4"
}
```
> 当开启 `confirm_before_dispatch` 时，本接口返回 `ok: true`、`status: "awaiting_approval"` 并等待用户在桌面或终端确认；关闭该开关时直接启动并返回 `status: "running"`。返回中的 `session_id` 为宿主登记会话 ID，`requested_model` 为本次调度请求的模型 ID，`model`、`engine_session_id` 与 `usage` 仅反映引擎已真实观测到的值（派发返回时通常为 `null`，随后经 `anulus_status` 与运行账本更新）。当未传 `model_override` 且所选路由项留空 `model` 时，启动命令省略模型参数以跟随引擎默认追新，返回中 `requested_model` 与 `model` 均为 `null` 并于结单时回填真实观测模型 ID。

### 6.2 `anulus_reply`（热答复与中止）

用于处理**开工前或执行中途 `gap_blocked` 且保活挂起中**的 L3 会话（保留当前工作树现状并复用热上下文，不升 `brief_version`、不重开会话）。L3 在协作包中向 L2 提交已查清事实、阻塞或歧义点、可选方案与利弊及当前工作树状态；是否原位恢复、中止重整或按停顿判断准则暂停询问用户，由 L2 自主决定，不设死板小轮次阻拦（仅受高阈值极端死循环兜底约束）。

**输入参数**：
```json
{
  "job_id": "job_01jf...",
  "action": "resume | abort",
  "message": "允许同步更新 tests/config_schema.rs，其余范围不变，请继续开工。",
  "whitelist_additions": ["tests/config_schema.rs"]
}
```
- `action="resume"`（默认）：宿主写入 `runs/<host>.jsonl`（`event="replied"`），将 `[ANULUS CLARIFICATION] ...` 以 `TurnOrigin::Reply` 排入原会话恢复执行；L3 基于当前保留的工作树继续执行，不得重复回滚已验证的局部进度。
- `action="abort"`：当缺口需要变更任务结构或扩大范围、触达 `ERR_RETRY_LIMIT`，或命中停顿判断准则需暂停询问用户时调用，宿主立即发出取消和关闭信号、清空待发队列、撤销会话令牌、释放目录锁并写入 `event="aborted"`。
- **不适用于技术返工**：`VERIFY` 判定的 `rework` 必须递增 `brief_version` 并调 `anulus_dispatch(kind="rework")` 启动纯净新会话。

### 6.3 `anulus_report_outcome`

由 `L3`、`VERIFY` 或 `L2_HANDOFF` 在本轮结束前调用。

**输入参数**：
```json
{
  "job_id": "job_01jf...",
  "status": "delivered | gap_blocked | external_blocked | passed | rework | needs_human | escalated | failed",
  "reason_code": "ok | tech_bug | spec_gap | whitelist_gap | env_issue | human_gate | external_dep | scope_conflict",
  "report_path": "reports/CORE-01-v1.md",
  "artifact_version": "a1b2c3d",
  "summary": "全部 A1–A6 自检通过，已落盘报告与证据",
  "details": {
    "missing_items": [],
    "failed_checks": [],
    "human_gates": [],
    "blocker_scope": ""
  }
}
```

**各角色合法 `status` 与 `report_path` 规则**：
- `L3`：`delivered`｜`gap_blocked`（开工前或执行中途保留当前工作树现状，保活挂起向 L2 发送协作包并等待 `anulus_reply`；不越过 L2 自行找用户）｜`external_blocked`｜`failed`（`delivered` 须命中预留报告路径并带 `artifact_version`）
- `VERIFY`：`passed`｜`rework`（必填 `reason_code`：`tech_bug` / `spec_gap` / `env_issue`）｜`needs_human`（`reason_code="human_gate"`，客观标记「自动化/可核验项已全部通过、下列项目本次无法自动验证」，不强制中断，由 L2 决定确认时机）｜`failed`（`passed`/`rework` 须命中预留验收报告路径并带 `artifact_version`）
- `L2_HANDOFF`：`delivered`（`reason_code="ok"`）｜`escalated`（`reason_code != "ok"`）｜`failed`（`reason_code != "ok"`）；`report_path` 均可选，若提供须位于目标工作区内（同时提供非空 `artifact_version` 时仅执行 `artifact_version` 合法性校验与 UTF-8 只读读取校验，**不改写目标文件内容、不注入合成 `> HO-...` 抬头**，避免污染制作单/交接单或既有交付件正文）。遇 `ERR_DIRTY_WORKTREE` 等可核查环境问题时，可先核查并改用合法干净 worktree 重试一次（仍在派发上限内），仅在撞排期、超范围、触达硬边界或重试无解时回执 `escalated`。宿主在 `L2_HANDOFF` 结单或未回执退出时，写目标区账本、回收凭证、**连带中止并释锁该 `L2_HANDOFF` 尚未结束的子 `L3`/`VERIFY` 会话**，并向发起方 `L2_INTERACTIVE` 投递单行 `[ANULUS OUTCOME]`。

**批汇总与兜底**：
- 属于 `notify_mode="on_batch_complete"` 的单个成员结单时，宿主写入账本并更新侧栏进度，待整批所有作业结单后再一次性打包 `[ANULUS BATCH OUTCOME]` 唤醒原 L2（若某成员出现 `gap_blocked` 需即刻答复，则立即单条通知 L2 不阻塞整批）。
- 宿主在收齐结构化会话事件后，**严格以 `anulus_report_outcome` 回执判定结单**；由于部分 CLI 在工具审批被拒或异常中止时仍可能以退出码 `0` 退出，**仅凭退出码 `0` 绝不可视为任务成功或合法结单**。当存活中的 `L3` 会话在回合结束时未调用 `anulus_report_outcome`，宿主自动将其转为 `gap_blocked`（正常完成回合记 `reason_code="spec_gap"`，失败或取消回合记 `reason_code="env_issue"`）并保活会话、唤醒派发方，供 L2 通过 `anulus_reply(action="resume" | "abort")` 恢复或中止。对 `VERIFY` 或无活跃子作业等待中的 `L2_HANDOFF`，未结单即结束回合、以及任何作业启动失败或进程退出但未收到合法结单回执时，宿主须同时记录真实 `exit_code` 与 `signal`，自动写入 `failed`（`env_issue`；若只读快照被改写则为 `scope_conflict`）事件、撤权释锁、结束受理会话的未完子作业并唤醒上级，防止永久挂起。

### 6.4 `anulus_record_event`（非子会话闭环）

由 `L2_INTERACTIVE` 或 `L2_HANDOFF` 调用，用于将无需拉起子会话的轻量交付或人工裁决写入 `runs/<host>.jsonl`（GUI 人工签收按钮底层执行同一动作）：
- `L2_INTERACTIVE`：允许 `light_done | human_signed_off | manual_override`；
- `L2_HANDOFF`：**仅允许 `light_done`**（用于本区 L2 轻量文档/简报/制作单交付落账）；传入 `human_signed_off` 或 `manual_override` 一律返回 `ERR_ROLE_FORBIDDEN`，防止无人后台伪造人工签收或人工覆写。
```json
{
  "task_id": "DOC-01",
  "event": "light_done | human_signed_off | manual_override",
  "report_path": "reports/DOC-01-light.md",
  "artifact_version": "b2c3d4e",
  "summary": "轻量文档整理完成并简验通过"
}
```

### 6.5 `anulus_handoff`（跨区闭环）

仅由 `L2_INTERACTIVE` 调用（`L1`/`L2_HANDOFF`/`L3`/`VERIFY` 在参数校验前即返回 `ERR_ROLE_FORBIDDEN`，硬约束 L2→L2 最多 1 跳）。当 L2(A) 发现问题归属其他工作区时，**只描述现象与复现事实**落盘发起方 `handoffs/*.md` 常规文件，调用本工具交付目标工作区。宿主校验 `target_workspace` 为已配置 `level2` 工作区、校验 `call_chain` 无环（`A → A` 返回 `ERR_CYCLE_DETECTED`）且深度合法、校验 `handoff_path` 位于发起方 `handoffs/` 目录且为既有 `.md` 常规文件（不改写原件）。

宿主优先按 `handoff` 画像（未配置回落 `general`）在目标区拉起独立受理态 `L2_HANDOFF`（不打断或覆盖目标区前台 `L2_INTERACTIVE`；遵循 `confirm_before_dispatch` 开关），分配独立 `job_id`、`session_id` 与任务标识（如 `HO-<8 hex>`），注入 `ANULUS_HANDOFF_PATH`、`ANULUS_HANDOFF_KIND`、`ANULUS_HANDOFF_ORIGIN` 并仅向目标区账本追加 `handoff_started` → `handoff_delivered` / `handoff_escalated` / `failed`（不双写发起方账本，避免 `stats` 重复计次）。目标 `L2_HANDOFF` 独立评估后可走两条合法办理路径：① 本区 L2 轻量文档/简报/制作单交付且未命中停顿准则时，直接落盘自验、按需调 `anulus_record_event(event="light_done")` 记账并 `anulus_report_outcome(status="delivered", reason_code="ok", report_path=..., ...)` 原路交付（不改写交付件正文）；② 需改代码仓或执行 L3 重任务时，写任务书派本线 L3（Git 仓双轨强制 worktree 隔离；纯非 Git `level3` 目录由互斥写锁保护）并衔接 `VERIFY`，通过后调 `anulus_report_outcome(status="delivered", reason_code="ok", ...)` 原路回执发起方；撞排期、超范围、需人拍板或触达护栏上限时返回 `escalated`。

**输入参数**：
```json
{
  "target_workspace": "app/core",
  "handoff_path": "handoffs/2026-12-15-to-app-crash-repro.md",
  "kind": "bug_report | delivery_request",
  "summary": "重现场景切换崩溃，附复现步骤与截图（仅现象报告）"
}
```

**返回（立即返回，不阻塞）**：
```json
{
  "ok": true,
  "job_id": "job_01jf...",
  "task_id": "HO-a1b2c3d4",
  "status": "awaiting_approval | running",
  "origin_workspace": "docs/site",
  "target_workspace": "app/core",
  "handoff_path": "/abs/path/to/handoffs/2026-12-15-to-app-crash-repro.md",
  "kind": "bug_report",
  "engine": "engine-a",
  "model": null,
  "requested_model": "model-id-example",
  "usage": null,
  "session_id": "sess_01jf...",
  "engine_session_id": null
}
```

### 6.6 `anulus_status`（只读查询与多口径统计读取）

所有角色的成功响应均带顶层 `caller`，提供调用会话自己的 `session_id`、`role`、`workspace`、`skill_path` 与 `job_id`。无关联作业时 `job_id` 为 `null`。查询筛选条件只作用于查询结果。

查询指定 `job_id`、`batch_id`、当前工作区或全局（L1 全局只读）的归并状态（`plan.yaml` + `runs/*.jsonl` + 活跃结构化会话 + **当前读写锁占用目录清单** + 本机配置的 `available_stacks` / `profile_descriptions` / `available_engines` 清单），同时返回调用链、并行批进度、下一合法 `brief_version`、宿主 `session_id`、已观测到的底层 `engine_session_id` 以及作业的 `execution_cwd` / `worktree_branch` / Handoff 元数据；非叶角色（`L1`、`L2_INTERACTIVE`、`L2_HANDOFF`）同时返回只读 `available_peers`（在互斥锁外以有界短超时并发探测已配置 `[peers.*]` 的在线状态、系统架构、能力、工作区与逻辑仓库列表，离线节点降级上报 `online: false` 且不阻塞查询）。发起方 `L2_INTERACTIVE` 可查询己方发起的出站 `L2_HANDOFF` 作业与会话状态，但严格隔离目标工作区的其余非相关作业、锁、账本与规划。支持按需按 **家族 / 真实模型名 / 工具（`engine`）/ 档位（`profile`）** 返回程序已聚合好的多口径效能统计 JSON（含家族下钻明细），供界面直看、多口径导出及 L1 选型复盘直接消费。

`events_limit` 是可选非负整数，默认 200。宿主按时间顺序返回最新事件，`events_total` 给出筛选后的总数，`events_truncated` 指示是否省略了较旧事件。传 0 可仅查状态或统计汇总。总线帧预算不足时进一步裁剪事件与统计明细，`stats_runs_truncated` 指示 `stats.runs` 已缩短，汇总口径仍基于完整筛选结果。其他区块因体积被省略时返回 `response_truncated`。无法读取的规划单独列入 `diagnostics`。

`undelivered_receipts` 始终按调用方授权范围返回。L1 可全局只读，L2 可查本区，L3 和 VERIFY 的范围收窄到本作业。读取状态不会消单。

### 6.7 `anulus_ack_receipt`（确认已处理）

仅 `L2_INTERACTIVE` 可提交 `{"receipt_id":"receipt_…"}` 确认本工作区的一条回执已处理。先根据任务、版本、执行目录与报告核实它属于当前项目，再显式消单。同区其他项目的回执应继续保留。成功响应含 `ok` 与 `receipt_id`，不追加账本事件。跨区或找不到回执返回 `ERR_UNAUTHORIZED`，其他角色返回 `ERR_ROLE_FORBIDDEN`。

原 L1 或交互 L2 会话退出后，无法投递的单条或批次结果经脱敏保存在宿主数据目录 `undelivered_receipts.json`，权限为 `0600`，重启后可继续处理。桌面用户可在侧栏查看报告并标记已处理。

### 6.8 `anulus_open_session`（L1 前台唤起 `L2_INTERACTIVE`）

仅授权 `Role::L1` 调用；其余角色（`L2_INTERACTIVE`、`L2_HANDOFF`、`L3`、`VERIFY`）一律返回 `ERR_ROLE_FORBIDDEN`。用于将用户明确要求进入的领域工作区直接打开为普通前台 `L2_INTERACTIVE` 会话（不计入 `L2_HANDOFF` 调用链，也不写入派发账本）。

**输入参数**：
- `target_workspace`（必填）：目标宿主已配置的二级工作区 ID（拒绝 L1 / L3 工作区）。
- `initial_prompt`（必填非空）：交给新 `L2_INTERACTIVE` 会话的背景交接摘要与目标说明。
- `title`（可选）：初始会话标题（省略时由首行摘要派生）。
- `profile`（可选）：默认 `"general"`。
- `target_host`（可选）：省略或匹配本机 `host_id` 时在本机打开；指定已配置 peer ID 时通过 `DaemonClient::connect_peer` 在远端宿主打开。
- `auto_submit`（可选，默认 `true`）：创建后立即提交 `initial_prompt` 作为首轮上下文；设为 `false` 时仅创建会话。

若开启 `confirm_before_dispatch`，先挂入待确认列表并通过 `confirm_dispatch(job_id, allow)` 审批后再实际创建目标会话；关闭时立即打开并返回 `{ "ok": true, "host_id", "workspace", "session_id", "title", "auto_submitted" }`。

## 7. 硬护栏错误码

被宿主拦截时统一返回 `{"ok": false, "error_code": "...", "message": "..."}`：

| 错误码 | 触发条件 | 要求调用方动作 |
|---|---|---|
| `ERR_UNAUTHORIZED` | 缺失、无效或已撤销的 `ANULUS_SESSION_TOKEN` 或会话身份四元组不匹配 | 硬边界：拒绝执行并记录鉴权失败事件，不得重试伪造，停下回报用户 |
| `ERR_ROLE_FORBIDDEN` | 越权调用（如 L1/L3/VERIFY 派发、`L2_HANDOFF` 二次 handoff） | 硬边界：立即停止越权调用，停下回报用户 |
| `ERR_CYCLE_DETECTED` | 目标工作区已在服务端 `call_chain` 中 | 宿主防失控熔断：停止当前调用链并停下回报用户 |
| `ERR_MAX_DEPTH` | 调用链超最大深度（`L2 → L2 → L3/VERIFY` 上限 3 层） | 宿主防失控熔断：停止继续扩展调用链并停下回报用户 |
| `ERR_WORKSPACE_LOCKED` | 目标目录存在互斥锁冲突（`write` 与任何活跃读/写锁互斥；`read_only` 与活跃写锁互斥） | L2 可自处：等待结束、调整执行顺序、改为 `read_only`（如适用）或改走隔离 worktree 后重试；确无解再上报用户 |
| `ERR_DIRTY_WORKTREE` | 写派发目标 Git 工作树存在未提交改动（`git status --porcelain=v1 --untracked-files=normal` 非空），或 `L2_HANDOFF` 写派发指向无有效 `HEAD` 的 Git 仓、含损坏/逃逸 `.git` 标记的目录（或越界出 `level3` 根 / 外部父仓子目录）；路径向上至 `level3` 根均无 `.git` 的纯非 Git `level3` 目录改由写锁保护放行 | L2 可自处：先排查目录状态，清理/提交或改用合法干净 linked worktree / `read_only` 后重试（`L2_HANDOFF` 在派发上限内可核查重试一次）；确无解再上报用户或回执 `escalated` |
| `ERR_BRIEF_VERSION_CONFLICT` | `brief_version` 覆盖已有历史版本或跳号 | L2 可自处：按 `anulus_status` 返回的下一合法版本补齐或更新任务书后重试 |
| `ERR_RETRY_LIMIT` | 触达极端死循环工程兜底上限（前台 `L2_INTERACTIVE` 高阈值），或无人后台 `L2_HANDOFF` 返工/热答复上限（`handoff_retry_limit`）或总 `L3` 写派发上限（`handoff_retry_limit + 1`）已满 | 宿主防失控熔断：停止自动流转，打包历史差距交用户拍板（`L2_HANDOFF` 向发起方返回 `escalated`） |
| `ERR_HUMAN_GATE_REQUIRED` | 在 `anulus_report_outcome` 中上报 `status="needs_human"` 时 `reason_code` 非 `human_gate` | 补齐 `reason_code="human_gate"` 后重报（注：用户开启 `confirm_before_dispatch` 时不返回错误码，而是返回 `ok: true, status: "awaiting_approval"` 等待用户确认） |
| `ERR_INVALID_ARGUMENT` | 请求参数格式非法、必填项或任务书结构门禁缺失、报告路径未命中预留路径、字段超体积预算或作业当前状态不允许该操作 | 按 `message` 与附带规范路径修正参数或任务书后重试 |
| `ERR_RUNTIME` | 宿主运行时/文件系统/配置/路由选型或账本读写错误 | 排查对应路径、配置或环境状态；必要时上浮用户 |
| `ERR_BUS_UNAVAILABLE` | `anulus mcp` 无法连接本地 `unix://` 宿主总线、请求超时或总线响应异常 | 检查宿主是否存活及 `ANULUS_BUS_ADDR` 状态，勿盲目重复写派发；确认不可恢复时上报用户 |

## 8. 首条指令、回执与热答复

结构化会话在独立工作线程完成协议握手。宿主将 `[ANULUS START]`（`TurnOrigin::Dispatch`）、`[ANULUS OUTCOME]` / `[ANULUS BATCH OUTCOME]`（`TurnOrigin::Receipt`）、`[ANULUS CLARIFICATION]`（`TurnOrigin::Reply`）与用户输入（`TurnOrigin::User`）按到达顺序排入同一会话队列。会话进入 `Ready` 后以 `submit(TurnInput)` 提交下一条，忙碌、审批待决和取消中的回合结束后自动冲刷下一条，无需人工触发投递。派发可在引擎返回底层 ID 前先返回宿主 `session_id`；此时未知字段置空，随后用 `anulus_status` 查询。

手动新建或恢复的 L1 与交互 L2 会话在首个用户回合附带简短的角色、工作区及规范路径，最多列出本区 10 条未送达回执。ACP 与 Codex 都使用第二个文本块传递引导，首块保留用户原话。读取这段引导不会消单。

结构化回执信封格式：

```text
# 单作业结单（若由 auto_verify 完结，一并附带 L3 报告与验收记录路径）
[ANULUS OUTCOME] job=job_01jf... role=VERIFY task=CORE-01 brief=v1 status=passed reason=ok engine=engine-b model="model-id-example" report="reports/CORE-01-v1-verify.md" artifact="a1b2c3d" l3_report="reports/CORE-01-v1.md" verify_report="reports/CORE-01-v1-verify.md" details={} | 摘要：A1–A6 独立复验全部通过

# 跨区 Handoff 原路回执（唤醒发起方 L2_INTERACTIVE）
[ANULUS OUTCOME] job=job_01jf... role=L2_HANDOFF target_workspace=app/core task=HO-a1b2c3d4 status=delivered reason=ok engine=engine-a model="model-id-example" report="reports/FIX-01-v1-verify.md" artifact="a1b2c3d" details=null | 摘要：已在隔离 worktree 修复并验收通过

# 并行批齐活汇总（notify_mode="on_batch_complete"，不含摘要后缀）
[ANULUS BATCH OUTCOME] batch=batch_01jf... task=TEST-01 total=2 passed=2 failed=0 reports=["reports/TEST-01-a.md","reports/TEST-01-b.md"]
```

单作业回执的 `rework` 与 `gap_blocked` 在摘要后另附父会话规范路径和下一步操作：前者提示升版并以 `kind="rework"` 派发，后者提示调用 `anulus_reply(action="resume" 或 "abort")`。回执头和并行批汇总格式保持兼容。

## 9. 结构化审批、权限与观测

- **原生审批闭环**：结构化会话直接转发原生 `ApprovalRequested` 与 `ApprovalResolved`。宿主通过 `decide_approval` 回应指定会话的指定请求，通过 `cancel_turn` 取消当前回合（与终止整个会话分离）；桌面前端以消息流内行内审批行交互并在解析后原地收拢，侧栏「待确认」状态灯由 `protocol.pending_approvals` 实时驱动。订阅接口原子返回有界历史与实时事件，已退出会话仍可读取保留历史并在引擎声明 `load_session` / `resume_session` 能力时支持冷恢复。
- **权限与只读沙盒**。会话的写入范围 `access_mode` 为 `write` 或 `read_only`，启动后固定。审批策略有 `interactive`（每次询问）与 `auto_approve`（自动放行）两档。派发的 L3 与 VERIFY 继承父会话当前的审批策略，父会话不可用时使用引擎默认值。ACP 支持实时切换，Codex 以启动时的 `approvalPolicy` 决定能否切换到询问。旧配置中的 `protocol_permission_mode = "read_only"` 读取为 `interactive`。
- **引擎沙盒**。Codex 通过 `thread/start` 或 `thread/resume` 启动。无预留可写目录的只读会话使用 `read-only` 沙盒，自动放行时使用 `never`，每次询问时使用引擎配置中的非 `never` 策略或 `on-request`。有预留报告与证据目录的只读作业默认使用 `workspace-write`、`writable_roots` 与 `on-request`，也接受引擎显式配置。ACP 使用 `protocol_read_only_args`（可回落 `read_only_args`）。Linux Landlock 启用时，仅允许 ACP 写入会话运行目录和位于目标目录之外的预留报告、证据目录。模型参数可经 `protocol_model_arg`（可回落 `model_arg`）或协议 RPC 传递。
- **只读作业校验**。ACP 的编辑、删除、移动审批和 Codex 的文件变更审批必须提供目标路径，且所有规范化路径均须位于预留可写目录内，否则直接拒绝。命令执行及其他审批遵循会话策略。宿主在只读作业和 VERIFY 启动前记录目标 Git 工作树的 HEAD 与状态，排除预留报告文件、证据目录和 Git 忽略的构建产物。受理回执时发现变更会返回 `ERR_DIRTY_WORKTREE`。终态落账前再次校验，发现变更则记录为 `failed` 与 `scope_conflict`。非 Git 目录跳过 Git 校验。
- **状态与可观测性**：`anulus_status` 返回结构化会话的协议类型、写入范围、状态、待审批 ID、待发队列数、活动回合、已协商能力、`engine_session_id` 与退出信息。执行账本只采用引擎确认的模型，优先使用最近回合确认值，其次使用会话确认值；调度请求模型单列为 `requested_model`，未知模型保持空值。
- **用量口径**：用量按作用域去重。会话累计（`UsageScope::Session`）采用按字段合并的最新快照（新快照缺项保留先前已确认值）；回合用量仅保留每回合最新快照后求和；未声明作用域的数据按回合或最新快照保留。缺失分项保持空值，支持缓存写入 token（JSON / CSV / Markdown 统计导出均含 `cache_write_tokens` 列），USD 费用按引擎报告值记录。结构化会话在完成回执所在回合后提交终态账本，以收齐最后一笔用量。
