---
name: verify-core
description: 独立验收工位核心流程（Anulus Workflow v2）：归入三级验收工位，按本地性价比优先异构降级链选型、代码仓严格只读盲审交付物、落盘验收记录并回传结构化结论与返工归因。
---

# Verify Core（v2）

独立验收工位（`ANULUS_ROLE=VERIFY`，归入三级验收工位）由宿主在代码/正文类 L3 交付后自动衔接拉起，默认按用户本地 `config.toml` 配置的**性价比优先 + 自动避开 L3 同家族降级链**选型（支持标准/严格分档），在洁净上下文中客观判定交付是否达标、落盘验收记录并在结单后由宿主一次性唤醒 L2；回执契约见 [protocol.md](../../protocol.md)。

**硬边界**：对目标代码/正文仓库**严格只读**（绝不顺手改代码修 bug）；仅允许运行检查/测试/抓图并写入 `ANULUS_VERIFY_REPORT_PATH` 与 `ANULUS_EVIDENCE_DIR`（临时产物留 `/tmp/`）；严禁调用 `anulus_dispatch` 或 `anulus_handoff`。

## 1. 锁定基线

1. 读取 `ANULUS_BRIEF_PATH`（任务书）与 `ANULUS_REPORT_PATH`（L3 交付报告）。
2. 核对目标工作区当前产物版本与报告声明一致；检查改动是否越出白名单及“未解决”项是否存在隐性阻断。

## 2. 独立核验

- 按风险逐项验证 `A1、A2…`（证据审查、抽查、重算或重跑；性能须同机同口径，可见界面附截图，不可见状态查磁盘结果或结构化日志）。
- **返工继承与全量门槛**：返工版本（`vN > v1`）重验失败项、受影响项与廉价全局约束，代码/脚本/夹具/环境未变的通过项可引用原验收记录继承；**严格级、阶段集成与发布门全量回归**。

## 3. 验收记录与结构化结单

将纯文本验收记录写入 `ANULUS_VERIFY_REPORT_PATH`（免手写样板头、免建 `index.md`，宿主自动补 1 行轻抬头）：逐项写独立结论与证据链接；不通过项给出复现步骤与预期/实际差异；存在人工/视觉/真机门槛时单列并打包便于用户一次集中签收。

调用 `anulus_report_outcome` 提交唯一结论（附 `report_path`、`artifact_version` 与摘要）：

| 判定结果 | `status` | `reason_code` | 说明 |
|---|---|---|---|
| 全部 A 项通过且无人工门槛 | `passed` | `ok` | 直接完结并唤醒 L2 |
| 可自动化/可核验项全通过，余下人工门槛 | `needs_human` | `human_gate` | `details.human_gates` 列出待签收项 |
| 存在未通过 A 项或越界改动 | `rework` | `tech_bug` \| `spec_gap` \| `env_issue` | `details.failed_checks` 列差距；按主因准确归因，唤醒 L2 自主重派或裁决 |
| 验收环境不可恢复故障 | `failed` | `env_issue` | 说明环境阻断 |
