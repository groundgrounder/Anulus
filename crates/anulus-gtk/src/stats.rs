use crate::{
    i18n::{self, Key, text},
    window::{Window, clear, message, scroll},
    worker::{Outcome, Worker, sanitize_credentials_in_error},
};
use anulus_core::{
    EventKind, ReasonCode, StatsFilter, StatsReport,
    ledger::Timestamp,
    stats::{
        FamilyStats, GroupStats, Metrics, ModelStats, Run, TokenTotals, export_csv, export_json,
        export_markdown,
    },
};
use gtk4::{gio, glib, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    path::PathBuf,
    rc::{Rc, Weak},
};

const RECENT_RUNS_LIMIT: usize = 30;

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
    if !cost.is_finite() || cost <= 0.0 || tokens == 0 {
        return None;
    }
    let rate = cost / (tokens as f64 / 1_000_000.0);
    rate.is_finite().then_some(rate)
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

pub fn recent_runs_sorted(runs: &[Run], limit: usize) -> Vec<&Run> {
    let mut sorted: Vec<&Run> = runs.iter().collect();
    sorted.sort_by(|a, b| b.ts.cmp(&a.ts).then_with(|| b.event_id.cmp(&a.event_id)));
    sorted.truncate(limit);
    sorted
}

pub fn open(window: &Rc<Window>) {
    let known_workspaces = window.known_workspace_ids();
    let on_saved_notice: Rc<dyn Fn(Key)> = Rc::new(glib::clone!(
        #[weak]
        window,
        move |key| window.notice(key)
    ));
    let _ = present_dialog(
        &window.widget,
        window.worker.clone(),
        known_workspaces,
        on_saved_notice,
        None,
    );
}

pub(crate) struct StatsController {
    dialog: glib::WeakRef<adw::Dialog>,
    parent_widget: glib::WeakRef<gtk4::Widget>,
    worker: Worker,
    on_notice: Rc<dyn Fn(Key)>,
    now_override: Option<Rc<dyn Fn() -> i64>>,
    // Filter & export controls
    range_buttons: Vec<(StatsTimeRange, gtk4::ToggleButton)>,
    workspace_dd: gtk4::DropDown,
    host_dd: gtk4::DropDown,
    refresh_btn: gtk4::Button,
    export_box: gtk4::Box,
    export_error_banner: gtk4::Box,
    export_error_label: gtk4::Label,
    page: gtk4::Box,
    // Mutable state
    known_workspaces: Vec<String>,
    workspace_options: RefCell<Vec<Option<String>>>,
    host_options: RefCell<Vec<Option<String>>>,
    selected_range: Cell<StatsTimeRange>,
    report_range: Cell<StatsTimeRange>,
    selected_workspace: RefCell<Option<String>>,
    selected_host: RefCell<Option<String>>,
    active_tab: Cell<BreakdownTab>,
    expanded_families: RefCell<BTreeSet<String>>,
    did_auto_expand: Cell<bool>,
    report: RefCell<Option<StatsReport>>,
    syncing_filters: Cell<bool>,
    reload_generation: Cell<u64>,
    loading: Cell<bool>,
}

fn present_dialog(
    parent: &impl IsA<gtk4::Widget>,
    worker: Worker,
    known_workspaces: Vec<String>,
    on_notice: Rc<dyn Fn(Key)>,
    now_override: Option<Rc<dyn Fn() -> i64>>,
) -> (Weak<StatsController>, glib::WeakRef<adw::Dialog>) {
    let dialog = adw::Dialog::builder()
        .title(text(Key::StatsTitle))
        .content_width(920)
        .content_height(680)
        .build();
    dialog.add_css_class("stats-dialog");

    let toolbar = adw::ToolbarView::new();
    toolbar.set_top_bar_style(adw::ToolbarStyle::Raised);

    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(true);

    // Header center: Time window segmented switcher (7d / 15d / 30d / All)
    let range_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    range_box.add_css_class("linked");
    range_box.add_css_class("stats-range-switcher");
    let mut range_buttons = Vec::with_capacity(StatsTimeRange::ALL.len());
    let mut group_head: Option<gtk4::ToggleButton> = None;
    let mut all_range_btn = None;
    for range in StatsTimeRange::ALL {
        let btn = gtk4::ToggleButton::with_label(text(range.label_key()));
        btn.add_css_class("stats-seg-btn");
        if let Some(ref head) = group_head {
            btn.set_group(Some(head));
        } else {
            group_head = Some(btn.clone());
        }
        if range == StatsTimeRange::All {
            btn.set_active(true);
            all_range_btn = Some(btn.clone());
        }
        range_box.append(&btn);
        range_buttons.push((range, btn));
    }
    if let Some(ref btn) = all_range_btn {
        dialog.set_focus(Some(btn));
    }
    header.set_title_widget(Some(&range_box));
    toolbar.add_top_bar(&header);

    // Filter + export sub-bar
    let filter_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    filter_bar.add_css_class("stats-filter-bar");

    let workspace_dd = gtk4::DropDown::from_strings(&[text(Key::StatsAllWorkspaces)]);
    workspace_dd.set_tooltip_text(Some(text(Key::StatsWorkspaceFilterTooltip)));
    workspace_dd.set_width_request(156);
    filter_bar.append(&workspace_dd);

    let host_dd = gtk4::DropDown::from_strings(&[text(Key::StatsAllHosts)]);
    host_dd.set_tooltip_text(Some(text(Key::StatsHostFilterTooltip)));
    host_dd.set_width_request(140);
    filter_bar.append(&host_dd);

    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.add_css_class("flat");
    refresh_btn.set_tooltip_text(Some(text(Key::ReloadBtn)));
    refresh_btn.update_property(&[gtk4::accessible::Property::Label(text(Key::ReloadBtn))]);
    filter_bar.append(&refresh_btn);

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    filter_bar.append(&spacer);

    let export_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    export_box.add_css_class("linked");
    export_box.add_css_class("export-actions");
    export_box.set_sensitive(false);
    filter_bar.append(&export_box);
    toolbar.add_top_bar(&filter_bar);

    // Inline export error banner (hidden by default)
    let content_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content_col.set_hexpand(true);
    content_col.set_vexpand(true);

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
    content_col.append(&export_error_banner);

    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    page.add_css_class("dialog-page");
    page.add_css_class("stats-page");
    page.append(&message(Key::Loading));
    let scroller = scroll(&page);
    content_col.append(&scroller);
    toolbar.set_content(Some(&content_col));
    dialog.set_child(Some(&toolbar));

    let mut initial_ws = vec![None];
    let mut ws_set: BTreeSet<String> = known_workspaces.iter().cloned().collect();
    ws_set.retain(|s| !s.trim().is_empty());
    for ws in &ws_set {
        initial_ws.push(Some(ws.clone()));
    }

    let controller = Rc::new(StatsController {
        dialog: dialog.downgrade(),
        parent_widget: parent.upcast_ref::<gtk4::Widget>().downgrade(),
        worker,
        on_notice,
        now_override,
        range_buttons,
        workspace_dd,
        host_dd,
        refresh_btn,
        export_box,
        export_error_banner,
        export_error_label,
        page,
        known_workspaces: ws_set.into_iter().collect(),
        workspace_options: RefCell::new(initial_ws),
        host_options: RefCell::new(vec![None]),
        selected_range: Cell::new(StatsTimeRange::All),
        report_range: Cell::new(StatsTimeRange::All),
        selected_workspace: RefCell::new(None),
        selected_host: RefCell::new(None),
        active_tab: Cell::new(BreakdownTab::ModelFamily),
        expanded_families: RefCell::new(BTreeSet::new()),
        did_auto_expand: Cell::new(false),
        report: RefCell::new(None),
        syncing_filters: Cell::new(false),
        reload_generation: Cell::new(0),
        loading: Cell::new(false),
    });

    // Wire export buttons
    for format in [
        ExportFormat::Json,
        ExportFormat::Csv,
        ExportFormat::Markdown,
    ] {
        let btn = gtk4::Button::with_label(text(format.button_key()));
        btn.connect_clicked(glib::clone!(
            #[weak]
            controller,
            move |_| {
                controller.prompt_export(format);
            }
        ));
        controller.export_box.append(&btn);
    }

    controller.sync_filter_dropdowns();
    controller.wire_signals(&dismiss_err_btn);
    controller.reload();

    let weak_controller = Rc::downgrade(&controller);
    let weak_dialog = dialog.downgrade();
    let owner = RefCell::new(Some(controller));
    dialog.connect_closed(move |_| {
        let _ = owner.borrow_mut().take();
    });

    dialog.present(Some(parent));
    (weak_controller, weak_dialog)
}

impl StatsController {
    fn wire_signals(self: &Rc<Self>, dismiss_err_btn: &gtk4::Button) {
        for (range, btn) in &self.range_buttons {
            let range = *range;
            btn.connect_toggled(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |btn| {
                    if btn.is_active() && this.selected_range.get() != range {
                        this.selected_range.set(range);
                        this.reload();
                    }
                }
            ));
        }

        self.workspace_dd.connect_selected_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |dd| {
                if this.syncing_filters.get() {
                    return;
                }
                let chosen = this
                    .workspace_options
                    .borrow()
                    .get(dd.selected() as usize)
                    .cloned()
                    .flatten();
                if *this.selected_workspace.borrow() != chosen {
                    *this.selected_workspace.borrow_mut() = chosen;
                    this.reload();
                }
            }
        ));

        self.host_dd.connect_selected_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |dd| {
                if this.syncing_filters.get() {
                    return;
                }
                let chosen = this
                    .host_options
                    .borrow()
                    .get(dd.selected() as usize)
                    .cloned()
                    .flatten();
                if *this.selected_host.borrow() != chosen {
                    *this.selected_host.borrow_mut() = chosen;
                    this.reload();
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
    }

    fn now_utc_secs(&self) -> i64 {
        if let Some(ref clock) = self.now_override {
            return clock();
        }
        glib::DateTime::now_utc()
            .map(|dt| dt.to_unix())
            .unwrap_or(0)
    }

    pub(crate) fn reload(self: &Rc<Self>) {
        let generation = self.reload_generation.get().wrapping_add(1);
        self.reload_generation.set(generation);
        self.loading.set(true);
        self.refresh_btn.set_sensitive(false);

        let range = self.selected_range.get();
        let workspace = self.selected_workspace.borrow().clone();
        let host = self.selected_host.borrow().clone();
        let start = range.start_timestamp(self.now_utc_secs());

        if self.report.borrow().is_none() {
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
                            this.report_range.set(range);
                            this.merge_filter_options(&report);
                            if !this.did_auto_expand.get()
                                && let Some(first) = report.by_model_family.first()
                            {
                                this.expanded_families
                                    .borrow_mut()
                                    .insert(first.name.clone());
                                this.did_auto_expand.set(true);
                            }
                            *this.report.borrow_mut() = Some(report);
                            this.export_box.set_sensitive(true);
                            this.render();
                        }
                        Err(error) => {
                            *this.report.borrow_mut() = None;
                            this.export_box.set_sensitive(false);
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

    fn merge_filter_options(&self, report: &StatsReport) {
        let mut ws_set: BTreeSet<String> = self.known_workspaces.iter().cloned().collect();
        for existing in self.workspace_options.borrow().iter().flatten() {
            ws_set.insert(existing.clone());
        }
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
        *self.workspace_options.borrow_mut() = ws_options;

        let mut host_set = BTreeSet::new();
        for existing in self.host_options.borrow().iter().flatten() {
            host_set.insert(existing.clone());
        }
        for run in &report.runs {
            let h = run.host.trim();
            if !h.is_empty() {
                host_set.insert(h.to_owned());
            }
        }
        let mut host_options = vec![None];
        host_options.extend(host_set.into_iter().map(Some));
        *self.host_options.borrow_mut() = host_options;

        self.sync_filter_dropdowns();
    }

    fn sync_filter_dropdowns(&self) {
        self.syncing_filters.set(true);
        {
            let ws_opts = self.workspace_options.borrow();
            let labels: Vec<&str> = ws_opts
                .iter()
                .map(|opt| opt.as_deref().unwrap_or(text(Key::StatsAllWorkspaces)))
                .collect();
            self.workspace_dd
                .set_model(Some(&gtk4::StringList::new(&labels)));
            let selected = self.selected_workspace.borrow();
            let idx = ws_opts
                .iter()
                .position(|opt| opt == &*selected)
                .unwrap_or(0);
            self.workspace_dd.set_selected(idx as u32);
        }
        {
            let host_opts = self.host_options.borrow();
            let labels: Vec<&str> = host_opts
                .iter()
                .map(|opt| opt.as_deref().unwrap_or(text(Key::StatsAllHosts)))
                .collect();
            self.host_dd
                .set_model(Some(&gtk4::StringList::new(&labels)));
            let selected = self.selected_host.borrow();
            let idx = host_opts
                .iter()
                .position(|opt| opt == &*selected)
                .unwrap_or(0);
            self.host_dd.set_selected(idx as u32);
        }
        self.syncing_filters.set(false);
    }

    fn render(self: &Rc<Self>) {
        clear(&self.page);
        let Some(report) = self.report.borrow().clone() else {
            self.page.append(&message(Key::NoStats));
            return;
        };

        self.page.append(&self.build_kpi_grid(&report.overall));
        self.page.append(&self.build_breakdown_section(&report));

        let bottom = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
        bottom.set_hexpand(true);
        bottom.set_homogeneous(false);
        let quality = self.build_l3_quality_section(&report);
        quality.set_hexpand(true);
        let recent = self.build_recent_runs_section(&report);
        recent.set_hexpand(true);
        bottom.append(&quality);
        bottom.append(&recent);
        self.page.append(&bottom);
    }

    fn build_kpi_grid(&self, metrics: &Metrics) -> gtk4::Grid {
        let grid = gtk4::Grid::new();
        grid.set_column_spacing(10);
        grid.set_row_spacing(10);
        grid.set_column_homogeneous(true);
        grid.set_row_homogeneous(true);
        grid.add_css_class("summary-grid");

        // 1. Runs
        let runs_detail = format!(
            "{} {} · {} {} · {} {}",
            text(Key::StatsDeliveredLabel),
            format_grouped(metrics.deliveries as u64),
            text(Key::FailuresLabel),
            format_grouped(metrics.failures as u64),
            text(Key::StatsEnvIssuesLabel),
            format_grouped(metrics.env_issues as u64),
        );
        let runs_card = build_kpi_card(
            text(Key::RecordsLabel),
            &format_grouped(metrics.total_runs as u64),
            &runs_detail,
            Some((
                text(self.report_range.get().label_key()),
                "kpi-badge-accent",
            )),
            None,
        );
        grid.attach(&runs_card, 0, 0, 1, 1);

        // 2. First-pass rate
        let pass_rate = first_pass_rate(metrics);
        let quality_detail = format!(
            "{} {} · {} {} · {} {}",
            text(Key::StatsPassedShortLabel),
            format_grouped(metrics.verify_passed as u64),
            text(Key::ReworkLabel),
            format_grouped(metrics.verify_rework as u64),
            text(Key::StatsTechReworkLabel),
            format_percent(metrics.tech_bug_rework_rate),
        );
        let pass_badge = pass_rate.map(|rate| {
            if rate >= 0.8 {
                (text(Key::StatsQualitySteady), "kpi-badge-ok")
            } else {
                (text(Key::StatsQualityReview), "kpi-badge-warn")
            }
        });
        let pass_card = build_kpi_card(
            text(Key::StatsFirstPassLabel),
            &format_percent(pass_rate),
            &quality_detail,
            pass_badge,
            None,
        );
        grid.attach(&pass_card, 1, 0, 1, 1);

        // 3. Tokens + cache hit rate + reasoning tooltip
        let tot_tokens = total_tokens(&metrics.tokens);
        let token_detail = format!(
            "{} {} · {} {} · {} {}",
            text(Key::StatsInputShortLabel),
            format_compact_tokens(metrics.tokens.input),
            text(Key::StatsCacheShortLabel),
            format_compact_tokens(cached_tokens(&metrics.tokens)),
            text(Key::StatsOutputShortLabel),
            format_compact_tokens(metrics.tokens.output),
        );
        let cache_badge_text = metrics.cache_hit_rate.map(|rate| {
            format!(
                "{} {}",
                text(Key::StatsCacheHitLabel),
                format_percent(Some(rate))
            )
        });
        let reasoning_tip = i18n::colon_pair(
            Key::StatsReasoningLabel,
            &format_compact_tokens(metrics.tokens.reasoning),
        );
        let token_card = build_kpi_card(
            text(Key::StatsTokensTitle),
            &format_compact_tokens(tot_tokens),
            &token_detail,
            cache_badge_text
                .as_deref()
                .map(|label| (label, "kpi-badge-ok")),
            Some(&reasoning_tip),
        );
        grid.attach(&token_card, 2, 0, 1, 1);

        // 4. Cost + median/P90 duration + cost per million badge
        let cost = total_cost_usd(metrics);
        let duration_detail = format!(
            "{} {} · {} {}",
            text(Key::StatsMedianLabel),
            format_duration_f64(metrics.median_duration_sec),
            text(Key::StatsP90Label),
            format_duration_u64(metrics.p90_duration_sec),
        );
        let unit_badge_text = cost_per_million(cost, tot_tokens).map(|cpm| {
            format!(
                "{} {}/M",
                text(Key::StatsPerMillionPrefix),
                format_usd(Some(cpm))
            )
        });
        let cost_card = build_kpi_card(
            text(Key::CostLabel),
            &format_usd(cost),
            &duration_detail,
            unit_badge_text
                .as_deref()
                .map(|label| (label, "kpi-badge-neutral")),
            None,
        );
        grid.attach(&cost_card, 3, 0, 1, 1);

        grid
    }

    fn build_breakdown_section(self: &Rc<Self>, report: &StatsReport) -> gtk4::Box {
        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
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

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        card.add_css_class("card");
        card.add_css_class("stats-table");

        card.append(&build_breakdown_header());

        let overall_tokens = total_tokens(&report.overall.tokens);
        let empty = match active {
            BreakdownTab::ModelFamily => report.by_model_family.is_empty(),
            BreakdownTab::Model => report.by_model.is_empty(),
            BreakdownTab::Engine => report.by_engine.is_empty(),
            BreakdownTab::Profile => report.by_profile.is_empty(),
            BreakdownTab::Workspace => report.by_workspace.is_empty(),
        };

        if empty {
            card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            card.append(&empty_table_row());
        } else {
            match active {
                BreakdownTab::ModelFamily => {
                    for family in &report.by_model_family {
                        self.append_family_rows(&card, family, overall_tokens);
                    }
                }
                BreakdownTab::Model => {
                    for model in &report.by_model {
                        append_model_row(&card, model, overall_tokens, false);
                    }
                }
                BreakdownTab::Engine => {
                    append_group_rows(&card, &report.by_engine, overall_tokens);
                }
                BreakdownTab::Profile => {
                    append_group_rows(&card, &report.by_profile, overall_tokens);
                }
                BreakdownTab::Workspace => {
                    append_group_rows(&card, &report.by_workspace, overall_tokens);
                }
            }
        }

        section.append(&card);
        section
    }

    fn append_family_rows(
        self: &Rc<Self>,
        card: &gtk4::Box,
        family: &FamilyStats,
        overall_tokens: u128,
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

        let row_content = build_breakdown_row(&name_box, &family.metrics, overall_tokens);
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

        if expanded {
            for model in &family.models {
                append_model_row(card, model, overall_tokens, true);
            }
        }
    }

    pub(crate) fn toggle_family(self: &Rc<Self>, family_name: &str) {
        {
            let mut set = self.expanded_families.borrow_mut();
            if !set.remove(family_name) {
                set.insert(family_name.to_owned());
            }
        }
        self.render();
    }

    fn build_l3_quality_section(&self, report: &StatsReport) -> gtk4::Box {
        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let title = gtk4::Label::new(Some(text(Key::QualityTitle)));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        section.append(&title);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        card.add_css_class("card");
        card.add_css_class("stats-table");

        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        header.add_css_class("stats-table-header");
        let col_model = table_header_label(text(Key::ModelLabel), 0.0, true, None);
        let col_pass = table_header_label(text(Key::StatsPassedShortLabel), 1.0, false, Some(48));
        let col_rework = table_header_label(text(Key::ReworkLabel), 1.0, false, Some(48));
        let col_bug = table_header_label(text(Key::DefectsLabel), 1.0, false, Some(64));
        let col_rate = table_header_label(text(Key::ReworkRateLabel), 1.0, false, Some(66));
        header.append(&col_model);
        header.append(&col_pass);
        header.append(&col_rework);
        header.append(&col_bug);
        header.append(&col_rate);
        card.append(&header);

        if report.l3_attributed_quality.is_empty() {
            card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            card.append(&empty_table_row());
        } else {
            for record in &report.l3_attributed_quality {
                card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("stats-table-row");
                let model_title = match record
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(m) => format!("{} · {m}", display_family(&record.model_family)),
                    None => display_family(&record.model_family).to_owned(),
                };
                let model_lbl = gtk4::Label::new(Some(&model_title));
                model_lbl.set_xalign(0.0);
                model_lbl.set_hexpand(true);
                model_lbl.set_ellipsize(pango::EllipsizeMode::End);
                model_lbl.set_tooltip_text(Some(&model_title));

                let pass_lbl = numeric_cell(&format_grouped(record.verify_passed as u64), 48);
                let rework_lbl = numeric_cell(&format_grouped(record.verify_rework as u64), 48);
                let bug_lbl = numeric_cell(&format_grouped(record.tech_bug as u64), 64);
                let rate_lbl = numeric_cell(&format_percent(Some(record.rework_rate)), 66);
                rate_lbl.add_css_class(if record.rework_rate < 0.15 {
                    "stats-rate-ok"
                } else {
                    "stats-rate-warn"
                });
                let tip = i18n::colon_pair(
                    Key::StatsTechReworkLabel,
                    &format_percent(Some(record.tech_bug_rework_rate)),
                );
                rate_lbl.set_tooltip_text(Some(&tip));

                row.append(&model_lbl);
                row.append(&pass_lbl);
                row.append(&rework_lbl);
                row.append(&bug_lbl);
                row.append(&rate_lbl);
                card.append(&row);
            }
        }

        section.append(&card);
        section
    }

    fn build_recent_runs_section(&self, report: &StatsReport) -> gtk4::Box {
        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let title = gtk4::Label::new(Some(text(Key::StatsRecentRunsTitle)));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        section.append(&title);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        card.add_css_class("card");
        card.add_css_class("stats-table");

        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        header.add_css_class("stats-table-header");
        header.append(&table_header_label(
            text(Key::StatsTaskColumn),
            0.0,
            false,
            Some(96),
        ));
        header.append(&table_header_label(text(Key::ModelLabel), 0.0, true, None));
        header.append(&table_header_label(
            text(Key::StatsStatusColumn),
            1.0,
            false,
            Some(84),
        ));
        header.append(&table_header_label(
            text(Key::StatsDurationColumn),
            1.0,
            false,
            Some(54),
        ));
        header.append(&table_header_label(
            text(Key::CostLabel),
            1.0,
            false,
            Some(62),
        ));
        card.append(&header);

        let recent = recent_runs_sorted(&report.runs, RECENT_RUNS_LIMIT);
        if recent.is_empty() {
            card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            card.append(&empty_table_row());
        } else {
            for run in recent {
                card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("stats-table-row");

                let safe_task = sanitize_credentials_in_error(run.task_id.clone());
                let task_display = match run.brief_version {
                    Some(version) => format!("{safe_task} {version}"),
                    None => safe_task,
                };
                let task_lbl = gtk4::Label::new(Some(&task_display));
                task_lbl.add_css_class("stats-mono");
                task_lbl.set_xalign(0.0);
                task_lbl.set_width_request(96);
                task_lbl.set_ellipsize(pango::EllipsizeMode::End);
                task_lbl.set_tooltip_text(Some(&task_display));

                let engine_or_model = match (
                    run.engine
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    run.model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                ) {
                    (Some(eng), Some(model)) => {
                        sanitize_credentials_in_error(format!("{eng} · {model}"))
                    }
                    (Some(eng), None) => sanitize_credentials_in_error(eng.to_owned()),
                    (None, Some(model)) => sanitize_credentials_in_error(model.to_owned()),
                    (None, None) => text(Key::UnknownLabel).to_owned(),
                };
                let route_lbl = gtk4::Label::new(Some(&engine_or_model));
                route_lbl.add_css_class("stats-mono");
                route_lbl.set_xalign(0.0);
                route_lbl.set_hexpand(true);
                route_lbl.set_ellipsize(pango::EllipsizeMode::End);
                route_lbl.set_tooltip_text(Some(&engine_or_model));

                let (event_key, tone) = localize_event_kind(run.latest_event);
                let status_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
                status_box.set_width_request(84);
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

                let dur_lbl = numeric_cell(&format_duration_u64(run.duration_sec), 54);
                let run_cost = run.usage.as_ref().and_then(|u| u.cost_usd);
                let cost_lbl = numeric_cell(&format_usd(run_cost), 62);

                row.append(&task_lbl);
                row.append(&route_lbl);
                row.append(&status_box);
                row.append(&dur_lbl);
                row.append(&cost_lbl);
                card.append(&row);
            }
        }

        section.append(&card);
        section
    }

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
        let parent_window = self
            .dialog
            .upgrade()
            .and_then(|d| d.root())
            .or_else(|| self.parent_widget.upgrade().and_then(|w| w.root()))
            .and_then(|root| root.downcast::<gtk4::Window>().ok());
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

fn build_kpi_card(
    title: &str,
    value: &str,
    detail: &str,
    badge: Option<(&str, &str)>,
    tooltip: Option<&str>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("summary-card");
    card.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let caption = gtk4::Label::new(Some(title));
    caption.add_css_class("caption");
    caption.add_css_class("dim-label");
    caption.set_xalign(0.0);
    caption.set_hexpand(true);
    caption.set_ellipsize(pango::EllipsizeMode::End);
    top.append(&caption);

    if let Some((badge_text, badge_class)) = badge {
        let pill = gtk4::Label::new(Some(badge_text));
        pill.add_css_class("kpi-badge");
        pill.add_css_class(badge_class);
        pill.add_css_class("numeric");
        pill.set_valign(gtk4::Align::Center);
        top.append(&pill);
    }
    card.append(&top);

    let val_lbl = gtk4::Label::new(Some(value));
    val_lbl.add_css_class("title-2");
    val_lbl.add_css_class("numeric");
    val_lbl.add_css_class("kpi-value");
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

fn build_breakdown_header() -> gtk4::Box {
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    header.add_css_class("stats-table-header");

    header.append(&table_header_label(
        text(Key::StatsGroupColumn),
        0.0,
        true,
        None,
    ));
    header.append(&table_header_label(
        text(Key::StatsRunsReworkColumn),
        1.0,
        false,
        Some(104),
    ));

    let rework_hdr = table_header_label(text(Key::StatsVerifyReworkColumn), 1.0, false, Some(92));
    rework_hdr.set_tooltip_text(Some(text(Key::StatsVerifyReworkTooltip)));
    header.append(&rework_hdr);

    header.append(&table_header_label(
        text(Key::StatsTokenShareColumn),
        1.0,
        false,
        Some(148),
    ));
    header.append(&table_header_label(
        text(Key::CostLabel),
        1.0,
        false,
        Some(78),
    ));
    header.append(&table_header_label(
        text(Key::DurationLabel),
        1.0,
        false,
        Some(74),
    ));
    header
}

fn build_breakdown_row(
    name_widget: &impl IsA<gtk4::Widget>,
    metrics: &Metrics,
    overall_tokens: u128,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("stats-table-row");
    row.set_hexpand(true);

    name_widget.set_hexpand(true);
    row.append(name_widget);

    let counts = format!(
        "{} · {}",
        format_grouped(metrics.total_runs as u64),
        format_grouped(metrics.verify_rework as u64)
    );
    row.append(&numeric_cell(&counts, 104));

    let rate_lbl = numeric_cell(&format_percent(metrics.rework_rate), 92);
    rate_lbl.set_tooltip_text(Some(text(Key::StatsVerifyReworkTooltip)));
    if let Some(rate) = metrics.rework_rate {
        rate_lbl.add_css_class(if rate < 0.15 {
            "stats-rate-ok"
        } else {
            "stats-rate-warn"
        });
    }
    row.append(&rate_lbl);

    let row_tokens = total_tokens(&metrics.tokens);
    let share = if overall_tokens > 0 {
        (row_tokens as f64 / overall_tokens as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let share_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    share_box.set_width_request(148);
    share_box.set_valign(gtk4::Align::Center);
    let bar = gtk4::ProgressBar::new();
    bar.add_css_class("stats-share-bar");
    bar.set_fraction(share);
    bar.set_width_request(82);
    bar.set_hexpand(false);
    bar.set_valign(gtk4::Align::Center);
    let tok_lbl = numeric_cell(&format_compact_tokens(row_tokens), 58);
    share_box.append(&bar);
    share_box.append(&tok_lbl);
    share_box.set_tooltip_text(Some(&format_percent((overall_tokens > 0).then_some(share))));
    row.append(&share_box);

    row.append(&numeric_cell(&format_usd(total_cost_usd(metrics)), 78));
    row.append(&numeric_cell(
        &format_duration_f64(metrics.mean_duration_sec),
        74,
    ));
    row
}

fn append_model_row(card: &gtk4::Box, model: &ModelStats, overall_tokens: u128, indented: bool) {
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
    let row = build_breakdown_row(&name_box, &model.metrics, overall_tokens);
    if indented {
        row.add_css_class("stats-sub-row");
    }
    card.append(&row);
}

fn append_group_rows(card: &gtk4::Box, groups: &[GroupStats], overall_tokens: u128) {
    for group in groups {
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        let name_lbl = gtk4::Label::new(Some(display_optional(group.name.as_deref())));
        name_lbl.set_xalign(0.0);
        name_lbl.set_ellipsize(pango::EllipsizeMode::End);
        let row = build_breakdown_row(&name_lbl, &group.metrics, overall_tokens);
        card.append(&row);
    }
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
    controller: Weak<StatsController>,
    dialog: glib::WeakRef<adw::Dialog>,
}

#[cfg(test)]
impl StatsTestHandle {
    pub(crate) fn open_with_clock(
        parent: &impl IsA<gtk4::Widget>,
        worker: Worker,
        known_workspaces: Vec<String>,
        now_secs: i64,
        on_notice: impl Fn(Key) + 'static,
    ) -> Self {
        let (controller, dialog) = present_dialog(
            parent,
            worker,
            known_workspaces,
            Rc::new(on_notice),
            Some(Rc::new(move || now_secs)),
        );
        Self { controller, dialog }
    }

    pub(crate) fn controller(&self) -> Option<Rc<StatsController>> {
        self.controller.upgrade()
    }

    pub(crate) fn dialog(&self) -> Option<adw::Dialog> {
        self.dialog.upgrade()
    }
}

#[cfg(test)]
impl StatsController {
    pub(crate) fn is_loading(&self) -> bool {
        self.loading.get()
    }

    pub(crate) fn current_report(&self) -> Option<StatsReport> {
        self.report.borrow().clone()
    }

    pub(crate) fn set_time_range(&self, range: StatsTimeRange) {
        if let Some((_, btn)) = self.range_buttons.iter().find(|(r, _)| *r == range) {
            btn.set_active(true);
        }
    }

    pub(crate) fn select_workspace(self: &Rc<Self>, ws: Option<&str>) {
        let idx = self
            .workspace_options
            .borrow()
            .iter()
            .position(|opt| opt.as_deref() == ws)
            .unwrap_or(0);
        self.workspace_dd.set_selected(idx as u32);
    }

    pub(crate) fn select_host(self: &Rc<Self>, host: Option<&str>) {
        let idx = self
            .host_options
            .borrow()
            .iter()
            .position(|opt| opt.as_deref() == host)
            .unwrap_or(0);
        self.host_dd.set_selected(idx as u32);
    }

    pub(crate) fn set_breakdown_tab(self: &Rc<Self>, tab: BreakdownTab) {
        self.active_tab.set(tab);
        self.render();
    }

    pub(crate) fn expanded_families(&self) -> BTreeSet<String> {
        self.expanded_families.borrow().clone()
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
}
