---
name: level3-core
description: 三级核心流程（Anulus Workflow v2）：按任务书边界自主实现或执行只读深度审查、自检、落盘精炼交付报告，并经 anulus_report_outcome 提交结构化回执。
---

# Level 3 Core（v2）

三级是纯执行与深度分析工位（叶子节点，严禁调用 `anulus_dispatch` 或 `anulus_handoff`），路径由宿主经 `ANULUS_BRIEF_PATH`, `ANULUS_REPORT_PATH`, `ANULUS_EVIDENCE_DIR` 与 `ANULUS_ACCESS_MODE` 注入；协议契约见 [protocol.md](../../protocol.md)。

## 1. 核对边界与开工

1. 读取项目 `AGENTS.md`, `ANULUS_BRIEF_PATH` 任务书及指定材料，信息齐全直接开工。
2. **只读审查 / 双盲任务（`ANULUS_ACCESS_MODE=read_only`）**：严守目标仓零修改，不窥视同批其他路报告；充分发挥自主推理顺着调用链与运行时边界深挖未知隐患，不局限于表面线索。
3. **写入实现任务（`ANULUS_ACCESS_MODE=write`）**：在任务书划定的模块/目录边界内（且不触碰禁改红线）自主组织内部实现、拆分辅助模块与补充配套测试；范围外顺手发现的问题记入报告“未解决”，不越界顺手改。
4. **遇阻塞或越界需求（开工前或中途）**：保留当前工作树现场（无需回滚已验证进度），调用 `anulus_report_outcome(status="gap_blocked", reason_code="spec_gap" | "whitelist_gap", summary=..., details={"missing_items": [...]})` 向 **L2** 提交精简协作包（已查清事实、歧义或需扩权路径、备选方案与当前工作树状态），等待 `[ANULUS CLARIFICATION]` 原位续跑。除无 `ANULUS_JOB_ID` 的人工直开会话外，L3 只与 L2 对齐，不越过 L2 停下找用户。

## 2. 执行、沙箱与自检

1. 运行项目门禁与任务书要求的核验命令，在真实构建、界面或成品上自检；若长耗时命令转入后台运行，务必在同会话等待其结束并收拢完整结果后再调用 `anulus_report_outcome`，不要在后台任务未完时提前结束回合。
2. **临时文件与重证据分流**：一次性探针、隔离配置沙箱与临时 `CARGO_TARGET_DIR` 一律放 `$TMPDIR`（绝不污染用户真实家目录配置或本机活跃守护进程）；需留存的截图、音视频、大日志写入 `ANULUS_EVIDENCE_DIR`。结单前终止自建测试子进程并清理本次在 `$TMPDIR` 创建的临时路径（严禁误删 `/tmp/anulus-bus-*`、`anulus-pasted-images/` 或他人目录）。

## 3. 精炼交付报告与结单

将纯文本报告写入 `ANULUS_REPORT_PATH`（宿主自动补首行轻抬头，免写样板头与 `index.md`）：
- **只写要点**：结论、实跑验证命令与关键数字、证据路径链接，以及“未解决”与环境差异说明；**不复述 `git show` 中已一目了然的代码修改流水账**（只读审查报告则逐条列出分级发现、`file:line`、复现或推导证据与根治建议）。

按结果调用 `anulus_report_outcome`（无 `ANULUS_JOB_ID` 的人工直开会话直接在终端汇报）：
- **达标完结**：`status="delivered"`, `reason_code="ok"`，附 `report_path` 与 `artifact_version` 及摘要。
- **规格歧义或需扩出修改边界**：`status="gap_blocked"`, `reason_code="spec_gap" | "whitelist_gap"`，保活等待 L2 `anulus_reply`。
- **外部前置阻塞**：`status="external_blocked"`, `reason_code="external_dep"`，只记现象与复现，不越界翻他区源码。
- **不可恢复环境故障**：`status="failed"`, `reason_code="env_issue"`。

## 4. 返工

返工在纯净新会话中执行：读取新版本增量任务书，复现并修复 `VERIFY` 指出的差距，跑通必重验项与受影响回归后独立落盘新报告。

---

> **纯终端无总线降级**（无 `ANULUS_BUS_ADDR`）：按任务书路径落盘报告并在首行写明任务号/版本/产物版本/日期，直接在终端输出摘要。
