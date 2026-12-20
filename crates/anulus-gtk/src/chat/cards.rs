use super::transcript::{TranscriptApproval, TranscriptAssistant, TranscriptTool};
use crate::{
    i18n::{Key, text},
    location::{self, Location},
    markdown::{
        self, MarkdownCallbacks, MarkdownSurface, RenderOptions, RenderStyle,
        theme::MarkdownPalette,
    },
    views::format_grouped,
    window::clear,
};
use anulus_core::{
    TurnOrigin,
    agent::{
        ApprovalDecision, ApprovalDisposition, ApprovalId, ApprovalOptionKind, ApprovalRequest,
        ItemId, StructuredContent, ToolUpdate, TurnId, TurnStatus, TurnUsage,
    },
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita as adw;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

pub type OpenLocationCallback = Rc<dyn Fn(Location)>;
pub type ApprovalDecisionCallback = Rc<dyn Fn(ApprovalId, ApprovalDecision)>;

fn connect_path_links(
    label: &gtk4::Label,
    cwd: PathBuf,
    home: PathBuf,
    on_open: OpenLocationCallback,
) {
    label.connect_activate_link(move |_, uri| {
        if let Some(loc) = location::location(uri, &cwd, &home) {
            on_open(loc);
            return glib::Propagation::Stop;
        }
        let lower = uri.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("mailto:")
        {
            let launcher = gtk4::UriLauncher::new(uri);
            launcher.launch(gtk4::Window::NONE, gio::Cancellable::NONE, |_| {});
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
}

fn current_link_fg(dark: bool) -> &'static str {
    MarkdownPalette::for_theme(dark).link_fg
}

pub struct UserBubble {
    pub widget: gtk4::Box,
    label: gtk4::Label,
    raw: String,
    cwd: PathBuf,
}

impl UserBubble {
    pub fn new(
        content: &str,
        cwd: PathBuf,
        home: PathBuf,
        dark: bool,
        on_open: OpenLocationCallback,
    ) -> Self {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        row.add_css_class("chat-user-row");
        row.set_hexpand(true);
        row.set_vexpand(false);

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        spacer.set_width_request(48);
        row.append(&spacer);

        let bubble = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        bubble.add_css_class("chat-user-bubble");
        bubble.set_halign(gtk4::Align::End);
        bubble.set_vexpand(false);

        let label = gtk4::Label::new(None);
        label.add_css_class("chat-user-text");
        label.set_use_markup(true);
        label.set_markup(&location::linkify_plain_text(
            content,
            Some(&cwd),
            current_link_fg(dark),
        ));
        label.set_wrap(true);
        label.set_wrap_mode(pango::WrapMode::WordChar);
        label.set_xalign(0.0);
        label.set_selectable(true);
        label.set_vexpand(false);
        connect_path_links(&label, cwd.clone(), home, on_open);

        bubble.append(&label);
        row.append(&bubble);

        Self {
            widget: row,
            label,
            raw: content.to_owned(),
            cwd,
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        self.label.set_markup(&location::linkify_plain_text(
            &self.raw,
            Some(&self.cwd),
            current_link_fg(dark),
        ));
    }
}

pub struct GovernanceCard {
    pub widget: gtk4::Box,
    body_label: gtk4::Label,
    raw: String,
    cwd: PathBuf,
}

impl GovernanceCard {
    pub fn new(
        origin: TurnOrigin,
        content: &str,
        cwd: PathBuf,
        home: PathBuf,
        dark: bool,
        on_open: OpenLocationCallback,
    ) -> Self {
        let (title_key, icon_name, tone_class) = classify_governance(origin, content);
        let summary_line = summarize_governance_header(content);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("chat-gov-card");
        card.add_css_class(tone_class);
        card.set_hexpand(true);
        card.set_vexpand(false);

        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        head.add_css_class("chat-gov-head");
        head.set_hexpand(true);

        let icon = gtk4::Image::from_icon_name(icon_name);
        icon.add_css_class("chat-gov-icon");
        icon.set_valign(gtk4::Align::Center);
        head.append(&icon);

        let title = gtk4::Label::new(Some(text(title_key)));
        title.add_css_class("chat-gov-title");
        title.set_xalign(0.0);
        title.set_valign(gtk4::Align::Center);
        head.append(&title);

        if !summary_line.is_empty() {
            let meta = gtk4::Label::new(Some(&summary_line));
            meta.add_css_class("chat-gov-meta");
            meta.set_xalign(0.0);
            meta.set_hexpand(true);
            meta.set_ellipsize(pango::EllipsizeMode::End);
            meta.set_valign(gtk4::Align::Center);
            head.append(&meta);
        } else {
            let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            spacer.set_hexpand(true);
            head.append(&spacer);
        }

        let toggle = gtk4::Button::new();
        toggle.add_css_class("flat");
        toggle.add_css_class("chat-gov-toggle");
        let toggle_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let toggle_label = gtk4::Label::new(Some(text(Key::ChatDetailsLabel)));
        let toggle_icon = gtk4::Image::from_icon_name("pan-end-symbolic");
        toggle_box.append(&toggle_label);
        toggle_box.append(&toggle_icon);
        toggle.set_child(Some(&toggle_box));
        head.append(&toggle);
        card.append(&head);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(140)
            .reveal_child(false)
            .build();

        let body_label = gtk4::Label::new(None);
        body_label.add_css_class("chat-gov-body");
        body_label.set_use_markup(true);
        body_label.set_markup(&location::linkify_plain_text(
            content,
            Some(&cwd),
            current_link_fg(dark),
        ));
        body_label.set_wrap(true);
        body_label.set_wrap_mode(pango::WrapMode::WordChar);
        body_label.set_xalign(0.0);
        body_label.set_selectable(true);
        body_label.set_vexpand(false);
        connect_path_links(&body_label, cwd.clone(), home, on_open);

        revealer.set_child(Some(&body_label));
        card.append(&revealer);

        toggle.connect_clicked(glib::clone!(
            #[weak]
            revealer,
            #[weak]
            toggle_label,
            #[weak]
            toggle_icon,
            move |_| {
                let next = !revealer.reveals_child();
                revealer.set_reveal_child(next);
                toggle_label.set_text(text(if next {
                    Key::ChatHideDetailsLabel
                } else {
                    Key::ChatDetailsLabel
                }));
                toggle_icon.set_icon_name(Some(if next {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
        ));

        Self {
            widget: card,
            body_label,
            raw: content.to_owned(),
            cwd,
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        self.body_label.set_markup(&location::linkify_plain_text(
            &self.raw,
            Some(&self.cwd),
            current_link_fg(dark),
        ));
    }
}

fn classify_governance(origin: TurnOrigin, content: &str) -> (Key, &'static str, &'static str) {
    if content.starts_with("[ANULUS BATCH OUTCOME]") {
        return (
            Key::ChatBatchReceiptCardTitle,
            "object-select-symbolic",
            "chat-gov-receipt",
        );
    }
    if content.starts_with("[ANULUS OUTCOME]") {
        let attention = content.contains("status=gap_blocked")
            || content.contains("status=failed")
            || content.contains("status=rework");
        return (
            Key::ChatReceiptCardTitle,
            if attention {
                "dialog-warning-symbolic"
            } else {
                "object-select-symbolic"
            },
            if attention {
                "chat-gov-attention"
            } else {
                "chat-gov-receipt"
            },
        );
    }
    match origin {
        TurnOrigin::Dispatch => (
            Key::ChatDispatchCardTitle,
            "system-run-symbolic",
            "chat-gov-dispatch",
        ),
        TurnOrigin::Receipt => (
            Key::ChatReceiptCardTitle,
            "object-select-symbolic",
            "chat-gov-receipt",
        ),
        TurnOrigin::Reply => (
            Key::ChatReplyCardTitle,
            "dialog-information-symbolic",
            "chat-gov-reply",
        ),
        TurnOrigin::User => (
            Key::ChatDispatchCardTitle,
            "dialog-information-symbolic",
            "chat-gov-dispatch",
        ),
    }
}

fn summarize_governance_header(content: &str) -> String {
    let head = content.split('|').next().unwrap_or(content);
    let mut parts = Vec::new();
    for token in head.split_whitespace() {
        if let Some((key, value)) = token.split_once('=')
            && matches!(
                key,
                "role"
                    | "task"
                    | "brief"
                    | "status"
                    | "reason"
                    | "origin"
                    | "target_workspace"
                    | "total"
                    | "passed"
                    | "failed"
            )
        {
            parts.push(format!("{key}={value}"));
            if parts.len() >= 4 {
                break;
            }
        }
    }
    parts.join(" · ")
}

pub struct ThoughtRow {
    pub widget: gtk4::Box,
    body_label: gtk4::Label,
    raw: RefCell<String>,
}

impl ThoughtRow {
    pub fn new() -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        widget.add_css_class("chat-thought-row");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let toggle = gtk4::Button::new();
        toggle.add_css_class("flat");
        toggle.add_css_class("chat-step-toggle");
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let chevron = gtk4::Image::from_icon_name("pan-end-symbolic");
        chevron.add_css_class("chat-step-chevron");
        let title = gtk4::Label::new(Some(text(Key::ChatThoughtLabel)));
        title.add_css_class("chat-step-title");
        title.set_xalign(0.0);
        title.set_hexpand(true);
        head.append(&chevron);
        head.append(&title);
        toggle.set_child(Some(&head));
        widget.append(&toggle);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(120)
            .reveal_child(false)
            .build();
        let body_label = gtk4::Label::new(None);
        body_label.add_css_class("chat-thought-body");
        body_label.set_wrap(true);
        body_label.set_wrap_mode(pango::WrapMode::WordChar);
        body_label.set_xalign(0.0);
        body_label.set_selectable(true);
        body_label.set_vexpand(false);
        revealer.set_child(Some(&body_label));
        widget.append(&revealer);

        toggle.connect_clicked(glib::clone!(
            #[weak]
            revealer,
            #[weak]
            chevron,
            move |_| {
                let next = !revealer.reveals_child();
                revealer.set_reveal_child(next);
                chevron.set_icon_name(Some(if next {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
        ));

        Rc::new(Self {
            widget,
            body_label,
            raw: RefCell::new(String::new()),
        })
    }

    pub fn append_delta(&self, delta: &str) {
        let mut raw = self.raw.borrow_mut();
        raw.push_str(delta);
        self.body_label.set_text(&raw);
    }

    pub fn raw_text(&self) -> String {
        self.raw.borrow().clone()
    }
}

pub struct ToolRow {
    pub widget: gtk4::Box,
    status_dot: gtk4::Box,
    title_label: gtk4::Label,
    output_label: gtk4::Label,
    output_scroll: gtk4::ScrolledWindow,
    title: RefCell<Option<String>>,
    kind: RefCell<Option<String>>,
    status: RefCell<Option<String>>,
    raw_output: RefCell<String>,
    cwd: PathBuf,
    dark: Cell<bool>,
}

impl ToolRow {
    pub fn new(
        update: &ToolUpdate,
        cwd: PathBuf,
        home: PathBuf,
        dark: bool,
        on_open: OpenLocationCallback,
    ) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        widget.add_css_class("chat-tool-row");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let toggle = gtk4::Button::new();
        toggle.add_css_class("flat");
        toggle.add_css_class("chat-step-toggle");
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let chevron = gtk4::Image::from_icon_name("pan-end-symbolic");
        chevron.add_css_class("chat-step-chevron");
        let status_dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        status_dot.add_css_class("chat-tool-dot");
        status_dot.set_valign(gtk4::Align::Center);
        let title_label = gtk4::Label::new(Some(text(Key::ChatToolLabel)));
        title_label.add_css_class("chat-tool-title");
        title_label.set_xalign(0.0);
        title_label.set_hexpand(true);
        title_label.set_ellipsize(pango::EllipsizeMode::End);
        head.append(&chevron);
        head.append(&status_dot);
        head.append(&title_label);
        toggle.set_child(Some(&head));
        widget.append(&toggle);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(120)
            .reveal_child(false)
            .build();

        let output_label = gtk4::Label::new(None);
        output_label.add_css_class("chat-tool-output");
        output_label.set_use_markup(true);
        output_label.set_wrap(true);
        output_label.set_wrap_mode(pango::WrapMode::WordChar);
        output_label.set_xalign(0.0);
        output_label.set_yalign(0.0);
        output_label.set_selectable(true);
        output_label.set_vexpand(false);
        connect_path_links(&output_label, cwd.clone(), home, on_open);

        let output_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(200)
            .propagate_natural_height(true)
            .hexpand(true)
            .child(&output_label)
            .build();
        output_scroll.add_css_class("chat-tool-scroll");
        output_scroll.set_visible(false);
        revealer.set_child(Some(&output_scroll));
        widget.append(&revealer);

        toggle.connect_clicked(glib::clone!(
            #[weak]
            revealer,
            #[weak]
            chevron,
            move |_| {
                let next = !revealer.reveals_child();
                revealer.set_reveal_child(next);
                chevron.set_icon_name(Some(if next {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
        ));

        let row = Rc::new(Self {
            widget,
            status_dot,
            title_label,
            output_label,
            output_scroll,
            title: RefCell::new(None),
            kind: RefCell::new(None),
            status: RefCell::new(None),
            raw_output: RefCell::new(String::new()),
            cwd,
            dark: Cell::new(dark),
        });
        row.apply_update(update);
        row
    }

    pub fn apply_update(&self, update: &ToolUpdate) {
        if let Some(title) = update
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            *self.title.borrow_mut() = Some(title.to_owned());
            self.title_label.set_text(title);
            self.title_label.set_tooltip_text(Some(title));
        } else if let Some(kind) = update
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            self.title_label.set_text(kind);
        }
        if let Some(kind) = update
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            *self.kind.borrow_mut() = Some(kind.to_owned());
        }
        if let Some(status) = update
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            *self.status.borrow_mut() = Some(status.to_owned());
        }

        self.status_dot.remove_css_class("running");
        self.status_dot.remove_css_class("completed");
        self.status_dot.remove_css_class("failed");
        match update.status.as_deref() {
            Some("completed" | "done" | "ok") => self.status_dot.add_css_class("completed"),
            Some("failed" | "error" | "cancelled") => self.status_dot.add_css_class("failed"),
            _ => self.status_dot.add_css_class("running"),
        }

        if !update.structured_content.is_empty() {
            let formatted = format_tool_outputs(&update.structured_content);
            if !formatted.is_empty() {
                *self.raw_output.borrow_mut() = formatted;
                self.refresh_output_markup();
                self.output_scroll.set_visible(true);
            }
        }
    }

    pub fn snapshot(&self) -> TranscriptTool {
        let output = self.raw_output.borrow();
        TranscriptTool {
            title: self.title.borrow().clone(),
            kind: self.kind.borrow().clone(),
            status: self.status.borrow().clone(),
            output: (!output.is_empty()).then(|| output.clone()),
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        self.dark.set(dark);
        if !self.raw_output.borrow().is_empty() {
            self.refresh_output_markup();
        }
    }

    fn refresh_output_markup(&self) {
        let raw = self.raw_output.borrow();
        self.output_label.set_markup(&location::linkify_plain_text(
            &raw,
            Some(&self.cwd),
            current_link_fg(self.dark.get()),
        ));
    }
}

fn format_tool_outputs(items: &[anulus_core::agent::StructuredContent]) -> String {
    let mut parts = Vec::new();
    for item in items {
        let trimmed = item.0.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Some(s) = value.as_str() {
                parts.push(s.to_owned());
            } else if let Some(text) = value.get("text").and_then(|v| v.as_str()) {
                parts.push(text.to_owned());
            } else if let Ok(pretty) = serde_json::to_string_pretty(&value) {
                parts.push(pretty);
            } else {
                parts.push(trimmed.to_owned());
            }
        } else {
            parts.push(trimmed.to_owned());
        }
    }
    parts.join("\n")
}

pub struct TraceGroup {
    pub widget: gtk4::Box,
    chevron: gtk4::Image,
    summary_label: gtk4::Label,
    revealer: gtk4::Revealer,
    steps_box: gtk4::Box,
    thoughts: RefCell<BTreeMap<ItemId, Rc<ThoughtRow>>>,
    tools: RefCell<BTreeMap<ItemId, Rc<ToolRow>>>,
    step_count: Cell<usize>,
    user_toggled: Rc<Cell<bool>>,
    finalized: Cell<bool>,
}

impl TraceGroup {
    pub fn new() -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        widget.add_css_class("chat-trace-group");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let toggle = gtk4::Button::new();
        toggle.add_css_class("flat");
        toggle.add_css_class("chat-trace-toggle");
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let chevron = gtk4::Image::from_icon_name("pan-down-symbolic");
        chevron.add_css_class("chat-step-chevron");
        let summary_label = gtk4::Label::new(Some(text(Key::ChatTraceRunningLabel)));
        summary_label.add_css_class("chat-trace-summary");
        summary_label.set_xalign(0.0);
        summary_label.set_hexpand(true);
        head.append(&chevron);
        head.append(&summary_label);
        toggle.set_child(Some(&head));
        widget.append(&toggle);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(150)
            .reveal_child(true)
            .build();
        let steps_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        steps_box.add_css_class("chat-trace-steps");
        revealer.set_child(Some(&steps_box));
        widget.append(&revealer);

        let user_toggled = Rc::new(Cell::new(false));
        toggle.connect_clicked(glib::clone!(
            #[weak]
            revealer,
            #[weak]
            chevron,
            #[strong]
            user_toggled,
            move |_| {
                user_toggled.set(true);
                let next = !revealer.reveals_child();
                revealer.set_reveal_child(next);
                chevron.set_icon_name(Some(if next {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
        ));

        Rc::new(Self {
            widget,
            chevron,
            summary_label,
            revealer,
            steps_box,
            thoughts: RefCell::new(BTreeMap::new()),
            tools: RefCell::new(BTreeMap::new()),
            step_count: Cell::new(0),
            user_toggled,
            finalized: Cell::new(false),
        })
    }

    pub fn push_thought(&self, item: ItemId, delta: &str) {
        let mut thoughts = self.thoughts.borrow_mut();
        let row = thoughts.entry(item).or_insert_with(|| {
            let row = ThoughtRow::new();
            self.steps_box.append(&row.widget);
            self.step_count.set(self.step_count.get() + 1);
            row
        });
        row.append_delta(delta);
        self.refresh_summary();
    }

    pub fn upsert_tool(
        &self,
        update: &ToolUpdate,
        cwd: &Path,
        home: &Path,
        dark: bool,
        on_open: &OpenLocationCallback,
    ) {
        let mut tools = self.tools.borrow_mut();
        if let Some(existing) = tools.get(&update.item) {
            existing.apply_update(update);
        } else {
            let row = ToolRow::new(
                update,
                cwd.to_path_buf(),
                home.to_path_buf(),
                dark,
                on_open.clone(),
            );
            self.steps_box.append(&row.widget);
            self.step_count.set(self.step_count.get() + 1);
            tools.insert(update.item, row);
        }
        self.refresh_summary();
    }

    pub fn finalize(&self) {
        self.finalized.set(true);
        self.refresh_summary();
        if !self.user_toggled.get() {
            self.revealer.set_reveal_child(false);
            self.chevron.set_icon_name(Some("pan-end-symbolic"));
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        for tool in self.tools.borrow().values() {
            tool.apply_theme(dark);
        }
    }

    pub fn snapshot(&self) -> (Vec<String>, Vec<TranscriptTool>) {
        let thoughts = self
            .thoughts
            .borrow()
            .values()
            .map(|row| row.raw_text())
            .filter(|text| !text.trim().is_empty())
            .collect();
        let tools = self
            .tools
            .borrow()
            .values()
            .map(|row| row.snapshot())
            .collect();
        (thoughts, tools)
    }

    fn refresh_summary(&self) {
        let count = self.step_count.get();
        if self.finalized.get() {
            self.summary_label.set_text(&format!(
                "{} {count} {}",
                text(Key::ChatTraceCompletedPrefix),
                text(Key::ChatStepUnit)
            ));
        } else {
            self.summary_label
                .set_text(text(Key::ChatTraceRunningLabel));
        }
    }

    #[cfg(test)]
    pub fn is_expanded(&self) -> bool {
        self.revealer.reveals_child()
    }

    #[cfg(test)]
    pub fn step_count(&self) -> usize {
        self.step_count.get()
    }

    #[cfg(test)]
    pub fn summary_text(&self) -> String {
        self.summary_label.text().to_string()
    }
}

/// Minimal inline hairline approval row: no card box, left accent hairline, compact icon buttons,
/// collapses to a calm single-line record once resolved.
pub struct ApprovalRow {
    pub widget: gtk4::Box,
    command_label: gtk4::Label,
    actions_box: gtk4::Box,
    buttons: Vec<gtk4::Button>,
    command_text: String,
    decided: Rc<Cell<bool>>,
    disposition: Cell<Option<ApprovalDisposition>>,
}

impl ApprovalRow {
    pub fn new(request: &ApprovalRequest, on_decide: ApprovalDecisionCallback) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        widget.add_css_class("chat-approval-row");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let command_text = request
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| text(Key::ChatApprovalDefaultTitle))
            .to_owned();

        let command_label = gtk4::Label::new(Some(&command_text));
        command_label.add_css_class("chat-approval-cmd");
        command_label.set_xalign(0.0);
        command_label.set_hexpand(true);
        command_label.set_wrap(true);
        command_label.set_wrap_mode(pango::WrapMode::WordChar);
        command_label.set_valign(gtk4::Align::Center);
        widget.append(&command_label);

        let actions_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        actions_box.add_css_class("chat-approval-actions");
        actions_box.set_valign(gtk4::Align::Center);

        let allow_once_btn = gtk4::Button::from_icon_name("object-select-symbolic");
        allow_once_btn.add_css_class("flat");
        allow_once_btn.add_css_class("chat-approval-icon-btn");
        allow_once_btn.add_css_class("chat-approval-allow");
        allow_once_btn.set_tooltip_text(Some(text(Key::ChatApprovalAllowOnceBtn)));
        allow_once_btn.update_property(&[gtk4::accessible::Property::Label(text(
            Key::ChatApprovalAllowOnceBtn,
        ))]);
        actions_box.append(&allow_once_btn);

        let deny_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        deny_btn.add_css_class("flat");
        deny_btn.add_css_class("chat-approval-icon-btn");
        deny_btn.add_css_class("chat-approval-deny");
        deny_btn.set_tooltip_text(Some(text(Key::DenyBtn)));
        deny_btn.update_property(&[gtk4::accessible::Property::Label(text(Key::DenyBtn))]);
        actions_box.append(&deny_btn);

        let mut buttons = vec![allow_once_btn.clone(), deny_btn.clone()];

        let offers_always = request
            .options
            .iter()
            .any(|opt| opt.kind == ApprovalOptionKind::AllowAlways);
        let allow_always_btn = if offers_always {
            let btn = gtk4::Button::with_label(text(Key::ChatApprovalAllowAlwaysBtn));
            btn.add_css_class("flat");
            btn.add_css_class("chat-approval-always");
            actions_box.append(&btn);
            buttons.push(btn.clone());
            Some(btn)
        } else {
            None
        };

        widget.append(&actions_box);

        let decided = Rc::new(Cell::new(false));
        let approval_id = request.id;
        let weak_buttons: Vec<glib::WeakRef<gtk4::Button>> =
            buttons.iter().map(ObjectExt::downgrade).collect();
        let bind_decision =
            |button: &gtk4::Button,
             decision: ApprovalDecision,
             all_buttons: Vec<glib::WeakRef<gtk4::Button>>| {
                let decided = decided.clone();
                let on_decide = on_decide.clone();
                button.connect_clicked(move |_| {
                    if decided.replace(true) {
                        return;
                    }
                    for weak in &all_buttons {
                        if let Some(btn) = weak.upgrade() {
                            btn.set_sensitive(false);
                        }
                    }
                    on_decide(approval_id, decision);
                });
            };

        bind_decision(
            &allow_once_btn,
            ApprovalDecision::AllowOnce,
            weak_buttons.clone(),
        );
        bind_decision(&deny_btn, ApprovalDecision::Deny, weak_buttons.clone());
        if let Some(always) = &allow_always_btn {
            bind_decision(always, ApprovalDecision::AllowAlways, weak_buttons);
        }

        Rc::new(Self {
            widget,
            command_label,
            actions_box,
            buttons,
            command_text,
            decided,
            disposition: Cell::new(None),
        })
    }

    pub fn new_resolved(command_text: &str, disposition: ApprovalDisposition) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        widget.add_css_class("chat-approval-row");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let command_label = gtk4::Label::new(Some(command_text));
        command_label.add_css_class("chat-approval-cmd");
        command_label.set_xalign(0.0);
        command_label.set_hexpand(true);
        command_label.set_valign(gtk4::Align::Center);
        widget.append(&command_label);

        let actions_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        actions_box.set_visible(false);
        widget.append(&actions_box);

        let row = Rc::new(Self {
            widget,
            command_label,
            actions_box,
            buttons: Vec::new(),
            command_text: command_text.to_owned(),
            decided: Rc::new(Cell::new(true)),
            disposition: Cell::new(None),
        });
        row.resolve(disposition);
        row
    }

    pub fn resolve(&self, disposition: ApprovalDisposition) {
        self.decided.set(true);
        self.disposition.set(Some(disposition));
        for btn in &self.buttons {
            btn.set_sensitive(false);
        }
        self.actions_box.set_visible(false);
        self.widget.add_css_class("resolved");
        let status_key = match disposition {
            ApprovalDisposition::Allowed => Key::ChatApprovalAllowedLabel,
            ApprovalDisposition::Denied => Key::ChatApprovalDeniedLabel,
            ApprovalDisposition::Cancelled => Key::ChatApprovalCancelledLabel,
            ApprovalDisposition::Expired => Key::ChatApprovalExpiredLabel,
        };
        self.command_label.set_ellipsize(pango::EllipsizeMode::End);
        self.command_label.set_wrap(false);
        self.command_label
            .set_text(&format!("{} · {}", text(status_key), self.command_text));
    }

    pub fn resolved_snapshot(&self) -> Option<TranscriptApproval> {
        self.disposition
            .get()
            .map(|disposition| TranscriptApproval {
                title: self.command_text.clone(),
                disposition,
            })
    }

    #[cfg(test)]
    pub fn buttons(&self) -> &[gtk4::Button] {
        &self.buttons
    }

    #[cfg(test)]
    pub fn is_resolved(&self) -> bool {
        self.disposition.get().is_some()
    }

    #[cfg(test)]
    pub fn actions_visible(&self) -> bool {
        self.actions_box.is_visible()
    }

    #[cfg(test)]
    pub fn label_text(&self) -> String {
        self.command_label.text().to_string()
    }
}

/// Borderless assistant reply: synchronous `gtk4::Label` streaming, asynchronous off-thread
/// `MarkdownSurface` (`RenderStyle::Compact`) mounting on convergence, plus collapsible trace
/// group, inline hairline approvals, and confirmed metadata footer.
pub struct AssistantTurnCard {
    pub widget: gtk4::Box,
    trace_slot: gtk4::Box,
    trace: RefCell<Option<Rc<TraceGroup>>>,
    approvals_box: gtk4::Box,
    approvals: RefCell<BTreeMap<ApprovalId, Rc<ApprovalRow>>>,
    resolved_approvals: RefCell<Vec<Rc<ApprovalRow>>>,
    body_slot: gtk4::Box,
    stream_label: gtk4::Label,
    surface: RefCell<Option<Rc<MarkdownSurface>>>,
    footer_row: gtk4::Box,
    meta_label: gtk4::Label,
    raw_text: RefCell<String>,
    cwd: PathBuf,
    home: PathBuf,
    dark: Cell<bool>,
    content_width: Cell<f64>,
    render_gen: Cell<u64>,
    finalized: Cell<bool>,
    final_status: Cell<TurnStatus>,
    final_model: RefCell<Option<String>>,
    final_usage: RefCell<Option<TurnUsage>>,
    on_open: OpenLocationCallback,
    on_decide: ApprovalDecisionCallback,
    on_rendered: RefCell<Option<Rc<dyn Fn()>>>,
}

impl AssistantTurnCard {
    pub fn new(
        cwd: PathBuf,
        home: PathBuf,
        dark: bool,
        content_width: f64,
        on_open: OpenLocationCallback,
        on_decide: ApprovalDecisionCallback,
    ) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        widget.add_css_class("chat-assistant-turn");
        widget.set_hexpand(true);
        widget.set_vexpand(false);
        widget.set_valign(gtk4::Align::Start);

        let trace_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        trace_slot.set_hexpand(true);
        trace_slot.set_vexpand(false);
        trace_slot.set_visible(false);
        widget.append(&trace_slot);

        let approvals_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        approvals_box.set_hexpand(true);
        approvals_box.set_vexpand(false);
        approvals_box.set_visible(false);
        widget.append(&approvals_box);

        let body_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        body_slot.add_css_class("chat-assistant-body");
        body_slot.set_hexpand(true);
        body_slot.set_vexpand(false);
        body_slot.set_valign(gtk4::Align::Start);

        let stream_label = gtk4::Label::new(None);
        stream_label.add_css_class("chat-stream-label");
        stream_label.set_wrap(true);
        stream_label.set_wrap_mode(pango::WrapMode::WordChar);
        stream_label.set_xalign(0.0);
        stream_label.set_yalign(0.0);
        stream_label.set_hexpand(true);
        stream_label.set_vexpand(false);
        stream_label.set_valign(gtk4::Align::Start);
        stream_label.set_selectable(true);
        stream_label.set_visible(false);
        body_slot.append(&stream_label);
        widget.append(&body_slot);

        let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        footer_row.add_css_class("chat-reply-footer");
        footer_row.set_hexpand(true);
        footer_row.set_vexpand(false);
        footer_row.set_visible(false);

        let meta_label = gtk4::Label::new(None);
        meta_label.add_css_class("chat-reply-meta");
        meta_label.add_css_class("numeric");
        meta_label.set_xalign(0.0);
        meta_label.set_hexpand(true);
        meta_label.set_ellipsize(pango::EllipsizeMode::End);
        meta_label.set_valign(gtk4::Align::Center);
        footer_row.append(&meta_label);

        let copy_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        copy_btn.add_css_class("flat");
        copy_btn.add_css_class("chat-copy-btn");
        copy_btn.set_valign(gtk4::Align::Center);
        copy_btn.set_tooltip_text(Some(text(Key::ChatCopyReplyBtn)));
        copy_btn.update_property(&[gtk4::accessible::Property::Label(text(
            Key::ChatCopyReplyBtn,
        ))]);
        footer_row.append(&copy_btn);
        widget.append(&footer_row);

        let card = Rc::new(Self {
            widget,
            trace_slot,
            trace: RefCell::new(None),
            approvals_box,
            approvals: RefCell::new(BTreeMap::new()),
            resolved_approvals: RefCell::new(Vec::new()),
            body_slot,
            stream_label,
            surface: RefCell::new(None),
            footer_row,
            meta_label,
            raw_text: RefCell::new(String::new()),
            cwd,
            home,
            dark: Cell::new(dark),
            content_width: Cell::new(content_width.max(240.0)),
            render_gen: Cell::new(0),
            finalized: Cell::new(false),
            final_status: Cell::new(TurnStatus::Completed),
            final_model: RefCell::new(None),
            final_usage: RefCell::new(None),
            on_open,
            on_decide,
            on_rendered: RefCell::new(None),
        });

        copy_btn.connect_clicked(glib::clone!(
            #[weak]
            card,
            move |button| {
                let text_to_copy = card.raw_text.borrow().clone();
                if text_to_copy.is_empty() {
                    return;
                }
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&text_to_copy);
                }
                button.set_icon_name("object-select-symbolic");
                button.set_tooltip_text(Some(text(Key::CopiedMessage)));
                let weak = button.downgrade();
                glib::timeout_add_local_once(Duration::from_millis(1500), move || {
                    if let Some(btn) = weak.upgrade() {
                        btn.set_icon_name("edit-copy-symbolic");
                        btn.set_tooltip_text(Some(text(Key::ChatCopyReplyBtn)));
                    }
                });
            }
        ));

        card
    }

    fn ensure_trace(&self) -> Rc<TraceGroup> {
        let mut slot = self.trace.borrow_mut();
        if let Some(existing) = slot.as_ref() {
            return existing.clone();
        }
        let group = TraceGroup::new();
        self.trace_slot.append(&group.widget);
        self.trace_slot.set_visible(true);
        *slot = Some(group.clone());
        group
    }

    pub fn append_thought(&self, item: ItemId, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let trace = self.ensure_trace();
        trace.push_thought(item, delta);
    }

    pub fn upsert_tool(&self, update: &ToolUpdate) {
        let trace = self.ensure_trace();
        trace.upsert_tool(
            update,
            &self.cwd,
            &self.home,
            self.dark.get(),
            &self.on_open,
        );
    }

    pub fn add_approval(&self, request: &ApprovalRequest) {
        let mut approvals = self.approvals.borrow_mut();
        if approvals.contains_key(&request.id) {
            return;
        }
        let row = ApprovalRow::new(request, self.on_decide.clone());
        self.approvals_box.append(&row.widget);
        self.approvals_box.set_visible(true);
        approvals.insert(request.id, row);
    }

    pub fn resolve_approval(&self, id: ApprovalId, disposition: ApprovalDisposition) -> bool {
        if let Some(row) = self.approvals.borrow().get(&id) {
            row.resolve(disposition);
            return true;
        }
        false
    }

    pub fn append_text(&self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let mut raw = self.raw_text.borrow_mut();
        raw.push_str(delta);
        self.stream_label.set_text(&raw);
        self.stream_label.set_visible(true);
    }

    pub fn set_on_rendered(&self, callback: Rc<dyn Fn()>) {
        *self.on_rendered.borrow_mut() = Some(callback);
    }

    pub fn populate_from_transcript(self: &Rc<Self>, entry: &TranscriptAssistant) {
        for (idx, thought) in entry.thoughts.iter().enumerate() {
            self.append_thought(ItemId(idx as u64 + 1), thought);
        }
        for (idx, tool) in entry.tools.iter().enumerate() {
            let structured_content = tool
                .output
                .as_ref()
                .map(|o| {
                    vec![StructuredContent(
                        serde_json::Value::String(o.clone()).to_string(),
                    )]
                })
                .unwrap_or_default();
            self.upsert_tool(&ToolUpdate {
                turn: TurnId(0),
                item: ItemId(10_000 + idx as u64),
                kind: tool.kind.clone(),
                title: tool.title.clone(),
                status: tool.status.clone(),
                structured_content,
                content: Vec::new(),
                subagent: None,
            });
        }
        for appr in &entry.approvals {
            let row = ApprovalRow::new_resolved(&appr.title, appr.disposition);
            self.approvals_box.append(&row.widget);
            self.approvals_box.set_visible(true);
            self.resolved_approvals.borrow_mut().push(row);
        }
        if !entry.text.is_empty() {
            self.append_text(&entry.text);
        }
        self.finalize(entry.status, entry.model.as_deref(), entry.usage.as_ref());
    }

    pub fn snapshot(&self) -> TranscriptAssistant {
        let (thoughts, tools) = self
            .trace
            .borrow()
            .as_ref()
            .map_or_else(|| (Vec::new(), Vec::new()), |trace| trace.snapshot());
        let mut approvals: Vec<TranscriptApproval> = self
            .resolved_approvals
            .borrow()
            .iter()
            .filter_map(|row| row.resolved_snapshot())
            .collect();
        approvals.extend(
            self.approvals
                .borrow()
                .values()
                .filter_map(|row| row.resolved_snapshot()),
        );
        TranscriptAssistant {
            text: self.raw_text.borrow().clone(),
            thoughts,
            tools,
            approvals,
            status: self.final_status.get(),
            model: self.final_model.borrow().clone(),
            usage: self.final_usage.borrow().clone(),
        }
    }

    pub fn finalize(
        self: &Rc<Self>,
        status: TurnStatus,
        resolved_model: Option<&str>,
        usage: Option<&TurnUsage>,
    ) {
        self.finalized.set(true);
        self.final_status.set(status);
        *self.final_model.borrow_mut() = resolved_model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        *self.final_usage.borrow_mut() = usage.cloned();
        if let Some(trace) = self.trace.borrow().as_ref() {
            trace.finalize();
        }
        let meta = format_turn_metadata(status, resolved_model, usage);
        let has_text = !self.raw_text.borrow().trim().is_empty();
        if !meta.is_empty() || has_text {
            self.meta_label.set_text(&meta);
            self.footer_row.set_visible(true);
        }
        if has_text {
            self.render_markdown_async();
        }
    }

    fn render_markdown_async(self: &Rc<Self>) {
        let generation = self.render_gen.get().wrapping_add(1);
        self.render_gen.set(generation);
        let source = self.raw_text.borrow().clone();
        let dark = self.dark.get();
        let content_width = self.content_width.get().max(240.0);
        let base_dir = Some(self.cwd.clone());
        let options = RenderOptions {
            style: RenderStyle::Compact,
            dark,
            content_width,
            base_dir,
        };

        glib::MainContext::default().spawn_local(glib::clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let (prepared, engine) = gio::spawn_blocking(move || {
                    let engine = markdown::shared_diagram_engine();
                    let prepared =
                        markdown::prepare_markdown(&source, false, options, engine.as_ref());
                    (prepared, engine)
                })
                .await
                .unwrap_or_else(|_| {
                    let fallback = markdown::prepare_markdown(
                        "",
                        false,
                        RenderOptions {
                            style: RenderStyle::Compact,
                            dark,
                            content_width,
                            base_dir: None,
                        },
                        None,
                    );
                    (fallback, None)
                });
                if this.render_gen.get() != generation {
                    return;
                }
                let on_open = this.on_open.clone();
                let callbacks = MarkdownCallbacks {
                    on_open_path: Some(Rc::new(move |path, line, col| {
                        on_open(Location { path, line, col });
                    })),
                    on_open_uri: None,
                };
                let surface = Rc::new(markdown::mount_prepared(prepared, engine, callbacks));
                let live_dark = adw::StyleManager::default().is_dark();
                if live_dark != dark {
                    surface.apply_theme(live_dark);
                }
                let live_width = this.content_width.get();
                if (live_width - content_width).abs() > 2.0 {
                    surface.relayout_to_width(live_width);
                }
                clear(&this.body_slot);
                this.body_slot.append(&surface.widget);
                *this.surface.borrow_mut() = Some(surface);
                if let Some(cb) = this.on_rendered.borrow().as_ref() {
                    cb();
                }
            }
        ));
    }

    pub fn apply_theme(&self, dark: bool) {
        self.dark.set(dark);
        if let Some(trace) = self.trace.borrow().as_ref() {
            trace.apply_theme(dark);
        }
        if let Some(surface) = self.surface.borrow().as_ref() {
            surface.apply_theme(dark);
        }
    }

    pub fn relayout_to_width(&self, width: f64) {
        let clamped = width.max(240.0);
        self.content_width.set(clamped);
        if let Some(surface) = self.surface.borrow().as_ref() {
            surface.relayout_to_width(clamped);
        }
    }

    pub fn teardown(&self) {
        self.render_gen.set(self.render_gen.get().wrapping_add(1));
        self.surface.borrow_mut().take();
        self.trace.borrow_mut().take();
        self.approvals.borrow_mut().clear();
        self.resolved_approvals.borrow_mut().clear();
        self.on_rendered.borrow_mut().take();
    }

    #[cfg(test)]
    pub fn surface(&self) -> Option<Rc<MarkdownSurface>> {
        self.surface.borrow().clone()
    }

    #[cfg(test)]
    pub fn stream_label(&self) -> &gtk4::Label {
        &self.stream_label
    }

    #[cfg(test)]
    pub fn trace_group(&self) -> Option<Rc<TraceGroup>> {
        self.trace.borrow().clone()
    }

    #[cfg(test)]
    pub fn approval_row(&self, id: ApprovalId) -> Option<Rc<ApprovalRow>> {
        self.approvals.borrow().get(&id).cloned()
    }
}

fn format_turn_metadata(
    status: TurnStatus,
    resolved_model: Option<&str>,
    usage: Option<&TurnUsage>,
) -> String {
    let mut parts = Vec::new();
    match status {
        TurnStatus::Cancelled => parts.push(text(Key::ChatTurnCancelledLabel).to_owned()),
        TurnStatus::Failed => parts.push(text(Key::ChatTurnFailedLabel).to_owned()),
        TurnStatus::Completed => {}
    }
    if let Some(model) = resolved_model.map(str::trim).filter(|m| !m.is_empty()) {
        parts.push(model.to_owned());
    }
    if let Some(usage) = usage {
        let tokens = usage.total.or_else(|| match (usage.input, usage.output) {
            (Some(i), Some(o)) => Some(i.saturating_add(o)),
            (Some(i), None) => Some(i),
            (None, Some(o)) => Some(o),
            (None, None) => None,
        });
        if let Some(tokens) = tokens {
            parts.push(format!(
                "{} {}",
                text(Key::TokensLabel),
                format_grouped(tokens)
            ));
        }
        if let Some(cost) = &usage.cost
            && cost.currency.eq_ignore_ascii_case("USD")
            && cost.amount.is_finite()
        {
            parts.push(format!("${:.4}", cost.amount));
        }
    }
    parts.join(" · ")
}
