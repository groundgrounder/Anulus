//! Fixed-default-English bilingual string table for the terminal workbench.

pub use anulus_core::TuiLanguage;
use anulus_core::{HistorySessionStatus, Role};

/// Resolve the active interface language without consulting POSIX locale env vars.
///
/// Precedence is strictly: explicit CLI flag > `config.tui.language` > `TuiLanguage::En`.
pub const fn resolve_language(
    cli_override: Option<TuiLanguage>,
    configured: TuiLanguage,
) -> TuiLanguage {
    match cli_override {
        Some(lang) => lang,
        None => configured,
    }
}

/// Parse a `--lang` flag value (`en` or `zh`).
pub fn parse_language_arg(raw: &str) -> Option<TuiLanguage> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "en" | "en-us" | "en_us" => Some(TuiLanguage::En),
        "zh" | "zh-hans" | "zh-cn" | "zh_hans" | "zh_cn" => Some(TuiLanguage::Zh),
        _ => None,
    }
}

macro_rules! resources {
    ($($key:ident => ($en:literal, $zh:literal)),* $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum Key {
            $($key),*
        }

        pub const fn text(lang: TuiLanguage, key: Key) -> &'static str {
            match (lang, key) {
                $((TuiLanguage::En, Key::$key) => $en,)*
                $((TuiLanguage::Zh, Key::$key) => $zh,)*
            }
        }
    };
}

resources! {
    AppTitle => ("Anulus", "Anulus"),
    WorkspacesTab => ("Workspaces", "工作区"),
    HistoryTab => ("History", "历史"),
    SessionTab => ("Session", "会话"),
    FilesTab => ("Files", "文件"),
    Level1Section => ("Level 1", "一级工作区"),
    Level2Section => ("Level 2", "二级工作区"),
    Level3Section => ("Level 3", "三级工作区"),
    NewSessionBtn => ("+ New", "+ 新建"),
    NoSessionsEmpty => ("No active sessions", "暂无活跃会话"),
    HistoryEmpty => ("No history entries", "暂无历史记录"),
    HistoryReadOnlyBanner => ("Read-only transcript preview", "只读历史预览"),
    HistoryReturnBtn => ("Return", "返回"),
    HistoryStatusRunning => ("Running", "运行中"),
    HistoryStatusExited => ("Exited", "已退出"),
    HistoryStatusInterrupted => ("Interrupted", "已中断"),
    HistoryStatusFailed => ("Failed", "失败"),
    HistoryJustNow => ("just now", "刚刚"),
    HistoryMinutesAgo => ("{} min ago", "{} 分钟前"),
    HistoryHoursAgo => ("{} hr ago", "{} 小时前"),
    HistoryDaysAgo => ("{} d ago", "{} 天前"),
    StateReady => ("Ready", "就绪"),
    StateRunning => ("Running", "运行中"),
    StatePendingConfirm => ("Pending Confirmation", "待确认"),
    StateExited => ("Exited", "已退出"),
    StateAwaitingReply => ("Awaiting Reply", "待回复"),
    StateConnecting => ("Connecting…", "连接中…"),
    StateStopping => ("Stopping…", "停止中…"),
    RetryConnectBtn => ("Retry Connection", "重试连接"),
    RemoveFromListBtn => ("Remove from List", "移出列表"),
    PendingDispatchSection => ("Pending Dispatch", "待确认派发"),
    AllowDispatchBtn => ("Allow", "放行"),
    DenyBtn => ("Deny", "拒绝"),
    UndeliveredReceiptSection => ("Undelivered Receipt", "未送达回执"),
    MarkHandledBtn => ("Mark Handled", "已处理"),
    ReturnParentBtn => ("Parent", "返回上级"),
    HostModeShared => ("shared", "共享"),
    HostModeLocal => ("local", "本地"),
    WelcomeTitle => ("Anulus Terminal", "Anulus 终端"),
    WelcomeBody => ("Select a session or create a new one to start.", "选择一个会话，或新建会话开始对话。"),
    WelcomeShortcuts => ("Ctrl+M model · Shift+Tab thought · / commands · Ctrl+D detach", "Ctrl+M 模型 · Shift+Tab 思考 · / 命令 · Ctrl+D 分离"),
    ComposerPlaceholder => ("Type a message…", "输入消息…"),
    ComposerDisabledPreview => ("Input disabled in read-only history preview", "只读历史预览已禁用输入"),
    ComposerDisabledExited => ("Session exited. Retry connection or start a new one.", "会话已退出，可重试连接或新建会话。"),
    ComposerHint => ("Enter send · Shift+Enter newline · Esc stop · q detach", "Enter 发送 · Shift+Enter 换行 · Esc 停止 · q 分离"),
    PastedChipLabel => ("[Pasted {} lines · ×]", "[已粘贴 {} 行 · ×]"),
    RoleUserLabel => ("You", "你"),
    RoleAssistantLabel => ("Assistant", "助手"),
    RoleDispatchLabel => ("Dispatch", "任务派发"),
    RoleReceiptLabel => ("Receipt", "任务回执"),
    RoleReplyLabel => ("Reply", "补充说明"),
    ThoughtLabel => ("Thinking", "思考过程"),
    ToolLabel => ("Tool", "工具调用"),
    SubagentLabel => ("Subagent", "子代理"),
    ViewChangesLabel => ("View Changes", "查看变更"),
    CodePlainLabel => ("Text", "纯文本"),
    TurnCompletedLabel => ("Completed", "已完成"),
    TurnCancelledLabel => ("Stopped", "已停止"),
    TurnFailedLabel => ("Failed", "失败"),
    PlanTitle => ("Execution Steps", "执行步骤"),
    QueuedLabel => ("Queued", "已排队"),
    WithdrawBtn => ("Withdraw", "撤回"),
    ApprovalTitle => ("Confirm Action", "确认操作"),
    AllowOnceBtn => ("Allow Once", "允许一次"),
    AlwaysAllowBtn => ("Always Allow", "始终允许"),
    ApprovalAllowedLabel => ("Allowed", "已允许"),
    ApprovalDeniedLabel => ("Denied", "已拒绝"),
    ApprovalCancelledLabel => ("Cancelled", "已取消"),
    ApprovalExpiredLabel => ("Expired", "已过期"),
    UserInputTitle => ("Input Needed", "需要补充信息"),
    RequiredTag => ("Required", "必填"),
    OptionalTag => ("Optional", "选填"),
    OtherOptionLabel => ("Other", "其他"),
    YesOptionLabel => ("Yes", "是"),
    NoOptionLabel => ("No", "否"),
    SubmitBtn => ("Submit", "提交"),
    SkipBtn => ("Skip", "跳过"),
    UserInputBlankOptionalNotice => ("Optional items remain blank. Submit again to send.", "仍有选填项未作答，再次提交将留空发送。"),
    UserInputErrRequired => ("This field is required", "请填写此项"),
    UserInputErrInteger => ("Enter a valid integer", "请输入有效的整数"),
    UserInputErrNumber => ("Enter a valid number", "请输入有效的数字"),
    UserInputErrMinPrefix => ("Select at least {}", "至少选择 {} 项"),
    UserInputErrMaxPrefix => ("Select at most {}", "最多选择 {} 项"),
    UserInputErrOtherBlank => ("Enter a custom answer", "请填写自定义内容"),
    UserInputErrTextLimit => ("Input exceeds 4096 bytes", "输入内容超过 4096 字节"),
    UserInputSecretMask => ("••••••", "••••••"),
    UserInputHintKeys => ("Tab next · Space toggle · Enter submit", "Tab 切换 · Space 勾选 · Enter 提交"),
    ModelLabel => ("Model", "模型"),
    ModelDefaultLabel => ("Default", "默认"),
    ModelPickerTitle => ("Select Model", "选择模型"),
    ModelEmptyLabel => ("No models listed", "暂无可选模型"),
    ModelSwitchedToast => ("Model switched", "已切换模型"),
    ThoughtLevelTitle => ("Thought Level", "思考强度"),
    ThoughtEmptyLabel => ("Default thought level", "默认思考强度"),
    ThoughtSwitchedToast => ("Thought level switched", "已切换思考强度"),
    PermissionTitle => ("Permission", "操作权限"),
    PermissionAskLabel => ("Ask", "询问"),
    PermissionAutoLabel => ("Auto", "自动"),
    PermissionLockedToast => ("Permission mode is locked for this session", "当前会话的操作权限已锁定"),
    PermissionSwitchedToast => ("Permission mode switched", "已切换操作权限"),
    SlashPickerTitle => ("Commands", "命令"),
    SlashCmdModelDesc => ("Switch model", "切换模型"),
    SlashCmdThinkDesc => ("Switch thought level", "切换思考强度"),
    SlashCmdModeDesc => ("Switch permission mode", "切换操作权限"),
    SlashCmdNewDesc => ("Start a new session", "新建会话"),
    SlashCmdHistoryDesc => ("Browse session history", "查看历史记录"),
    SlashCmdCancelDesc => ("Stop active turn", "停止当前回合"),
    SlashCmdDetachDesc => ("Detach without stopping sessions", "分离退出并保留会话"),
    SlashCmdHelpDesc => ("Show keyboard shortcuts", "显示快捷键"),
    HelpToast => ("Ctrl+M model · Shift+Tab thought · Ctrl+B nav · Ctrl+\\ files · Ctrl+D detach", "Ctrl+M 模型 · Shift+Tab 思考 · Ctrl+B 导航 · Ctrl+\\ 文件 · Ctrl+D 分离"),
    NewSessionSelectWorkspace => ("Select workspace", "选择工作区"),
    NewSessionSelectTool => ("Select tool", "选择工具"),
    NewSessionNoTools => ("No tools configured", "尚未配置工具"),
    InspectorTitle => ("Inspector", "检视"),
    InspectorWorkspaceLabel => ("Workspace", "工作区"),
    InspectorDirectoryLabel => ("Directory", "目录"),
    InspectorToolLabel => ("Tool", "工具"),
    InspectorFilesSection => ("Entries", "目录项"),
    InspectorEmptyDir => ("Directory is empty", "目录为空"),
    InspectorPreviewTruncated => ("Preview limited to first 200 lines", "预览仅显示前 200 行"),
    InspectorBinaryFile => ("Binary file cannot be previewed", "二进制文件无法预览"),
    InspectorSelectHint => ("Select a file to preview", "选择文件查看只读摘要"),
    InspectorBackBtn => ("Files", "文件列表"),
    InspectorUnreadable => ("Could not read directory", "无法读取目录"),
    CalloutNote => ("Note", "说明"),
    CalloutTip => ("Tip", "提示"),
    CalloutImportant => ("Important", "重要"),
    CalloutWarning => ("Warning", "注意"),
    CalloutCaution => ("Caution", "警示"),
    ThemeFallbackNotice => ("Theme fallback applied: {}", "已回退默认主题：{}"),
    StatusSyncError => ("Host sync failed: {}", "宿主同步失败：{}"),
    StatusActionFailed => ("Action failed: {}", "操作失败：{}"),
    StatusReceiptHandled => ("Receipt marked handled", "已标记回执为已处理"),
    StatusSessionStarted => ("Session started", "已启动会话"),
    StatusSessionResumed => ("Session resumed", "已恢复会话"),
    StatusSessionRemoved => ("Session removed", "已移出会话"),
    StatusTurnWithdrawn => ("Queued message withdrawn", "已撤回排队消息"),
    StatusPreviewLoaded => ("Loaded read-only transcript", "已载入只读历史记录"),
    StatusPreviewEmpty => ("No saved transcript found", "未找到已保存的历史记录"),
    StatusNoActiveSession => ("No active session selected", "未选中活跃会话"),
    StatusTurnCancelled => ("Turn stop requested", "已请求停止回合"),
}

/// Format a template containing a single `{}` placeholder.
pub fn fmt1(lang: TuiLanguage, key: Key, value: &str) -> String {
    text(lang, key).replacen("{}", value, 1)
}

/// Short role badge string used inside compact session rows.
pub const fn role_badge(role: Role) -> &'static str {
    match role {
        Role::L1 => "L1",
        Role::L2Interactive => "L2",
        Role::L2Handoff => "L2",
        Role::L3 => "L3",
        Role::Verify => "VERIFY",
    }
}

/// Localized status label for a persisted session history record.
pub const fn history_status(lang: TuiLanguage, status: HistorySessionStatus) -> &'static str {
    match status {
        HistorySessionStatus::Running => text(lang, Key::HistoryStatusRunning),
        HistorySessionStatus::Exited => text(lang, Key::HistoryStatusExited),
        HistorySessionStatus::Interrupted => text(lang, Key::HistoryStatusInterrupted),
        HistorySessionStatus::Failed => text(lang, Key::HistoryStatusFailed),
    }
}

/// Localized callout heading matching Markdown alert tags.
pub const fn callout_title(
    lang: TuiLanguage,
    kind: anulus_core::document::markdown_parser::CalloutKind,
) -> &'static str {
    use anulus_core::document::markdown_parser::CalloutKind;
    match kind {
        CalloutKind::Note => text(lang, Key::CalloutNote),
        CalloutKind::Tip => text(lang, Key::CalloutTip),
        CalloutKind::Important => text(lang, Key::CalloutImportant),
        CalloutKind::Warning => text(lang, Key::CalloutWarning),
        CalloutKind::Caution => text(lang, Key::CalloutCaution),
    }
}
