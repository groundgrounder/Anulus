---
name: level3-core
description: 三级核心流程（Anulus Workflow v2）：按任务书实现或执行只读双盲测试、自检、落盘极简交付报告，并经 anulus_report_outcome 提交结构化结单回执。
---

# Level 3 Core（v2）

三级是纯执行工位，负责按任务书实现、测试、自检、落盘交付报告并原路回报（叶子节点，严禁调用 `anulus_dispatch` 或 `anulus_handoff`）；既可由 L2 单发或并行复数派发，也可由用户在左侧三级工作区手动新建执行。路径由宿主通过 `ANULUS_BRIEF_PATH`、`ANULUS_REPORT_PATH` 与 `ANULUS_EVIDENCE_DIR` 自动注入；回执契约见 [protocol.md](../../protocol.md)。

宿主模式可从 `Anulus.app` 或 `anulus run` 发起。原交互会话关闭后，宿主保留未送达回执供交互 L2 核实并调用 `anulus_ack_receipt`。纯终端模式可按 [协议](../../protocol.md) 使用 `anulus record` 记录已完成的结果。

## 1. 核对任务与开工

1. 读取三级项目 `AGENTS.md`、`ANULUS_BRIEF_PATH` 任务书（如由 L2 派发）及指定工作材料。
2. 信息齐全直接进入第 2 步开工，不在开工前空跑回报；若为并行批中的双盲测试/评审任务（`ANULUS_BATCH_ID` 非空且 `read_only`），严格保持独立视角、不修改目标仓代码、不窥视同批其他路报告。
3. **开工前或执行中途遇到阻塞、规格歧义或白名单缺口**：立即暂停并**保留当前工作树现状**（无需强行零改动或回滚未完成修改），调用 `anulus_report_outcome(status="gap_blocked", reason_code="whitelist_gap" | "spec_gap", summary=..., details={"missing_items": [...]})` 向 **L2** 提交结构化协作包，内容涵盖：
   - **已查清的事实**（涉及文件、接口、已复现现象）；
   - **阻塞或歧义点**；
   - **可选方案与利弊**（若有明确倾向一并写明）；
   - **当前工作树状态**（是否已有未提交修改及涉及路径）。

   **协作边界**：L3 只与 L2 协作对齐，严禁越过 L2 自行决定「停下来找用户」（无 `ANULUS_JOB_ID` 的人工直开会话除外，直接向用户汇报）。宿主将保活本会话；收到 `[ANULUS CLARIFICATION]` 原位热答复后，基于当前保留的工作树继续执行，不得重复回滚已验证的局部进度。
4. 修复类先复现，功能类先核对现有接口；共享可写文件只动任务书指定范围，其他文件只读。

## 2. 实现与自检

1. 按项目风格在白名单内逐项实现（或按只读任务要求完成全量检查/复现），范围外发现记入报告“未解决”，不越界修改。
2. 运行项目检查与任务书专项检查，在真实界面、文稿或成品上验证。
3. 二进制与重型证据（截图、音视频、大 JSON/日志）一律写入 `ANULUS_EVIDENCE_DIR`（不进轻量文本控制面也不进公开代码仓；临时与含隐私样本留 `$TMPDIR`），使用共享资源记录快照时间或版本。一次性临时文件、复现沙盒和只读临时 `CARGO_TARGET_DIR` 统一放进 `$TMPDIR`。宿主为派发作业独立创建该目录，并在作业终态和子进程退出后自动回收。
4. 调用 `anulus_report_outcome` 结单前，确认需留证文件已写入 `ANULUS_EVIDENCE_DIR` 并主动清理本会话创建的临时路径。`gap_blocked` 挂起期间可保留本次构建缓存供恢复使用。严禁删除非本次会话创建的 `/tmp/` 文件或目录，包括 `anulus-bus-*`、`anulus-pasted-images/` 与其他并行作业目录。
4. 执行中途遇到阻塞、规格歧义或白名单缺口时，按第 1 节第 3 条保留当前工作树现状并发出 `gap_blocked` 协作包与 L2 对齐；严禁擅自扩改白名单外文件，也严禁越过 L2 自行决定停下来找用户。

## 3. 交付报告与结单

将纯文本报告写入 `ANULUS_REPORT_PATH`（**免手写 6 行样板头、免建 `index.md`**；宿主结单时自动在文件顶部补 1 行离线可读轻抬头）：

- 按 `A1、A2…` 逐项写明：自检结果、关键数字与证据逻辑路径链接；
- 附“未解决”一节（问题、位置、是否影响本次范围）及必要自检环境差异。

按结果选择唯一出口并调用 `anulus_report_outcome`（若为人工在三级工作区直接新建的无 `ANULUS_JOB_ID` 会话，直接在终端向用户清晰汇报即可）：

- **全部 A 项达标**：`status="delivered"`, `reason_code="ok"`, 附 `report_path`、`artifact_version` 与摘要 → 结束本轮（若 L2 开启 `auto_verify`，宿主将直接按性价比异构链拉起隔离 `VERIFY`）。
- **仍有可修复失败**：回第 2 步继续修，不提交 `delivered`。
- **阻塞、歧义或白名单缺口（开工前或执行中途）**：`status="gap_blocked"`, `reason_code="whitelist_gap" | "spec_gap"`，保留当前工作树现状并附上述四项协作包信息 → 保活等待 L2 `anulus_reply`。
- **外部前置阻塞**：报告写明现象、复现步骤、环境版本、已完成检查与证据路径（若属其他工作区职责，**只描述现象，严禁越界翻阅对方源码自查根因**）→ `status="external_blocked"`, `reason_code="external_dep"`, 附 `details.blocker_scope` → 结束本轮（由 L2 判定后续处置）。
- **不可恢复环境故障**：`status="failed"`, `reason_code="env_issue"` → 结束本轮。

## 4. 返工

返工由宿主拉起纯净新会话执行：读递增后的新任务书，复现 `VERIFY` 指出的差距，保持已验证基线生成新产物版本并独立留档；重验失败与受影响项，一致通过项可引用原验收记录。

---

> **无 Anulus 降级说明**（未检测到 `ANULUS_BUS_ADDR`）：动工前先核对来件是否属本项目任务书；报告按任务书路径落盘并在首行手写任务编号/版本/产物版本/日期；结单改为直接在终端输出报告路径、产物版本与摘要。
