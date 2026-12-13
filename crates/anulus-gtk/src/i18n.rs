// Locale selection lives here when a second locale is added.
macro_rules! resources {
    ($($key:ident => $text:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Key { $($key),* }

        pub fn text(key: Key) -> &'static str {
            match key { $(Key::$key => $text),* }
        }

        #[cfg(test)]
        pub const RESOURCES: &[(Key, &str, &str)] = &[
            $((Key::$key, stringify!($key), $text)),*
        ];
    }
}

resources! {
    AppTitle => "Anulus",
    WorkspaceTitle => "工作区",
    FilesTitle => "文件",
    L1Section => "一级工作区",
    L2Section => "二级工作区",
    L3Section => "三级工作区",
    VerifyLabel => "独立验收",
    SettingsTitle => "设置",
    StatsTitle => "统计",
    NewSessionBtn => "新建会话",
    SelectWorkspace => "选择工作区，或新建会话",
    SelectFile => "选择工作区后浏览文件",
    ConfigMissing => "无法加载配置。检查配置文件后重新打开 Anulus。",
    Loading => "正在加载…",
    ProfileLabel => "画像",
    EngineLabel => "工具",
    ModelLabel => "模型",
    SessionNameLabel => "名称",
    DefaultModel => "留空时使用工具的默认模型",
    RouteLabel => "按画像选择",
    ProxyLabel => "代理",
    FollowRules => "跟随规则",
    ForceEnable => "强制开启",
    ForceDisable => "强制关闭",
    PendingLabel => "待执行",
    RunningLabel => "运行中",
    VerifyPendingLabel => "待验收",
    ReworkLabel => "返工",
    NeedsHumanLabel => "待人工签收",
    CompletedLabel => "已完成",
    ExitedLabel => "已退出",
    BlockedLabel => "受阻",
    ApprovalLabel => "待确认",
    ApprovalMessage => "工具正在等待审批。请在终端中处理。",
    ReplyLabel => "待回复",
    DispatchLabel => "待确认派发",
    DispatchSection => "派发",
    AllowBtn => "放行",
    DenyBtn => "拒绝",
    BatchLabel => "并行批次",
    ReturnBtn => "返回上级",
    InboxBtn => "投递回执",
    StopBtn => "中止",
    SignBtn => "人工签收",
    OverrideBtn => "人工完结",
    SignSummary => "用户确认任务已完成",
    CopyMenu => "复制",
    PasteMenu => "粘贴",
    BackBtn => "返回文件夹",
    ExternalBtn => "外部打开",
    ReloadBtn => "重新加载",
    KeepBtn => "保留当前",
    ConflictMessage => "文件已在外部修改。选择重新加载或保留当前内容。",
    DiscardTitle => "放弃编辑",
    DiscardMessage => "文件有未保存的更改。是否放弃更改？",
    DiscardBtn => "放弃更改",
    SaveBtn => "保存",
    SavedMessage => "已保存",
    FileEmpty => "此文件夹为空",
    GenericError => "操作失败",
    FileError => "无法读取文件。请检查路径和权限。",
    SaveError => "无法保存文件。请检查文件权限。",
    OpenError => "无法打开文件。请检查外部编辑器命令。",
    LargeFile => "仅支持 2 MB 以内的文本文件",
    StartError => "无法创建会话。请检查所选画像、工具和代理。",
    SettingsError => "设置无效或无法写入。请检查输入和文件权限。",
    ProxyError => "代理规则格式有误。请检查选项和值。",
    EditorError => "外部编辑器命令中的引号不匹配",
    DispatchConfirmLabel => "派发前确认",
    ApprovalIndicatorLabel => "待确认提醒",
    ProxyRulesLabel => "代理规则",
    ProxyRulesHint => "使用 TOML 编辑代理配置。每条规则可匹配工具、模型家族或模型。",
    DirectLabel => "未匹配时直连",
    EditorLabel => "外部编辑器",
    EditorHint => "留空时使用系统默认程序。用引号括起包含空格的单个参数。",
    SummaryTitle => "总览",
    FamilyTitle => "模型家族",
    ModelsTitle => "真实模型",
    EnginesTitle => "工具",
    ProfilesTitle => "档位",
    WorkspacesTitle => "工作区",
    QualityTitle => "三级返工",
    TrialLabel => "试跑中",
    UnknownLabel => "未知",
    RecordsLabel => "运行次数",
    ReworksLabel => "返工次数",
    FailuresLabel => "失败次数",
    DurationLabel => "平均耗时",
    SecondsLabel => "秒",
    TokensLabel => "用量",
    CostLabel => "费用",
    PassLabel => "验收通过",
    DefectsLabel => "技术问题",
    ReworkRateLabel => "返工率",
    ExportTitle => "导出统计",
    JsonBtn => "JSON",
    CsvBtn => "CSV",
    MarkdownBtn => "Markdown",
    StatsError => "无法读取统计。请检查运行账本。",
    NoStats => "暂无记录",
    DiagnosticsTitle => "运行诊断",
    DiagnosticsMessage => "部分运行信息无法读取或保存。详情可在诊断中查看。",
    CloseTitle => "退出 Anulus",
    CloseMessage => "仍有会话在运行。退出会结束所有会话。",
    QuitBtn => "退出",
    CancelBtn => "取消",
    ConfirmBtn => "确认",
    CreateBtn => "创建",
    CloseBtn => "关闭",
    DefaultConfigLabel => "config.toml",
    CliUsage => "用法：anulus-gtk [--config 路径] [--color-scheme light|dark]",
    DiagDetails => "详细信息",
}

pub fn status(status: anulus_core::ledger::TaskStatus) -> &'static str {
    use anulus_core::ledger::TaskStatus;
    text(match status {
        TaskStatus::Pending => Key::PendingLabel,
        TaskStatus::Running => Key::RunningLabel,
        TaskStatus::PendingVerification => Key::VerifyPendingLabel,
        TaskStatus::Rework => Key::ReworkLabel,
        TaskStatus::NeedsHuman => Key::NeedsHumanLabel,
        TaskStatus::Blocked => Key::BlockedLabel,
        TaskStatus::Completed => Key::CompletedLabel,
    })
}

pub fn role(role: anulus_core::Role) -> &'static str {
    text(match role {
        anulus_core::Role::L1 => Key::L1Section,
        anulus_core::Role::L2Interactive | anulus_core::Role::L2Handoff => Key::L2Section,
        anulus_core::Role::L3 => Key::L3Section,
        anulus_core::Role::Verify => Key::VerifyLabel,
    })
}
