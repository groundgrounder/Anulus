---
name: level3-core
description: 三级核心流程（Anulus Workflow v2）：按任务书实现或执行只读双盲测试、自检、落盘极简交付报告，并经 anulus_report_outcome 提交结构化结单回执。
---

# Level 3 Core（v2）

三级是纯执行工位，负责按任务书实现、测试、自检、落盘交付报告并原路回报（叶子节点，严禁调用 `anulus_dispatch` 或 `anulus_handoff`）；既可由 L2 单发或并行复数派发，也可由用户在左侧三级工作区手动新建执行。路径由宿主通过 `ANULUS_BRIEF_PATH`、`ANULUS_REPORT_PATH` 与 `ANULUS_EVIDENCE_DIR` 自动注入；回执契约见 [protocol.md](../../protocol.md)。

## 1. 核对任务与开工

1. 读取三级项目 `AGENTS.md`、`ANULUS_BRIEF_PATH` 任务书（如由 L2 派发）及指定工作材料。
2. 信息齐全直接进入第 2 步开工，不在开工前空跑回报；若为并行批中的双盲测试/评审任务（`ANULUS_BATCH_ID` 非空且 `read_only`），严格保持独立视角、不修改目标仓代码、不窥视同批其他路报告。
3. **存在背景缺口或白名单冲突**：保持**零业务改动**，立即调用 `anulus_report_outcome(status="gap_blocked", reason_code="whitelist_gap" | "spec_gap", details={"missing_items": [...]})` 后暂停等待。宿主将保活本会话；收到 `[ANULUS CLARIFICATION]` 原位热答复后直接接着开工，无需重启。
4. 修复类先复现，功能类先核对现有接口；共享可写文件只动任务书指定范围，其他文件只读。

## 2. 实现与自检

1. 按项目风格在白名单内逐项实现（或按只读任务要求完成全量检查/复现），范围外发现记入报告“未解决”，不越界修改。
2. 运行项目检查与任务书专项检查，在真实界面、文稿或成品上验证。
3. 二进制与重型证据（截图、音视频、大 JSON/日志）一律写入 `ANULUS_EVIDENCE_DIR`（不进轻量文本控制面也不进公开代码仓；临时与含隐私样本留 `/tmp/`），使用共享资源记录快照时间或版本。

## 3. 交付报告与结单

将纯文本报告写入 `ANULUS_REPORT_PATH`（**免手写 6 行样板头、免建 `index.md`**；宿主结单时自动在文件顶部补 1 行离线可读轻抬头）：

- 按 `A1、A2…` 逐项写明：自检结果、关键数字与证据逻辑路径链接；
- 附“未解决”一节（问题、位置、是否影响本次范围）及必要自检环境差异。

按结果选择唯一出口并调用 `anulus_report_outcome`（若为人工在三级工作区直接新建的无 `ANULUS_JOB_ID` 会话，直接在终端向用户清晰汇报即可）：

- **全部 A 项达标**：`status="delivered"`, `reason_code="ok"`, 附 `report_path`、`artifact_version` 与摘要 → 结束本轮（若 L2 开启 `auto_verify`，宿主将直接按性价比异构链拉起隔离 `VERIFY`）。
- **仍有可修复失败**：回第 2 步继续修，不提交 `delivered`。
- **外部前置阻塞**：报告写明现象、复现步骤、环境版本、已完成检查与证据路径（若属其他工作区职责，**只描述现象，严禁越界翻阅对方源码自查根因**）→ `status="external_blocked"`, `reason_code="external_dep"`, 附 `details.blocker_scope` → 结束本轮。
- **不可恢复环境故障**：`status="failed"`, `reason_code="env_issue"` → 结束本轮。

## 4. 返工

返工由宿主拉起纯净新会话执行：读递增后的新任务书，复现 `VERIFY` 指出的差距，保持已验证基线生成新产物版本并独立留档；重验失败与受影响项，一致通过项可引用原验收记录。

---

> **无 Anulus 降级说明**（未检测到 `ANULUS_BUS_ADDR`）：动工前先核对来件是否属本项目任务书；报告按任务书路径落盘并在首行手写任务编号/版本/产物版本/日期；结单改为直接在终端输出报告路径、产物版本与摘要。
