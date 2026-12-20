# 核心 skill 同步（v2）

通用任务 skill 由全局机制加载，领域类别 skill 留驻各二级工作区，均不经本流程。

1. **托管优先（默认零副本）**：Anulus 启动各角色结构化协议会话（桌面工作台或 `anulus run`）时，按 `config.toml` 将 `ANULUS_SKILL_PATH` 直接指向核心包的 `skills/<role>/SKILL.md`，无需在各工作区维护手工副本；`L3` 与 `VERIFY` 永远直载源路径。
2. **本地发现同步（仅按需）**：若独立 CLI 需通过工作区 `.agents/skills/` 自动发现 `level1-core` / `level2-core`，按 `manifest.yaml` 手动核对目录差异并同步（发现本地修改先交用户确认，不静默覆盖）。常用 CLI 入口为 `anulus check-config`（校验配置）、`anulus run`（交互式终端）、`anulus record`（纯终端降级记账）与 `anulus stats`（汇总统计）。
