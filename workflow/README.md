# Anulus Three-Tier Workflow v2

> **状态：草案（`v2.0.0-draft` · 2026-12-14）**。
> 本目录提供 Anulus 的通用三级工作流、双通道协议和核心技能，作为随项目维护的开源工作流套件。

## 设计原则

v2 面向新一代强推理模型与一体式原生多引擎 PTY 工作台（Anulus）协同设计：

- **守住质量防线**：书面 `A1..An` 验收清单、白名单边界、独立异构盲审验收、技术返工纯净新会话、L1 无派发权、宿主硬护栏、纯文本与重型证据分流。
- **信任强模型、砍掉机械税**：凡 `anulus-core` 在派发与结单时已掌握的状态、版本、路径、时间戳、模型与归因，全部交由宿主确定性接管，不再让 LLM 手改台账、抄写样板头或空转唤醒；对前台 L2 的热答复与返工由模型自主判断推进或停下问人，不设死板小轮次阻拦。
- **公私彻底解耦**：本规范不包含私有目录结构、个人项目、领域命名或具体模型代号；具体工作区拓扑、证据目录模板、性价比模型降级链、审批黑名单与个人 L1 扩展（如月图）全部保存在本地 `config.toml` 与个人工作区中。

## 核心特性

| 维度 | 设计要点 |
|---|---|
| **双面状态与自动统计** | `plan.yaml` 纯做规划与决策面；运行态、真实 `engine`/`model`（不设 `model_alias`）、耗时、归因与可选 `usage` 由宿主自动追加至 `runs/<host>.jsonl` 并跨机去重聚合，不再由 L1 手工统计模型数据 |
| **L1 角色边界** | L1 负责日常对话、全局汇总、跨线统筹与按需直改下游文件（改动前查 `anulus_status` 避让活跃施工目录）；**协议层严格禁止启动或派发任何下游 Agent** |
| **并行批调度与单跳流水线** | `anulus_dispatch` 支持单发与**并行复数 L3**（如双盲全量测试，共享读锁 / 写锁隔离，支持 `batch_id` 齐活汇总唤醒）；代码交付默认 `auto_verify=true` 自动衔接异构 `VERIFY`，验收完一次性唤醒 L2；开工前 `gap_blocked` 保活原 PTY 由 L2 自主 `anulus_reply` |
| **极简任务书与报告** | 路径与元数据由宿主环境变量注入，任务书只写 3 块干货；砍掉 6 行报告头与 `index.md`，宿主在文件顶部自动补 1 行离线可读轻抬头 |
| **性价比异构模型路由** | L2 按语义 `profile` 派发；`VERIFY` 按本地 `config.toml` 配置的**性价比优先 + 自动避开 L3 同家族降级链**选型（支持按标准/严格分档配置） |
| **独立验收与归因** | 内置极薄 `verify-core`（代码仓严格只读、必填 `reason_code` 枚举），天然产出准确返工统计 |
| **跨区 Handoff 闭环（v0.2）** | 发起方 L2 只描述现象与复现，宿主拉起目标区独立 `L2_HANDOFF`（强制 worktree、最多 1 跳、后台防失控护栏），目标 L2 评估、派修、验收完毕后原路回执 `delivered`，撞排期或超界立即 `escalated` |
| **审批辅助策略** | 优先透传各 CLI 原生审批配置，后台卡审批即点亮侧栏状态灯；本地设置提供 `manual`（默认）/ `allowlist` / 带高危黑名单拦截的 `denylist` 三档策略 |

## 目录结构

```text
workflow/
├── README.md                  # 本说明与设计原则
├── protocol.md                # Anulus 双通道（PTY + MCP）、并行批调度、runs/<host>.jsonl、审批策略与硬护栏契约
├── process.md                 # 跨层流程、权限矩阵与分级验收主体
├── manifest.yaml              # 核心包清单（含 verify-core）
├── roles/
│   ├── user.md
│   ├── level1.md
│   ├── level2.md
│   ├── level3.md
│   └── verify.md
└── skills/
    ├── level1-core/
    │   ├── SKILL.md
    │   └── install.md
    ├── level2-core/
    │   ├── SKILL.md
    │   └── plan-schema.md
    ├── level3-core/
    │   └── SKILL.md
    └── verify-core/
        └── SKILL.md
```

## 启用门槛

1. **Anulus v0.1.0 实机闭环**：完成至少 3 次真实 `L2 → L3 → VERIFY`（含单发 `auto_verify` 与并行复数 L3 双盲场景）及 `gap_blocked → anulus_reply` 闭环验证。
2. **协议实测回写**：根据真机联调修正 [protocol.md](protocol.md) 的字段、回注避让阈值、审批识别策略与事件格式。
3. **用户拍板灰度切换**：经用户批准后，先在单个试点工作区灰度启用，再逐步切换其余工作区。
