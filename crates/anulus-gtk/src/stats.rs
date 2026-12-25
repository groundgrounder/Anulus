use crate::{
    i18n::{self, Key, Locale, current_locale, text},
    stats_analytics::{
        self, StatsCostSource, StatsEfficiencyMatrix, StatsHostSummary, StatsModelEfficiencyPoint,
        StatsOutcomeKind, StatsOutcomeSlice, StatsPeriodBucket, StatsRoleKind, StatsRoleSlice,
        StatsRunStatusFilter, StatsTimePeriod, StatsTokenCompositionSlice, StatsTokenKind,
        StatsTrendGranularity, StatsTrendMetric, StatsUsageTrend,
    },
    stats_charts::{
        ChartSpec, ChartTone, DonutSlice, QuadrantScatterData, ScatterPoint, SegmentedSlice,
        StackedBarRow, StackedBarSegment, StatsChartCanvas, VerticalBarData, VerticalBarItem,
    },
    window::{Window, clear, icon_button, message, scroll},
    worker::{Outcome, Worker, sanitize_credentials_in_error},
};
use anulus_core::{
    EventKind, ReasonCode, StatsFilter, StatsReport,
    ledger::Timestamp,
    stats::{
        CostTotals, FamilyStats, GroupStats, Metrics, ModelStats, Run, TokenTotals, export_csv,
        export_json, export_markdown,
    },
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    rc::{Rc, Weak},
};

pub use crate::stats_analytics::StatsSection;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatsTimeRange {
    Last7Days,
    Last15Days,
    Last30Days,
    All,
}

impl StatsTimeRange {
    pub const ALL: [Self; 4] = [
        Self::Last7Days,
        Self::Last15Days,
        Self::Last30Days,
        Self::All,
    ];

    pub const fn label_key(self) -> Key {
        match self {
            Self::Last7Days => Key::StatsRange7d,
            Self::Last15Days => Key::StatsRange15d,
            Self::Last30Days => Key::StatsRange30d,
            Self::All => Key::StatsRangeAll,
        }
    }

    pub const fn days(self) -> Option<i64> {
        match self {
            Self::Last7Days => Some(7),
            Self::Last15Days => Some(15),
            Self::Last30Days => Some(30),
            Self::All => None,
        }
    }

    pub fn start_timestamp(self, now_utc_secs: i64) -> Option<Timestamp> {
        let days = self.days()?;
        let start_secs = now_utc_secs.saturating_sub(days.saturating_mul(86_400));
        let dt = glib::DateTime::from_unix_utc(start_secs).ok()?;
        let iso = dt.format_iso8601().ok()?;
        Timestamp::parse_from_rfc3339(&iso).ok()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BreakdownTab {
    ModelFamily,
    Model,
    Engine,
    Profile,
    Workspace,
}

impl BreakdownTab {
    pub const ALL: [Self; 5] = [
        Self::ModelFamily,
        Self::Model,
        Self::Engine,
        Self::Profile,
        Self::Workspace,
    ];

    pub const fn label_key(self) -> Key {
        match self {
            Self::ModelFamily => Key::FamilyTitle,
            Self::Model => Key::ModelsTitle,
            Self::Engine => Key::EnginesTitle,
            Self::Profile => Key::ProfilesTitle,
            Self::Workspace => Key::WorkspacesTitle,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportFormat {
    Json,
    Csv,
    Markdown,
}

impl ExportFormat {
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Csv => "csv",
            Self::Markdown => "md",
        }
    }

    pub const fn button_key(self) -> Key {
        match self {
            Self::Json => Key::JsonBtn,
            Self::Csv => Key::CsvBtn,
            Self::Markdown => Key::MarkdownBtn,
        }
    }
}

/// Maps `Ctrl+Alt+1`–`5` (main row or keypad) to the five statistics modules.
pub fn shortcut_section(key: gdk::Key, state: gdk::ModifierType) -> Option<StatsSection> {
    let required = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
    if !state.contains(required) || state.contains(gdk::ModifierType::SUPER_MASK) {
        return None;
    }
    match key {
        gdk::Key::_1 | gdk::Key::KP_1 => Some(StatsSection::Overview),
        gdk::Key::_2 | gdk::Key::KP_2 => Some(StatsSection::Usage),
        gdk::Key::_3 | gdk::Key::KP_3 => Some(StatsSection::Quality),
        gdk::Key::_4 | gdk::Key::KP_4 => Some(StatsSection::Rhythm),
        gdk::Key::_5 | gdk::Key::KP_5 => Some(StatsSection::Runs),
        _ => None,
    }
}

fn section_title_key(section: StatsSection) -> Key {
    match section {
        StatsSection::Overview => Key::StatsNavOverview,
        StatsSection::Usage => Key::StatsNavUsage,
        StatsSection::Quality => Key::StatsNavQuality,
        StatsSection::Rhythm => Key::StatsNavRhythm,
        StatsSection::Runs => Key::StatsNavRuns,
    }
}

fn token_kind_key(kind: StatsTokenKind) -> Key {
    match kind {
        StatsTokenKind::Input => Key::StatsInputShortLabel,
        StatsTokenKind::Cache => Key::StatsCacheShortLabel,
        StatsTokenKind::Output => Key::StatsOutputShortLabel,
        StatsTokenKind::Reasoning => Key::StatsReasoningShortLabel,
    }
}

fn token_kind_tone(kind: StatsTokenKind) -> ChartTone {
    match kind {
        StatsTokenKind::Input => ChartTone::Accent,
        StatsTokenKind::Cache => ChartTone::Success,
        StatsTokenKind::Output => ChartTone::Amber,
        StatsTokenKind::Reasoning => ChartTone::Purple,
    }
}

fn role_kind_key(role: StatsRoleKind) -> Key {
    match role {
        StatsRoleKind::L1 => Key::StatsRoleL1,
        StatsRoleKind::L2 => Key::StatsRoleL2,
        StatsRoleKind::L3 => Key::StatsRoleL3,
        StatsRoleKind::Verify => Key::StatsRoleVerify,
    }
}

fn role_kind_tone(role: StatsRoleKind) -> ChartTone {
    match role {
        StatsRoleKind::L1 => ChartTone::Purple,
        StatsRoleKind::L2 => ChartTone::Teal,
        StatsRoleKind::L3 => ChartTone::Accent,
        StatsRoleKind::Verify => ChartTone::Success,
    }
}

fn outcome_kind_key(kind: StatsOutcomeKind) -> Key {
    match kind {
        StatsOutcomeKind::Passed => Key::StatsPassedShortLabel,
        StatsOutcomeKind::TechRework => Key::StatsTechReworkLabel,
        StatsOutcomeKind::SpecRework => Key::StatsSpecReworkLabel,
        StatsOutcomeKind::GapBlocked => Key::StatsEventGapBlocked,
        StatsOutcomeKind::BlockedOrFailed => Key::StatsOutcomeBlockedFailed,
    }
}

fn outcome_kind_tone(kind: StatsOutcomeKind) -> ChartTone {
    match kind {
        StatsOutcomeKind::Passed => ChartTone::Success,
        StatsOutcomeKind::TechRework => ChartTone::Danger,
        StatsOutcomeKind::SpecRework => ChartTone::Amber,
        StatsOutcomeKind::GapBlocked => ChartTone::Indigo,
        StatsOutcomeKind::BlockedOrFailed => ChartTone::Muted,
    }
}

fn period_title_key(period: StatsTimePeriod) -> Key {
    match period {
        StatsTimePeriod::Morning => Key::StatsPeriodMorning,
        StatsTimePeriod::Afternoon => Key::StatsPeriodAfternoon,
        StatsTimePeriod::Evening => Key::StatsPeriodEvening,
        StatsTimePeriod::LateNight => Key::StatsPeriodLateNight,
    }
}

fn weekday_label(index: usize) -> &'static str {
    text(match index {
        0 => Key::StatsWeekdayMon,
        1 => Key::StatsWeekdayTue,
        2 => Key::StatsWeekdayWed,
        3 => Key::StatsWeekdayThu,
        4 => Key::StatsWeekdayFri,
        5 => Key::StatsWeekdaySat,
        _ => Key::StatsWeekdaySun,
    })
}

fn run_status_filter_key(filter: StatsRunStatusFilter) -> Key {
    match filter {
        StatsRunStatusFilter::All => Key::StatsRunFilterAll,
        StatsRunStatusFilter::Interactive => Key::StatsRunFilterInteractive,
        StatsRunStatusFilter::Passed => Key::StatsRunFilterPassed,
        StatsRunStatusFilter::Rework => Key::StatsRunFilterRework,
        StatsRunStatusFilter::Blocked => Key::StatsRunFilterBlocked,
        StatsRunStatusFilter::Failed => Key::StatsRunFilterFailed,
    }
}

fn trend_metric_key(metric: StatsTrendMetric) -> Key {
    match metric {
        StatsTrendMetric::Tokens => Key::StatsTrendTokensTab,
        StatsTrendMetric::Cost => Key::StatsTrendCostTab,
    }
}

pub fn format_grouped(value: impl Into<u128>) -> String {
    let digits = value.into().to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + (len - 1) / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn cached_tokens(tokens: &TokenTotals) -> u128 {
    tokens.cache_read.saturating_add(tokens.cache_write)
}

pub fn total_tokens(tokens: &TokenTotals) -> u128 {
    tokens
        .input
        .saturating_add(cached_tokens(tokens))
        .saturating_add(tokens.output)
}

pub fn format_compact_tokens(value: u128) -> String {
    if value < 1_000 {
        return format_grouped(value);
    }
    let mut scaled = value as f64;
    let units = ["", "K", "M", "B", "T"];
    let mut unit_idx = 0usize;
    while unit_idx + 1 < units.len() && scaled >= 1_000.0 {
        scaled /= 1_000.0;
        unit_idx += 1;
    }
    let formatted = if scaled < 10.0 {
        let s = format!("{scaled:.2}");
        trim_trailing_zeros(&s)
    } else if scaled < 100.0 {
        let s = format!("{scaled:.1}");
        trim_trailing_zeros(&s)
    } else {
        format!("{scaled:.0}")
    };
    format!("{formatted}{}", units[unit_idx])
}

fn trim_trailing_zeros(s: &str) -> String {
    if !s.contains('.') {
        return s.to_owned();
    }
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_owned()
}

pub fn first_pass_rate(metrics: &Metrics) -> Option<f64> {
    let decided = metrics.verify_passed.saturating_add(metrics.verify_rework);
    (decided > 0).then(|| metrics.verify_passed as f64 / decided as f64)
}

pub fn total_cost_usd(metrics: &Metrics) -> Option<f64> {
    if metrics.cost.actual_samples == 0 && metrics.cost.estimated_samples == 0 {
        return None;
    }
    let sum = metrics.cost.actual_usd + metrics.cost.estimated_usd;
    (sum.is_finite() && sum >= 0.0).then_some(sum)
}

pub fn cost_per_million(cost: Option<f64>, tokens: u128) -> Option<f64> {
    let cost = cost?;
    if !cost.is_finite() || cost < 0.0 || tokens == 0 {
        return None;
    }
    let rate = cost / (tokens as f64 / 1_000_000.0);
    rate.is_finite().then_some(rate)
}

pub fn format_unit_cost(cost_per_m: Option<f64>) -> String {
    match cost_per_m.filter(|v| v.is_finite() && *v >= 0.0) {
        Some(v) => format!("{}/M", format_usd(Some(v))),
        None => text(Key::StatsUnavailable).to_owned(),
    }
}

pub fn format_percent(ratio: Option<f64>) -> String {
    match ratio {
        Some(value) if value.is_finite() => format!("{:.1}%", value * 100.0),
        _ => text(Key::StatsUnavailable).to_owned(),
    }
}

pub fn format_usd(value: Option<f64>) -> String {
    let Some(value) = value.filter(|v| v.is_finite() && *v >= 0.0) else {
        return text(Key::StatsUnavailable).to_owned();
    };
    if value > 0.0 && value < 0.0001 {
        return "<$0.0001".to_owned();
    }
    if value == 0.0 {
        return "$0.00".to_owned();
    }
    if value < 0.01 {
        format!("${value:.4}")
    } else if value < 1_000.0 {
        format!("${value:.2}")
    } else {
        format!("${}", format_grouped(value.round() as u128))
    }
}

pub fn format_duration_f64(seconds: Option<f64>) -> String {
    let rounded = seconds.and_then(|value| {
        if value.is_finite() && value >= 0.0 {
            Some(value.round() as u64)
        } else {
            None
        }
    });
    format_duration_u64(rounded)
}

pub fn format_duration_u64(seconds: Option<u64>) -> String {
    let Some(secs) = seconds else {
        return text(Key::StatsUnavailable).to_owned();
    };
    if secs >= 3_600 {
        format!("{}h {:02}m", secs / 3_600, (secs / 60) % 60)
    } else if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

pub fn display_family(family: &str) -> &str {
    let trimmed = family.trim();
    if trimmed.is_empty() || trimmed == anulus_core::routing::UNKNOWN_FAMILY {
        text(Key::UnknownLabel)
    } else {
        trimmed
    }
}

pub fn display_optional(value: Option<&str>) -> &str {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| text(Key::UnknownLabel))
}

fn profile_display_label(value: Option<&str>, has_unrouted_interactive: bool) -> &str {
    let trimmed = value.map(str::trim).unwrap_or("");
    if trimmed.is_empty() && has_unrouted_interactive {
        text(Key::StatsInteractiveLabel)
    } else {
        display_optional(value)
    }
}

pub fn localize_event_kind(kind: EventKind) -> (Key, &'static str) {
    match kind {
        EventKind::Dispatched => (Key::StatsEventDispatched, "neutral"),
        EventKind::Replied => (Key::StatsEventReplied, "neutral"),
        EventKind::Aborted => (Key::StatsEventAborted, "danger"),
        EventKind::Delivered => (Key::StatsEventDelivered, "ok"),
        EventKind::GapBlocked => (Key::StatsEventGapBlocked, "warn"),
        EventKind::ExternalBlocked => (Key::StatsEventExternalBlocked, "warn"),
        EventKind::VerifyStarted => (Key::StatsEventVerifyStarted, "neutral"),
        EventKind::VerifyPassed => (Key::StatsEventVerifyPassed, "ok"),
        EventKind::VerifyRework => (Key::StatsEventVerifyRework, "warn"),
        EventKind::NeedsHuman => (Key::StatsEventNeedsHuman, "ok"),
        EventKind::HumanSignedOff => (Key::StatsEventHumanSignedOff, "ok"),
        EventKind::LightDone => (Key::StatsEventLightDone, "ok"),
        EventKind::ManualOverride => (Key::StatsEventManualOverride, "neutral"),
        EventKind::HandoffStarted => (Key::StatsEventHandoffStarted, "neutral"),
        EventKind::HandoffDelivered => (Key::StatsEventHandoffDelivered, "ok"),
        EventKind::HandoffEscalated => (Key::StatsEventHandoffEscalated, "warn"),
        EventKind::Failed => (Key::StatsEventFailed, "danger"),
        EventKind::InteractiveTurn => (Key::StatsEventInteractiveTurn, "teal"),
    }
}

pub fn localize_reason_code(code: ReasonCode) -> Key {
    match code {
        ReasonCode::Ok => Key::StatsReasonOk,
        ReasonCode::TechBug => Key::StatsReasonTechBug,
        ReasonCode::SpecGap => Key::StatsReasonSpecGap,
        ReasonCode::WhitelistGap => Key::StatsReasonWhitelistGap,
        ReasonCode::EnvIssue => Key::StatsReasonEnvIssue,
        ReasonCode::HumanGate => Key::StatsReasonHumanGate,
        ReasonCode::ExternalDep => Key::StatsReasonExternalDep,
        ReasonCode::ScopeConflict => Key::StatsReasonScopeConflict,
    }
}

fn cost_breakdown_tooltip(cost: &CostTotals) -> String {
    match stats_analytics::cost_source(cost) {
        StatsCostSource::None => text(Key::StatsUnavailable).to_owned(),
        StatsCostSource::Actual => format!(
            "{} {}",
            text(Key::StatsCostActualLabel),
            format_usd(Some(cost.actual_usd))
        ),
        StatsCostSource::Estimated => format!(
            "{} {}",
            text(Key::StatsCostEstimatedLabel),
            format_usd(Some(cost.estimated_usd))
        ),
        StatsCostSource::Mixed => format!(
            "{} {} · {} {}",
            text(Key::StatsCostActualLabel),
            format_usd(Some(cost.actual_usd)),
            text(Key::StatsCostEstimatedLabel),
            format_usd(Some(cost.estimated_usd))
        ),
    }
}

fn format_days_value(days: usize) -> String {
    match current_locale() {
        Locale::ZhHans => format!(
            "{} {}",
            format_grouped(days as u64),
            text(Key::StatsRhythmDaysUnit)
        ),
        Locale::En => format!(
            "{}{}",
            format_grouped(days as u64),
            text(Key::StatsRhythmDaysUnit)
        ),
    }
}

fn format_runs_value(runs: usize) -> String {
    format!(
        "{} {}",
        format_grouped(runs as u64),
        text(Key::StatsRhythmRunsUnit)
    )
}

pub(crate) const RUNS_PAGE_SIZE: usize = 80;
const RUNS_AUTOLOAD_MARGIN: f64 = 160.0;
const RUNS_SEARCH_DEBOUNCE_MS: u64 = 150;

fn format_runs_count_badge(count: usize) -> String {
    match current_locale() {
        Locale::ZhHans => format!(
            "{} {} {}",
            text(Key::StatsRunsCountPrefix),
            format_grouped(count as u64),
            text(Key::StatsRunsCountUnit)
        ),
        Locale::En => format!(
            "{} {}",
            format_grouped(count as u64),
            text(Key::StatsRunsCountUnit)
        ),
    }
}

fn format_runs_load_more_label(remaining: usize) -> String {
    match current_locale() {
        Locale::ZhHans => format!(
            "{} {} {}",
            text(Key::StatsRunsLoadMorePrefix),
            format_grouped(remaining as u64),
            text(Key::StatsRunsLoadMoreSuffix)
        ),
        Locale::En => format!(
            "{}{} {}",
            text(Key::StatsRunsLoadMorePrefix),
            format_grouped(remaining as u64),
            text(Key::StatsRunsLoadMoreSuffix)
        ),
    }
}

/// Weak handle retained by `Window` for singleton reuse, shortcut routing, and teardown.
#[derive(Clone)]
pub struct StatsWindowRef {
    window: glib::WeakRef<adw::Window>,
    controller: Weak<StatsController>,
}

impl StatsWindowRef {
    pub fn upgrade(&self) -> Option<(adw::Window, Rc<StatsController>)> {
        Some((self.window.upgrade()?, self.controller.upgrade()?))
    }
}

pub fn open_section(window: &Rc<Window>, section: StatsSection) {
    if window.is_closing() {
        return;
    }
    if let Some((existing, ctrl)) = window.existing_stats_window() {
        ctrl.select_section(section);
        ctrl.reload();
        existing.present();
        return;
    }
    let known_workspaces = window.known_workspace_ids();
    let on_saved_notice: Rc<dyn Fn(Key)> = Rc::new(glib::clone!(
        #[weak]
        window,
        move |key| window.notice(key)
    ));
    let on_closed: Box<dyn FnOnce() + 'static> = Box::new(glib::clone!(
        #[weak]
        window,
        move || window.clear_stats_window()
    ));
    let handle = present_window(
        window.widget.application(),
        window.worker.clone(),
        known_workspaces,
        section,
        on_saved_notice,
        Some(on_closed),
        None,
        None,
    );
    window.set_stats_window(handle);
}

#[derive(Clone)]
enum FilterChoice {
    Range(StatsTimeRange),
    Workspace(Option<String>),
    Host(Option<String>),
    Reset,
}

pub struct StatsController {
    window: glib::WeakRef<adw::Window>,
    worker: Worker,
    on_notice: Rc<dyn Fn(Key)>,
    now_override: Option<Rc<dyn Fn() -> i64>>,
    tz_override: Option<glib::TimeZone>,
    // Navigation & global filter controls
    nav_list: gtk4::ListBox,
    nav_rows: Vec<(StatsSection, gtk4::ListBoxRow)>,
    title: adw::WindowTitle,
    filter_btn: gtk4::MenuButton,
    filter_popover: gtk4::Popover,
    filter_body: gtk4::Box,
    refresh_btn: gtk4::Button,
    export_btn: gtk4::MenuButton,
    export_popover: gtk4::Popover,
    export_error_banner: gtk4::Box,
    export_error_label: gtk4::Label,
    page: gtk4::Box,
    scroller: gtk4::ScrolledWindow,
    // Persistent Runs module controls (avoid destroying search input on keystrokes)
    runs_toolbar: gtk4::Box,
    runs_status_buttons: Vec<(StatsRunStatusFilter, gtk4::ToggleButton)>,
    runs_search_entry: gtk4::SearchEntry,
    runs_count_badge: gtk4::Label,
    runs_table_host: gtk4::Box,
    runs_inner_box: RefCell<Option<gtk4::Box>>,
    runs_columns: RefCell<Option<RunsColumns>>,
    runs_footer_box: RefCell<Option<gtk4::Box>>,
    runs_load_more_btn: RefCell<Option<gtk4::Button>>,
    // Mutable state
    workspace_options: RefCell<Vec<Option<String>>>,
    host_options: RefCell<Vec<Option<String>>>,
    active_section: Cell<StatsSection>,
    selected_range: Cell<StatsTimeRange>,
    selected_workspace: RefCell<Option<String>>,
    selected_host: RefCell<Option<String>>,
    trend_metric: Cell<StatsTrendMetric>,
    active_tab: Cell<BreakdownTab>,
    expanded_families: RefCell<BTreeSet<String>>,
    did_auto_expand: Cell<bool>,
    runs_status_filter: Cell<StatsRunStatusFilter>,
    runs_search_text: RefCell<String>,
    runs_search_timer: RefCell<Option<glib::SourceId>>,
    runs_search_index: RefCell<stats_analytics::RunSearchIndex>,
    runs_visible_limit: Cell<usize>,
    runs_rendered_count: Cell<usize>,
    runs_filtered_count: Cell<usize>,
    runs_appending_page: Cell<bool>,
    runs_last_scroll_value: Cell<f64>,
    expanded_run_ids: RefCell<BTreeSet<String>>,
    run_row_controls: RefCell<HashMap<String, (gtk4::Image, gtk4::Revealer, gtk4::Box, Run)>>,
    family_row_controls: RefCell<HashMap<String, FamilyRowControl>>,
    report: RefCell<Option<StatsReport>>,
    charts: RefCell<Vec<glib::WeakRef<StatsChartCanvas>>>,
    syncing_nav: Cell<bool>,
    reload_generation: Cell<u64>,
    loading: Cell<bool>,
}

#[allow(clippy::too_many_arguments)]
fn present_window(
    application: Option<gtk4::Application>,
    worker: Worker,
    known_workspaces: Vec<String>,
    initial_section: StatsSection,
    on_notice: Rc<dyn Fn(Key)>,
    on_closed: Option<Box<dyn FnOnce() + 'static>>,
    now_override: Option<Rc<dyn Fn() -> i64>>,
    tz_override: Option<glib::TimeZone>,
) -> StatsWindowRef {
    let stats_win = adw::Window::builder()
        .title(text(Key::StatsTitle))
        .default_width(1040)
        .default_height(720)
        .resizable(true)
        .build();
    if let Some(app) = application {
        stats_win.set_application(Some(&app));
    }
    stats_win.set_size_request(840, 560);
    stats_win.add_css_class("stats-window");

    let body = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);

    let nav_toolbar = adw::ToolbarView::new();
    nav_toolbar.set_width_request(156);
    nav_toolbar.set_hexpand(false);
    nav_toolbar.add_css_class("stats-nav-pane");
    let nav_header = adw::HeaderBar::new();
    nav_header.set_show_start_title_buttons(false);
    nav_header.set_show_end_title_buttons(false);
    nav_header.set_title_widget(Some(&gtk4::Box::new(gtk4::Orientation::Horizontal, 0)));
    nav_toolbar.add_top_bar(&nav_header);

    let nav_list = gtk4::ListBox::new();
    nav_list.add_css_class("navigation-sidebar");
    nav_list.add_css_class("stats-nav-sidebar");
    nav_list.set_selection_mode(gtk4::SelectionMode::Single);
    nav_list.set_vexpand(true);
    nav_list.set_width_request(156);

    let mut nav_rows = Vec::with_capacity(StatsSection::ALL.len());
    for section in StatsSection::ALL {
        let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row_box.add_css_class("stats-nav-row-box");
        let icon = gtk4::Image::from_icon_name(section.icon_name());
        icon.set_pixel_size(16);
        let label = gtk4::Label::new(Some(text(section_title_key(section))));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(pango::EllipsizeMode::End);
        row_box.append(&icon);
        row_box.append(&label);
        let row = gtk4::ListBoxRow::builder().child(&row_box).build();
        row.add_css_class("stats-nav-row");
        row.set_widget_name(&format!("stats-nav-{}", section.stack_name()));
        nav_list.append(&row);
        nav_rows.push((section, row));
    }

    let nav_scroll = scroll(&nav_list);
    nav_scroll.set_hexpand(false);
    nav_toolbar.set_content(Some(&nav_scroll));
    body.append(&nav_toolbar);
    body.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(true);
    let title = adw::WindowTitle::new(
        text(section_title_key(initial_section)),
        text(Key::StatsRangeAll),
    );
    header.set_title_widget(Some(&title));

    let toolbar = adw::ToolbarView::new();
    toolbar.set_hexpand(true);
    toolbar.set_top_bar_style(adw::ToolbarStyle::Raised);
    toolbar.add_top_bar(&header);

    let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let filter_body = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    filter_body.add_css_class("chat-pop-body");
    filter_body.add_css_class("stats-filter-options");
    let filter_scroll = gtk4::ScrolledWindow::builder()
        .child(&filter_body)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(420)
        .propagate_natural_height(true)
        .build();
    let (filter_btn, filter_popover) = stats_menu_button(
        "view-sort-descending-symbolic",
        Key::StatsFilterMenu,
        &filter_scroll,
    );
    filter_btn.add_css_class("stats-filter-btn");
    let refresh_btn = icon_button("view-refresh-symbolic", Key::ReloadBtn);

    let export_pop_body = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    export_pop_body.add_css_class("chat-pop-body");
    let (export_btn, export_popover) =
        stats_menu_button("document-save-symbolic", Key::ExportTitle, &export_pop_body);
    export_btn.set_sensitive(false);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    actions.append(&filter_btn);
    actions.append(&refresh_btn);
    actions.append(&export_btn);
    header.pack_end(&actions);

    // Inline closable export error banner
    let export_error_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    export_error_banner.add_css_class("stats-export-error-banner");
    export_error_banner.set_visible(false);
    let err_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
    err_icon.add_css_class("warning-icon");
    let export_error_label = gtk4::Label::new(None);
    export_error_label.set_xalign(0.0);
    export_error_label.set_hexpand(true);
    export_error_label.set_wrap(true);
    let dismiss_err_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    dismiss_err_btn.add_css_class("flat");
    dismiss_err_btn.add_css_class("chat-dismiss-btn");
    dismiss_err_btn.set_tooltip_text(Some(text(Key::ChatDismissBtn)));
    dismiss_err_btn
        .update_property(&[gtk4::accessible::Property::Label(text(Key::ChatDismissBtn))]);
    export_error_banner.append(&err_icon);
    export_error_banner.append(&export_error_label);
    export_error_banner.append(&dismiss_err_btn);
    right_col.append(&export_error_banner);

    // Persistent Runs toolbar (re-attached when viewing Runs section so SearchEntry keeps focus)
    let runs_toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    runs_toolbar.add_css_class("stats-runs-toolbar");
    let status_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    status_seg.add_css_class("linked");
    let mut runs_status_buttons = Vec::with_capacity(StatsRunStatusFilter::ALL.len());
    let mut status_head: Option<gtk4::ToggleButton> = None;
    for filter in StatsRunStatusFilter::ALL {
        let btn = gtk4::ToggleButton::with_label(text(run_status_filter_key(filter)));
        btn.add_css_class("stats-seg-btn");
        if let Some(ref head) = status_head {
            btn.set_group(Some(head));
        } else {
            status_head = Some(btn.clone());
        }
        if filter == StatsRunStatusFilter::All {
            btn.set_active(true);
        }
        status_seg.append(&btn);
        runs_status_buttons.push((filter, btn));
    }
    runs_toolbar.append(&status_seg);

    let runs_search_entry = gtk4::SearchEntry::new();
    runs_search_entry.add_css_class("stats-runs-search");
    runs_search_entry.set_hexpand(true);
    runs_search_entry.set_width_chars(10);
    runs_search_entry.set_placeholder_text(Some(text(Key::StatsRunsSearchPlaceholder)));
    runs_toolbar.append(&runs_search_entry);

    let runs_count_badge = gtk4::Label::new(None);
    runs_count_badge.add_css_class("kpi-badge");
    runs_count_badge.add_css_class("kpi-badge-neutral");
    runs_count_badge.add_css_class("numeric");
    runs_count_badge.set_valign(gtk4::Align::Center);
    runs_toolbar.append(&runs_count_badge);

    let runs_table_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    runs_table_host.set_hexpand(true);

    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    page.add_css_class("stats-page");
    page.append(&message(Key::Loading));
    let scroller = scroll(&page);
    right_col.append(&scroller);

    toolbar.set_content(Some(&right_col));
    body.append(&toolbar);
    stats_win.set_content(Some(&body));

    let ws_set: BTreeSet<String> = known_workspaces
        .into_iter()
        .filter(|name| !name.trim().is_empty())
        .collect();
    let initial_ws = std::iter::once(None)
        .chain(ws_set.into_iter().map(Some))
        .collect();

    let controller = Rc::new(StatsController {
        window: stats_win.downgrade(),
        worker,
        on_notice,
        now_override,
        tz_override,
        nav_list,
        nav_rows,
        title,
        filter_btn,
        filter_popover,
        filter_body,
        refresh_btn,
        export_btn,
        export_popover,
        export_error_banner,
        export_error_label,
        page,
        scroller,
        runs_toolbar,
        runs_status_buttons,
        runs_search_entry,
        runs_count_badge,
        runs_table_host,
        runs_inner_box: RefCell::new(None),
        runs_columns: RefCell::new(None),
        runs_footer_box: RefCell::new(None),
        runs_load_more_btn: RefCell::new(None),
        workspace_options: RefCell::new(initial_ws),
        host_options: RefCell::new(vec![None]),
        active_section: Cell::new(initial_section),
        selected_range: Cell::new(StatsTimeRange::All),
        selected_workspace: RefCell::new(None),
        selected_host: RefCell::new(None),
        trend_metric: Cell::new(StatsTrendMetric::Tokens),
        active_tab: Cell::new(BreakdownTab::ModelFamily),
        expanded_families: RefCell::new(BTreeSet::new()),
        did_auto_expand: Cell::new(false),
        runs_status_filter: Cell::new(StatsRunStatusFilter::All),
        runs_search_text: RefCell::new(String::new()),
        runs_search_timer: RefCell::new(None),
        runs_search_index: RefCell::new(stats_analytics::RunSearchIndex::build(&[])),
        runs_visible_limit: Cell::new(RUNS_PAGE_SIZE),
        runs_rendered_count: Cell::new(0),
        runs_filtered_count: Cell::new(0),
        runs_appending_page: Cell::new(false),
        runs_last_scroll_value: Cell::new(0.0),
        expanded_run_ids: RefCell::new(BTreeSet::new()),
        run_row_controls: RefCell::new(HashMap::new()),
        family_row_controls: RefCell::new(HashMap::new()),
        report: RefCell::new(None),
        charts: RefCell::new(Vec::new()),
        syncing_nav: Cell::new(false),
        reload_generation: Cell::new(0),
        loading: Cell::new(false),
    });

    // Populate Export popover menu (JSON / CSV / Markdown)
    for format in [
        ExportFormat::Json,
        ExportFormat::Csv,
        ExportFormat::Markdown,
    ] {
        let item = gtk4::Button::with_label(text(format.button_key()));
        item.add_css_class("flat");
        item.add_css_class("chat-pop-item");
        if let Some(child) = item.child().and_then(|c| c.downcast::<gtk4::Label>().ok()) {
            child.set_xalign(0.0);
        }
        item.connect_clicked(glib::clone!(
            #[weak]
            controller,
            move |_| {
                controller.export_popover.popdown();
                controller.prompt_export(format);
            }
        ));
        export_pop_body.append(&item);
    }

    controller.rebuild_filter_menu();
    controller.wire_signals(&dismiss_err_btn);
    controller.select_section(initial_section);
    if let Some((_, initial_row)) = controller
        .nav_rows
        .iter()
        .find(|(s, _)| *s == initial_section)
    {
        gtk4::prelude::GtkWindowExt::set_focus(&stats_win, Some(initial_row));
    }
    controller.reload();

    // Catch popover Escape before a focused entry can handle it. The bubble
    // controller closes the window when no popover intercepts Escape.
    let section_keys = gtk4::EventControllerKey::new();
    section_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    section_keys.connect_key_pressed(glib::clone!(
        #[weak]
        controller,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, state| {
            if key == gdk::Key::Escape
                && let Some(popover) = [&controller.filter_popover, &controller.export_popover]
                    .into_iter()
                    .find(|popover| popover.is_visible())
            {
                popover.popdown();
                return glib::Propagation::Stop;
            }
            if let Some(section) = shortcut_section(key, state) {
                controller.select_section(section);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    stats_win.add_controller(section_keys);

    let close_keys = gtk4::EventControllerKey::new();
    close_keys.set_propagation_phase(gtk4::PropagationPhase::Bubble);
    close_keys.connect_key_pressed(glib::clone!(
        #[weak]
        stats_win,
        #[weak]
        controller,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, state| {
            let is_escape = key == gdk::Key::Escape;
            let is_ctrl_w = matches!(key, gdk::Key::w | gdk::Key::W)
                && state.contains(gdk::ModifierType::CONTROL_MASK);
            if is_escape && controller.has_visible_popover() {
                return glib::Propagation::Proceed;
            }
            if is_escape || is_ctrl_w {
                stats_win.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    stats_win.add_controller(close_keys);

    // Automatically redraw all vector charts on light/dark theme change.
    let style_mgr = adw::StyleManager::default();
    let dark_handler_id = style_mgr.connect_dark_notify(glib::clone!(
        #[weak]
        controller,
        move |_| {
            controller.apply_theme();
        }
    ));

    let handle = StatsWindowRef {
        window: stats_win.downgrade(),
        controller: Rc::downgrade(&controller),
    };

    let teardown: Rc<dyn Fn()> = Rc::new({
        let owner = RefCell::new(Some(controller));
        let closed_cb = RefCell::new(on_closed);
        let dark_sig = RefCell::new(Some(dark_handler_id));
        move || {
            if let Some(sig) = dark_sig.borrow_mut().take() {
                adw::StyleManager::default().disconnect(sig);
            }
            if let Some(ctrl) = owner.borrow_mut().take() {
                ctrl.cancel_search_timer();
            }
            if let Some(cb) = closed_cb.borrow_mut().take() {
                cb();
            }
        }
    });
    stats_win.connect_close_request({
        let teardown = teardown.clone();
        move |_| {
            teardown();
            glib::Propagation::Proceed
        }
    });
    stats_win.connect_destroy(move |_| {
        teardown();
    });

    stats_win.present();
    handle
}

impl StatsController {
    fn wire_signals(self: &Rc<Self>, dismiss_err_btn: &gtk4::Button) {
        self.nav_list.connect_row_selected(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, row| {
                if this.syncing_nav.get() {
                    return;
                }
                let Some(row) = row else { return };
                let idx = row.index();
                if idx >= 0
                    && let Some(section) = StatsSection::from_index(idx as usize)
                    && this.active_section.get() != section
                {
                    this.select_section(section);
                }
            }
        ));

        self.refresh_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.reload();
            }
        ));

        dismiss_err_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.clear_export_error();
            }
        ));

        for (filter, btn) in &self.runs_status_buttons {
            let filter = *filter;
            btn.connect_toggled(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |btn| {
                    if btn.is_active() && this.runs_status_filter.get() != filter {
                        this.flush_pending_search_query();
                        this.runs_status_filter.set(filter);
                        this.reset_runs_pagination_and_scroll();
                        this.render_runs_table();
                    }
                }
            ));
        }

        self.runs_search_entry.connect_search_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                let query = entry.text().to_string();
                this.cancel_search_timer();
                if *this.runs_search_text.borrow() == query {
                    return;
                }
                let source = glib::timeout_add_local_once(
                    std::time::Duration::from_millis(RUNS_SEARCH_DEBOUNCE_MS),
                    glib::clone!(
                        #[weak]
                        this,
                        move || {
                            this.runs_search_timer.borrow_mut().take();
                            let latest = this.runs_search_entry.text().to_string();
                            if *this.runs_search_text.borrow() != latest {
                                *this.runs_search_text.borrow_mut() = latest;
                                this.reset_runs_pagination_and_scroll();
                                this.render_runs_table();
                            }
                        }
                    ),
                );
                *this.runs_search_timer.borrow_mut() = Some(source);
            }
        ));

        self.scroller
            .vadjustment()
            .connect_value_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |adj| {
                    let value = adj.value();
                    let prev = this.runs_last_scroll_value.replace(value);
                    if this.active_section.get() != StatsSection::Runs
                        || this.runs_rendered_count.get() >= this.runs_filtered_count.get()
                        || value <= prev
                    {
                        return;
                    }
                    let page_size = adj.page_size();
                    let upper = adj.upper();
                    if page_size <= 0.0 || upper <= page_size {
                        return;
                    }
                    let max_scroll = (upper - page_size).max(adj.lower());
                    if max_scroll - value <= RUNS_AUTOLOAD_MARGIN {
                        this.load_more_runs();
                    }
                }
            ));

        self.runs_search_entry.connect_stop_search(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if !this.has_visible_popover()
                    && let Some(win) = this.window.upgrade()
                {
                    win.close();
                }
            }
        ));
    }

    fn cancel_search_timer(&self) {
        if let Some(source) = self.runs_search_timer.borrow_mut().take() {
            source.remove();
        }
    }

    fn flush_pending_search_query(&self) {
        self.cancel_search_timer();
        let latest = self.runs_search_entry.text().to_string();
        *self.runs_search_text.borrow_mut() = latest;
    }

    fn has_visible_popover(&self) -> bool {
        self.filter_popover.is_visible() || self.export_popover.is_visible()
    }

    pub fn select_section(self: &Rc<Self>, section: StatsSection) {
        let changed = self.active_section.replace(section) != section;
        self.syncing_nav.set(true);
        if let Some((_, row)) = self.nav_rows.iter().find(|(s, _)| *s == section) {
            self.nav_list.select_row(Some(row));
            if self
                .window
                .upgrade()
                .and_then(|w| gtk4::prelude::GtkWindowExt::focus(&w))
                .is_some_and(|f| f.is_ancestor(&self.nav_list) || f == self.nav_list)
            {
                row.grab_focus();
            }
        }
        self.syncing_nav.set(false);
        self.title.set_title(text(section_title_key(section)));
        if changed {
            self.reset_runs_pagination_and_scroll();
            if self.report.borrow().is_some() {
                self.render();
            }
        }
    }

    pub fn apply_theme(&self) {
        let mut alive = Vec::new();
        for weak in self.charts.borrow().iter() {
            if let Some(canvas) = weak.upgrade() {
                canvas.queue_draw();
                alive.push(weak.clone());
            }
        }
        *self.charts.borrow_mut() = alive;
    }

    fn register_chart(&self, spec: ChartSpec) -> StatsChartCanvas {
        let canvas = StatsChartCanvas::new(spec);
        self.charts.borrow_mut().push(canvas.downgrade());
        canvas
    }

    fn tone_dot(&self, tone: ChartTone) -> StatsChartCanvas {
        let dot = self.register_chart(ChartSpec::LegendDot { tone });
        dot.add_css_class("stats-legend-dot");
        dot.set_valign(gtk4::Align::Center);
        dot
    }

    fn legend_pill(&self, tone: ChartTone, title: &str) -> gtk4::Box {
        let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        pill.append(&self.tone_dot(tone));
        let label = gtk4::Label::new(Some(title));
        label.add_css_class("caption");
        label.add_css_class("dim-label");
        label.set_ellipsize(pango::EllipsizeMode::End);
        pill.append(&label);
        pill
    }

    fn time_zone(&self) -> glib::TimeZone {
        self.tz_override
            .clone()
            .unwrap_or_else(glib::TimeZone::local)
    }

    fn now_utc_secs(&self) -> i64 {
        if let Some(ref clock) = self.now_override {
            return clock();
        }
        glib::DateTime::now_utc()
            .map(|dt| dt.to_unix())
            .unwrap_or(0)
    }

    pub fn reload(self: &Rc<Self>) {
        let generation = self.reload_generation.get().wrapping_add(1);
        self.reload_generation.set(generation);
        self.loading.set(true);
        self.refresh_btn.set_sensitive(false);

        let range = self.selected_range.get();
        let workspace = self.selected_workspace.borrow().clone();
        let host = self.selected_host.borrow().clone();
        let start = range.start_timestamp(self.now_utc_secs());

        if self.report.borrow().is_none() {
            self.detach_persistent_runs_widgets();
            clear(&self.page);
            self.page.append(&message(Key::Loading));
        }

        self.worker.call::<Outcome<StatsReport>>(
            move |state| {
                let filter = StatsFilter {
                    workspace: workspace.as_deref(),
                    host: host.as_deref(),
                    start,
                    end: None,
                };
                state.stats_report(&filter)
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.reload_generation.get() != generation {
                        return;
                    }
                    this.loading.set(false);
                    this.refresh_btn.set_sensitive(true);
                    match result {
                        Ok(report) => {
                            this.merge_filter_options(&report);
                            if !this.did_auto_expand.get()
                                && let Some(first) = report.by_model_family.first()
                            {
                                this.expanded_families
                                    .borrow_mut()
                                    .insert(first.name.clone());
                                this.did_auto_expand.set(true);
                            }
                            *this.runs_search_index.borrow_mut() =
                                stats_analytics::RunSearchIndex::build(&report.runs);
                            *this.report.borrow_mut() = Some(report);
                            this.reset_runs_pagination_and_scroll();
                            this.export_btn.set_sensitive(true);
                            this.render();
                        }
                        Err(error) => {
                            *this.runs_search_index.borrow_mut() =
                                stats_analytics::RunSearchIndex::build(&[]);
                            *this.report.borrow_mut() = None;
                            this.export_btn.set_sensitive(false);
                            this.detach_persistent_runs_widgets();
                            clear(&this.page);
                            let err_lbl = message(Key::StatsError);
                            err_lbl.set_tooltip_text(Some(&error));
                            this.page.append(&err_lbl);
                        }
                    }
                }
            ),
        );
    }

    fn detach_persistent_runs_widgets(&self) {
        if let Some(parent) = self.runs_toolbar.parent()
            && let Ok(bx) = parent.downcast::<gtk4::Box>()
        {
            bx.remove(&self.runs_toolbar);
        }
        if let Some(parent) = self.runs_table_host.parent()
            && let Ok(bx) = parent.downcast::<gtk4::Box>()
        {
            bx.remove(&self.runs_table_host);
        }
    }

    fn merge_filter_options(self: &Rc<Self>, report: &StatsReport) {
        let mut ws_set: BTreeSet<String> = self
            .workspace_options
            .borrow()
            .iter()
            .flatten()
            .cloned()
            .collect();
        for group in &report.by_workspace {
            if let Some(name) = group
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ws_set.insert(name.to_owned());
            }
        }
        for run in &report.runs {
            let ws = run.workspace.trim();
            if !ws.is_empty() {
                ws_set.insert(ws.to_owned());
            }
        }
        let mut ws_options = vec![None];
        ws_options.extend(ws_set.into_iter().map(Some));

        let mut host_set: BTreeSet<String> = self
            .host_options
            .borrow()
            .iter()
            .flatten()
            .cloned()
            .collect();
        for run in &report.runs {
            let h = run.host.trim();
            if !h.is_empty() {
                host_set.insert(h.to_owned());
            }
        }
        let mut host_options = vec![None];
        host_options.extend(host_set.into_iter().map(Some));
        let changed = *self.workspace_options.borrow() != ws_options
            || *self.host_options.borrow() != host_options;
        if changed {
            *self.workspace_options.borrow_mut() = ws_options;
            *self.host_options.borrow_mut() = host_options;
            self.rebuild_filter_menu();
        }
    }

    fn apply_filter_choice(self: &Rc<Self>, choice: FilterChoice) {
        self.filter_popover.popdown();
        let changed = match choice {
            FilterChoice::Range(range) => self.selected_range.replace(range) != range,
            FilterChoice::Workspace(workspace) => {
                self.selected_workspace.replace(workspace.clone()) != workspace
            }
            FilterChoice::Host(host) => self.selected_host.replace(host.clone()) != host,
            FilterChoice::Reset => {
                self.selected_range.set(StatsTimeRange::All);
                self.selected_workspace.take();
                self.selected_host.take();
                true
            }
        };
        if changed {
            self.rebuild_filter_menu();
            self.reload();
        }
    }

    fn rebuild_filter_menu(self: &Rc<Self>) {
        let range = self.selected_range.get();
        let workspace = self.selected_workspace.borrow().clone();
        let host = self.selected_host.borrow().clone();
        let workspace_options = self.workspace_options.borrow().clone();
        let host_options = self.host_options.borrow().clone();
        let active = range != StatsTimeRange::All || workspace.is_some() || host.is_some();
        let mut subtitle = vec![text(range.label_key())];
        subtitle.extend(workspace.as_deref());
        subtitle.extend(host.as_deref());
        self.title.set_subtitle(&subtitle.join(" · "));
        if active {
            self.filter_btn.add_css_class("stats-filter-active");
        } else {
            self.filter_btn.remove_css_class("stats-filter-active");
        }

        clear(&self.filter_body);
        let ranges = self.append_filter_section(Key::StatsFilterTimeSection);
        for option in StatsTimeRange::ALL {
            ranges.append(&self.filter_item(
                text(option.label_key()),
                option == range,
                FilterChoice::Range(option),
            ));
        }
        let workspaces = self.append_filter_section(Key::StatsFilterWorkspaceSection);
        for option in &workspace_options {
            let selected = *option == workspace;
            workspaces.append(&self.filter_item(
                option.as_deref().unwrap_or(text(Key::StatsAllWorkspaces)),
                selected,
                FilterChoice::Workspace(option.clone()),
            ));
        }
        let hosts = self.append_filter_section(Key::StatsFilterHostSection);
        for option in &host_options {
            let selected = *option == host;
            hosts.append(&self.filter_item(
                option.as_deref().unwrap_or(text(Key::StatsAllHosts)),
                selected,
                FilterChoice::Host(option.clone()),
            ));
        }
        if active {
            self.filter_body
                .append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            let reset = self.filter_item(
                text(Key::StatsFilterResetAction),
                false,
                FilterChoice::Reset,
            );
            self.filter_body.append(&reset);
        }
    }

    fn append_filter_section(&self, key: Key) -> gtk4::Box {
        if self.filter_body.first_child().is_some() {
            self.filter_body
                .append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        }
        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let heading = gtk4::Label::new(Some(text(key)));
        heading.set_xalign(0.0);
        heading.add_css_class("caption-heading");
        heading.add_css_class("dim-label");
        heading.add_css_class("stats-filter-heading");
        section.append(&heading);
        self.filter_body.append(&section);
        section
    }

    fn filter_item(
        self: &Rc<Self>,
        label: &str,
        selected: bool,
        choice: FilterChoice,
    ) -> gtk4::Button {
        let item = gtk4::Button::new();
        item.add_css_class("flat");
        item.add_css_class("chat-pop-item");
        item.add_css_class("stats-filter-item");
        item.set_tooltip_text(Some(label));
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let label = gtk4::Label::new(Some(label));
        label.set_xalign(0.0);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_hexpand(true);
        row.append(&label);
        if selected {
            let check = gtk4::Image::from_icon_name("object-select-symbolic");
            check.add_css_class("stats-filter-check");
            row.append(&check);
            item.update_state(&[gtk4::accessible::State::Selected(Some(true))]);
        }
        item.set_child(Some(&row));
        item.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.apply_filter_choice(choice.clone())
        ));
        item
    }

    fn render(self: &Rc<Self>) {
        self.detach_persistent_runs_widgets();
        clear(&self.page);
        self.charts.borrow_mut().clear();
        self.family_row_controls.borrow_mut().clear();
        self.run_row_controls.borrow_mut().clear();

        let Some(report) = self.report.borrow().clone() else {
            self.page.append(&message(Key::NoStats));
            return;
        };

        match self.active_section.get() {
            StatsSection::Overview => self.render_overview(&report),
            StatsSection::Usage => self.render_usage(&report),
            StatsSection::Quality => self.render_quality(&report),
            StatsSection::Rhythm => self.render_rhythm(&report),
            StatsSection::Runs => self.render_runs_section(),
        }
    }

    // MARK: - Module 1: Overview

    fn render_overview(&self, report: &StatsReport) {
        let token_slices = stats_analytics::token_composition(&report.overall.tokens);
        let role_slices = stats_analytics::role_breakdown(&report.runs);
        let outcome_slices = stats_analytics::outcome_breakdown(&report.runs);

        self.page.append(&self.build_overview_kpi_band(report));

        let mid = two_col_grid();
        mid.attach(
            &self.build_token_composition_card(&token_slices),
            0,
            0,
            1,
            1,
        );
        mid.attach(&self.build_role_share_card(&role_slices), 1, 0, 1, 1);
        self.page.append(&mid);

        self.page
            .append(&self.build_outcome_distribution_card(&outcome_slices));
    }

    fn build_overview_kpi_band(&self, report: &StatsReport) -> gtk4::Grid {
        let metrics = &report.overall;
        let exec = stats_analytics::l3_execution_summary(&report.runs, metrics);
        let grid = kpi_band();

        // 1. Executions (L3 only, excluding VERIFY and interactive turns)
        let exec_detail = format!(
            "{} {} · {} {}",
            text(Key::StatsDeliveredLabel),
            format_grouped(exec.delivered_count as u64),
            text(Key::StatsFailedShortLabel),
            format_grouped(exec.failed_count as u64),
        );
        grid.attach(
            &build_kpi_item(
                text(Key::StatsKpiExecutions),
                &format_grouped(exec.total_count as u64),
                &exec_detail,
                None,
                None,
            ),
            0,
            0,
            1,
            1,
        );

        // 2. First-Pass Rate (single-line Passed · Rework subtitle)
        let pass_rate = first_pass_rate(metrics);
        let quality_detail = format!(
            "{} {} · {} {}",
            text(Key::StatsPassedShortLabel),
            format_grouped(metrics.verify_passed as u64),
            text(Key::ReworkLabel),
            format_grouped(metrics.verify_rework as u64),
        );
        let pass_tone = pass_rate.map(|rate| kpi_rate_tone(rate, 0.8));
        grid.attach(
            &build_kpi_item(
                text(Key::StatsFirstPassLabel),
                &format_percent(pass_rate),
                &quality_detail,
                pass_tone,
                None,
            ),
            1,
            0,
            1,
            1,
        );

        // 3. Token Usage (single-line Cache Hit subtitle)
        let tot_tokens = total_tokens(&metrics.tokens);
        let token_detail = format!(
            "{} {}",
            text(Key::StatsCacheHitLabel),
            format_percent(metrics.cache_hit_rate),
        );
        let reasoning_tip = i18n::colon_pair(
            Key::StatsReasoningLabel,
            &format_compact_tokens(metrics.tokens.reasoning),
        );
        grid.attach(
            &build_kpi_item(
                text(Key::StatsTokensTitle),
                &format_compact_tokens(tot_tokens),
                &token_detail,
                None,
                Some(&reasoning_tip),
            ),
            2,
            0,
            1,
            1,
        );

        // 4. Equivalent Cost (single-line Avg $/M) or Median Duration fallback
        let median = format_duration_f64(metrics.median_duration_sec);
        let cost = total_cost_usd(metrics);
        let p90 = format!(
            "{} {}",
            text(Key::StatsP90Label),
            format_duration_u64(metrics.p90_duration_sec)
        );
        let fourth = if cost.is_some() {
            let unit_cost = cost_per_million(cost, tot_tokens);
            let detail = format!(
                "{} {}",
                text(Key::StatsPerMillionPrefix),
                format_unit_cost(unit_cost)
            );
            build_kpi_item(
                text(Key::StatsEquivalentCostTitle),
                &format_usd(cost),
                &detail,
                None,
                Some(&cost_breakdown_tooltip(&metrics.cost)),
            )
        } else {
            build_kpi_item(
                text(Key::StatsMedianDurationColumn),
                &median,
                &p90,
                None,
                None,
            )
        };
        grid.attach(&fourth, 3, 0, 1, 1);

        grid
    }

    fn build_label_donut_card(
        &self,
        title: &str,
        entries: &[(ChartTone, String, String, f64)],
    ) -> gtk4::Box {
        let card = chart_card_shell(title, None);
        if entries.is_empty() {
            card.append(&empty_chart_placeholder());
            return card;
        }

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        row.set_valign(gtk4::Align::Center);

        let donut_slices: Vec<DonutSlice> = entries
            .iter()
            .map(|(tone, _, _, share)| DonutSlice {
                share: *share,
                tone: *tone,
            })
            .collect();
        let donut = self.register_chart(ChartSpec::Donut {
            slices: donut_slices,
            size: 148,
        });
        donut.set_valign(gtk4::Align::Center);
        row.append(&donut);

        let legend = gtk4::Box::new(gtk4::Orientation::Vertical, 7);
        legend.set_hexpand(true);
        legend.set_valign(gtk4::Align::Center);
        for (tone, label, value_text, share) in entries {
            let item = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            item.add_css_class("stats-legend-row");
            item.append(&self.tone_dot(*tone));

            let name = gtk4::Label::new(Some(label));
            name.add_css_class("stats-legend-label");
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_ellipsize(pango::EllipsizeMode::End);
            item.append(&name);

            let amount = gtk4::Label::new(Some(value_text));
            amount.add_css_class("stats-legend-value");
            amount.add_css_class("numeric");
            amount.set_xalign(1.0);
            item.append(&amount);

            let pct = gtk4::Label::new(Some(&format_percent(Some(*share))));
            pct.add_css_class("stats-legend-share");
            pct.add_css_class("dim-label");
            pct.add_css_class("numeric");
            pct.set_xalign(1.0);
            pct.set_width_request(42);
            item.append(&pct);

            legend.append(&item);
        }
        row.append(&legend);
        card.append(&row);
        card
    }

    fn build_donut_card(&self, title: &str, entries: &[(ChartTone, Key, u128, f64)]) -> gtk4::Box {
        let has_data = entries.iter().any(|(_, _, tokens, _)| *tokens > 0);
        if !has_data {
            return self.build_label_donut_card(title, &[]);
        }
        let formatted: Vec<_> = entries
            .iter()
            .map(|(tone, key, tokens, share)| {
                (
                    *tone,
                    text(*key).to_owned(),
                    format_compact_tokens(*tokens),
                    *share,
                )
            })
            .collect();
        self.build_label_donut_card(title, &formatted)
    }

    fn build_token_composition_card(&self, slices: &[StatsTokenCompositionSlice]) -> gtk4::Box {
        let entries: Vec<_> = slices
            .iter()
            .map(|s| {
                (
                    token_kind_tone(s.kind),
                    token_kind_key(s.kind),
                    s.tokens,
                    s.share,
                )
            })
            .collect();
        self.build_donut_card(text(Key::StatsTokenCompositionTitle), &entries)
    }

    fn build_role_share_card(&self, slices: &[StatsRoleSlice]) -> gtk4::Box {
        let entries: Vec<_> = slices
            .iter()
            .map(|s| {
                (
                    role_kind_tone(s.role),
                    role_kind_key(s.role),
                    s.tokens,
                    s.token_share,
                )
            })
            .collect();
        self.build_donut_card(text(Key::StatsRoleShareTitle), &entries)
    }

    fn build_outcome_distribution_card(&self, slices: &[StatsOutcomeSlice]) -> gtk4::Box {
        let card = chart_card_shell(text(Key::StatsOutcomeDistributionTitle), None);
        let total: usize = slices.iter().map(|s| s.count).sum();
        if total == 0 {
            card.append(&empty_chart_placeholder());
            return card;
        }

        let seg_slices: Vec<SegmentedSlice> = slices
            .iter()
            .filter(|s| s.count > 0)
            .map(|s| SegmentedSlice {
                fraction: s.share,
                tone: outcome_kind_tone(s.kind),
            })
            .collect();
        let seg_bar = self.register_chart(ChartSpec::SegmentedBar {
            slices: seg_slices,
            height: 16,
        });
        seg_bar.set_hexpand(true);
        card.append(&seg_bar);

        let grid = gtk4::Grid::new();
        grid.set_column_spacing(12);
        grid.set_column_homogeneous(true);
        for (idx, slice) in slices.iter().enumerate() {
            let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 4);

            let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            top.append(&self.tone_dot(outcome_kind_tone(slice.kind)));
            let title = gtk4::Label::new(Some(text(outcome_kind_key(slice.kind))));
            title.add_css_class("caption");
            title.add_css_class("dim-label");
            title.set_xalign(0.0);
            title.set_ellipsize(pango::EllipsizeMode::End);
            top.append(&title);
            cell.append(&top);

            let val_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let count_lbl = gtk4::Label::new(Some(&format_grouped(slice.count as u64)));
            count_lbl.add_css_class("stats-outcome-value");
            count_lbl.add_css_class("numeric");
            count_lbl.set_xalign(0.0);
            let share_lbl = gtk4::Label::new(Some(&format_percent(Some(slice.share))));
            share_lbl.add_css_class("caption");
            share_lbl.add_css_class("dim-label");
            share_lbl.add_css_class("numeric");
            share_lbl.set_valign(gtk4::Align::Baseline);
            val_row.append(&count_lbl);
            val_row.append(&share_lbl);
            cell.append(&val_row);

            grid.attach(&cell, idx as i32, 0, 1, 1);
        }
        card.append(&grid);
        card
    }

    // MARK: - Module 2: Usage

    fn render_usage(self: &Rc<Self>, report: &StatsReport) {
        let tz = self.time_zone();
        let trend = stats_analytics::usage_trend(&report.runs, &tz);
        self.page.append(&self.build_usage_trend_card(&trend));
        self.page.append(&self.build_breakdown_section(report));
    }

    fn build_usage_trend_card(self: &Rc<Self>, trend: &StatsUsageTrend) -> gtk4::Box {
        let title_key = match trend.granularity {
            StatsTrendGranularity::Day => Key::StatsTrendDailyTitle,
            StatsTrendGranularity::Week => Key::StatsTrendWeeklyTitle,
        };
        let metric = self.trend_metric.get();

        let toggle_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        toggle_box.add_css_class("linked");
        let mut head: Option<gtk4::ToggleButton> = None;
        for m in StatsTrendMetric::ALL {
            let btn = gtk4::ToggleButton::with_label(text(trend_metric_key(m)));
            btn.add_css_class("stats-seg-btn");
            if let Some(ref h) = head {
                btn.set_group(Some(h));
            } else {
                head = Some(btn.clone());
            }
            if m == metric {
                btn.set_active(true);
            }
            btn.connect_toggled(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |btn| {
                    if btn.is_active() && this.trend_metric.get() != m {
                        this.trend_metric.set(m);
                        this.render();
                    }
                }
            ));
            toggle_box.append(&btn);
        }

        let card = chart_card_shell(text(title_key), Some(toggle_box.upcast()));
        if trend.points.is_empty() {
            card.append(&empty_chart_placeholder());
            return card;
        }

        let tone = match metric {
            StatsTrendMetric::Tokens => ChartTone::Accent,
            StatsTrendMetric::Cost => ChartTone::Success,
        };
        let items: Vec<VerticalBarItem> = trend
            .points
            .iter()
            .map(|pt| VerticalBarItem {
                x_label: pt.bucket_date.format_md(),
                value: match metric {
                    StatsTrendMetric::Tokens => pt.tokens as f64,
                    StatsTrendMetric::Cost => pt.cost_usd,
                },
                tone,
            })
            .collect();
        let raw_max = items.iter().map(|i| i.value).fold(0.0_f64, f64::max);
        let y_max = (raw_max * 1.15).max(1.0);
        let y_ticks = (0..=3)
            .map(|k| {
                let v = y_max * (k as f64 / 3.0);
                let label = match metric {
                    StatsTrendMetric::Tokens => format_compact_tokens(v.round() as u128),
                    StatsTrendMetric::Cost => format_usd(Some(v)),
                };
                (v, label)
            })
            .collect();

        let chart = self.register_chart(ChartSpec::VerticalBars {
            data: VerticalBarData {
                items,
                y_max,
                y_ticks,
                show_all_x_labels: false,
                explicit_x_indices: None,
            },
            height: 184,
        });
        chart.set_hexpand(true);
        card.append(&chart);
        card
    }

    fn build_breakdown_section(self: &Rc<Self>, report: &StatsReport) -> gtk4::Box {
        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        section.set_hexpand(true);

        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let title = gtk4::Label::new(Some(text(Key::StatsBreakdownTitle)));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        title.set_hexpand(true);
        head.append(&title);

        let switcher = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        switcher.add_css_class("linked");
        let active = self.active_tab.get();
        let mut group_head: Option<gtk4::ToggleButton> = None;
        for tab in BreakdownTab::ALL {
            let btn = gtk4::ToggleButton::with_label(text(tab.label_key()));
            btn.add_css_class("stats-seg-btn");
            if let Some(ref head_btn) = group_head {
                btn.set_group(Some(head_btn));
            } else {
                group_head = Some(btn.clone());
            }
            if tab == active {
                btn.set_active(true);
            }
            btn.connect_toggled(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |btn| {
                    if btn.is_active() && this.active_tab.get() != tab {
                        this.active_tab.set(tab);
                        this.render();
                    }
                }
            ));
            switcher.append(&btn);
        }
        head.append(&switcher);
        section.append(&head);

        let has_unrouted_interactive = stats_analytics::has_unrouted_interactive_runs(&report.runs);
        let sorted_families = stats_analytics::sorted_breakdown_families(&report.by_model_family);
        let sorted_models = stats_analytics::sorted_breakdown_models(&report.by_model);
        let sorted_engines = stats_analytics::sorted_breakdown_groups(&report.by_engine);
        let sorted_profiles = stats_analytics::sorted_breakdown_groups(&report.by_profile);
        let sorted_workspaces = stats_analytics::sorted_breakdown_groups(&report.by_workspace);

        let raw_items: Vec<(String, String, usize, u128)> = match active {
            BreakdownTab::ModelFamily => sorted_families
                .iter()
                .map(|f| {
                    (
                        f.name.trim().to_owned(),
                        display_family(&f.name).to_owned(),
                        f.metrics.total_runs,
                        total_tokens(&f.metrics.tokens),
                    )
                })
                .collect(),
            BreakdownTab::Model => sorted_models
                .iter()
                .map(|m| {
                    (
                        m.name.as_deref().map(str::trim).unwrap_or("").to_owned(),
                        display_optional(m.name.as_deref()).to_owned(),
                        m.metrics.total_runs,
                        total_tokens(&m.metrics.tokens),
                    )
                })
                .collect(),
            BreakdownTab::Engine => sorted_engines
                .iter()
                .map(|g| {
                    (
                        g.name.as_deref().map(str::trim).unwrap_or("").to_owned(),
                        display_optional(g.name.as_deref()).to_owned(),
                        g.metrics.total_runs,
                        total_tokens(&g.metrics.tokens),
                    )
                })
                .collect(),
            BreakdownTab::Profile => sorted_profiles
                .iter()
                .map(|g| {
                    (
                        g.name.as_deref().map(str::trim).unwrap_or("").to_owned(),
                        profile_display_label(g.name.as_deref(), has_unrouted_interactive)
                            .to_owned(),
                        g.metrics.total_runs,
                        total_tokens(&g.metrics.tokens),
                    )
                })
                .collect(),
            BreakdownTab::Workspace => sorted_workspaces
                .iter()
                .map(|g| {
                    (
                        g.name.as_deref().map(str::trim).unwrap_or("").to_owned(),
                        display_optional(g.name.as_deref()).to_owned(),
                        g.metrics.total_runs,
                        total_tokens(&g.metrics.tokens),
                    )
                })
                .collect(),
        };

        let tone_map: BTreeMap<String, ChartTone> = raw_items
            .iter()
            .enumerate()
            .map(|(idx, (id, _, _, _))| (id.clone(), ChartTone::series(idx)))
            .collect();
        let token_inputs: Vec<(String, String, u128)> = raw_items
            .iter()
            .map(|(id, label, _, tokens)| (id.clone(), label.clone(), *tokens))
            .collect();
        let other_label = text(Key::StatsOtherLabel);
        let token_slices = stats_analytics::breakdown_donut_slices(&token_inputs, 5, other_label);
        let run_slices = stats_analytics::breakdown_run_donut_slices(&raw_items, 5, other_label);

        if !token_slices.is_empty() || !run_slices.is_empty() {
            let token_entries: Vec<(ChartTone, String, String, f64)> = token_slices
                .into_iter()
                .map(|slice| {
                    let tone = if slice.is_other {
                        ChartTone::Muted
                    } else {
                        tone_map
                            .get(&slice.id)
                            .copied()
                            .unwrap_or(ChartTone::Accent)
                    };
                    (
                        tone,
                        slice.label,
                        format_compact_tokens(slice.tokens),
                        slice.share,
                    )
                })
                .collect();
            let run_entries: Vec<(ChartTone, String, String, f64)> = run_slices
                .into_iter()
                .map(|slice| {
                    let tone = if slice.is_other {
                        ChartTone::Muted
                    } else {
                        tone_map
                            .get(&slice.id)
                            .copied()
                            .unwrap_or(ChartTone::Accent)
                    };
                    (
                        tone,
                        slice.label,
                        format_grouped(slice.runs as u64),
                        slice.share,
                    )
                })
                .collect();
            let donuts = two_col_grid();
            donuts.attach(
                &self.build_label_donut_card(text(Key::StatsTokenShareColumn), &token_entries),
                0,
                0,
                1,
                1,
            );
            donuts.attach(
                &self.build_label_donut_card(text(Key::StatsRunShareTitle), &run_entries),
                1,
                0,
                1,
                1,
            );
            section.append(&donuts);
        }

        let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        inner.set_hexpand(true);
        let cols = BreakdownColumns::new();
        inner.append(&build_breakdown_header(&cols));

        let overall_tokens = total_tokens(&report.overall.tokens);
        let empty = match active {
            BreakdownTab::ModelFamily => sorted_families.is_empty(),
            BreakdownTab::Model => sorted_models.is_empty(),
            BreakdownTab::Engine => sorted_engines.is_empty(),
            BreakdownTab::Profile => sorted_profiles.is_empty(),
            BreakdownTab::Workspace => sorted_workspaces.is_empty(),
        };

        if empty {
            inner.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            inner.append(&empty_table_row());
        } else {
            match active {
                BreakdownTab::ModelFamily => {
                    for family in &sorted_families {
                        self.append_family_rows(&inner, family, overall_tokens, &cols);
                    }
                }
                BreakdownTab::Model => {
                    for model in &sorted_models {
                        append_model_row(&inner, model, overall_tokens, false, &cols);
                    }
                }
                BreakdownTab::Engine => {
                    append_group_rows(&inner, &sorted_engines, overall_tokens, false, &cols)
                }
                BreakdownTab::Profile => append_group_rows(
                    &inner,
                    &sorted_profiles,
                    overall_tokens,
                    has_unrouted_interactive,
                    &cols,
                ),
                BreakdownTab::Workspace => {
                    append_group_rows(&inner, &sorted_workspaces, overall_tokens, false, &cols)
                }
            }
        }

        section.append(&wrap_table_in_card(&inner));
        section
    }

    fn append_family_rows(
        self: &Rc<Self>,
        card: &gtk4::Box,
        family: &FamilyStats,
        overall_tokens: u128,
        cols: &BreakdownColumns,
    ) {
        let expanded = self.expanded_families.borrow().contains(&family.name);
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        let name_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let chevron = gtk4::Image::from_icon_name(if expanded {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        });
        chevron.set_pixel_size(12);
        chevron.add_css_class("dim-label");
        let name_lbl = gtk4::Label::new(Some(display_family(&family.name)));
        name_lbl.add_css_class("stats-family-name");
        name_lbl.set_xalign(0.0);
        name_lbl.set_ellipsize(pango::EllipsizeMode::End);
        name_box.append(&chevron);
        name_box.append(&name_lbl);

        let row_content = build_breakdown_row(&name_box, &family.metrics, overall_tokens, cols);
        let toggle_btn = gtk4::Button::new();
        toggle_btn.add_css_class("flat");
        toggle_btn.add_css_class("stats-family-row-btn");
        toggle_btn.set_child(Some(&row_content));
        let family_name = family.name.clone();
        toggle_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.toggle_family(&family_name);
            }
        ));
        card.append(&toggle_btn);

        let children_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(120)
            .reveal_child(expanded)
            .child(&children_box)
            .build();
        if expanded {
            for model in &family.models {
                append_model_row(&children_box, model, overall_tokens, true, cols);
            }
        }
        card.append(&revealer);
        self.family_row_controls.borrow_mut().insert(
            family.name.clone(),
            FamilyRowControl {
                chevron,
                revealer,
                children_box,
                models: family.models.clone(),
                overall_tokens,
                cols: cols.clone(),
            },
        );
    }

    pub(crate) fn toggle_family(self: &Rc<Self>, family_name: &str) {
        let now_expanded = {
            let mut set = self.expanded_families.borrow_mut();
            if set.remove(family_name) {
                false
            } else {
                set.insert(family_name.to_owned());
                true
            }
        };
        let control = self.family_row_controls.borrow().get(family_name).cloned();
        if let Some(ctrl) = control {
            if now_expanded && ctrl.children_box.first_child().is_none() {
                for model in &ctrl.models {
                    append_model_row(
                        &ctrl.children_box,
                        model,
                        ctrl.overall_tokens,
                        true,
                        &ctrl.cols,
                    );
                }
            }
            ctrl.chevron.set_icon_name(Some(if now_expanded {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            }));
            ctrl.revealer.set_reveal_child(now_expanded);
        }
    }

    // MARK: - Module 3: Quality

    fn render_quality(&self, report: &StatsReport) {
        let summary = stats_analytics::quality_summary(report);
        let matrix = stats_analytics::efficiency_matrix(report);

        let kpis = kpi_band();
        let start_detail = format!(
            "{} {} · {} {}",
            text(Key::StatsDeliveredLabel),
            format_grouped(summary.delivered_count as u64),
            text(Key::StatsEventGapBlocked),
            format_grouped(summary.gap_blocked_count as u64),
        );
        let start_tone = summary
            .brief_first_start_rate
            .map(|rate| kpi_rate_tone(rate, 0.85));
        kpis.attach(
            &build_kpi_item(
                text(Key::StatsKpiBriefFirstStart),
                &format_percent(summary.brief_first_start_rate),
                &start_detail,
                start_tone,
                None,
            ),
            0,
            0,
            1,
            1,
        );

        let intercept_detail = format!(
            "{} {} · {} {}",
            text(Key::StatsPassedShortLabel),
            format_grouped(summary.verify_passed_count as u64),
            text(Key::ReworkLabel),
            format_grouped(summary.verify_rework_count as u64),
        );
        kpis.attach(
            &build_kpi_item(
                text(Key::StatsKpiVerifyIntercept),
                &format_percent(summary.verify_intercept_rate),
                &intercept_detail,
                None,
                None,
            ),
            1,
            0,
            1,
            1,
        );

        let tech_detail = format!(
            "{} {} · {} {}",
            text(Key::StatsTechReworkLabel),
            format_grouped(summary.tech_bug_count as u64),
            text(Key::StatsSpecReworkLabel),
            format_grouped(summary.spec_rework_count as u64),
        );
        let tech_tone = summary.tech_bug_rework_rate.map(|rate| match rate {
            rate if rate < 0.15 => "stats-kpi-success",
            rate if rate < 0.25 => "stats-kpi-warning",
            _ => "stats-kpi-danger",
        });
        kpis.attach(
            &build_kpi_item(
                text(Key::StatsTechReworkRateLabel),
                &format_percent(summary.tech_bug_rework_rate),
                &tech_detail,
                tech_tone,
                None,
            ),
            2,
            0,
            1,
            1,
        );
        self.page.append(&kpis);

        let charts_row = two_col_grid();
        charts_row.attach(
            &self.build_l3_attribution_chart_card(&matrix.points),
            0,
            0,
            1,
            1,
        );
        charts_row.attach(&self.build_efficiency_quadrant_card(&matrix), 1, 0, 1, 1);
        self.page.append(&charts_row);

        self.page.append(&build_model_comparison_table(&matrix));
    }

    fn build_l3_attribution_chart_card(&self, points: &[StatsModelEfficiencyPoint]) -> gtk4::Box {
        let card = chart_card_shell(text(Key::StatsL3QualityTitle), None);
        let duplicates = duplicate_model_names(points);
        let rows: Vec<StackedBarRow> = points
            .iter()
            .filter(|p| p.sample_count > 0)
            .map(|p| {
                let spec_rework = p.verify_rework.saturating_sub(p.tech_bug);
                StackedBarRow {
                    label: point_display_name(p, &duplicates),
                    segments: vec![
                        StackedBarSegment {
                            value: p.verify_passed as f64,
                            tone: outcome_kind_tone(StatsOutcomeKind::Passed),
                        },
                        StackedBarSegment {
                            value: spec_rework as f64,
                            tone: outcome_kind_tone(StatsOutcomeKind::SpecRework),
                        },
                        StackedBarSegment {
                            value: p.tech_bug as f64,
                            tone: outcome_kind_tone(StatsOutcomeKind::TechRework),
                        },
                    ],
                }
            })
            .collect();

        if rows.is_empty() {
            card.append(&empty_chart_placeholder());
            return card;
        }

        let max_samples = points
            .iter()
            .map(|p| p.sample_count)
            .max()
            .unwrap_or(1)
            .max(1);
        let x_max = (max_samples as f64 * 1.1).max(1.0);
        let x_ticks = (0..=3)
            .map(|k| {
                let v = (max_samples as f64 * k as f64 / 3.0).round();
                (v, format_grouped(v as u64))
            })
            .collect();

        let chart = self.register_chart(ChartSpec::StackedHorizontalBars {
            rows,
            x_max,
            x_ticks,
            height: 176,
        });
        chart.set_hexpand(true);
        card.append(&chart);

        let legend = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        for kind in [
            StatsOutcomeKind::Passed,
            StatsOutcomeKind::SpecRework,
            StatsOutcomeKind::TechRework,
        ] {
            legend.append(&self.legend_pill(outcome_kind_tone(kind), text(outcome_kind_key(kind))));
        }
        card.append(&legend);
        card
    }

    fn build_efficiency_quadrant_card(&self, matrix: &StatsEfficiencyMatrix) -> gtk4::Box {
        let card = chart_card_shell(text(Key::StatsEfficiencyMatrixTitle), None);
        let plotted = matrix.plotted_points();
        if plotted.is_empty() {
            card.append(&empty_chart_placeholder());
            return card;
        }

        let max_dur = plotted
            .iter()
            .filter_map(|p| p.median_duration_sec)
            .fold(60.0_f64, f64::max);
        let x_max = max_dur * 1.18;
        let max_samples = plotted
            .iter()
            .map(|p| p.sample_count)
            .max()
            .unwrap_or(1)
            .max(1);

        let scatter_points: Vec<ScatterPoint> = plotted
            .iter()
            .enumerate()
            .filter_map(|(idx, pt)| {
                let dur = pt.median_duration_sec?;
                Some(ScatterPoint {
                    x: dur,
                    y: pt.first_pass_rate * 100.0,
                    weight: pt.sample_count as f64 / max_samples as f64,
                    tone: ChartTone::series(idx),
                })
            })
            .collect();

        let y_ticks = [0.0, 25.0, 50.0, 75.0, 100.0]
            .into_iter()
            .map(|pct| (pct, format!("{pct:.0}%")))
            .collect();

        let chart = self.register_chart(ChartSpec::QuadrantScatter {
            data: QuadrantScatterData {
                points: scatter_points,
                x_max,
                y_max: 108.0,
                ref_x: matrix.median_duration_reference,
                ref_y: matrix.median_first_pass_reference.map(|r| r * 100.0),
                x_ticks: quadrant_duration_ticks(x_max),
                y_ticks,
                quadrant_labels: quadrant_labels(),
            },
            height: 176,
        });
        chart.set_hexpand(true);
        card.append(&chart);

        let duplicates = duplicate_model_names(&matrix.points);
        let legend = gtk4::FlowBox::new();
        legend.set_selection_mode(gtk4::SelectionMode::None);
        legend.set_column_spacing(10);
        legend.set_row_spacing(4);
        legend.set_max_children_per_line(3);
        for (idx, pt) in plotted.iter().take(6).enumerate() {
            legend.insert(
                &self.legend_pill(ChartTone::series(idx), &point_display_name(pt, &duplicates)),
                -1,
            );
        }
        card.append(&legend);
        card
    }

    // MARK: - Module 4: Rhythm

    fn render_rhythm(&self, report: &StatsReport) {
        let tz = self.time_zone();
        let rhythm = stats_analytics::rhythm_summary(&report.runs, &tz);
        let hosts = stats_analytics::host_distribution(&report.runs);

        let kpis = kpi_band();
        let total_detail = format!(
            "{} {}",
            text(Key::StatsRhythmTotalRunsPrefix),
            format_runs_value(rhythm.parsed_run_count)
        );
        kpis.attach(
            &build_kpi_item(
                text(Key::StatsKpiActiveDays),
                &format_days_value(rhythm.active_days),
                &total_detail,
                None,
                None,
            ),
            0,
            0,
            1,
            1,
        );
        kpis.attach(
            &build_kpi_item(
                text(Key::StatsKpiLongestStreak),
                &format_days_value(rhythm.longest_streak_days),
                text(Key::StatsRhythmStreakDetail),
                None,
                None,
            ),
            1,
            0,
            1,
            1,
        );
        let (peak_val, peak_detail) = match rhythm.peak_day.as_ref() {
            Some(peak) => (format_runs_value(peak.run_count), peak.date_key.clone()),
            None => (
                text(Key::StatsUnavailable).to_owned(),
                text(Key::StatsUnavailable).to_owned(),
            ),
        };
        kpis.attach(
            &build_kpi_item(
                text(Key::StatsKpiPeakDay),
                &peak_val,
                &peak_detail,
                None,
                None,
            ),
            2,
            0,
            1,
            1,
        );
        let night_detail = format!(
            "{} {}",
            text(Key::StatsRhythmNightWindowPrefix),
            format_runs_value(rhythm.night_run_count)
        );
        kpis.attach(
            &build_kpi_item(
                text(Key::StatsKpiNightShare),
                &format_percent(rhythm.night_share),
                &night_detail,
                None,
                None,
            ),
            3,
            0,
            1,
            1,
        );
        self.page.append(&kpis);

        let charts_row = two_col_grid();
        charts_row.attach(
            &self.build_hourly_activity_card(&rhythm.hourly, rhythm.parsed_run_count > 0),
            0,
            0,
            1,
            1,
        );
        charts_row.attach(
            &self.build_weekday_activity_card(&rhythm.weekdays, rhythm.parsed_run_count > 0),
            1,
            0,
            1,
            1,
        );
        self.page.append(&charts_row);

        let tables_row = two_col_grid();
        tables_row.attach(
            &build_period_summary_table(&rhythm.periods, rhythm.parsed_run_count > 0),
            0,
            0,
            1,
            1,
        );
        tables_row.attach(&build_host_distribution_table(&hosts), 1, 0, 1, 1);
        self.page.append(&tables_row);
    }

    fn build_hourly_activity_card(
        &self,
        buckets: &[stats_analytics::StatsHourBucket],
        has_data: bool,
    ) -> gtk4::Box {
        let card = chart_card_shell(text(Key::StatsHourlyActivityTitle), None);
        if !has_data {
            card.append(&empty_chart_placeholder());
            return card;
        }
        let max_count = buckets
            .iter()
            .map(|b| b.run_count)
            .max()
            .unwrap_or(1)
            .max(1);
        let y_max = (max_count as f64 * 1.15).max(1.0);
        let items: Vec<VerticalBarItem> = buckets
            .iter()
            .map(|b| VerticalBarItem {
                x_label: format!("{:02}", b.hour),
                value: b.run_count as f64,
                tone: if b.is_night {
                    ChartTone::Indigo
                } else {
                    ChartTone::Accent
                },
            })
            .collect();
        let y_ticks = integer_y_ticks(max_count, y_max);
        let chart = self.register_chart(ChartSpec::VerticalBars {
            data: VerticalBarData {
                items,
                y_max,
                y_ticks,
                show_all_x_labels: false,
                explicit_x_indices: Some(vec![0, 4, 8, 12, 16, 20]),
            },
            height: 168,
        });
        chart.set_hexpand(true);
        card.append(&chart);
        card
    }

    fn build_weekday_activity_card(
        &self,
        buckets: &[stats_analytics::StatsWeekdayBucket],
        has_data: bool,
    ) -> gtk4::Box {
        let card = chart_card_shell(text(Key::StatsWeekdayActivityTitle), None);
        if !has_data {
            card.append(&empty_chart_placeholder());
            return card;
        }
        let max_count = buckets
            .iter()
            .map(|b| b.run_count)
            .max()
            .unwrap_or(1)
            .max(1);
        let y_max = (max_count as f64 * 1.15).max(1.0);
        let items: Vec<VerticalBarItem> = buckets
            .iter()
            .map(|b| VerticalBarItem {
                x_label: weekday_label(b.weekday_index).to_owned(),
                value: b.run_count as f64,
                tone: ChartTone::Accent,
            })
            .collect();
        let y_ticks = integer_y_ticks(max_count, y_max);
        let chart = self.register_chart(ChartSpec::VerticalBars {
            data: VerticalBarData {
                items,
                y_max,
                y_ticks,
                show_all_x_labels: true,
                explicit_x_indices: None,
            },
            height: 168,
        });
        chart.set_hexpand(true);
        card.append(&chart);
        card
    }

    // MARK: - Module 5: Runs

    fn reset_runs_pagination_and_scroll(&self) {
        self.runs_visible_limit.set(RUNS_PAGE_SIZE);
        let adj = self.scroller.vadjustment();
        let lower = adj.lower();
        self.runs_last_scroll_value.set(lower);
        adj.set_value(lower);
    }

    fn render_runs_section(self: &Rc<Self>) {
        self.page.append(&self.runs_toolbar);
        self.page.append(&self.runs_table_host);
        self.render_runs_table();
    }

    fn render_runs_table(self: &Rc<Self>) {
        if self.active_section.get() != StatsSection::Runs {
            return;
        }
        clear(&self.runs_table_host);
        self.runs_inner_box.borrow_mut().take();
        self.runs_columns.borrow_mut().take();
        self.runs_footer_box.borrow_mut().take();
        self.runs_load_more_btn.borrow_mut().take();
        self.run_row_controls.borrow_mut().clear();
        self.runs_rendered_count.set(0);
        self.runs_filtered_count.set(0);
        let Some(report) = self.report.borrow().clone() else {
            return;
        };
        let query = self.runs_search_text.borrow().clone();
        let search_index = self.runs_search_index.borrow();
        let filtered = stats_analytics::filtered_runs_indexed(
            &report.runs,
            &search_index,
            self.runs_status_filter.get(),
            &query,
        );
        let total = filtered.len();
        self.runs_filtered_count.set(total);
        self.runs_count_badge
            .set_text(&format_runs_count_badge(total));

        let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        inner.set_hexpand(true);
        let cols = RunsColumns::new();

        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        header.add_css_class("stats-table-header");
        let chevron_pad = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        chevron_pad.set_width_request(14);
        cols.chevron.add_widget(&chevron_pad);
        header.append(&chevron_pad);
        let time_hdr = table_header_label(text(Key::StatsTimeColumn), 0.0, false, Some(82));
        cols.time.add_widget(&time_hdr);
        header.append(&time_hdr);
        let task_hdr = table_header_label(text(Key::StatsTaskColumn), 0.0, false, Some(112));
        cols.task.add_widget(&task_hdr);
        header.append(&task_hdr);
        let ws_hdr = table_header_label(text(Key::StatsWorkspaceColumn), 0.0, false, Some(80));
        cols.workspace.add_widget(&ws_hdr);
        header.append(&ws_hdr);
        let host_hdr = table_header_label(text(Key::StatsHostColumn), 0.0, false, Some(74));
        cols.host.add_widget(&host_hdr);
        header.append(&host_hdr);
        header.append(&table_header_label(text(Key::ModelLabel), 0.0, true, None));
        let result_hdr = table_header_label(text(Key::StatsResultColumn), 1.0, false, Some(84));
        cols.result.add_widget(&result_hdr);
        header.append(&result_hdr);
        let tok_hdr = table_header_label(text(Key::StatsTokensColumn), 1.0, false, Some(56));
        cols.tokens.add_widget(&tok_hdr);
        header.append(&tok_hdr);
        let dur_hdr = table_header_label(text(Key::StatsDurationColumn), 1.0, false, Some(54));
        cols.duration.add_widget(&dur_hdr);
        header.append(&dur_hdr);
        inner.append(&header);

        let tz = self.time_zone();
        let render_count = if filtered.is_empty() {
            inner.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            inner.append(&empty_table_row());
            0
        } else {
            let limit = self.runs_visible_limit.get().max(RUNS_PAGE_SIZE);
            let count = total.min(limit);
            for run in filtered.iter().take(count) {
                self.append_run_log_row(&inner, run, &tz, &cols);
            }
            count
        };
        self.runs_rendered_count.set(render_count);
        *self.runs_inner_box.borrow_mut() = Some(inner.clone());
        *self.runs_columns.borrow_mut() = Some(cols);
        self.runs_table_host.append(&wrap_table_in_card(&inner));
        self.sync_runs_load_more_footer(total.saturating_sub(render_count));
    }

    pub(crate) fn load_more_runs(self: &Rc<Self>) {
        if self.active_section.get() != StatsSection::Runs || self.runs_appending_page.replace(true)
        {
            return;
        }
        let Some(report) = self.report.borrow().clone() else {
            self.runs_appending_page.set(false);
            return;
        };
        let query = self.runs_search_text.borrow().clone();
        let search_index = self.runs_search_index.borrow();
        let filtered = stats_analytics::filtered_runs_indexed(
            &report.runs,
            &search_index,
            self.runs_status_filter.get(),
            &query,
        );
        let total = filtered.len();
        self.runs_filtered_count.set(total);
        let already = self.runs_rendered_count.get();
        if already >= total {
            self.sync_runs_load_more_footer(0);
            self.runs_appending_page.set(false);
            return;
        }
        let inner = self.runs_inner_box.borrow().clone();
        let cols = self.runs_columns.borrow().clone();
        let (Some(inner), Some(cols)) = (inner, cols) else {
            let next_limit = (already + RUNS_PAGE_SIZE).min(total);
            self.runs_visible_limit.set(next_limit);
            self.runs_appending_page.set(false);
            self.render_runs_table();
            return;
        };
        let tz = self.time_zone();
        let next_end = (already + RUNS_PAGE_SIZE).min(total);
        for run in &filtered[already..next_end] {
            self.append_run_log_row(&inner, run, &tz, &cols);
        }
        self.runs_rendered_count.set(next_end);
        self.runs_visible_limit
            .set(self.runs_visible_limit.get().max(next_end));
        self.sync_runs_load_more_footer(total.saturating_sub(next_end));
        self.runs_appending_page.set(false);
    }

    fn sync_runs_load_more_footer(self: &Rc<Self>, remaining: usize) {
        if remaining == 0 {
            let footer = self.runs_footer_box.borrow_mut().take();
            if let Some(footer) = footer
                && footer.parent().as_ref() == Some(self.runs_table_host.upcast_ref())
            {
                self.runs_table_host.remove(&footer);
            }
            self.runs_load_more_btn.borrow_mut().take();
            return;
        }
        let label = format_runs_load_more_label(remaining);
        let existing_btn = self.runs_load_more_btn.borrow().clone();
        if let Some(btn) = existing_btn {
            btn.set_label(&label);
            return;
        }
        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        footer.add_css_class("stats-runs-load-more-row");
        footer.set_halign(gtk4::Align::Center);
        let btn = gtk4::Button::with_label(&label);
        btn.add_css_class("stats-runs-load-more-btn");
        btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.load_more_runs();
            }
        ));
        footer.append(&btn);
        self.runs_table_host.append(&footer);
        *self.runs_footer_box.borrow_mut() = Some(footer);
        *self.runs_load_more_btn.borrow_mut() = Some(btn);
    }

    fn append_run_log_row(
        self: &Rc<Self>,
        card: &gtk4::Box,
        run: &Run,
        tz: &glib::TimeZone,
        cols: &RunsColumns,
    ) {
        let interactive = run.latest_event == EventKind::InteractiveTurn;
        let expanded = !interactive && self.expanded_run_ids.borrow().contains(&run.event_id);
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("stats-table-row");
        row.set_hexpand(true);

        let mut row_chevron: Option<gtk4::Image> = None;
        if interactive {
            let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            spacer.set_width_request(14);
            cols.chevron.add_widget(&spacer);
            row.append(&spacer);
        } else {
            let chevron = gtk4::Image::from_icon_name(if expanded {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            });
            chevron.set_pixel_size(12);
            chevron.set_width_request(14);
            chevron.add_css_class("dim-label");
            cols.chevron.add_widget(&chevron);
            row.append(&chevron);
            row_chevron = Some(chevron);
        }

        let ts_text = stats_analytics::format_short_timestamp(run.ts, tz)
            .unwrap_or_else(|| text(Key::StatsUnavailable).to_owned());
        let time_lbl = gtk4::Label::new(Some(&ts_text));
        time_lbl.add_css_class("dim-label");
        time_lbl.add_css_class("numeric");
        time_lbl.set_xalign(0.0);
        time_lbl.set_width_request(82);
        time_lbl.set_ellipsize(pango::EllipsizeMode::End);
        cols.time.add_widget(&time_lbl);
        row.append(&time_lbl);

        let safe_task = sanitize_credentials_in_error(run.task_id.clone());
        let task_tooltip = match run.brief_version {
            Some(version) => format!("{safe_task} {version}"),
            None => safe_task.clone(),
        };
        let task_display = if interactive {
            let role_name = text(role_kind_key(stats_analytics::role_kind_for_run(run)));
            let prefix: String = safe_task.chars().take(11).collect();
            format!("{role_name} {prefix}")
        } else {
            task_tooltip.clone()
        };
        let task_lbl = gtk4::Label::new(Some(&task_display));
        task_lbl.add_css_class("stats-mono");
        task_lbl.set_xalign(0.0);
        task_lbl.set_width_request(112);
        task_lbl.set_ellipsize(pango::EllipsizeMode::End);
        task_lbl.set_tooltip_text(Some(&task_tooltip));
        cols.task.add_widget(&task_lbl);
        row.append(&task_lbl);

        let ws_lbl = gtk4::Label::new(Some(display_optional(Some(&run.workspace))));
        ws_lbl.add_css_class("dim-label");
        ws_lbl.set_xalign(0.0);
        ws_lbl.set_width_request(80);
        ws_lbl.set_ellipsize(pango::EllipsizeMode::End);
        cols.workspace.add_widget(&ws_lbl);
        row.append(&ws_lbl);

        let host_lbl = gtk4::Label::new(Some(display_optional(Some(&run.host))));
        host_lbl.add_css_class("dim-label");
        host_lbl.set_xalign(0.0);
        host_lbl.set_width_request(74);
        host_lbl.set_ellipsize(pango::EllipsizeMode::End);
        cols.host.add_widget(&host_lbl);
        row.append(&host_lbl);

        let model_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        model_box.set_hexpand(true);
        if let Some(profile) = run
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let prof_lbl = gtk4::Label::new(Some(profile));
            prof_lbl.add_css_class("stats-profile-badge");
            prof_lbl.set_valign(gtk4::Align::Center);
            model_box.append(&prof_lbl);
        }
        let safe_model =
            sanitize_credentials_in_error(display_optional(run.model.as_deref()).to_owned());
        let model_lbl = gtk4::Label::new(Some(&safe_model));
        model_lbl.add_css_class("stats-mono");
        model_lbl.set_xalign(0.0);
        model_lbl.set_hexpand(true);
        model_lbl.set_ellipsize(pango::EllipsizeMode::End);
        model_lbl.set_tooltip_text(Some(&safe_model));
        model_box.append(&model_lbl);
        row.append(&model_box);

        let (event_key, tone) = localize_event_kind(run.latest_event);
        let status_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        status_slot.set_width_request(84);
        status_slot.set_hexpand(false);
        status_slot.set_valign(gtk4::Align::Center);
        let status_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        status_box.set_hexpand(true);
        status_box.set_halign(gtk4::Align::End);
        status_box.set_valign(gtk4::Align::Center);
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.add_css_class("stats-event-dot");
        dot.add_css_class(tone);
        dot.set_valign(gtk4::Align::Center);
        let status_lbl = gtk4::Label::new(Some(text(event_key)));
        status_lbl.add_css_class("caption");
        if run.latest_event == EventKind::NeedsHuman {
            status_lbl.add_css_class("stats-rate-ok");
        }
        status_lbl.set_ellipsize(pango::EllipsizeMode::End);
        status_box.append(&dot);
        status_box.append(&status_lbl);
        if run.latest_event == EventKind::NeedsHuman {
            status_box.set_tooltip_text(Some(text(Key::StatsEventNeedsHumanTooltip)));
        } else if let Some(reason) = run.reason_code {
            status_box.set_tooltip_text(Some(text(localize_reason_code(reason))));
        }
        status_slot.append(&status_box);
        cols.result.add_widget(&status_slot);
        row.append(&status_slot);

        let tok = stats_analytics::run_tokens(run);
        let tok_text = if tok > 0 {
            format_compact_tokens(tok)
        } else {
            text(Key::StatsUnavailable).to_owned()
        };
        let tok_cell = numeric_cell(&tok_text, 56);
        cols.tokens.add_widget(&tok_cell);
        row.append(&tok_cell);
        let dur_cell = numeric_cell(&format_duration_u64(run.duration_sec), 54);
        cols.duration.add_widget(&dur_cell);
        row.append(&dur_cell);

        if interactive {
            card.append(&row);
        } else {
            let row_btn = gtk4::Button::new();
            row_btn.add_css_class("flat");
            row_btn.add_css_class("stats-run-row-btn");
            row_btn.set_child(Some(&row));
            let event_id = run.event_id.clone();
            row_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.toggle_run_expanded(&event_id);
                }
            ));
            card.append(&row_btn);
        }

        if !interactive {
            let detail_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            detail_box.add_css_class("stats-run-detail");
            if expanded {
                populate_run_detail_box(&detail_box, run);
            }
            let revealer = gtk4::Revealer::builder()
                .transition_type(gtk4::RevealerTransitionType::SlideDown)
                .transition_duration(120)
                .reveal_child(expanded)
                .child(&detail_box)
                .build();
            card.append(&revealer);
            if let Some(chevron) = row_chevron {
                self.run_row_controls.borrow_mut().insert(
                    run.event_id.clone(),
                    (chevron, revealer, detail_box, run.clone()),
                );
            }
        }
    }

    pub(crate) fn toggle_run_expanded(self: &Rc<Self>, event_id: &str) {
        if self.report.borrow().as_ref().is_some_and(|report| {
            report
                .runs
                .iter()
                .any(|r| r.event_id == event_id && r.latest_event == EventKind::InteractiveTurn)
        }) {
            return;
        }
        let now_expanded = {
            let mut set = self.expanded_run_ids.borrow_mut();
            if set.remove(event_id) {
                false
            } else {
                set.insert(event_id.to_owned());
                true
            }
        };
        let control = self.run_row_controls.borrow().get(event_id).cloned();
        if let Some((chevron, revealer, detail_box, run)) = control {
            if now_expanded && detail_box.first_child().is_none() {
                populate_run_detail_box(&detail_box, &run);
            }
            chevron.set_icon_name(Some(if now_expanded {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            }));
            revealer.set_reveal_child(now_expanded);
        }
    }

    // MARK: - Export & Error Banner

    fn show_export_error(&self, detail: &str) {
        self.export_error_label
            .set_text(text(Key::StatsExportError));
        self.export_error_label.set_tooltip_text(Some(detail));
        self.export_error_banner.set_visible(true);
    }

    fn clear_export_error(&self) {
        self.export_error_banner.set_visible(false);
        self.export_error_label.set_text("");
        self.export_error_label.set_tooltip_text(None);
    }

    fn prompt_export(self: &Rc<Self>, format: ExportFormat) {
        let Some(report) = self.report.borrow().clone() else {
            return;
        };
        let parent_window = self.window.upgrade().map(|w| w.upcast::<gtk4::Window>());
        let chooser = gtk4::FileDialog::builder()
            .title(text(Key::ExportTitle))
            .accept_label(text(Key::SaveBtn))
            .initial_name(format!("anulus-stats.{}", format.suffix()))
            .build();
        chooser.save(
            parent_window.as_ref(),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if let Ok(file) = result
                        && let Some(path) = file.path()
                    {
                        this.export_to_path(report, format, path);
                    }
                }
            ),
        );
    }

    pub(crate) fn export_to_path(
        self: &Rc<Self>,
        report: StatsReport,
        format: ExportFormat,
        path: PathBuf,
    ) {
        self.clear_export_error();
        self.worker.call::<Outcome<()>>(
            move |state| {
                let mut report = report;
                state.scrub_stats(&mut report);
                let payload = match format {
                    ExportFormat::Json => {
                        export_json(&report).map_err(|error| state.error(error))?
                    }
                    ExportFormat::Csv => export_csv(&report).map_err(|error| state.error(error))?,
                    ExportFormat::Markdown => export_markdown(&report),
                };
                std::fs::write(path, payload).map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(()) => {
                        (this.on_notice)(Key::SavedMessage);
                    }
                    Err(error) => {
                        this.show_export_error(&error);
                    }
                }
            ),
        );
    }
}

// MARK: - Shared UI Helpers

fn stats_menu_button(
    icon: &str,
    label: Key,
    child: &impl IsA<gtk4::Widget>,
) -> (gtk4::MenuButton, gtk4::Popover) {
    let popover = gtk4::Popover::new();
    popover.add_css_class("chat-control-popover");
    popover.set_child(Some(child));

    let button = gtk4::MenuButton::new();
    button.add_css_class("flat");
    button.set_icon_name(icon);
    button.set_popover(Some(&popover));
    button.set_tooltip_text(Some(text(label)));
    button.update_property(&[gtk4::accessible::Property::Label(text(label))]);
    (button, popover)
}

fn populate_run_detail_box(detail_box: &gtk4::Box, run: &Run) {
    let summary_opt = run
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_credentials_in_error(s.to_owned()));
    let summary_lbl = match summary_opt {
        Some(ref clean) => gtk4::Label::new(Some(clean)),
        None => {
            let empty_lbl = gtk4::Label::new(Some(text(Key::StatsRunsNoSummary)));
            empty_lbl.add_css_class("dim-label");
            empty_lbl
        }
    };
    summary_lbl.set_xalign(0.0);
    summary_lbl.set_wrap(true);
    crate::selection::enable_exclusive_selection(&summary_lbl);
    detail_box.append(&summary_lbl);

    if let Some(reason) = run.reason_code {
        let badge_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let reason_pill = gtk4::Label::new(Some(text(localize_reason_code(reason))));
        reason_pill.add_css_class("kpi-badge");
        reason_pill.add_css_class("kpi-badge-neutral");
        badge_row.append(&reason_pill);
        detail_box.append(&badge_row);
    }
}

fn wrap_table_in_card(inner: &gtk4::Box) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("card");
    card.add_css_class("stats-table");
    card.set_hexpand(true);
    let scroller = gtk4::ScrolledWindow::builder()
        .child(inner)
        .hexpand(true)
        .vexpand(false)
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .build();
    scroller.add_css_class("stats-table-scroller");
    crate::markdown::install_vertical_scroll_passthrough(&scroller);
    card.append(&scroller);
    card
}

#[derive(Clone)]
struct FamilyRowControl {
    chevron: gtk4::Image,
    revealer: gtk4::Revealer,
    children_box: gtk4::Box,
    models: Vec<ModelStats>,
    overall_tokens: u128,
    cols: BreakdownColumns,
}

#[derive(Clone)]
struct BreakdownColumns {
    runs: gtk4::SizeGroup,
    rework: gtk4::SizeGroup,
    token_share: gtk4::SizeGroup,
    cache_hit: gtk4::SizeGroup,
    unit_cost: gtk4::SizeGroup,
    cost: gtk4::SizeGroup,
    duration: gtk4::SizeGroup,
}

impl BreakdownColumns {
    fn new() -> Self {
        let sg = || gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal);
        Self {
            runs: sg(),
            rework: sg(),
            token_share: sg(),
            cache_hit: sg(),
            unit_cost: sg(),
            cost: sg(),
            duration: sg(),
        }
    }
}

#[derive(Clone)]
struct RunsColumns {
    chevron: gtk4::SizeGroup,
    time: gtk4::SizeGroup,
    task: gtk4::SizeGroup,
    workspace: gtk4::SizeGroup,
    host: gtk4::SizeGroup,
    result: gtk4::SizeGroup,
    tokens: gtk4::SizeGroup,
    duration: gtk4::SizeGroup,
}

impl RunsColumns {
    fn new() -> Self {
        let sg = || gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal);
        Self {
            chevron: sg(),
            time: sg(),
            task: sg(),
            workspace: sg(),
            host: sg(),
            result: sg(),
            tokens: sg(),
            duration: sg(),
        }
    }
}

fn kpi_band() -> gtk4::Grid {
    let grid = gtk4::Grid::new();
    grid.set_column_homogeneous(true);
    grid.add_css_class("stats-kpi-band");
    grid
}

fn kpi_rate_tone(rate: f64, threshold: f64) -> &'static str {
    if rate >= threshold {
        "stats-kpi-success"
    } else {
        "stats-kpi-warning"
    }
}

pub(crate) fn quadrant_duration_ticks(x_max: f64) -> Vec<(f64, String)> {
    (0..=3)
        .rev()
        .map(|step| {
            let duration = x_max * (f64::from(step) / 3.0);
            (duration, format_duration_f64(Some(duration)))
        })
        .collect()
}

pub(crate) fn quadrant_labels() -> [String; 4] {
    [
        Key::StatsQuadrantSlowReliable,
        Key::StatsQuadrantFastReliable,
        Key::StatsQuadrantSlowRisky,
        Key::StatsQuadrantFastRisky,
    ]
    .map(|key| text(key).to_owned())
}

fn two_col_grid() -> gtk4::Grid {
    let grid = gtk4::Grid::new();
    grid.set_column_spacing(14);
    grid.set_row_spacing(14);
    grid.set_column_homogeneous(true);
    grid.set_hexpand(true);
    grid
}

fn chart_card_shell(title: &str, trailing: Option<gtk4::Widget>) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("card");
    card.add_css_class("stats-chart-card");
    card.set_hexpand(true);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("stats-chart-title");
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    head.append(&lbl);
    if let Some(widget) = trailing {
        head.append(&widget);
    }
    card.append(&head);
    card
}

fn empty_chart_placeholder() -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text(Key::NoStats)));
    lbl.add_css_class("dim-label");
    lbl.add_css_class("stats-empty-chart");
    lbl.set_halign(gtk4::Align::Center);
    lbl.set_valign(gtk4::Align::Center);
    lbl
}

fn integer_y_ticks(max_count: usize, y_max: f64) -> Vec<(f64, String)> {
    let top = max_count.max(1);
    let steps = top.min(3);
    let mut ticks = Vec::with_capacity(steps + 1);
    for k in 0..=steps {
        let v = ((top as f64) * (k as f64) / (steps as f64)).round();
        if v <= y_max {
            ticks.push((v, format_grouped(v as u64)));
        }
    }
    ticks
}

fn build_kpi_item(
    title: &str,
    value: &str,
    detail: &str,
    tone: Option<&str>,
    tooltip: Option<&str>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("stats-kpi-item");
    card.set_hexpand(true);

    let caption = gtk4::Label::new(Some(title));
    caption.add_css_class("caption");
    caption.add_css_class("dim-label");
    caption.set_xalign(0.0);
    caption.set_ellipsize(pango::EllipsizeMode::End);
    card.append(&caption);

    let val_lbl = gtk4::Label::new(Some(value));
    val_lbl.add_css_class("title-2");
    val_lbl.add_css_class("numeric");
    val_lbl.add_css_class("kpi-value");
    if let Some(class) = tone {
        val_lbl.add_css_class(class);
    }
    val_lbl.set_xalign(0.0);
    val_lbl.set_ellipsize(pango::EllipsizeMode::End);
    card.append(&val_lbl);

    let sub_lbl = gtk4::Label::new(Some(detail));
    sub_lbl.add_css_class("caption");
    sub_lbl.add_css_class("dim-label");
    sub_lbl.add_css_class("numeric");
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_wrap(true);
    sub_lbl.set_lines(2);
    sub_lbl.set_ellipsize(pango::EllipsizeMode::End);
    sub_lbl.set_tooltip_text(Some(detail));
    card.append(&sub_lbl);

    if let Some(tip) = tooltip {
        card.set_tooltip_text(Some(tip));
    }
    card
}

fn table_header_label(
    text_val: &str,
    xalign: f32,
    hexpand: bool,
    width: Option<i32>,
) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text_val));
    lbl.add_css_class("caption-heading");
    lbl.add_css_class("dim-label");
    lbl.set_xalign(xalign);
    lbl.set_hexpand(hexpand);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    if let Some(w) = width {
        lbl.set_width_request(w);
    }
    lbl
}

fn numeric_cell(value: &str, width: i32) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(value));
    lbl.add_css_class("numeric");
    lbl.set_xalign(1.0);
    lbl.set_width_request(width);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl
}

fn build_breakdown_header(cols: &BreakdownColumns) -> gtk4::Box {
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.add_css_class("stats-table-header");

    header.append(&table_header_label(
        text(Key::StatsGroupColumn),
        0.0,
        true,
        None,
    ));

    let runs_hdr = table_header_label(text(Key::StatsRunsColumn), 1.0, false, Some(44));
    cols.runs.add_widget(&runs_hdr);
    header.append(&runs_hdr);

    let rework_hdr = table_header_label(text(Key::StatsVerifyReworkColumn), 1.0, false, Some(74));
    rework_hdr.set_tooltip_text(Some(text(Key::StatsVerifyReworkTooltip)));
    cols.rework.add_widget(&rework_hdr);
    header.append(&rework_hdr);

    let share_hdr = table_header_label(text(Key::StatsTokenShareColumn), 1.0, false, Some(112));
    cols.token_share.add_widget(&share_hdr);
    header.append(&share_hdr);

    let cache_hdr = table_header_label(text(Key::StatsCacheHitLabel), 1.0, false, Some(58));
    cols.cache_hit.add_widget(&cache_hdr);
    header.append(&cache_hdr);

    let unit_hdr = table_header_label(text(Key::StatsUnitCostColumn), 1.0, false, Some(72));
    cols.unit_cost.add_widget(&unit_hdr);
    header.append(&unit_hdr);

    let cost_hdr = table_header_label(text(Key::CostLabel), 1.0, false, Some(88));
    cols.cost.add_widget(&cost_hdr);
    header.append(&cost_hdr);

    let dur_hdr = table_header_label(text(Key::DurationLabel), 1.0, false, Some(62));
    cols.duration.add_widget(&dur_hdr);
    header.append(&dur_hdr);
    header
}

fn build_breakdown_row(
    name_widget: &impl IsA<gtk4::Widget>,
    metrics: &Metrics,
    overall_tokens: u128,
    cols: &BreakdownColumns,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("stats-table-row");
    row.set_hexpand(true);

    name_widget.set_hexpand(true);
    row.append(name_widget);

    let runs_lbl = numeric_cell(&format_grouped(metrics.total_runs as u64), 44);
    cols.runs.add_widget(&runs_lbl);
    row.append(&runs_lbl);

    let rate_lbl = numeric_cell(&format_percent(metrics.rework_rate), 74);
    rate_lbl.set_tooltip_text(Some(text(Key::StatsVerifyReworkTooltip)));
    if let Some(rate) = metrics.rework_rate {
        rate_lbl.add_css_class(if rate < 0.15 {
            "stats-rate-ok"
        } else {
            "stats-rate-warn"
        });
    }
    cols.rework.add_widget(&rate_lbl);
    row.append(&rate_lbl);

    let row_tokens = total_tokens(&metrics.tokens);
    let share = if overall_tokens > 0 {
        (row_tokens as f64 / overall_tokens as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let share_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    share_box.set_width_request(112);
    share_box.set_hexpand(false);
    share_box.set_halign(gtk4::Align::End);
    share_box.set_valign(gtk4::Align::Center);
    let tok_lbl = numeric_cell(&format_compact_tokens(row_tokens), 54);
    tok_lbl.set_hexpand(true);
    let pct_lbl = numeric_cell(&format_percent((overall_tokens > 0).then_some(share)), 46);
    pct_lbl.add_css_class("dim-label");
    share_box.append(&tok_lbl);
    share_box.append(&pct_lbl);
    share_box.set_tooltip_text(Some(&format!(
        "{} ({})",
        format_grouped(row_tokens),
        format_percent((overall_tokens > 0).then_some(share))
    )));
    cols.token_share.add_widget(&share_box);
    row.append(&share_box);

    let cache_lbl = numeric_cell(&format_percent(metrics.cache_hit_rate), 58);
    if metrics.cache_hit_rate.is_none() {
        cache_lbl.add_css_class("dim-label");
    }
    cols.cache_hit.add_widget(&cache_lbl);
    row.append(&cache_lbl);

    let cost = total_cost_usd(metrics);
    let unit = cost_per_million(cost, row_tokens);
    let unit_lbl = numeric_cell(&format_unit_cost(unit), 72);
    if unit.is_none() {
        unit_lbl.add_css_class("dim-label");
    }
    cols.unit_cost.add_widget(&unit_lbl);
    row.append(&unit_lbl);

    let cost_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    cost_slot.set_width_request(88);
    cost_slot.set_hexpand(false);
    cost_slot.set_valign(gtk4::Align::Center);
    let cost_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    cost_box.set_hexpand(true);
    cost_box.set_halign(gtk4::Align::End);
    cost_box.set_valign(gtk4::Align::Center);
    match stats_analytics::cost_source(&metrics.cost) {
        StatsCostSource::Estimated => {
            let tag = gtk4::Label::new(Some(text(Key::StatsCostEstimatedLabel)));
            tag.add_css_class("kpi-badge");
            tag.add_css_class("kpi-badge-warn");
            cost_box.append(&tag);
        }
        StatsCostSource::Mixed => {
            let tag = gtk4::Label::new(Some(text(Key::StatsCostMixedLabel)));
            tag.add_css_class("kpi-badge");
            tag.add_css_class("kpi-badge-neutral");
            cost_box.append(&tag);
        }
        StatsCostSource::Actual | StatsCostSource::None => {}
    }
    let cost_val = gtk4::Label::new(Some(&format_usd(cost)));
    cost_val.add_css_class("numeric");
    cost_val.set_xalign(1.0);
    cost_box.append(&cost_val);
    let tip = cost_breakdown_tooltip(&metrics.cost);
    cost_box.set_tooltip_text(Some(&tip));
    cost_slot.append(&cost_box);
    cols.cost.add_widget(&cost_slot);
    row.append(&cost_slot);

    let dur_lbl = numeric_cell(&format_duration_f64(metrics.mean_duration_sec), 62);
    cols.duration.add_widget(&dur_lbl);
    row.append(&dur_lbl);
    row
}

fn append_model_row(
    card: &gtk4::Box,
    model: &ModelStats,
    overall_tokens: u128,
    indented: bool,
    cols: &BreakdownColumns,
) {
    card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let name_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    if indented {
        name_box.add_css_class("stats-model-indented");
    }
    let name_lbl = gtk4::Label::new(Some(display_optional(model.name.as_deref())));
    name_lbl.set_xalign(0.0);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    name_box.append(&name_lbl);
    if model.is_trial {
        let trial = gtk4::Label::new(Some(text(Key::TrialLabel)));
        trial.add_css_class("kpi-badge");
        trial.add_css_class("kpi-badge-warn");
        trial.set_valign(gtk4::Align::Center);
        name_box.append(&trial);
    }
    let row = build_breakdown_row(&name_box, &model.metrics, overall_tokens, cols);
    if indented {
        row.add_css_class("stats-sub-row");
    }
    card.append(&row);
}

fn append_group_rows(
    card: &gtk4::Box,
    groups: &[GroupStats],
    overall_tokens: u128,
    has_unrouted_interactive: bool,
    cols: &BreakdownColumns,
) {
    for group in groups {
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        let label_text = profile_display_label(group.name.as_deref(), has_unrouted_interactive);
        let name_lbl = gtk4::Label::new(Some(label_text));
        name_lbl.set_xalign(0.0);
        name_lbl.set_ellipsize(pango::EllipsizeMode::End);
        let row = build_breakdown_row(&name_lbl, &group.metrics, overall_tokens, cols);
        card.append(&row);
    }
}

fn duplicate_model_names(points: &[StatsModelEfficiencyPoint]) -> BTreeSet<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for pt in points {
        if let Some(m) = pt.model.as_deref().filter(|s| !s.is_empty()) {
            *counts.entry(m).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter(|&(_, v)| v > 1)
        .map(|(k, _)| k.to_owned())
        .collect()
}

fn point_display_name(point: &StatsModelEfficiencyPoint, duplicates: &BTreeSet<String>) -> String {
    match point
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => display_family(&point.model_family).to_owned(),
        Some(model) if duplicates.contains(model) => {
            format!(
                "{model}{}",
                i18n::parenthesized(display_family(&point.model_family))
            )
        }
        Some(model) => model.to_owned(),
    }
}

fn quadrant_label_key(quadrant: stats_analytics::StatsEfficiencyQuadrant) -> Key {
    match quadrant {
        stats_analytics::StatsEfficiencyQuadrant::FastReliable => Key::StatsQuadrantFastReliable,
        stats_analytics::StatsEfficiencyQuadrant::SlowReliable => Key::StatsQuadrantSlowReliable,
        stats_analytics::StatsEfficiencyQuadrant::FastRisky => Key::StatsQuadrantFastRisky,
        stats_analytics::StatsEfficiencyQuadrant::SlowRisky => Key::StatsQuadrantSlowRisky,
    }
}

fn build_model_comparison_table(matrix: &StatsEfficiencyMatrix) -> gtk4::Box {
    let points = &matrix.points;
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let title = gtk4::Label::new(Some(text(Key::StatsModelComparisonTitle)));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    section.append(&title);

    let sg = || gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal);
    let sg_samples = sg();
    let sg_first_pass = sg();
    let sg_tech = sg();
    let sg_dur = sg();
    let sg_cache = sg();
    let sg_unit = sg();

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.set_hexpand(true);

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.add_css_class("stats-table-header");
    header.append(&table_header_label(text(Key::ModelLabel), 0.0, true, None));
    let samples_hdr = table_header_label(text(Key::StatsSamplesColumn), 1.0, false, Some(52));
    sg_samples.add_widget(&samples_hdr);
    header.append(&samples_hdr);
    let fp_hdr = table_header_label(text(Key::StatsFirstPassLabel), 1.0, false, Some(120));
    sg_first_pass.add_widget(&fp_hdr);
    header.append(&fp_hdr);
    let tech_hdr = table_header_label(text(Key::StatsTechReworkRateLabel), 1.0, false, Some(104));
    sg_tech.add_widget(&tech_hdr);
    header.append(&tech_hdr);
    let dur_hdr = table_header_label(text(Key::StatsMedianDurationColumn), 1.0, false, Some(96));
    sg_dur.add_widget(&dur_hdr);
    header.append(&dur_hdr);
    let cache_hdr = table_header_label(text(Key::StatsCacheHitLabel), 1.0, false, Some(64));
    sg_cache.add_widget(&cache_hdr);
    header.append(&cache_hdr);
    let unit_hdr = table_header_label(text(Key::StatsUnitCostColumn), 1.0, false, Some(76));
    sg_unit.add_widget(&unit_hdr);
    header.append(&unit_hdr);
    card.append(&header);

    if points.is_empty() {
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        card.append(&empty_table_row());
    } else {
        let duplicates = duplicate_model_names(points);
        for pt in points {
            card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.add_css_class("stats-table-row");

            let name_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            name_box.set_hexpand(true);
            let name_text = point_display_name(pt, &duplicates);
            let name_lbl = gtk4::Label::new(Some(&name_text));
            name_lbl.set_xalign(0.0);
            name_lbl.set_ellipsize(pango::EllipsizeMode::End);
            let name_tip = match matrix.quadrant(pt) {
                Some(q) => format!("{name_text} · {}", text(quadrant_label_key(q))),
                None => name_text.clone(),
            };
            name_lbl.set_tooltip_text(Some(&name_tip));
            name_box.append(&name_lbl);
            if pt.is_trial {
                let trial = gtk4::Label::new(Some(text(Key::TrialLabel)));
                trial.add_css_class("kpi-badge");
                trial.add_css_class("kpi-badge-warn");
                trial.set_valign(gtk4::Align::Center);
                name_box.append(&trial);
            }
            row.append(&name_box);

            let samples_cell = numeric_cell(&format_grouped(pt.sample_count as u64), 52);
            sg_samples.add_widget(&samples_cell);
            row.append(&samples_cell);

            let fp_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            fp_box.set_width_request(120);
            fp_box.set_hexpand(false);
            fp_box.set_valign(gtk4::Align::Center);
            let bar = gtk4::ProgressBar::new();
            bar.add_css_class("stats-share-bar");
            bar.add_css_class(if pt.first_pass_rate >= 0.8 {
                "ok"
            } else {
                "warn"
            });
            bar.set_fraction(pt.first_pass_rate.clamp(0.0, 1.0));
            bar.set_width_request(56);
            bar.set_valign(gtk4::Align::Center);
            let fp_lbl = numeric_cell(&format_percent(Some(pt.first_pass_rate)), 54);
            fp_lbl.set_hexpand(true);
            fp_box.append(&bar);
            fp_box.append(&fp_lbl);
            sg_first_pass.add_widget(&fp_box);
            row.append(&fp_box);

            let tech_lbl = numeric_cell(&format_percent(Some(pt.tech_bug_rework_rate)), 104);
            tech_lbl.add_css_class(if pt.tech_bug_rework_rate < 0.15 {
                "stats-rate-ok"
            } else {
                "stats-rate-warn"
            });
            sg_tech.add_widget(&tech_lbl);
            row.append(&tech_lbl);

            let dur_cell = numeric_cell(&format_duration_f64(pt.median_duration_sec), 96);
            sg_dur.add_widget(&dur_cell);
            row.append(&dur_cell);

            let cache_lbl = numeric_cell(&format_percent(pt.cache_hit_rate), 64);
            if pt.cache_hit_rate.is_none() {
                cache_lbl.add_css_class("dim-label");
            }
            sg_cache.add_widget(&cache_lbl);
            row.append(&cache_lbl);

            let unit_lbl = numeric_cell(&format_unit_cost(pt.cost_per_million_usd), 76);
            if pt.cost_per_million_usd.is_none() {
                unit_lbl.add_css_class("dim-label");
            }
            sg_unit.add_widget(&unit_lbl);
            row.append(&unit_lbl);

            card.append(&row);
        }
    }

    section.append(&wrap_table_in_card(&card));
    section
}

fn build_period_summary_table(periods: &[StatsPeriodBucket], has_data: bool) -> gtk4::Box {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let title = gtk4::Label::new(Some(text(Key::StatsPeriodSummaryTitle)));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    section.append(&title);

    let sg = || gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal);
    let sg_runs = sg();
    let sg_share = sg();
    let sg_tok = sg();

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.set_hexpand(true);

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.add_css_class("stats-table-header");
    header.append(&table_header_label(
        text(Key::StatsPeriodColumn),
        0.0,
        true,
        None,
    ));
    let runs_hdr = table_header_label(text(Key::StatsRunsColumn), 1.0, false, Some(46));
    sg_runs.add_widget(&runs_hdr);
    header.append(&runs_hdr);
    let share_hdr = table_header_label(text(Key::StatsShareColumn), 1.0, false, Some(56));
    sg_share.add_widget(&share_hdr);
    header.append(&share_hdr);
    let tok_hdr = table_header_label(text(Key::StatsTokensColumn), 1.0, false, Some(64));
    sg_tok.add_widget(&tok_hdr);
    header.append(&tok_hdr);
    card.append(&header);

    if !has_data {
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        card.append(&empty_table_row());
    } else {
        for row_data in periods {
            card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.add_css_class("stats-table-row");
            let name = gtk4::Label::new(Some(text(period_title_key(row_data.period))));
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_ellipsize(pango::EllipsizeMode::End);
            row.append(&name);
            let runs_cell = numeric_cell(&format_grouped(row_data.run_count as u64), 46);
            sg_runs.add_widget(&runs_cell);
            row.append(&runs_cell);
            let share = numeric_cell(&format_percent(Some(row_data.share)), 56);
            share.add_css_class("dim-label");
            sg_share.add_widget(&share);
            row.append(&share);
            let tok_cell = numeric_cell(&format_compact_tokens(row_data.tokens), 64);
            sg_tok.add_widget(&tok_cell);
            row.append(&tok_cell);
            card.append(&row);
        }
    }

    section.append(&wrap_table_in_card(&card));
    section
}

fn build_host_distribution_table(hosts: &[StatsHostSummary]) -> gtk4::Box {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let title = gtk4::Label::new(Some(text(Key::StatsHostDistributionTitle)));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    section.append(&title);

    let sg = || gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal);
    let sg_runs = sg();
    let sg_share = sg();
    let sg_tok = sg();
    let sg_dur = sg();

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.set_hexpand(true);

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header.add_css_class("stats-table-header");
    header.append(&table_header_label(
        text(Key::StatsHostColumn),
        0.0,
        true,
        None,
    ));
    let runs_hdr = table_header_label(text(Key::StatsRunsColumn), 1.0, false, Some(42));
    sg_runs.add_widget(&runs_hdr);
    header.append(&runs_hdr);
    let share_hdr = table_header_label(text(Key::StatsShareColumn), 1.0, false, Some(52));
    sg_share.add_widget(&share_hdr);
    header.append(&share_hdr);
    let tok_hdr = table_header_label(text(Key::StatsTokensColumn), 1.0, false, Some(60));
    sg_tok.add_widget(&tok_hdr);
    header.append(&tok_hdr);
    let dur_hdr = table_header_label(text(Key::StatsMedianDurationColumn), 1.0, false, Some(62));
    sg_dur.add_widget(&dur_hdr);
    header.append(&dur_hdr);
    card.append(&header);

    if hosts.is_empty() {
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        card.append(&empty_table_row());
    } else {
        for host in hosts {
            card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.add_css_class("stats-table-row");
            let name = gtk4::Label::new(Some(display_optional(Some(&host.host))));
            name.add_css_class("stats-family-name");
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_ellipsize(pango::EllipsizeMode::End);
            row.append(&name);
            let runs_cell = numeric_cell(&format_grouped(host.run_count as u64), 42);
            sg_runs.add_widget(&runs_cell);
            row.append(&runs_cell);
            let share = numeric_cell(&format_percent(Some(host.run_share)), 52);
            share.add_css_class("dim-label");
            sg_share.add_widget(&share);
            row.append(&share);
            let tok_cell = numeric_cell(&format_compact_tokens(host.tokens), 60);
            sg_tok.add_widget(&tok_cell);
            row.append(&tok_cell);
            let dur = numeric_cell(&format_duration_f64(host.median_duration_sec), 62);
            dur.add_css_class("dim-label");
            sg_dur.add_widget(&dur);
            row.append(&dur);
            card.append(&row);
        }
    }

    section.append(&wrap_table_in_card(&card));
    section
}

fn empty_table_row() -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text(Key::NoStats)));
    lbl.add_css_class("dim-label");
    lbl.add_css_class("stats-empty-row");
    lbl.set_halign(gtk4::Align::Center);
    lbl
}

#[cfg(test)]
pub(crate) struct StatsTestHandle {
    handle: StatsWindowRef,
}

#[cfg(test)]
impl StatsTestHandle {
    pub(crate) fn open_with_clock(
        worker: Worker,
        known_workspaces: Vec<String>,
        now_secs: i64,
        on_notice: impl Fn(Key) + 'static,
    ) -> Self {
        Self::open_with_options(
            worker,
            known_workspaces,
            StatsSection::Overview,
            now_secs,
            None,
            on_notice,
        )
    }

    pub(crate) fn open_with_options(
        worker: Worker,
        known_workspaces: Vec<String>,
        section: StatsSection,
        now_secs: i64,
        tz: Option<glib::TimeZone>,
        on_notice: impl Fn(Key) + 'static,
    ) -> Self {
        let handle = present_window(
            None,
            worker,
            known_workspaces,
            section,
            Rc::new(on_notice),
            None,
            Some(Rc::new(move || now_secs)),
            tz,
        );
        Self { handle }
    }

    pub(crate) fn controller(&self) -> Option<Rc<StatsController>> {
        self.handle.controller.upgrade()
    }

    pub(crate) fn window(&self) -> Option<adw::Window> {
        self.handle.window.upgrade()
    }
}

#[cfg(test)]
impl StatsController {
    pub(crate) fn is_loading(&self) -> bool {
        self.loading.get()
    }

    pub(crate) fn active_section(&self) -> StatsSection {
        self.active_section.get()
    }

    pub(crate) fn current_report(&self) -> Option<StatsReport> {
        self.report.borrow().clone()
    }

    pub(crate) fn set_time_range(self: &Rc<Self>, range: StatsTimeRange) {
        self.apply_filter_choice(FilterChoice::Range(range));
    }

    pub(crate) fn select_workspace(self: &Rc<Self>, ws: Option<&str>) {
        let option = self
            .workspace_options
            .borrow()
            .iter()
            .find(|opt| opt.as_deref() == ws)
            .cloned()
            .flatten();
        self.apply_filter_choice(FilterChoice::Workspace(option));
    }

    pub(crate) fn select_host(self: &Rc<Self>, host: Option<&str>) {
        let option = self
            .host_options
            .borrow()
            .iter()
            .find(|opt| opt.as_deref() == host)
            .cloned()
            .flatten();
        self.apply_filter_choice(FilterChoice::Host(option));
    }

    pub(crate) fn set_trend_metric(self: &Rc<Self>, metric: StatsTrendMetric) {
        self.trend_metric.set(metric);
        self.render();
    }

    pub(crate) fn set_breakdown_tab(self: &Rc<Self>, tab: BreakdownTab) {
        self.active_tab.set(tab);
        self.render();
    }

    pub(crate) fn set_runs_status_filter(self: &Rc<Self>, filter: StatsRunStatusFilter) {
        if let Some((_, btn)) = self.runs_status_buttons.iter().find(|(f, _)| *f == filter) {
            btn.set_active(true);
        } else {
            self.runs_status_filter.set(filter);
            self.reset_runs_pagination_and_scroll();
            self.render_runs_table();
        }
    }

    pub(crate) fn set_runs_search_text(self: &Rc<Self>, query: &str) {
        self.runs_search_entry.set_text(query);
    }

    pub(crate) fn rendered_runs_count(&self) -> usize {
        self.runs_rendered_count.get()
    }

    pub(crate) fn filtered_runs_count(&self) -> usize {
        self.runs_filtered_count.get()
    }

    pub(crate) fn runs_count_badge_text(&self) -> String {
        self.runs_count_badge.text().into()
    }

    pub(crate) fn runs_load_more_button(&self) -> Option<gtk4::Button> {
        self.runs_load_more_btn.borrow().clone()
    }

    pub(crate) fn runs_inner_box(&self) -> Option<gtk4::Box> {
        self.runs_inner_box.borrow().clone()
    }

    pub(crate) fn runs_scroller(&self) -> &gtk4::ScrolledWindow {
        &self.scroller
    }

    pub(crate) fn expanded_families(&self) -> BTreeSet<String> {
        self.expanded_families.borrow().clone()
    }

    pub(crate) fn expanded_run_ids(&self) -> BTreeSet<String> {
        self.expanded_run_ids.borrow().clone()
    }

    pub(crate) fn export_error_visible(&self) -> bool {
        self.export_error_banner.is_visible()
    }

    pub(crate) fn export_error_text(&self) -> String {
        self.export_error_label.text().into()
    }

    pub(crate) fn page_widget(&self) -> &gtk4::Box {
        &self.page
    }

    pub(crate) fn runs_search_entry(&self) -> &gtk4::SearchEntry {
        &self.runs_search_entry
    }

    pub(crate) fn export_popover(&self) -> &gtk4::Popover {
        &self.export_popover
    }

    pub(crate) fn chart_count(&self) -> usize {
        self.charts
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|canvas| !canvas.has_css_class("stats-legend-dot"))
            .count()
    }

    pub(crate) fn donut_count(&self) -> usize {
        self.charts
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|canvas| canvas.is_donut())
            .count()
    }

    pub(crate) fn donut_tones_list(&self) -> Vec<Vec<ChartTone>> {
        self.charts
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter_map(|canvas| canvas.donut_tones())
            .collect()
    }

    pub(crate) fn legend_dot_count(&self) -> usize {
        self.charts
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|canvas| canvas.has_css_class("stats-legend-dot"))
            .count()
    }
}
