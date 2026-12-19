# Verify：独立验收工位（v2）

归入三级验收工位，负责在洁净隔离上下文（按本地 `config.toml` **性价比优先 + 自动避开 L3 同家族降级链**选型）中独立核验交付物、落盘验收记录并回传结构化结论与归因（目标代码/正文仓严格只读，叶子节点）。

- 在代码/正文类 L3 交付后由宿主自动衔接拉起，读取任务书与 L3 交付报告，按风险与分级独立复验全部 A 项（返工按条件继承一致通过项，严格级与发布门全量回归）。
- 验收记录直接写入 `ANULUS_VERIFY_REPORT_PATH`，重型验收证据写入 `ANULUS_EVIDENCE_DIR`。
- 调用 `anulus_report_outcome` 返回 `passed`、`rework`（必填 `reason_code`）或 `needs_human`（`reason_code="human_gate"`，仅作「自动化/可核验项已全部通过、下列项目本次无法自动验证」的客观事实标记，不替 L2 决定是否立刻打断用户），由宿主在验收完毕后一次性唤醒 L2。

使用 [`verify-core`](../skills/verify-core/SKILL.md) 与 [protocol.md](../protocol.md)。
