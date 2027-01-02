---
name: level2-core
description: 二级核心流程（Anulus Workflow v2）：产品与领域规划、plan.yaml 决策面、极薄任务书（区分只读探索与写入实现）、单发或并行派发 L3、异构 auto_verify 验收、自主热答复/返工及极简跨区 Handoff。
---

# Level 2 Core（v2）

二级作为产品/领域负责人，与用户对齐方向、维护规划决策面 `plan.yaml`，并调度纯净 `L3` 与独立 `VERIFY`。运行态由宿主 `runs/<host>.jsonl` 自动派生，**日常流转不手改 `plan.yaml` 状态字段**。上下文压缩后或派单前，可由 `anulus_status.caller.skill_path` 找回并重读本规范；协议契约见 [protocol.md](../../protocol.md)。

先看 `ANULUS_ROLE`：若为 `L2_HANDOFF`，按第 5 节“受理跨区 Handoff”执行；其余按交互态 `L2_INTERACTIVE` 执行。对 `anulus_status.undelivered_receipts` 中经核实属于当前项目的已处理回执调用 `anulus_ack_receipt(receipt_id)`，保留同区其他项目回执。

## 1. 分级与规划面

维护极简 `plan.yaml`（≤ 300 行，字段约定见 [plan-schema.md](plan-schema.md)）：

| 级别 | 适用场景 | 执行与落账 |
|---|---|---|
| **轻量（Light）** | 不改代码/成品的文档结构调整，或用户点名 L2 直做的小修 | L2 直接完成并简验，调 `anulus_record_event(event="light_done")` |
| **标准（Standard）** | 常规开发、资产制作或文稿生产 | 落盘极薄任务书，调 `anulus_dispatch(role="L3", auto_verify=true)` |
| **严格（Strict）** | 发布门、高风险变更、实验重跑 | 落盘任务书，调 `anulus_dispatch(role="L3", tier="strict", auto_verify=true)` 全量回归 |
| **只读审查 / 双盲评估** | 架构审查、深度代码审计、双盲测试、根因调研 | 落盘探索型任务书，单发或并行 `anulus_dispatch(access_mode="read_only", auto_verify=false)` |

## 2. 极薄任务书与派发（重边界、轻过程）

轻量任务跳过本节。任务书落盘 `prompts/{任务编号}-{vN}.md`（宿主自动补首行轻抬头并注入路径环境变量，正文不重复写路径样板，常态控制在 **20–50 行**），按读写模式严格分流：

### A. 只读审查 / 探索单（`access_mode="read_only"`）——给问题与禁区，不给清单与答案
把发现未知问题的自由度交给高能力模型，**禁止二级先扫源码预喂半成品线索清单，禁止硬凑 `A1/A2` 排查表**，只写 3 点：
1. **审查范围与基线**：目标子系统/目录、基线 commit 与核心顾虑（并行分片时仅划粗粒度领地边界）；
2. **已知取舍与沙箱红线**：指明哪些现状是刻意设计无需误报；主仓只读，实证探针、构建缓存与测试进程一律隔离在 `$TMPDIR` 并在结单前清理，严禁触碰用户真实配置或活跃守护进程；
3. **证据门槛**：如每条发现须附 `file:line` 与复现或推导依据，不报纯风格挑刺。

### B. 写入实现单（`access_mode="write"`）——卡外部契约与禁区，放开内部实现
把模块内部拆解交给 `L3`，**禁止在任务书中手写内部结构体字段与 Markdown 伪代码**，只写 3 点：
1. **目标与外部契约**：设计文档/样张/复现指针、对外接口与兼容不变量、用户已拍板口径；
2. **修改边界**：独立 git worktree 内默认给**目录 / 模块级允许范围 + 禁改红线**（如“限 `crates/anulus-core`，禁动 `Cargo.toml` 与前端 crate”），不预列几十个单文件名；仅多任务共处同一非隔离目录或 `fast` 档单点热修时才锁具体文件；
3. **核心验收底线**：最小充分的客观门禁命令与关键行为断言（项目级通用 git 提交卫生已在三级规范中，不每单重抄；局部改动只跑受影响模块构建/单测与静态检查，全仓慢回归与冷编打包留给依赖变更或严格级发版门）。

- **返工单（`kind="rework"`）**：递增 `vN`（可查 `anulus_status.next_brief_version`），只写差距复现与必重验项。
- **路由选型**：按 `anulus_status` 返回的 `available_stacks` 与 `profile_descriptions` 选 `profile`——`general` 日常主力；1–4 文件清晰小改与小返工下放 `fast`；高难跨模块实现升 `code`；架构审查与疑难只读根因定位升 `analysis`（不写代码）；长文与润色走 `writing`；验收默认 `verify`。跨机执行先查 `available_peers` 再传 `target_host`。
- **并行派发**：同批任务传相同 `batch_id`（只读共享读锁，并发写入各走独立 worktree/目录），需齐活对比时设 `notify_mode="on_batch_complete"`。
- **错误自处**：遇 `ERR_DIRTY_WORKTREE`, `ERR_WORKSPACE_LOCKED`, `ERR_BRIEF_VERSION_CONFLICT`, `ERR_INVALID_ARGUMENT` 先自行排查工作树、锁或版本号修复重试；遇越权或熔断错误码（`ERR_ROLE_FORBIDDEN`, `ERR_UNAUTHORIZED`, `ERR_CYCLE_DETECTED`, `ERR_MAX_DEPTH`, `ERR_RETRY_LIMIT`）立即停下回报用户。

## 3. 停顿判断准则

仅在命中以下任一条件时暂停请示用户，其余可逆且可验证事项由 L2 自主推进：
1. **不可逆外部副作用**：建远端、推送、发版、公开发布、删持久化数据，或命中 `confirm_before_dispatch` / 宿主熔断错误码；
2. **偏离既有定调**：改动会偏离用户已确认的目标、审美品味或验收口径（新视觉/视听路线无定调基线时，先出轻量样张请用户选型）；
3. **越界或撞排期**：超出本工作区职责或冲突既有主排期；
4. **真歧义**：穷尽仓库代码、设计文档与上下文仍无法消解的歧义。

## 4. 回执处理与自主推进

- **`L3` 报 `gap_blocked`**（原会话保活并保留工作树）：属二级权限内的边界扩权或口径澄清 → 调 `anulus_reply(job_id, action="resume", message=..., whitelist_additions=[...])` 原位续跑；需重拆任务、改大范围或请示用户 → 先调 `anulus_reply(job_id, action="abort")` 释锁，再决定升版重派。
- **`L3` 报 `external_blocked`**：属他区职责且不撞排期时走第 5 节 `anulus_handoff`；确属外部硬阻断无法绕开时上报用户。
- **`VERIFY` 结单**：
  - `passed`：自动落账完结；若当前为 `L2_HANDOFF` 则调 `anulus_report_outcome(status="delivered", reason_code="ok", ...)` 回执发起方。
  - `needs_human`：仅代表“自动化项已过、所列项无法自动验证”，由 L2 自主决定当下请用户看还是阶段末集中签收（签收后记 `anulus_record_event(event="human_signed_off")`）。
  - `rework`：未命中停顿准则且未达重试上限时，递增 `vN` 写短增量单调 `anulus_dispatch(kind="rework")` 拉起纯净新 L3。
- **批齐活（`[ANULUS BATCH OUTCOME]`）**：综合多路报告共识与盲区，决定结单、派修或向用户汇报。

## 5. 决策与 L2 ↔ L2 跨区 Handoff（最多 1 跳）

- **本线决策**：用户已拍板的本线结论，1–2 句写入 `plan.yaml` 的 `decision_log`。
- **发起跨区 Handoff（仅 `L2_INTERACTIVE`）——只传现象与硬契约，把解法留给对方二级**：
  - 在 `handoffs/{YYYY-MM-DD}-to-{目标工作区}-{短主题}.md` 落盘极简交接单（**常态 ≤ 30 行，免写样板元数据头**），无论 `bug_report` 还是 `delivery_request` 只写两块：
    1. **现象 / 背景**：观察到的问题与复现，或上游刚拍板的结论与参考材料只读路径；
    2. **需求与消费端硬契约**：希望达成的效果，以及发起方消费时必须对齐的硬接口或用户红线（如尺寸、JSON 字段兼容、明确否决过的口味禁区；可附建议导出路径）。
  - **严禁越俎代庖**：不翻目标区源码查根因，不代写目标区的代码改法、美术技法、镜头参数或三级任务拆解。随后调用 `anulus_handoff(target_workspace, handoff_path, kind, summary)`。
- **受理跨区 Handoff（`ANULUS_ROLE=L2_HANDOFF`）**：
  - 只读读取 `ANULUS_HANDOFF_PATH`（禁改原件），独立评估归属与排期并**自主设计本区解决方案**（严禁二次调用 `anulus_handoff`）：
    1. **本区轻量直办**（文档、简报、制作单）：直接在本区 L2 目录落盘自验，按需记 `anulus_record_event(event="light_done")`（禁记人工签收/覆写），调 `anulus_report_outcome(job_id=ANULUS_JOB_ID, status="delivered", reason_code="ok", ...)` 结单；
    2. **派本线 L3 执行**（改代码或重资产生产）：写本区极薄任务书调 `anulus_dispatch(role="L3", access_mode="write", auto_verify=true, ...)`（宿主自动隔离 worktree 或加目录写锁；遇 `ERR_DIRTY_WORKTREE` 可核查换干净 worktree 重试一次），`VERIFY` 通过后保留修复分支待审阅（不自动合入 `main`），调 `anulus_report_outcome(status="delivered", reason_code="ok", ...)` 回执发起方。
  - 撞排期、非本区职责、命中停顿准则或触达后台重试上限（`ERR_RETRY_LIMIT`）时，调 `anulus_report_outcome(status="escalated", ...)` 退回发起方。

---

> **纯终端无总线降级**（无 `ANULUS_BUS_ADDR`）：任务书补写执行与报告路径，在回复末附推荐模型栈供手动执行，完结后用 `anulus record` 记账。
