use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(test)]
use std::cell::Cell;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Locale {
    En,
    ZhHans,
}

const LOCALE_UNSET: u8 = 0;
const LOCALE_EN: u8 = 1;
const LOCALE_ZH_HANS: u8 = 2;

static GLOBAL_LOCALE: AtomicU8 = AtomicU8::new(LOCALE_UNSET);

#[cfg(test)]
thread_local! {
    static TEST_LOCALE_OVERRIDE: Cell<Option<Locale>> = const { Cell::new(None) };
}

impl Locale {
    const fn to_raw(self) -> u8 {
        match self {
            Self::En => LOCALE_EN,
            Self::ZhHans => LOCALE_ZH_HANS,
        }
    }

    const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            LOCALE_EN => Some(Self::En),
            LOCALE_ZH_HANS => Some(Self::ZhHans),
            _ => None,
        }
    }
}

pub fn parse_lang_arg(value: &str) -> Option<Locale> {
    match value.trim().to_ascii_lowercase().as_str() {
        "zh" | "zh-hans" | "zh-cn" | "zh_cn" => Some(Locale::ZhHans),
        "en" | "en-us" | "en_us" => Some(Locale::En),
        _ => None,
    }
}

/// Resolve UI locale using standard POSIX precedence: `LC_ALL` -> `LC_MESSAGES` -> `LANG` -> `LANGUAGE`.
pub fn resolve_locale_from_env(
    lc_all: Option<&str>,
    lc_messages: Option<&str>,
    lang: Option<&str>,
    language: Option<&str>,
) -> Locale {
    let first_nonempty = [lc_all, lc_messages, lang]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .or_else(|| {
            language
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .and_then(|list| list.split(':').map(str::trim).find(|part| !part.is_empty()))
        });
    match first_nonempty {
        Some(tag) if tag.to_ascii_lowercase().starts_with("zh") => Locale::ZhHans,
        _ => Locale::En,
    }
}

pub fn detect_system_locale() -> Locale {
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_messages = std::env::var("LC_MESSAGES").ok();
    let lang = std::env::var("LANG").ok();
    let language = std::env::var("LANGUAGE").ok();
    resolve_locale_from_env(
        lc_all.as_deref(),
        lc_messages.as_deref(),
        lang.as_deref(),
        language.as_deref(),
    )
}

pub fn current_locale() -> Locale {
    #[cfg(test)]
    if let Some(overridden) = TEST_LOCALE_OVERRIDE.with(Cell::get) {
        return overridden;
    }

    if let Some(locale) = Locale::from_raw(GLOBAL_LOCALE.load(Ordering::Acquire)) {
        return locale;
    }
    let detected = detect_system_locale();
    let _ = GLOBAL_LOCALE.compare_exchange(
        LOCALE_UNSET,
        detected.to_raw(),
        Ordering::AcqRel,
        Ordering::Acquire,
    );
    Locale::from_raw(GLOBAL_LOCALE.load(Ordering::Acquire)).unwrap_or(detected)
}

pub fn set_locale(locale: Locale) {
    GLOBAL_LOCALE.store(locale.to_raw(), Ordering::Release);
}

#[cfg(test)]
pub struct LocaleGuard {
    previous: Option<Locale>,
}

#[cfg(test)]
impl LocaleGuard {
    pub fn enter(locale: Locale) -> Self {
        let previous = TEST_LOCALE_OVERRIDE.with(|slot| slot.replace(Some(locale)));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for LocaleGuard {
    fn drop(&mut self) {
        TEST_LOCALE_OVERRIDE.with(|slot| slot.set(self.previous));
    }
}

pub fn colon_pair(label: Key, value: &str) -> String {
    match current_locale() {
        Locale::ZhHans => format!("{}\u{ff1a}{value}", text(label)),
        Locale::En => format!("{}: {value}", text(label)),
    }
}

pub fn parenthesized(content: &str) -> String {
    match current_locale() {
        Locale::ZhHans => format!("\u{ff08}{content}\u{ff09}"),
        Locale::En => format!(" ({content})"),
    }
}

macro_rules! resources {
    ($($key:ident => ($zh:literal, $en:literal)),* $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Key { $($key),* }

        pub fn text_for(locale: Locale, key: Key) -> &'static str {
            match (locale, key) {
                $((Locale::ZhHans, Key::$key) => $zh,)*
                $((Locale::En, Key::$key) => $en,)*
            }
        }

        pub fn text(key: Key) -> &'static str {
            text_for(current_locale(), key)
        }
    }
}

resources! {
    AppTitle => ("Anulus", "Anulus"),
    WorkspaceTitle => ("工作区", "Workspaces"),
    FilesTitle => ("文件", "Files"),
    L1Section => ("一级工作区", "Level 1"),
    L2Section => ("二级工作区", "Level 2"),
    L3Section => ("三级工作区", "Level 3"),
    HandoffLabel => ("跨区受理", "Handoff"),
    VerifyLabel => ("独立验收", "Verification"),
    SettingsTitle => ("设置", "Settings"),
    StatsTitle => ("统计", "Statistics"),
    NewSessionBtn => ("新建会话", "New Session"),
    SelectWorkspace => ("选择工作区，或新建会话", "Select a workspace or create a new session"),
    SelectFile => ("选择工作区后浏览文件", "Select a workspace to browse files"),
    ConfigErrorTitle => ("配置加载失败", "Configuration Failed to Load"),
    ConfigMissing => ("无法加载配置。检查配置文件后重新打开 Anulus。", "Could not load configuration. Check the config file and reopen Anulus."),
    SetupWelcomeTitle => ("欢迎使用 Anulus", "Welcome to Anulus"),
    SetupWelcomeDescription => ("选择或输入一个空文件夹作为工作目录，Anulus 将自动创建初始配置。", "Choose or enter an empty folder as your workspace. Anulus will create the initial configuration."),
    SetupFolderPlaceholder => ("工作目录路径", "Workspace folder path"),
    SetupChooseFolderBtn => ("选择文件夹", "Choose Folder"),
    SetupConfigPathLabel => ("配置文件", "Config file"),
    SetupStartBtn => ("开始使用", "Get Started"),
    SetupNextStepHint => ("创建后将自动打开设置页，可直接添加本机已安装的 CLI 工具。", "Settings will open automatically so you can add installed local CLI tools."),
    SetupErrorGeneric => ("无法创建初始配置，请检查文件夹路径或权限。", "Could not create the initial configuration. Check the folder path and permissions."),
    SetupErrorAlreadyExists => ("配置文件已存在，未覆盖原文件。请检查后重新加载。", "The configuration file already exists and was not overwritten. Inspect it and reload."),
    Loading => ("正在加载…", "Loading…"),
    EngineLabel => ("工具", "Tool"),
    ModelLabel => ("模型", "Model"),
    SessionNameLabel => ("名称", "Name"),
    DefaultModel => ("留空时使用工具的默认模型", "Leave blank to use the tool default"),
    ProxyLabel => ("代理", "Proxy"),
    FollowRules => ("跟随规则", "Follow Rules"),
    ForceEnable => ("强制开启", "Force Enable"),
    ForceDisable => ("强制关闭", "Force Disable"),
    PendingLabel => ("待执行", "Pending"),
    RunningLabel => ("运行中", "Running"),
    ReadyLabel => ("就绪", "Ready"),
    ReadOnlyLabel => ("只读", "Read-Only"),
    StatusSkippedLabel => ("已跳过", "Skipped"),
    StatusTimedOutLabel => ("已超时", "Timed Out"),
    ReworkLabel => ("返工", "Rework"),
    CompletedLabel => ("已完成", "Completed"),
    ExitedLabel => ("已退出", "Exited"),
    ApprovalLabel => ("待确认", "Pending Confirmation"),
    ReplyLabel => ("待回复", "Awaiting Reply"),
    SidebarActiveChildrenLabel => ("活跃子会话", "Active child sessions"),
    SidebarActiveChildrenSeparator => ("、", ", "),
    DispatchLabel => ("待确认派发", "Pending Approval"),
    DispatchSection => ("运行策略", "Runtime Policy"),
    AllowBtn => ("放行", "Allow"),
    DenyBtn => ("拒绝", "Deny"),
    BatchParallelLabel => ("并行执行", "Parallel Run"),
    BatchMembersUnit => ("路会话", "sessions"),
    BatchVerifyUnit => ("路只读验收", "read-only sessions"),
    UnreadReceiptsSuffix => ("条未读回执", "unread receipts"),
    WorkspaceCollapseTooltip => ("收起会话", "Collapse Sessions"),
    WorkspaceExpandTooltip => ("展开会话", "Expand Sessions"),
    ReceiptUndeliveredTitle => ("未送达回执", "Undelivered Receipt"),
    ReceiptViewReportBtn => ("查看报告", "View Report"),
    ReceiptDismissBtn => ("已处理", "Mark Handled"),
    ReturnBtn => ("返回上级", "Return to Parent"),
    StopBtn => ("中止", "Terminate"),
    RemoveFromListBtn => ("移出列表", "Remove from List"),
    BackBtn => ("返回文件夹", "Back to Folder"),
    ExternalBtn => ("外部打开", "Open Externally"),
    EditSourceBtn => ("编辑源码", "Edit Source"),
    ViewSourceBtn => ("查看源码", "View Source"),
    ReadPreviewBtn => ("阅读预览", "Reading Preview"),
    CopyCodeBtn => ("复制代码", "Copy Code"),
    CopiedMessage => ("已复制", "Copied"),
    CodePlainLabel => ("纯文本", "Plain Text"),
    FileMenuInsertPath => ("插入路径", "Insert Path"),
    FileMenuCopyRelativePath => ("复制相对路径", "Copy Relative Path"),
    FileMenuRevealInFiles => ("在文件管理器中显示", "Show in File Manager"),
    FilePathInsertedToast => ("已插入路径", "Path inserted"),
    DiagramCollapseTooltip => ("折叠子分支", "Collapse branch"),
    DiagramExpandTooltip => ("展开子分支", "Expand branch"),
    DiagramOpenLinkTooltip => ("打开链接", "Open linked target"),
    DiagramSyntaxError => ("图表语法有误。请检查图表源码。", "Diagram syntax error. Check the diagram source."),
    DiagramUnsupportedError => ("暂不支持此图表类型。请查看源码。", "This diagram type is not supported yet. Check the diagram source."),
    DiagramRenderError => ("无法绘制图表。请检查图表源码。", "Could not draw this diagram. Check the diagram source."),
    CalloutNoteTitle => ("说明", "Note"),
    CalloutTipTitle => ("提示", "Tip"),
    CalloutImportantTitle => ("重要", "Important"),
    CalloutWarningTitle => ("注意", "Warning"),
    CalloutCautionTitle => ("警示", "Caution"),
    ReloadBtn => ("重新加载", "Reload"),
    KeepBtn => ("保留当前", "Keep Current"),
    ConflictMessage => ("文件已在外部修改。选择重新加载或保留当前内容。", "This file changed on disk. Choose to reload or keep your edits."),
    DiscardTitle => ("放弃编辑", "Discard Edits"),
    DiscardMessage => ("文件有未保存的更改。是否放弃更改？", "This file has unsaved changes. Discard them?"),
    DiscardBtn => ("放弃更改", "Discard Changes"),
    SaveBtn => ("保存", "Save"),
    SavedMessage => ("已保存", "Saved"),
    FileEmpty => ("此文件夹为空", "This folder is empty"),
    GenericError => ("操作失败", "Operation failed"),
    FileError => ("无法读取文件。请检查路径和权限。", "Could not read file. Check the path and permissions."),
    SaveError => ("无法保存文件。请检查文件权限。", "Could not save file. Check file permissions."),
    OpenError => ("无法打开文件。请检查外部编辑器命令。", "Could not open file. Check external editor settings."),
    LargeFile => ("仅支持 2 MB 以内的文本文件", "Only text files up to 2 MB are supported"),
    FileBinaryMessage => ("此文件包含无法作为文本显示的数据。", "This file contains data that cannot be displayed as text."),
    FileLargeMessage => ("文件过大，无法预览", "This file exceeds the preview size limit"),
    FileImageErrorMessage => ("无法解码此图片", "This image could not be decoded"),
    FileTypeLabel => ("文件", "File"),
    StartError => ("无法创建会话。请检查所选工具、模型或代理。", "Could not start session. Check the selected tool, model, or proxy."),
    SettingsError => ("设置无效或无法写入。请检查输入和文件权限。", "Invalid settings or unable to save. Check inputs and file permissions."),
    ProxyError => ("代理规则格式有误。请检查选项和值。", "Proxy configuration TOML is invalid. Check syntax and fields."),
    EditorError => ("外部编辑器命令中的引号不匹配", "Unmatched quotes in the external editor command"),
    DispatchConfirmLabel => ("派发前确认", "Confirm before dispatch"),
    SkipAutoVerifyLabel => ("跳过自动验收", "Skip automatic verification"),
    ProxyRulesLabel => ("代理规则", "Proxy Rules"),
    ProxyRulesHint => ("使用 TOML 编辑代理配置。每条规则可匹配工具、模型家族或模型。", "Edit proxy profiles and rules in TOML. Rules match tools, model families, or models."),
    DirectLabel => ("未匹配时直连", "Direct connection when unmatched"),
    EditorLabel => ("外部编辑器", "External Editor"),
    EditorHint => ("留空时使用系统默认程序。用引号括起包含空格的单个参数。", "Leave blank to use the system default app. Quote arguments containing spaces."),
    FamilyTitle => ("模型家族", "Families"),
    ModelsTitle => ("真实模型", "Models"),
    EnginesTitle => ("工具", "Tools"),
    ProfilesTitle => ("路由画像", "Profiles"),
    WorkspacesTitle => ("工作区", "Workspaces"),
    UnknownLabel => ("未知", "Unknown"),
    DurationLabel => ("平均耗时", "Avg Duration"),
    TokensLabel => ("用量", "Usage"),
    CostLabel => ("费用", "Cost"),
    ExportTitle => ("导出统计", "Export Statistics"),
    JsonBtn => ("JSON", "JSON"),
    CsvBtn => ("CSV", "CSV"),
    MarkdownBtn => ("Markdown", "Markdown"),
    StatsError => ("无法读取统计。请检查运行账本。", "Could not load statistics. Check the run ledger."),
    StatsExportError => ("无法导出统计。请检查保存路径权限。", "Could not export statistics. Check destination permissions."),
    NoStats => ("暂无记录", "No records"),
    StatsNavOverview => ("总览", "Overview"),
    StatsNavUsage => ("用量", "Usage"),
    StatsNavQuality => ("质量", "Quality"),
    StatsNavRhythm => ("节律", "Activity"),
    StatsNavRuns => ("明细", "Runs"),
    StatsRange7d => ("近 7 天", "7 Days"),
    StatsRange15d => ("近 15 天", "15 Days"),
    StatsRange30d => ("近 30 天", "30 Days"),
    StatsRangeAll => ("全部", "All Time"),
    StatsFilterMenu => ("筛选", "Filter"),
    StatsFilterTimeSection => ("时间范围", "Time Range"),
    StatsFilterWorkspaceSection => ("工作区", "Workspace"),
    StatsFilterHostSection => ("主机", "Host"),
    StatsFilterResetAction => ("重置筛选", "Reset Filters"),
    StatsAllWorkspaces => ("全部工作区", "All Workspaces"),
    StatsAllHosts => ("全部主机", "All Hosts"),
    StatsKpiExecutions => ("执行", "Executions"),
    StatsFirstPassLabel => ("一次通过率", "First-Pass Rate"),
    StatsTokensTitle => ("Token 用量", "Token Usage"),
    StatsEquivalentCostTitle => ("等效费用", "Equivalent Cost"),
    StatsDeliveredLabel => ("交付", "Delivered"),
    StatsFailedShortLabel => ("失败", "Failed"),
    StatsPassedShortLabel => ("通过", "Passed"),
    StatsTechReworkLabel => ("技术返工", "Tech Rework"),
    StatsSpecReworkLabel => ("规范返工", "Spec Rework"),
    StatsInputShortLabel => ("输入", "Input"),
    StatsCacheShortLabel => ("缓存", "Cache"),
    StatsOutputShortLabel => ("输出", "Output"),
    StatsReasoningShortLabel => ("推理", "Reasoning"),
    StatsCacheHitLabel => ("缓存命中", "Cache Hit"),
    StatsReasoningLabel => ("推理 Token", "Reasoning tokens"),
    StatsP90Label => ("P90", "P90"),
    StatsPerMillionPrefix => ("均", "Avg"),
    StatsTokenCompositionTitle => ("Token 构成", "Token Composition"),
    StatsRoleShareTitle => ("角色占比", "Role Share"),
    StatsRoleL1 => ("一级", "L1"),
    StatsRoleL2 => ("二级", "L2"),
    StatsRoleL3 => ("三级", "L3"),
    StatsRoleVerify => ("验收", "Verify"),
    StatsOutcomeDistributionTitle => ("验收去向", "Outcome Distribution"),
    StatsOutcomeBlockedFailed => ("阻断失败", "Blocked or Failed"),
    StatsTrendDailyTitle => ("用量趋势（按日）", "Usage Trend (Daily)"),
    StatsTrendWeeklyTitle => ("用量趋势（按周）", "Usage Trend (Weekly)"),
    StatsTrendTokensTab => ("Token", "Tokens"),
    StatsTrendCostTab => ("费用", "Cost"),
    StatsBreakdownTitle => ("多维统计", "Breakdown"),
    StatsGroupColumn => ("分组", "Group"),
    StatsRunsColumn => ("运行", "Runs"),
    StatsVerifyReworkColumn => ("验收返工率", "Verify Rework"),
    StatsVerifyReworkTooltip => ("按执行该轮次的模型或分组统计返工比例；交付归因口径请查看「质量」。", "Rework rate aggregated by the model or group executing that round; see Quality for L3 delivery attribution."),
    StatsTokenShareColumn => ("Token 占比", "Token Share"),
    StatsRunShareTitle => ("运行占比", "Run Share"),
    StatsOtherLabel => ("其他", "Other"),
    StatsInteractiveLabel => ("手动交互", "Interactive"),
    StatsUnitCostColumn => ("综合均价", "Unit Cost"),
    StatsCostActualLabel => ("实付", "Actual"),
    StatsCostEstimatedLabel => ("估算", "Estimated"),
    StatsCostMixedLabel => ("混合", "Mixed"),
    StatsKpiBriefFirstStart => ("一次开工率", "Brief First-Start"),
    StatsKpiVerifyIntercept => ("验收拦截率", "Verify Intercept"),
    StatsTechReworkRateLabel => ("技术返工率", "Tech Rework Rate"),
    StatsL3QualityTitle => ("三级质量归因", "L3 Quality Attribution"),
    StatsEfficiencyMatrixTitle => ("效率可靠性分布", "Efficiency Matrix"),
    StatsQuadrantFastReliable => ("稳且快", "Fast, Reliable"),
    StatsQuadrantSlowReliable => ("稳但偏慢", "Slow, Reliable"),
    StatsQuadrantFastRisky => ("快但易返工", "Fast, High Rework"),
    StatsQuadrantSlowRisky => ("偏慢易返工", "Slow, High Rework"),
    StatsModelComparisonTitle => ("模型指标对照", "Model Comparison"),
    StatsSamplesColumn => ("样本", "Samples"),
    StatsMedianDurationColumn => ("中位耗时", "Median Duration"),
    StatsKpiActiveDays => ("活跃天数", "Active Days"),
    StatsKpiLongestStreak => ("最长连续", "Longest Streak"),
    StatsKpiPeakDay => ("单日峰值", "Peak Day"),
    StatsKpiNightShare => ("夜间占比", "Night Share"),
    StatsRhythmDaysUnit => ("天", "d"),
    StatsRhythmRunsUnit => ("次", "runs"),
    StatsRhythmTotalRunsPrefix => ("累计", "Total"),
    StatsRhythmStreakDetail => ("按自然日连续活跃", "Consecutive active days"),
    StatsRhythmNightWindowPrefix => ("19:00–04:59 共", "19:00–04:59:"),
    StatsHourlyActivityTitle => ("活跃分布（按小时）", "Activity (Hourly)"),
    StatsWeekdayActivityTitle => ("活跃分布（按星期）", "Activity (Weekday)"),
    StatsWeekdayMon => ("周一", "Mon"),
    StatsWeekdayTue => ("周二", "Tue"),
    StatsWeekdayWed => ("周三", "Wed"),
    StatsWeekdayThu => ("周四", "Thu"),
    StatsWeekdayFri => ("周五", "Fri"),
    StatsWeekdaySat => ("周六", "Sat"),
    StatsWeekdaySun => ("周日", "Sun"),
    StatsPeriodSummaryTitle => ("时段汇总", "Time Periods"),
    StatsPeriodColumn => ("时段", "Period"),
    StatsShareColumn => ("占比", "Share"),
    StatsPeriodMorning => ("上午 06–11", "Morning 06–11"),
    StatsPeriodAfternoon => ("下午 12–17", "Afternoon 12–17"),
    StatsPeriodEvening => ("晚间 18–23", "Evening 18–23"),
    StatsPeriodLateNight => ("深夜 00–05", "Late Night 00–05"),
    StatsHostDistributionTitle => ("主机分布", "Host Distribution"),
    StatsHostColumn => ("主机", "Host"),
    StatsRunFilterAll => ("全部", "All"),
    StatsRunFilterInteractive => ("交互", "Interactive"),
    StatsRunFilterPassed => ("通过", "Passed"),
    StatsRunFilterRework => ("返工", "Rework"),
    StatsRunFilterBlocked => ("阻塞", "Blocked"),
    StatsRunFilterFailed => ("失败", "Failed"),
    StatsRunsSearchPlaceholder => ("搜索任务、工作区、主机或模型…", "Search task, workspace, host, or model…"),
    StatsRunsCountPrefix => ("共", "Total"),
    StatsRunsCountUnit => ("条", "runs"),
    StatsRunsLoadMorePrefix => ("加载更多（剩余", "Load More ("),
    StatsRunsLoadMoreSuffix => ("条）", "remaining)"),
    StatsTimeColumn => ("时间", "Time"),
    StatsTaskColumn => ("任务", "Task"),
    StatsWorkspaceColumn => ("工作区", "Workspace"),
    StatsResultColumn => ("结果", "Result"),
    StatsTokensColumn => ("Token", "Tokens"),
    StatsDurationColumn => ("耗时", "Duration"),
    StatsRunsNoSummary => ("暂无摘要", "No summary"),
    StatsUnavailable => ("—", "—"),
    StatsEventDispatched => ("已派发", "Dispatched"),
    StatsEventReplied => ("已答复", "Replied"),
    StatsEventAborted => ("已中止", "Aborted"),
    StatsEventDelivered => ("已交付", "Delivered"),
    StatsEventGapBlocked => ("背景缺口", "Gap Blocked"),
    StatsEventExternalBlocked => ("外部阻塞", "External Block"),
    StatsEventVerifyStarted => ("开始验收", "Verifying"),
    StatsEventVerifyPassed => ("验收通过", "Verified"),
    StatsEventVerifyRework => ("验收返工", "Rework"),
    StatsEventNeedsHuman => ("自验通过", "Auto-passed"),
    StatsEventNeedsHumanTooltip => ("自动验收已通过，尚余人工核验项", "Automated verification passed; manual checks remain"),
    StatsEventHumanSignedOff => ("人工签收", "Signed Off"),
    StatsEventLightDone => ("轻量完成", "Completed"),
    StatsEventManualOverride => ("人工完结", "Manual Override"),
    StatsEventHandoffStarted => ("跨区启动", "Handoff Started"),
    StatsEventHandoffDelivered => ("跨区交付", "Handoff Delivered"),
    StatsEventHandoffEscalated => ("跨区升级", "Handoff Escalated"),
    StatsEventFailed => ("失败", "Failed"),
    StatsEventInteractiveTurn => ("交互回合", "Interactive"),
    StatsReasonOk => ("正常", "OK"),
    StatsReasonTechBug => ("技术缺陷", "Tech Defect"),
    StatsReasonSpecGap => ("背景缺口", "Spec Gap"),
    StatsReasonWhitelistGap => ("白名单缺口", "Whitelist Gap"),
    StatsReasonEnvIssue => ("环境问题", "Environment Issue"),
    StatsReasonHumanGate => ("人工门禁", "Human Gate"),
    StatsReasonExternalDep => ("外部依赖", "External Dependency"),
    StatsReasonScopeConflict => ("范围冲突", "Scope Conflict"),
    DiagnosticsTitle => ("运行诊断", "Diagnostics"),
    DiagnosticsMessage => ("部分运行信息无法读取或保存。详情可在诊断中查看。", "Some runtime records could not be read or saved. Review details in Diagnostics."),
    CloseTitle => ("退出 Anulus", "Quit Anulus"),
    CloseMessage => ("仍有运行中的任务。退出会中止正在进行的任务。", "Tasks are still running. Quitting will terminate active tasks."),
    CloseUnsavedMessage => ("文件有未保存的更改。可先保存再退出，或直接放弃更改。", "This file has unsaved changes. Save before quitting, or discard your changes."),
    CloseRunningUnsavedMessage => ("仍有运行中的任务，且文件有未保存的更改。退出会中止正在进行的任务。", "Tasks are running and a file has unsaved changes. Quitting will terminate active tasks."),
    CloseTranscriptSaveFailedMessage => ("无法保存会话记录。可取消退出保留当前内容，或直接退出。", "Could not save conversation history. Cancel to keep your session open, or quit anyway."),
    CloseSaveQuitBtn => ("保存并退出", "Save and Quit"),
    CloseDiscardQuitBtn => ("放弃并退出", "Discard and Quit"),
    QuitBtn => ("退出", "Quit"),
    CancelBtn => ("取消", "Cancel"),
    CreateBtn => ("创建", "Create"),
    CloseBtn => ("关闭", "Close"),
    CliUsage => ("用法：anulus-gtk [--config 路径] [--color-scheme light|dark] [--lang zh|en]", "Usage: anulus-gtk [--config PATH] [--color-scheme light|dark] [--lang zh|en]"),
    DiagDetails => ("详细信息", "Details"),
    ChatInputPlaceholder => ("输入消息，Shift+Enter 换行", "Type a message, Shift+Enter for newline"),
    ChatSendBtn => ("发送", "Send"),
    ChatStopBtn => ("停止", "Stop"),
    ChatStopShortcutTooltip => ("停止", "Stop"),
    ChatWelcomeHint => ("输入消息开始对话", "Type a message to start"),
    ChatQueuedLabel => ("已排队", "Queued"),
    ChatQueueWithdrawBtn => ("撤回", "Withdraw"),
    ChatQueueWithdrawnToast => ("已撤回排队消息", "Queued message withdrawn"),
    ChatDraftPreservedToast => ("发送失败，已保留当前草稿", "Send failed; draft preserved"),
    ChatModelSelectTooltip => ("切换模型", "Switch model"),
    ChatModelReadonlyTooltip => ("当前工具不支持切换模型", "This tool does not support switching models"),
    ChatModelPlaceholder => ("默认模型", "Default Model"),
    ChatModelSearchPlaceholder => ("搜索模型…", "Search models…"),
    ChatModelNoMatchLabel => ("没有匹配的模型", "No matching models"),
    ChatThoughtSelectTooltip => ("切换思考强度", "Switch thought level"),
    ChatThoughtSectionTitle => ("思考强度", "Thought Level"),
    ChatControlsCompactTooltip => ("切换模型或思考强度", "Switch model or thought level"),
    ChatControlsBusyTooltip => ("回合进行中，结束后可切换", "Wait for the active turn to finish before switching"),
    ChatPermissionLabel => ("操作权限", "Permission"),
    ChatPermissionDefaultOption => ("按工具默认", "Tool Default"),
    ChatPermissionAsk => ("询问", "Ask"),
    ChatPermissionAuto => ("自动放行", "Auto"),
    ChatPermissionLockedTooltip => ("当前会话的审批策略已锁定", "The session permission mode is locked"),
    ChatPermissionCannotAskHint => ("当前工具策略禁止回切询问，可新建交互会话。", "The current tool policy disallows switching back to Ask. Open a new interactive session instead."),
    ChatSwitchedModelToast => ("已切换模型", "Model switched"),
    ChatSwitchedThoughtToast => ("已切换思考强度", "Thought level switched"),
    ChatSwitchedPermissionToast => ("已切换操作权限", "Permission mode switched"),
    ChatWaitingReplyMessage => ("当前任务已因背景缺口暂停，正在等待上级补充说明。", "Paused for missing context and waiting for a parent reply."),
    ChatThoughtLabel => ("思考过程", "Thinking"),
    ChatToolLabel => ("工具调用", "Tool Call"),
    ChatTraceRunningPrefix => ("正在执行", "Running"),
    ChatTraceRunningLabel => ("正在执行…", "Running…"),
    ChatTraceCompletedPrefix => ("已完成", "Completed"),
    ChatStepUnit => ("步", "steps"),
    ChatPlanTitle => ("执行步骤", "Execution Steps"),
    ChatSubagentLabel => ("内置子代理", "Subagent"),
    ChatSubagentTaskLabel => ("任务", "Task"),
    ChatSubagentOutputLabel => ("结果", "Result"),
    ChatTranscriptTruncatedNotice => ("历史记录超过 8 MB 上限，较早记录已裁剪。", "History exceeded the 8 MB limit; older messages were trimmed."),
    ChatApprovalDefaultTitle => ("确认执行操作", "Confirm Action"),
    ChatApprovalAllowOnceBtn => ("允许一次", "Allow Once"),
    ChatApprovalAllowAlwaysBtn => ("始终允许", "Always Allow"),
    ChatApprovalAllowedLabel => ("已允许", "Allowed"),
    ChatApprovalDeniedLabel => ("已拒绝", "Denied"),
    ChatApprovalCancelledLabel => ("已取消", "Cancelled"),
    ChatApprovalExpiredLabel => ("已过期", "Expired"),
    ChatUserInputDefaultTitle => ("需要补充信息", "Input Needed"),
    ChatUserInputRequiredLabel => ("必填", "Required"),
    ChatUserInputOtherLabel => ("其他", "Other"),
    ChatUserInputOtherPlaceholder => ("输入自定义内容", "Enter custom value"),
    ChatUserInputYesBtn => ("是", "Yes"),
    ChatUserInputNoBtn => ("否", "No"),
    ChatUserInputTextPlaceholder => ("输入回答", "Enter your answer"),
    ChatUserInputSecretPlaceholder => ("输入敏感内容", "Enter secret value"),
    ChatUserInputIntegerPlaceholder => ("输入整数", "Enter an integer"),
    ChatUserInputNumberPlaceholder => ("输入数字", "Enter a number"),
    ChatUserInputSecretMasked => ("••••••", "••••••"),
    ChatUserInputSubmitBtn => ("提交", "Submit"),
    ChatUserInputSubmittingLabel => ("提交中…", "Submitting…"),
    ChatUserInputSkipBtn => ("跳过", "Skip"),
    ChatUserInputSubmittedLabel => ("已提交", "Submitted"),
    ChatUserInputDeclinedLabel => ("已跳过", "Skipped"),
    ChatUserInputCancelledLabel => ("已取消", "Cancelled"),
    ChatUserInputSelectedPrefix => ("已选", "Selected"),
    ChatUserInputItemUnit => ("项", "items"),
    ChatUserInputErrRequired => ("请填写此项", "This field is required"),
    ChatUserInputErrOtherRequired => ("请填写自定义内容", "Please enter a custom value"),
    ChatUserInputErrMinPrefix => ("至少选择", "Select at least"),
    ChatUserInputErrMaxPrefix => ("最多选择", "Select at most"),
    ChatUserInputErrInvalidSelection => ("所选内容无效，请重试。", "Invalid selection. Please try again."),
    ChatUserInputErrInvalidInteger => ("请输入有效的整数", "Enter a valid integer"),
    ChatUserInputErrInvalidNumber => ("请输入有效的数字", "Enter a valid number"),
    ChatUserInputErrTextTooLong => ("输入内容不能超过 4096 字节", "Input must not exceed 4096 bytes"),
    ChatUserInputErrFormTooLarge => ("表单总内容超过 128 KB，请精简后重试。", "Total form input exceeds 128 KB. Shorten your answers and try again."),
    ChatUserInputConfirmBlankOptional => ("仍有选填项未作答，再次点击「提交」将留空发送。", "Some optional items are blank. Click Submit again to send."),
    ChatUserInputAwaitingLabel => ("待输入", "Input Needed"),
    ChatCopyReplyBtn => ("复制回复", "Copy Reply"),
    ChatTurnCancelledLabel => ("已停止", "Stopped"),
    ChatTurnFailedLabel => ("执行失败", "Failed"),
    ChatSessionExitedLabel => ("会话已退出", "Session exited"),
    ChatExitCodeLabel => ("退出码", "Exit code"),
    ChatExitSignalLabel => ("信号", "Signal"),
    ChatResumeBtn => ("恢复会话", "Resume Session"),
    ChatRetryConnectBtn => ("重试连接", "Retry Connection"),
    ChatDispatchCardTitle => ("任务派发", "Task Dispatch"),
    ChatReceiptCardTitle => ("任务回执", "Task Receipt"),
    ChatBatchReceiptCardTitle => ("批次汇总", "Batch Summary"),
    ChatReplyCardTitle => ("补充说明", "Clarification"),
    ChatSessionOpenedCardTitle => ("新建会话", "Session Opened"),
    ChatOpenSessionBtn => ("前往会话", "Open Session"),
    ChatDetailsLabel => ("展开详情", "Show Details"),
    ChatHideDetailsLabel => ("收起详情", "Hide Details"),
    ChatQueuedBadgeLabel => ("待发送", "Queued"),
    ChatDismissBtn => ("关闭提示", "Dismiss"),
    ChatSessionStartingLabel => ("正在连接…", "Connecting…"),
    ChatErrSpawnFailed => ("无法启动工具进程，请检查工具命令是否已安装且可执行。", "Could not start the tool process. Verify the command is installed and executable."),
    ChatErrTransportClosed => ("工具连接已意外中断，请检查网络或代理后重试连接。", "The tool connection closed unexpectedly. Check network or proxy settings and retry."),
    ChatErrTimeout => ("等待工具响应超时，请检查网络或代理设置后重试。", "Timed out waiting for the tool response. Check your network or proxy settings."),
    ChatErrResumeUnavailable => ("无法恢复该历史会话，可重试连接或新建会话继续。", "This historical session cannot be resumed. Retry connection or start a new session."),
    ChatErrTurnBusy => ("当前回合尚未结束，请等待完成或按 Esc 停止后再试。", "The active turn has not finished. Wait for completion or press Esc to stop."),
    ChatErrUnsupportedCapability => ("当前工具暂不支持该项切换，请换用其他选项。", "This tool does not support that option. Choose another setting."),
    ChatErrProtocol => ("工具通信出现协议异常，请重试连接或新建会话。", "Tool communication failed with a protocol error. Retry connection or start a new session."),
    ChatErrInvalidConfig => ("会话配置无效，请检查工作区、工具或代理设置。", "Session configuration is invalid. Check workspace, tool, or proxy settings."),
    ChatErrInvalidInput => ("输入内容无效或超过长度上限，请精简后重试。", "The input is invalid or exceeds the size limit. Shorten it and try again."),
    ChatErrMessageTooLong => ("单条消息超过 128 KB，请精简后重试。", "This message exceeds 128 KB. Shorten it and try again."),
    ChatErrQueueFull => ("待发送队列已满，请等待当前消息处理完成后再试。", "The pending message queue is full. Wait for current messages to finish."),
    ChatErrApprovalExpired => ("该审批请求已过期，请重新触发所需操作。", "This approval request expired. Trigger the operation again."),
    ChatErrAuthRequired => ("需要登录认证，请先在该命令行工具中完成登录。", "Authentication required. Sign in with this CLI tool first."),
    ChatErrReloadActiveWorkspace => ("存在运行中的会话、任务或目录锁，无法修改对应工作区。", "Cannot modify a workspace that has an active session, job, or directory lock."),
    ConfigReloadedToast => ("已重新加载配置", "Configuration reloaded"),
    ChatErrNetwork => ("无法连接服务。请检查网络或代理设置后重试。", "Could not reach the service. Check your network or proxy settings and retry."),
    ChatErrWorkspaceLocked => ("目标工作区目录正被其他活跃会话占用，请稍后重试。", "The target workspace directory is currently locked by another active session."),
    ChatErrDirtyWorktree => ("目标目录存在未提交改动，请清理或提交后重试。", "The target directory has uncommitted changes. Commit or clean it before retrying."),
    ChatErrRoleForbidden => ("当前会话角色无权执行该操作，请切换至对应工作区会话。", "This role is not permitted to perform that action. Switch to an authorized workspace session."),
    ChatErrHumanGateRequired => ("该派发正在等待人工确认，请先放行或拒绝。", "This dispatch is waiting for confirmation. Allow or deny it to continue."),
    ChatErrUnauthorized => ("当前会话凭据无效或已过期，请新建会话后重试。", "Session credentials are invalid or expired. Start a new session and try again."),
    ChatErrRetryLimit => ("已达到自动重试上限，请检查问题后再决定后续操作。", "Automatic retry limit reached. Inspect the issue before continuing."),
    ChatErrCycleDetected => ("检测到跨区调用循环，已阻止继续派发。", "Cross-workspace handoff cycle detected; dispatch was blocked."),
    ChatErrMaxDepth => ("已超出跨区调用层级上限，请收敛任务拆分后重试。", "Maximum cross-workspace call depth exceeded. Narrow the task breakdown and retry."),
    ChatErrBriefVersionConflict => ("任务版本或报告路径存在冲突，请核对版本后重试。", "Task brief version or report path conflict. Verify the version and try again."),
    ChatErrGeneric => ("会话运行出现异常，请重试连接或稍后再试。", "Session encountered an error. Retry connection or try again later."),
    ChatTranscriptSaveError => ("无法保存会话记录，请检查存储目录权限或空间。", "Could not save conversation history. Check storage permissions or disk space."),
    ChatHistoryResumeNoExternalError => ("该历史记录缺少可恢复的会话标识，无法继续连接。", "This history entry lacks a resumable session identifier."),
    ChatHistoryResumeMissingEngineError => ("原会话使用的工具已不在当前配置中，无法恢复。", "The original tool is no longer configured, so this session cannot be resumed."),
    HistoryBtn => ("历史对话", "Session History"),
    HistoryEmpty => ("暂无历史对话", "No session history"),
    HistoryStatusInterrupted => ("已中断", "Interrupted"),
    HistoryStatusFailed => ("失败", "Failed"),
    HistoryTimeJustNow => ("刚刚", "Just now"),
    HistoryTimeMinutesAgo => ("分钟前", "min ago"),
    HistoryTimeHoursAgo => ("小时前", "hr ago"),
    HistoryTimeToday => ("今天", "Today"),
    HistoryTimeYesterday => ("昨天", "Yesterday"),
    SettingsGeneralTab => ("通用", "General"),
    SettingsWorkspacesTab => ("工作区", "Workspaces"),
    SettingsToolsTab => ("工具", "Tools"),
    SettingsRoutingTab => ("路由", "Routing"),
    SettingsExternalChangeMessage => ("磁盘上的 config.toml 已被外部修改。点击重新加载可载入最新配置，避免覆盖外部改动。", "config.toml was modified externally on disk. Reload to load the latest file without overwriting external changes."),
    SettingsWorkspaceAddBtn => ("添加工作区", "Add Workspace"),
    SettingsWorkspaceEmpty => ("暂未配置工作区", "No workspaces configured"),
    SettingsWorkspaceIdLabel => ("标识", "ID"),
    SettingsWorkspacePathLabel => ("目录路径", "Path"),
    SettingsWorkspaceParentLabel => ("所属二级", "Parent"),
    SettingsWorkspaceParentNone => ("选择二级工作区", "Select Level 2"),
    SettingsWorkspaceBrowseTooltip => ("选择文件夹", "Choose Folder"),
    SettingsWorkspaceBrowseTitle => ("选择工作区文件夹", "Choose Workspace Folder"),
    SettingsWorkspaceRemoveTooltip => ("移除工作区", "Remove Workspace"),
    SettingsWorkspacePathHint => ("未手工修改的路径将保留原有拼写；通过目录选择器选取的主目录子路径会缩写为 ~/ 形式。", "Unedited paths keep their original spelling; folders picked under your home directory are shortened to ~/ form."),
    SettingsWorkspaceIdError => ("工作区标识仅允许字母、数字、点、下划线、连字符或斜杠。", "Workspace ID may only use letters, digits, dots, underscores, hyphens, or slashes."),
    SettingsWorkspaceDuplicateError => ("存在重复的工作区标识，各层级标识须唯一。", "Workspace IDs must be unique across all levels."),
    SettingsWorkspacePathError => ("工作区路径不能为空，请填写或选择目录路径。", "Workspace path cannot be empty. Enter or choose a directory."),
    SettingsWorkspaceLevel2Error => ("三级工作区必须归属一个已存在的二级工作区。", "Each Level 3 workspace must belong to an existing Level 2 workspace."),
    SettingsWorkspaceActiveError => ("该工作区仍有活跃会话、任务或目录锁，请先结束后再修改。", "This workspace has an active session, job, or lock. Stop it before editing."),
    SettingsDiskConflictError => ("磁盘上的配置已更改，请先重新加载后再保存。", "The configuration changed on disk. Reload it before saving."),
    SettingsRouteExecutionSection => ("执行档位", "Execution Profiles"),
    SettingsRouteVerifySection => ("验收档位", "Verification Profiles"),
    SettingsRouteAddProfileBtn => ("添加自定义档位", "Add Custom Profile"),
    SettingsRouteRemoveProfileBtn => ("删除档位", "Remove Profile"),
    SettingsRouteAddCandidateBtn => ("添加候选", "Add Candidate"),
    SettingsRouteRemoveCandidateBtn => ("删除候选", "Remove Candidate"),
    SettingsRouteMoveUpBtn => ("上移", "Move Up"),
    SettingsRouteMoveDownBtn => ("下移", "Move Down"),
    SettingsRouteProfileIdLabel => ("档位标识", "Profile ID"),
    SettingsRouteThoughtLabel => ("思考强度", "Thought Level"),
    SettingsRouteModelPlaceholder => ("留空自动追新", "Auto (tool default)"),
    SettingsRouteDefaultPlaceholder => ("留空默认", "Default"),
    SettingsRouteUnconfigured => ("尚未配置候选", "No candidates configured"),
    SettingsRouteCustomHint => ("以 verify_ 开头的自定义档位归入验收档位。", "Custom profiles starting with verify_ are listed under Verification Profiles."),
    SettingsRouteDescriptionLabel => ("用途说明", "Description"),
    SettingsRouteDescriptionPlaceholder => ("供二级按场景选型参考（可选）", "Optional hint for choosing this route"),
    SettingsRouteDescriptionError => ("用途说明须为单行文本，且不超过 280 个字符。", "Route description must be a single line up to 280 characters."),
    SettingsRouteDefaultBlank => ("默认（留空）", "Default (Blank)"),
    SettingsRouteNoCachedCatalog => ("暂无缓存，可在工具页探测", "No cache yet; probe in Tools"),
    SettingsRoutePickModelTooltip => ("选择已缓存模型", "Choose Cached Model"),
    SettingsRoutePickThoughtTooltip => ("选择思考档位", "Choose Thought Level"),
    SettingsRouteExecutionHint => ("默认选用首位有效候选；留空时使用工具默认值。", "Uses the first valid candidate. Leave fields blank to use tool defaults."),
    SettingsRouteVerificationHint => ("按顺序选择首个与执行模型不同家族的候选；留空时使用工具默认值。", "Selects the first candidate from a different model family in order. Leave fields blank to use tool defaults."),
    SettingsRouteDescFast => (
        "边界清晰的局部小改（1–4 文件）、文案配置调整与定向小返工",
        "Small scoped changes: localized edits (1-4 files), copy/config tweaks, and targeted reworks"
    ),
    SettingsRouteDescGeneral => (
        "日常默认主力：常规开发、UI/多模态任务、跨领域事务与兜底",
        "Default everyday route: routine development, UI/multimodal tasks, cross-domain work, and fallback"
    ),
    SettingsRouteDescCode => (
        "高难度代码实现：复杂跨模块开发、重度重构、疑难调试与完整回归",
        "Complex code implementation: multi-module features, heavy refactoring, hard debugging, and full regressions"
    ),
    SettingsRouteDescWriting => (
        "长文起草、方案文档、编辑与文风润色",
        "Long-form drafting, documentation, editing, and prose polish"
    ),
    SettingsRouteDescAnalysis => (
        "高难度只读分析与审计：复杂架构设计与疑难根因定位（不用于写代码）",
        "Deep read-only analysis and auditing: complex architecture and hard root-cause diagnosis (not for coding)"
    ),
    SettingsRouteDescVerify => (
        "独立异构只读验收",
        "Independent heterogeneous read-only verification"
    ),
    SettingsRouteIdError => ("档位标识仅允许字母、数字、点、下划线或连字符。", "Profile ID may only use letters, digits, dots, underscores, or hyphens."),
    SettingsRouteDuplicateError => ("存在重复的档位标识，请使用唯一名称。", "Duplicate profile ID. Use a unique name."),
    SettingsRouteEmptyError => ("自定义档位至少需要一个候选，请添加候选或删除该档位。", "Custom profiles require at least one candidate. Add one or remove the profile."),
    SettingsRouteCandidateError => ("候选的模型或思考强度包含无效字符，请检查后重试。", "Candidate model or thought level contains invalid characters."),
    SettingsRouteNoToolOption => ("选择工具", "Select tool"),
    SettingsConfiguredSection => ("已配置", "Configured"),
    SettingsDiscoveredSection => ("本机已安装", "Installed Locally"),
    SettingsAddBtn => ("添加", "Add"),
    SettingsCustomPresetLabel => ("自定义…", "Custom…"),
    SettingsRescanBtn => ("重新扫描", "Rescan"),
    SettingsRemoveBtn => ("移除", "Remove"),
    SettingsEmptyConfigured => ("尚未配置工具", "No tools configured"),
    SettingsUnnamedTool => ("未命名", "Unnamed"),
    SettingsCommandMissing => ("未设置命令", "No command"),
    SettingsEngineIdLabel => ("标识", "ID"),
    SettingsProtocolLabel => ("协议", "Protocol"),
    ProtocolAcpLabel => ("ACP", "ACP"),
    ProtocolCodexLabel => ("Codex", "Codex"),
    SettingsCommandLabel => ("命令", "Command"),
    SettingsBrowseBtn => ("选择…", "Choose…"),
    SettingsBrowseTitle => ("选择可执行文件", "Choose Executable"),
    SettingsProbeChecking => ("正在检测命令路径…", "Checking executable…"),
    SettingsProbeNotFound => ("未找到可执行命令，请检查名称或路径。", "Executable not found. Check the command name or path."),
    SettingsArgsLabel => ("参数", "Arguments"),
    SettingsDefaultPermissionLabel => ("默认权限", "Default Permission"),
    SettingsEnvSection => ("环境变量", "Environment Variables"),
    SettingsEnvAddLabel => ("附加", "Set"),
    SettingsEnvAddHint => ("每行一项，格式为 KEY=VALUE", "One entry per line as KEY=VALUE"),
    SettingsEnvUnsetHint => ("每行一个变量名，例如 HTTP_PROXY", "One variable name per line, e.g. HTTP_PROXY"),
    SettingsEnvSummaryPrefix => ("已设", "Active"),
    SettingsItemUnit => ("项", "items"),
    SettingsCodexOptionsWillClearHint => ("包含 Codex 专属选项，切换为 ACP 后将会清除。", "Contains Codex-specific options that will be cleared if switched to ACP."),
    SettingsCodexOptionsClearedHint => ("已切换为 ACP，保存时将清除 Codex 专属选项。", "Switched to ACP; Codex-specific options will be cleared on save."),
    SettingsEngineIdError => ("工具标识无效，仅允许字母、数字、点、下划线或连字符。", "Tool ID may only use letters, digits, dots, underscores, or hyphens."),
    SettingsEngineDuplicateError => ("存在重复的工具标识，请为每个工具使用唯一名称。", "Duplicate tool ID. Use a unique name for each tool."),
    SettingsEngineCommandError => ("工具命令不能为空，请填写命令名或可执行路径。", "Tool command cannot be empty. Enter a command name or executable path."),
    SettingsEngineArgsError => ("工具参数中的引号不匹配，请检查后重试。", "Unmatched quotes in tool arguments."),
    SettingsEngineEnvError => ("环境变量格式有误，或使用了受保护的 ANULUS_ 前缀。", "Invalid environment variable format or reserved ANULUS_ prefix."),
    SettingsEngineProfileRefError => ("仍有档位引用已移除的工具，无法保存。", "Some routing profiles still reference a removed tool."),
    SettingsCatalogTitle => ("可用模型", "Available Models"),
    SettingsCatalogNotCached => ("尚未获取", "Not fetched"),
    SettingsCatalogModelsUnit => ("个模型", "models"),
    SettingsCatalogProbeBtn => ("探测可用模型", "Probe Models"),
    SettingsCatalogProbingLabel => ("正在探测…", "Probing…"),
    SettingsCatalogEmptyHint => ("使用该工具会话后会自动记录，也可手动探测。", "Models are recorded automatically after a session, or probe manually."),
    SettingsCatalogSaveFirstHint => ("请先保存工具设置，再探测可用模型。", "Save this tool before probing available models."),
    SettingsCatalogProbeError => ("无法探测可用模型。请检查启动命令后重试。", "Could not probe available models. Check the command and try again."),
    SettingsConnectionTitle => ("连接测试", "Connection Test"),
    SettingsConnectionTestBtn => ("测试连接", "Test Connection"),
    SettingsConnectionTestingLabel => ("正在测试…", "Testing…"),
    SettingsConnectionIdleHint => ("无需保存即可验证启动握手", "Verifies startup handshake without saving"),
    SettingsConnectionInvalidDraft => ("请先修正工具参数，再测试连接", "Fix the tool settings before testing the connection"),
    SettingsConnectionCancelled => ("已取消连接测试", "Connection test cancelled"),
    SettingsConnectionFailed => ("连接测试失败，请检查启动命令后重试", "Connection test failed. Check the command and try again"),
    SettingsConnectionCapResume => ("恢复会话", "Resume"),
    SettingsConnectionCapMcp => ("MCP", "MCP"),
    SettingsConnectionCapApproval => ("审批", "Approval"),
    SettingsConnectionCapReadOnly => ("只读", "Read-Only"),
    SettingsFooterHint => ("修改后点击保存立即生效", "Click Save to apply changes immediately"),
    TrayStatusIdle => ("空闲", "Idle"),
    TrayStatusRunningSuffix => ("个会话运行中", "active sessions"),
    TrayShowWindowMenu => ("显示窗口", "Show Window"),
    TrayOpenStatsMenu => ("运行统计", "Statistics"),
    TraySleepInhibitReason => ("Anulus 有活跃会话运行中", "Anulus active background sessions"),
    WorkspaceNewSessionOnPeerMenu => ("在 {} 新建会话", "New Session on {}"),
    PeerOfflineStripLabel => ("{} 离线 · 后台自动重连中", "{} offline · reconnecting"),
    SettingsRemotePeersGroupTitle => ("远端节点", "Remote Peers"),
    PeerStatusOnline => ("在线", "Online"),
    PeerStatusOffline => ("离线", "Offline"),
    RemoteNoSessionEmpty => ("选择会话后浏览远端文件", "Select a session to browse remote files"),
    RemotePreviewTruncated => ("预览上限 2 MB", "Preview capped at 2 MB"),
    RemotePathUnavailableToast => ("远端模式下无法打开本机路径", "Cannot open local path in remote mode"),
    RemoteLocalPasteUnsupportedToast => ("远端会话不支持直接插入本机路径", "Remote sessions cannot attach local paths"),
    PairingGroupTitle => ("配对客户端", "Paired Clients"),
    PairingLabelPlaceholder => ("客户端名称", "Client name"),
    PairingCreateBtn => ("生成配对", "Pair"),
    PairingRevokeBtn => ("吊销", "Revoke"),
    PairingEmptyLabel => ("暂无已配对客户端", "No paired clients"),
    PairingStatusActive => ("有效", "Active"),
    PairingStatusRevoked => ("已吊销", "Revoked"),
    PairingBundleTitle => ("配对凭据", "Pairing Credentials"),
    PairingAddressLabel => ("地址", "Address"),
    PairingFingerprintLabel => ("证书指纹", "Fingerprint"),
    PairingClientIdLabel => ("客户端 ID", "Client ID"),
    PairingTokenLabel => ("一次性令牌", "One-time Token"),
    PairingCopyBtn => ("复制", "Copy"),
    PairingLabelRequired => ("请输入客户端名称", "Enter a client name"),
    PairingError => ("无法更新配对状态", "Could not update pairing state"),
}

pub fn role(role: anulus_core::Role) -> &'static str {
    text(match role {
        anulus_core::Role::L1 => Key::L1Section,
        anulus_core::Role::L2Interactive => Key::L2Section,
        anulus_core::Role::L2Handoff => Key::HandoffLabel,
        anulus_core::Role::L3 => Key::L3Section,
        anulus_core::Role::Verify => Key::VerifyLabel,
    })
}
