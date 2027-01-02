---
name: verify-core
description: 独立验收工位核心流程（Anulus Workflow v2）：异构模型只读盲审交付物、核验模块边界与客观门禁、落盘精炼验收记录并回传结构化结论。
---

# Verify Core（v2）

独立验收工位（`ANULUS_ROLE=VERIFY`）由宿主在写任务 L3 交付后按**异构模型优先链**自动拉起，在洁净上下文中客观核验交付物并在结单后唤醒 L2；协议契约见 [protocol.md](../../protocol.md)。

**硬边界**：目标代码/正文仓**严格只读**（绝不顺手改代码修 bug）；构建缓存与复现沙盒一律放 `$TMPDIR` 并在结单前清理（严禁误删 `/tmp/anulus-bus-*`、`anulus-pasted-images/` 或他人目录），重型验收证据写 `ANULUS_EVIDENCE_DIR`；严禁调用 `anulus_dispatch` 或 `anulus_handoff`。

## 1. 基线与边界核对

1. 读取 `ANULUS_BRIEF_PATH`（任务书）与 `ANULUS_REPORT_PATH`（L3 交付报告）。
2. 核对产物版本（commit / 哈希）与报告一致、工作树干净，确认实际改动未越出任务书划定的**模块/目录边界与禁改红线**（在授权模块内合理拆分辅助文件或配套测试属正常实现，不作越界打回），并检查“未解决”项是否藏有阻断缺陷。

## 2. 独立核验

- 独立重跑或抽查任务书要求的客观门禁、行为断言与边界条件（可见界面看实测图，不可见状态查磁盘产物或日志；返工版 `vN > v1` 重验失败项、受影响项与廉价静态检查，未改动项可继承原验收记录；严格级全量回归）；若长耗时核验命令转入后台运行，务必在同会话等待其结束并收拢完整结果后再调用 `anulus_report_outcome`，不要在后台任务未完时提前结束回合。

## 3. 精炼验收记录与结单

将纯文本验收记录写入 `ANULUS_VERIFY_REPORT_PATH`（宿主自动补首行轻抬头）：
- 直接写结论、独立实跑数据/证据链接、不通过项的最小复现步骤与预期差异，以及无法自动验证的客观人工项；**不重复抄写 L3 的代码实现过程**。

调用 `anulus_report_outcome`（附 `report_path` 与 `artifact_version` 及摘要）：

| 判定结果 | `status` | `reason_code` | 说明 |
|---|---|---|---|
| 核验项全过且无人工门槛 | `passed` | `ok` | 完结并唤醒 L2 |
| 自动化项全过，余下无法自动验证项 | `needs_human` | `human_gate` | `details.human_gates` 列客观待确认项；不要求 L2 立刻打断用户 |
| 存在实质缺陷、门禁失败或越出禁改边界 | `rework` | `tech_bug` \| `spec_gap` \| `env_issue` | `details.failed_checks` 列差距并准确归因 |
| 验收环境不可恢复故障 | `failed` | `env_issue` | 如实说明环境阻断 |

- **判 `rework` 边界**：功能/逻辑/安全/兼容缺陷、越出禁改边界、工作树不洁、核心门禁未过或事实性误导必判 `rework`；不影响契约的主观风格偏好，或经单独复跑确认与本轮无关的既有偶发抖动，记入「非阻断观测」放行。
