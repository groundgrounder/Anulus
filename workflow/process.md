# 核心流程 v2（维护者视图）

> **状态：正式版（`v2.0.0`）**。运行规则以 `skills/` 为准，跨引擎双通道契约、并行批调度、审批策略与运行账本见 [protocol.md](protocol.md)。

```mermaid
flowchart TD
  U["用户：定方向、硬边界拍板、按需实机签收、自主新建 L1/L2/L3"] --> L1["一级 L1（日常总管）<br/>日常对话、全局汇总、可直改下游文件（查状态避让）<br/>按需经 anulus_open_session 前台唤起 L2"]
  U --> L2A["二级 L2（交互态 · 产品/领域负责人）<br/>规划决策、停顿判断、极薄任务书、单发或并行复数派发"]
  U -.->|按需手动新建纯执行会话| L3M["三级 L3（手动执行会话）"]
  L2A -.->|plan.yaml 规划面 + runs/*.jsonl 运行面 + 锁状态，只读聚合| L1

  L2A -->|"anulus_dispatch（单发 / 并行 batch_id + 读写锁 + auto_verify）"| L3["三级 L3（单路或并行复数）<br/>实现、测试、自检、仅与 L2 对齐、交付报告"]
  L3 -->|"gap_blocked（开工前或中途，保留现场）"| L2A
  L2A -.->|"anulus_reply（resume 原位续跑 / abort 重整）"| L3

  L3 -->|"delivered：代码/正文类自动衔接，跳过唤醒 L2"| V["独立验收工位 VERIFY（归入三级）<br/>代码只读 · 客观上报未自动验证项 · 异构降级链"]
  V -->|"passed / rework / needs_human（客观标记）或批齐活汇总"| L2A
  L2A -.->|rework 自主改任务书重派纯净新 L3| L3

  L2A -->|"anulus_handoff（只传现象与硬契约，禁代写目标方案，最多 1 跳）"| L2B["目标二级 L2（独立受理态 L2_HANDOFF）<br/>强制隔离 · 自主定方案 · 后台防失控护栏"]
  L2B -->|评估属本区：派本线 L3 修复 + VERIFY 验收| L3B["目标线 L3 → VERIFY"]
  L3B -->|验收结果| L2B
  L2B -->|"通过回执 delivered / 撞排期、超界或重试无解 escalated"| L2A

  L2A -.->|"硬边界 / 真正歧义 / L2 选定确认时机"| U
```

## 层级与状态双面边界

- **一级（`L1` 日常总管）**：在根工作区新建，负责日常对话、杂活、全局状态汇总、跨线统筹与按需直改下游文件（改动前查 `anulus_status` 避让正在施工的目录）；仅在用户明确要求或确认进入某二级业务线时经 `anulus_open_session` 前台唤起 `L2_INTERACTIVE`，**严禁派发 `L3`、`VERIFY` 或 `L2_HANDOFF`**。
- **二级（`L2_INTERACTIVE` 产品/领域负责人）**：在二级子工作区新建，与人定方向、维护 `plan.yaml` 规划与决策面，可单发或并行启动复数 L3（如双盲全量测试）；**硬边界保留给用户，常规停顿权交由 L2 自主判断**，并承接 L3 在开工前或执行中途发起的 `gap_blocked` 对齐与返工推进（派发前是否弹确认由 `confirm_before_dispatch` 开关控制，默认自动启动）。
- **契约执行与跨区受理层（`L3`、`VERIFY`、`L2_HANDOFF`）**：通过 Anulus 双通道流转，引擎完全对称自由，权限、读写锁与护栏由 `anulus-core` 硬执行；`L3` 仅与 `L2` 协作对齐（遇阻塞可中途保留工作树现状上报 `gap_blocked`），`VERIFY` 仅客观上报结论与未自动验证项，不替 `L2` 决定是否打断用户；所有运行态、版本号、产物与归因由宿主自动追加至 `runs/<host>.jsonl`（同时支持用户在三级工作区按需手动新建纯执行 L3）。

## 任务分级与验收主体

| 级别 | 自检与执行 | 最终验收与状态落账 |
|---|---|---|
| **轻量（Light）** | L2 直做（或日常杂活由 L1 顺手处理） | L2 合并简验并调 `anulus_record_event(event="light_done")` 落账 |
| **标准（Standard）** | `anulus_dispatch(role="L3", auto_verify=true)` 拉起纯净 L3（可单发或并行） | 宿主自动衔接隔离 `VERIFY`（按本地性价比优先异构链选型）并落盘验收记录，完结唤醒 L2；返工仅重验差异项 |
| **严格（Strict）** | `anulus_dispatch(role="L3", auto_verify=true)` 拉起纯净 L3 | 强制隔离异构 `VERIFY` 全量回归验收（可配严格档异构链）；发布门与不可逆操作须经人工门禁 |
| **只读测试 / 双盲评审** | `anulus_dispatch(role="L3", access_mode="read_only", batch_id=..., notify_mode="on_batch_complete", auto_verify=false)` | 共享读锁并发执行，全员齐活后一次性汇总报告回注 L2 裁决 |
| **用户亲自执行** | 用户 | L2 或 GUI 核验后记 `human_signed_off` / `manual_override` 落账 |

## 运行入口

- 日常总管、全局状态、跨线决策与立项建档：`skills/level1-core/`
- 规划决策、精简任务书、单发/并行派发、自主热答复与跨区 Handoff 闭环：`skills/level2-core/`
- 实现、测试、自检、交付报告与结单回执：`skills/level3-core/`
- 独立盲审验收、性价比异构选型、返工继承与归因：`skills/verify-core/`
- 双通道 MCP、并行批调度、审批辅助与硬护栏契约：[protocol.md](protocol.md)
