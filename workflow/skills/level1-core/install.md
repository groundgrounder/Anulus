# 核心 skill 同步（v2）

通用任务 skill 由全局机制加载，领域类别 skill 留驻各二级工作区，均不经本流程。

1. **托管优先（默认零副本）**：Anulus 启动各角色 PTY 时按 `config.toml` 将 `ANULUS_SKILL_PATH` 直接指向核心包的 `skills/<role>/SKILL.md`，无需在各工作区维护手工副本；`L3` 与 `VERIFY` 永远直载源路径。
2. **本地发现同步（仅按需）**：若独立 CLI 需通过工作区 `.agents/skills/` 自动发现 `level1-core` / `level2-core`，使用确定性同步命令按 `manifest.yaml` 校验差异（发现本地修改先交用户确认，不静默覆盖），写入对应 `VERSION` 后验证无漂移。
