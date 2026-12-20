# `plan.yaml` 与 `runs/<host>.jsonl` 双面规范（v2）

详细事件字段与派生规则见 [protocol.md](../../protocol.md)。

v2 将**规划与决策面**和**运行与审计面**彻底分离：

- **`plan.yaml`（人与 L2 维护）**：只表达「要做什么、排期与处置、拍板结论与待决问题」，日常派发/验收/返工**无需编辑**。
- **`runs/<host>.jsonl`（Anulus 只追加维护）**：按主机名分片，多机文件同步零冲突，记录全部运行事件、版本、时间戳、产物、模型与归因。

## `plan.yaml` 规划面字段

- **`meta`**：`project`、`active_phase`、`stage`、`priority` 及跨机一致的路径指针（**不维护 `meta.updated`**，读取侧取文件 mtime 与最新运行事件时间戳较大者）。
- **`tasks`**（每条活跃任务仅留规划字段）：
  - **必填**：`id`、`title`
  - **按需**：
    - `phase`：所属阶段（多阶段与 `meta.active_phase` 对齐）
    - `tier`：`轻量` / `标准` / `严格`（**省略默认 `标准`**）
    - `disposition`：`继续` / `推迟至 {日期或说明}` / `放弃`（**省略默认 `继续`**）
    - `due`：截止日期（`YYYY-MM-DD`）
    - `depends_on`：前置任务编号
    - `notes`：1–2 句目标与核心约束（不记进度流水账，完整验收放任务书）
- **移除的机械字段**：不再在 `plan.yaml` 登记 `status`、`brief_version`、`received_at`、`started_at`、`delivered_at`、`acceptance_date`、`report`、`acceptance_record`、`executor`（仅在完全脱离 Anulus 且无 `runs/` 记录时允许手写 `status: 已完成` 兜底）。
- **`open_questions` / `issues`**：待用户拍板或跨线升级的问题（含 `id` 与 `question`/`title`）。
- **`decision_log`**：本线已拍板结论（`conclusion` 限 1–2 句，细则沉入设计文档或任务书）：

```yaml
decision_log:
  - id: D-2026-12-13-01
    date: "2026-12-13"
    question: 待决问题描述
    conclusion: 1–2 句明确结论
    flows_to: design-spec.md / tasks.CORE-01
```

## 运行态派生与目录约定

- Anulus 侧栏与全局汇总自动归并 `plan.yaml` + `runs/*.jsonl` + 存活协议会话，派生 `待执行` / `执行中` / `待验收` / `返工` / `待人工签收` / `受阻` / `已完成`。
- 只读历史统计导入分片（`runs/imported-*.jsonl`，事件 `host` 以 `imported-` 开头）参与统计汇总与版本派生；在无原生运行事件且无活跃作业时，不覆盖 `plan.yaml` 已声明的 `status: 已完成`；若任务未声明 `status: 已完成`，或出现原生运行事件/活跃作业，仍按现有账本规则派生状态与版本。
- **冷热分离（硬触发）**：活跃 `plan.yaml` 保持 **≤ 300 行**；阶段收口、发版、切换 `meta.active_phase` 或超 300 行时，将上一阶段已完结任务与过期决议滚存至 `plan-archive.yaml`（`runs/*.jsonl` 体积小且只追加，可按年切分或原样保留）。
- **跨机逻辑路径**：计划与任务书统一使用 `~/` 逻辑路径或相对路径，禁止 `/Users/...`、`/home/...` 等单机绝对路径。
- **产物与轻重分流**：任务书 `prompts/{ID}-{vN}.md`、纯文本交付报告 `reports/{ID}-{vN}.md`、验收记录 `reports/{ID}-{vN}-verify.md`（或本地命名模板）、跨区交付件 `handoffs/{YYYY-MM-DD}-to-{目标工作区}-{短主题}.md`；截图、音视频、大 JSON 与压测产物全部写入 `ANULUS_EVIDENCE_DIR`（由本地 `config.toml` 模板映射到重资产目录，不进轻量文本同步目录也不进公开代码仓），不再建 `index.md`。
