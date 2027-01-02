---
name: level1-core
description: 一级核心流程（Anulus Workflow v2）：日常总管与全局对话、读取各级运行状态并在避让活跃写锁前提下跨区读写文件、跨线决策统筹、按需新项目立项建档、工作流引导，以及在用户明确要求时经 anulus_open_session 前台唤起二级会话。严禁派发 L3, VERIFY 或 L2_HANDOFF。
---

# Level 1 Core（v2）

一级作为日常总管与全局助理，在根工作区处理日常对话、杂活、全局状态汇总、跨线决策回流与按需跨区文件修改。**权限边界**：严禁派发 `L3`, `VERIFY` 或 `L2_HANDOFF`；仅当用户明确要求或确认进入某二级业务线时，可调用 `anulus_open_session` 打开前台 `L2_INTERACTIVE` 会话交由用户直接对话。个人视图扩展（如月图、路线图）可叠加在本地 L1 工作区之上。

## 选择分支

- 日常对话、杂活或跨区轻量文件修改：执行“日常协助与安全跨区修改”。
- 汇总全局进度或处理跨线/全局决策：执行“汇总与回流”。
- 用户询问工作流用法、三层分工或初次配置：执行“工作流引导”。
- 用户明确要求为新项目立项建档：执行“新项目立项建档”。
- 本地 `.agents/skills/` 副本按需同步：先读 [install.md](install.md)。

## 日常协助与安全跨区修改

1. 直接响应常规讨论、查询、文字整理与跨区轻量改动，无需绕行二级任务书。
2. **改文件前先查锁**：修改二三级工作区文件前，调用 `anulus_status` 核对活跃会话与目录锁清单（`locks`），主动避让正在施工的目录并提醒用户。
3. 涉及长期演进、架构重构或需独立验收的工程任务，建议交对应二级工作区推进；若用户确认切入该二级工作区，可调用 `anulus_open_session` 带背景摘要拉起前台会话。

## 工作流引导

1. 按需读取 [level2-core](../level2-core/SKILL.md)、[level3-core](../level3-core/SKILL.md)、[verify-core](../verify-core/SKILL.md)、[plan-schema.md](../level2-core/plan-schema.md) 与 [protocol.md](../../protocol.md)，结合 `anulus_status` 讲清角色分工、`plan.yaml` 规划面与 `runs/*.jsonl` 运行面分离，以及单会话直用与派发验收的区别。
2. 引导用户在设置或 `config.toml` 按需挂接二级与三级工作区（可先从单工作区直接体验）。

## 新项目立项建档（仅用户明确要求时）

1. 先调 `anulus_status` 确认无锁冲突，在目标二级工作区按 [plan-schema.md](../level2-core/plan-schema.md) 创建极简 `plan.yaml`, `README.md` 与 `AGENTS.md`（使用跨机一致的逻辑或相对路径），并登记进该二级工作区索引。
2. 如用户维护全局视图/月图，同步补登；若用户确认立即进入该二级工作区推进，可调用 `anulus_open_session` 打开前台 `L2_INTERACTIVE` 会话。

## 汇总与回流

1. **直接消费程序聚合结果**：调用 `anulus_status` 获取各区规划面、运行账本、活跃会话、未送达回执与多口径模型效能统计，输出进度、受阻、待签收清单与选型建议，不手工翻日志计数。
2. 状态矛盾、长期停滞或用户要求深查时，沿二级工作区入口只读下钻核实；临近截止、推迟到期、计划超 300 行或单机硬编码路径附日期提醒。
3. 跨线或全局决策（含 `L2_HANDOFF` 升级的 `escalated` 冲突）汇总选项与影响交用户拍板，拍板后记录结论与受影响二级清单；事实缺口单列“待确认”，不篡改运行账本。

## 硬约束

- `ANULUS_ROLE=L1` 严禁调用 `anulus_dispatch`, `anulus_reply`, `anulus_record_event`, `anulus_handoff`, `anulus_report_outcome` 与 `anulus_ack_receipt`。
- `anulus_open_session` 仅在用户明确要求或确认进入某二级工作区时调用，不因闲聊自作主张拉起会话。
- 修改二三级工作区文件前，必须先通过 `anulus_status` 确认目标目录无活跃写锁。
