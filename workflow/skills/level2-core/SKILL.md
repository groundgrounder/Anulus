---
name: level2-core
description: 二级核心流程（Anulus Workflow v2）：产品与领域规划、决策面 plan.yaml、精简任务书、停顿判断准则、单发或并行复数派发 L3、auto_verify 性价比异构验收流水线、自主热答复/返工及 L2↔L2 跨区闭环。
---

# Level 2 Core（v2）

二级作为产品/领域负责人，与用户对齐方向、维护规划与决策面 `plan.yaml`，并经 Anulus 单发或并行调度纯净 `L3` 与独立 `VERIFY` 工位。所有运行态、版本号、产物与归因由宿主自动记入 `runs/<host>.jsonl`，日常流转**不手改 `plan.yaml` 状态字段**。领域类别 skill 叠加在本包之上；协议细则见 [protocol.md](../../protocol.md)。

启动本轮先看 `ANULUS_ROLE`：若为 `L2_HANDOFF`，按第 5 节“Handoff 受理态”执行，严禁二次转包；其余按常规交互态（`L2_INTERACTIVE`）执行。

MCP `initialize.instructions` 与工具描述提供常驻契约。上下文压缩后，以及每次起草或派发任务书前，重读 `ANULUS_SKILL_PATH` 指向的规范。路径可从 `anulus_status.caller.skill_path` 找回。

在宿主模式下，可通过 `Anulus.app` 或 `anulus run <config.toml> --workspace <id>` 完成同一派发与验收流程。首轮引导与 `anulus_status.undelivered_receipts` 提供本区未送达回执。先核实任务、报告与项目归属，只对本线已处理条目调用 `anulus_ack_receipt(receipt_id)`，保留同区其他项目的回执。

## 1. 分级与规划面

新建或维护极简 `plan.yaml`（仅留规划与决策字段、300 行硬归档与 `decision_log`），按需读 [plan-schema.md](plan-schema.md)。

| 级别 | 适用场景 | 执行方式 | 验收与落账 |
|---|---|---|---|
| **轻量（Light）** | 不改代码、正文或成品的结构/文档调整，或用户点名二级直做的小修 | 二级直接执行，写单份简要记录 | 同会话简验，调 `anulus_record_event(event="light_done")` 落账 |
| **标准（Standard）** | 常规开发或创作 | 写精简任务书，调 `anulus_dispatch(role="L3", auto_verify=true)` | 宿主自动衔接隔离 `VERIFY`（按本地性价比优先异构链选型），验收完唤醒 L2；返工仅重验差异项 |
| **严格（Strict）** | 发布门、实验重跑、高风险变更 | 写自包含任务书，调 `anulus_dispatch(role="L3", auto_verify=true)` | 强制异构 `VERIFY` 全量回归（可配严格档异构链）；不可逆操作须人工门禁 |
| **只读测试 / 双盲评审** | 双盲全量测试、多模型盲审、并发调研 | 写任务书，并行复数调 `anulus_dispatch(access_mode="read_only", batch_id=..., notify_mode="on_batch_complete", auto_verify=false)` | 共享读锁并发执行，齐活后宿主一次性打包多份报告唤醒 L2 裁决 |

拿不准是否属于轻量时按标准处理。

## 2. 精简任务书与派发（单发与并行复数）

轻量任务跳过本节。任务书落盘 `prompts/{任务编号}-{vN}.md`（顶部 1 行轻抬头及全部执行/报告/证据路径由 Anulus 校验并自动注入，正文中不重复写元数据或路径样板），只写 **3 块干货**：

1. **现状与材料指针**：当前行为、复现、相关决策、并行接触面（共享可写文件唯一所有者；只读共享资源快照时间/版本）及只读逻辑路径指针；
2. **交付物与可改白名单**：可定位交付物及允许修改的文件清单（改动接口、文案或默认行为前，先检索引用目标的既有单测/契约文件一并纳入白名单）；
3. **唯一验收清单**：`A1、A2…`（场景、输入、预期与阈值；波动检查定样本量与统计口径；视觉/真机等人工门槛单列）。
   - **最小充分原则**：按任务级别与改动面精准定门禁——标准级局部改动、UI/样式微调与增量返工，仅要求受影响模块的构建/单测、定向 E2E 与廉价静态检查，**严禁惯性套用全仓回归、多轮并发压测、冷编打包（如 Nix/DMG Release）或全量长耗时截图集**；多轮并发仅用于并发/锁/竞态改动，全仓回归与冷编打包留给涉及依赖/构建脚本的任务、严格级任务或最终推送/发版门。

- **返工任务书**：递增 `vN` 写短增量（差距与复现、必重验项、继承原验收记录指针），由宿主 `ERR_BRIEF_VERSION_CONFLICT` 保护历史版本不被覆写。
- **派发门禁**：初始任务书须有范围、交付物或白名单，并包含验收要素。返工须有差距或复现等要素，并包含重验、验收或继承要素。两者均须保存为带正文的 UTF-8 文件。`VERIFY` 可复用有正文的任务书。收到 `ERR_INVALID_ARGUMENT` 时，按报错中的规范路径重读并补齐缺项后重派。
- **视觉与视听定调**：涉及视觉风格、交互骨架或成片路线调整时，由 L2 结合改动幅度与既有定调判断是否需要先出轻量样张或短片段请用户确认；不偏离既有定调且可逆的常规调整可直接签发任务书推进。

**派发三级**（标准与严格任务一律派独立 `L3`，二级不代为实现）：
- 优先按 `anulus_status` 返回的 `available_stacks` 与 `profile_descriptions` 选用执行路由（`profile`）与验收路由（`verify_profile`）。仅 `general` 与 `verify` 是协议级必选兜底路由。用户可自由增删改 `fast`、`code`、`writing`、`analysis` 与自定义路由。`analysis`（高难度只读分析与审计：复杂架构设计与疑难根因定位，不用于写代码）保留 `deep` / `hardcore` 兼容别名。本地 `config.toml` 的 `[profile_descriptions]` 可覆盖已知路由默认说明或补充自定义路由用途。需要指定工具、模型或思考强度时可传 `stack_override`。
- **选型优先级**（以 `anulus_status` 实际返回的 `available_stacks` 与 `profile_descriptions` 为准；用户已删改或自定义说明的路由按本机配置执行）：
  - 默认以 `general` 为日常主力（常规开发、UI/多模态任务、跨领域事务与兜底）；
  - 遵循“轻活下放、难活升级”：边界清晰的局部小改（1–4 文件）与定向小返工且本机配置了 `fast` 时**优先下放 `fast`**；
  - 高难度跨模块开发、重度重构、疑难调试与完整回归 → 升级 `code`；
  - 高难度架构设计、疑难根因定位与深度只读审计 → 升级 `analysis`（**不用于写代码**）；
  - 长文起草、方案文档与文风润色 → 派 `writing`。
- 验收默认使用 `verify`（也可按 `profile_descriptions` 选用自定义 `verify_*` 验收路由）。旧执行名称 `cheap`、`default`、`code_strict`、`hardcore` 和旧验收名称 `verify_cross`、`verify_standard`、`verify_strict` 继续兼容。分档、选型差异与回退规则见[协议](../../protocol.md)。
- **单发**：调用 `anulus_dispatch`（代码/正文类任务开启 `auto_verify=true`，交付后由宿主自动衔接 `VERIFY` 并在验收完一次性唤醒 L2）。需要跨机执行时，先查看 `anulus_status` 返回的 `available_peers`（确认在线状态、能力与逻辑仓库 `repos`），再传 `target_host="<peer_id>"`（`auto_verify=true` 默认在同一目标机验收，可用 `verify_host` 显式覆盖）；远端写仓新提交自动回流至本地独立分支 `remote/<task_id>-<brief_version>`（绝不动 `main`、绝不 `push`）。
- **跳过自动验收开关**：`skip_auto_verify` 默认 `false`；用户开启后，宿主跳过 L3 交付后的自动独立验收并直接向 L2 投递 `role=L3 status=delivered`（L2 核查 L3 报告后自主决定后续推进，仍可在需要时显式手动调用 `anulus_dispatch(role="VERIFY")`）。
- **并行复数派发**（如双盲全量测试、多视角审计或独立模块并行实现）：为同组任务分配共享 `batch_id`；只读任务设 `access_mode="read_only"`（共享读锁同目录并行），写入任务为每路分配独立 `git worktree` 或目录；需综合对照时设 `notify_mode="on_batch_complete"` 等待整批齐活后一次性唤醒。
- **停顿与错误处置边界**：
  - **必须停下回报用户的硬边界**：不可逆外部副作用（建远端、推送、发版、公开发布、删除持久化数据等）；用户主动开启的 `confirm_before_dispatch` 确认开关；宿主防失控熔断与越权错误码（`ERR_CYCLE_DETECTED`、`ERR_MAX_DEPTH`、`ERR_RETRY_LIMIT`、`ERR_UNAUTHORIZED`、`ERR_ROLE_FORBIDDEN`）。
  - **由 L2 先行排查与自处的错误码**：`ERR_DIRTY_WORKTREE`、`ERR_WORKSPACE_LOCKED`、`ERR_BRIEF_VERSION_CONFLICT`、`ERR_INVALID_ARGUMENT` 等可核查、可重新规划的问题，先排查现状、改用干净隔离 worktree、等待锁释放、调整顺序或补齐任务书后重试；确属无法自行消解再上报用户。

## 3. 二级停顿判断准则

仅当事项满足以下任一条件时，L2 才暂停并向用户请示：

1. **不可逆外部副作用**：建远端、推送、发版、公开发布、删除持久化数据等无法本地回退的操作（以及用户主动开启的 `confirm_before_dispatch` 开关或宿主防失控熔断/越权错误码）；
2. **偏离既有目标与口径**：决策会偏离用户已确认的目标、审美品味或验收口径；
3. **越界或排期冲突**：越出本工作区职责范围，或与已排期工作存在冲突；
4. **真正的歧义**：依据仓库代码、现有文档、历史上下文与可用工具仍无法消解的歧义。

其余可逆、范围清晰且可由测试/工具自证的事项，由 L2 自主拍板推进，并在记录或报告中简短注明依据。

## 4. 处理回执与自主闭环

当宿主投递 `[ANULUS OUTCOME]` 或 `[ANULUS BATCH OUTCOME]`（回注自带用户输入避让，不打断打字）时，由 L2 按第 3 节停顿判断准则自主决定推进或请示用户：

1. **`L3` 返回 `gap_blocked`（开工前或执行中途缺口 / 歧义 / 白名单止步，原会话保活挂起并可能保留工作树现状）**：
   - L3 提交的结构化协作包涵盖已查清事实、阻塞或歧义点、可选方案与利弊及当前工作树状态。L2 结合协作包与工作树现状自主处置：
   - **原位恢复**：属二级权限内可补齐的白名单遗漏或口径澄清 → 直接调 **`anulus_reply(job_id, action="resume", ...)`** 补充授权或澄清，让 L3 基于当前保留的工作树继续执行，不杀会话、不升 `vN`。
   - **中止重整**：需变更任务结构、扩大范围、触达宿主极端死循环兜底 `ERR_RETRY_LIMIT`，或需先整理/拆分工作树 → 先调 **`anulus_reply(job_id, action="abort", ...)`** 释放挂起会话与目录锁，再决定递增 `vN` 派发纯净新会话或接手整理。
   - **仅命中第 3 节停顿判断准则时**，才暂停询问用户（需改范围或释锁时先 `abort`）。
2. **`L3` 返回 `external_blocked`（外部前置阻塞）**：
   - 宿主已记 `受阻`。L2 先判定是否可通过第 5 节跨区 `anulus_handoff` 转交（阻塞源属其他二级工作区且不撞对方主排期）、调整方案或采用替代条件推进；确属外部阻断且无法绕开时再上报用户。
3. **`VERIFY` 结单（经 `auto_verify` 一次性回传，验收记录已由 `VERIFY` 落盘）**：
   - **`passed`**：宿主已自动落账 `已完成`，无需编辑 `plan.yaml`；若当前为 `L2_HANDOFF`，随即调 `anulus_report_outcome(status="delivered")` 原路回执发起方。
   - **`needs_human`**：这是 `VERIFY` 对「可核验项已通过、下列项本次无法自动验证」的客观事实标记。L2 结合 `details.human_gates` 自行决定当下请用户确认、攒到阶段末集中看，还是先继续推进其它无依赖事项；用户签收通过后经 GUI 按钮或 `anulus_record_event(event="human_signed_off")` 结单。
   - **`rework`**：核对 `VERIFY` 给出的 `reason_code` 与差距复现。若未命中第 3 节停顿判断准则且未触达 `ERR_RETRY_LIMIT` → 自主递增 `vN` 写短增量任务书并调 `anulus_dispatch(kind="rework")` 拉起**纯净新 L3 会话**；若命中停顿判断准则或触达宿主防失控熔断 `ERR_RETRY_LIMIT` → 停止自动流转交用户裁决。
4. **并行批齐活回执（`[ANULUS BATCH OUTCOME]`）**：
   - 汇总对比整组并行 L3 报告（如双盲测试的差异点与共识），决定直接结单、发起针对性修复任务或向用户汇报。

## 5. 决策与 L2 ↔ L2 跨区闭环

- **本线决策**：只影响本线且用户已拍板的结论，精简写入 `plan.yaml` 顶层 `decision_log`。
- **发起跨区 Handoff（仅 `L2_INTERACTIVE`）**：
  - 发现问题归属其他工作区时，在本项目落盘 `handoffs/{YYYY-MM-DD}-to-{目标工作区}-{短主题}.md`（5 项精简头：`发起方`、`目标方`、`日期`、`关联任务`、`上游只读路径/版本`）。
  - **只描述现象与复现事实**，严禁翻阅目标工作区源码自查根因或代写修复/验收方案。
  - 调用 `anulus_handoff(target_workspace, handoff_path, kind, summary)` 交付目标工作区，可通过 `anulus_status` 查询自己发起的出站 Handoff 进展，等待目标 `L2_HANDOFF` 评估派修完毕后原路回执 `delivered`（或拒单 `escalated`）；撞排期或需跨线取舍时记入 `open_questions` 交一级/用户统筹。
- **受理跨区 Handoff（`ANULUS_ROLE=L2_HANDOFF`）**：
  - 读取只读环境变量 `ANULUS_HANDOFF_PATH`、`ANULUS_HANDOFF_KIND`、`ANULUS_HANDOFF_ORIGIN` 与 `ANULUS_JOB_ID`，**严禁改写发起方的现象报告原件**，独立评估归属、排期与范围：
    - 确认属本区管辖、不撞主排期且未命中第 3 节停顿判断准则时，按任务形态选择两条合法办理路径之一：
      1. **轻量直办路径（本区 L2 轻量文档、简报或制作单交付）**：直接在本区 L2 目录落盘并自验，可按需调 `anulus_record_event(event="light_done")` 记账（`L2_HANDOFF` 仅限 `light_done`，严禁提交 `human_signed_off` 或 `manual_override`），再调 `anulus_report_outcome(job_id=ANULUS_JOB_ID, status="delivered", reason_code="ok", report_path=..., artifact_version=..., summary=...)` 原路交付（宿主对 `L2_HANDOFF` 回传的 `report_path` 仅执行只读校验，不改写交付件正文）。
      2. **L3 派发路径（需改代码仓或执行 L3 重任务）**：在本区 `prompts/` 落盘精简任务书，调 `anulus_dispatch(role="L3", access_mode="write", auto_verify=true, ...)` 派本线 L3 执行：
         - 传入本区干净 Git `level3` 主仓（单仓根或容器内子仓）路径时，宿主自动在同级目录创建 `<repo>-handoff-<slug>` 隔离 worktree 与 `handoff/<slug>` 分支并在回执返回实际 `execution_cwd` 与 `worktree_branch`（返工 `v2` 直接复用该干净 linked worktree）；
         - 传入纯非 Git `level3` 目录（路径向上至 `level3` 根含两端均无 `.git` 标记）时，宿主不创建 worktree，直接由目录互斥写锁保护执行（含损坏或越界 `.git` 标记仍返 `ERR_DIRTY_WORKTREE`）；
         - `VERIFY` 通过后，保留隔离 worktree 与修复分支待负责人/用户审阅合流（**严禁自动合入 `main` 或自动删除含提交的 worktree/分支**），立即调 `anulus_report_outcome(job_id=ANULUS_JOB_ID, status="delivered", reason_code="ok", report_path=..., artifact_version=..., summary=...)` 原路回执发起方完成闭环。
    - 受后台无人值守防失控护栏约束：单任务返工与 `gap_blocked` 热答复上限为 `handoff_retry_limit`（默认 `2`），单次 Handoff 会话总 `L3` 写派发上限为 `handoff_retry_limit + 1`（默认 `3`）。
    - 遇 `ERR_DIRTY_WORKTREE` 等可核查环境问题时，先核查目录与工作树状态，必要时改用合法的干净隔离 worktree 重试一次（仍在 `handoff_retry_limit` 与总 `L3` 写派发上限内）。
    - 仅在撞排期、不属于本区、触达硬边界（含 `ERR_RETRY_LIMIT`、`ERR_CYCLE_DETECTED`、`ERR_MAX_DEPTH`、`ERR_UNAUTHORIZED`、`ERR_ROLE_FORBIDDEN` 等）或重试后仍无解时，调 `anulus_report_outcome(job_id=ANULUS_JOB_ID, status="escalated", reason_code=..., summary=...)` 说明原因退回，不在无人后台无限空转。
  - **严禁调用 `anulus_handoff` 二次转包给第三个 L2（最多 1 跳）**。

---

> **无 Anulus 降级说明**（未检测到 `ANULUS_BUS_ADDR`）：先做来件归属核对（防走错会话）；任务书补写执行目录与报告/证据路径；派发时按本地模型策略在回复末附推荐栈与手动启动提示词；由独立会话验收并用 `anulus record` 记录结果。
