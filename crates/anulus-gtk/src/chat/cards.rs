use super::transcript::{
    TranscriptApproval, TranscriptAssistant, TranscriptBlock, TranscriptTool,
    sync_flat_fields_from_blocks,
};
use super::user_input::{UserInputCard, UserInputDeclineCallback, UserInputSubmitCallback};
use crate::{
    i18n::{Key, text},
    location::{self, Location},
    markdown::{
        self, MarkdownCallbacks, MarkdownSurface, RenderOptions, RenderStyle,
        theme::link_foreground,
    },
    views::format_grouped,
    window::clear,
};
use anulus_core::{
    TurnOrigin,
    agent::{
        ApprovalDecision, ApprovalDisposition, ApprovalId, ApprovalOptionKind, ApprovalRequest,
        ItemId, PlanEntry, PlanEntryStatus, StructuredContent, SubagentInfo, ToolUpdate, TurnId,
        TurnStatus, TurnUsage, UserInputDisposition, UserInputId, UserInputRequest,
    },
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita as adw;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

pub type OpenLocationCallback = Rc<dyn Fn(Location)>;
pub type ApprovalDecisionCallback = Rc<dyn Fn(ApprovalId, ApprovalDecision)>;

const STREAM_MARKDOWN_THROTTLE_MS: u64 = 40;
const THOUGHT_STREAM_THROTTLE_MS: u64 = 40;
const TOOL_OUTPUT_PREVIEW_BYTES: usize = 16 * 1024;
const TOOL_OUTPUT_PREVIEW_LINES: usize = 200;
const TOOL_OUTPUT_LINKIFY_MAX_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_MARKDOWN_PREPS: usize = 2;

type MarkdownPrepTask = Box<dyn FnOnce(MarkdownPrepPermit)>;

struct MarkdownPrepPermit;

impl Drop for MarkdownPrepPermit {
    fn drop(&mut self) {
        let should_drain = MARKDOWN_PREPS.with(|cell| {
            let mut sched = cell.borrow_mut();
            sched.in_flight = sched.in_flight.saturating_sub(1);
            !sched.queue.is_empty() && sched.in_flight < MAX_CONCURRENT_MARKDOWN_PREPS
        });
        if should_drain {
            drain_markdown_preps();
        }
    }
}

#[derive(Default)]
struct MarkdownPrepScheduler {
    in_flight: usize,
    queue: VecDeque<MarkdownPrepTask>,
}

thread_local! {
    static MARKDOWN_PREPS: RefCell<MarkdownPrepScheduler> =
        RefCell::new(MarkdownPrepScheduler::default());
}

fn enqueue_markdown_prep(low_priority: bool, task: MarkdownPrepTask) {
    MARKDOWN_PREPS.with(|cell| {
        let mut sched = cell.borrow_mut();
        if low_priority {
            sched.queue.push_back(task);
        } else {
            sched.queue.push_front(task);
        }
    });
    drain_markdown_preps();
}

fn drain_markdown_preps() {
    loop {
        let next = MARKDOWN_PREPS.with(|cell| {
            let mut sched = cell.borrow_mut();
            if sched.in_flight >= MAX_CONCURRENT_MARKDOWN_PREPS {
                return None;
            }
            let task = sched.queue.pop_front()?;
            sched.in_flight += 1;
            Some(task)
        });
        let Some(task) = next else {
            break;
        };
        task(MarkdownPrepPermit);
    }
}

/// Linkify plain text with zero main-thread filesystem `stat`: confident paths link immediately,
/// and ambiguous candidates are verified off-thread with generation guarding.
fn apply_linkified_text(
    label: &gtk4::Label,
    text: &str,
    cwd: &Path,
    dark: bool,
    gen_slot: &Rc<Cell<u64>>,
    cached_paths: &Rc<RefCell<Vec<location::DetectedPath>>>,
) {
    let generation = gen_slot.get().wrapping_add(1);
    gen_slot.set(generation);
    if text.len() > TOOL_OUTPUT_LINKIFY_MAX_BYTES {
        cached_paths.borrow_mut().clear();
        label.set_markup(&glib::markup_escape_text(text));
        return;
    }
    let candidates = location::find_path_candidates(text);
    let has_ambiguous = candidates.iter().any(|c| c.probe_path.is_some());
    let confident = location::confident_paths_from_candidates(&candidates);
    let markup = location::linkify_detected_paths(text, &confident, &link_foreground(dark));
    *cached_paths.borrow_mut() = confident.clone();
    label.set_markup(&markup);

    if !has_ambiguous {
        return;
    }
    let weak_label = label.downgrade();
    let gen_ref = gen_slot.clone();
    let paths_ref = cached_paths.clone();
    let owned_text = text.to_owned();
    let cwd = cwd.to_path_buf();
    glib::MainContext::default().spawn_local(async move {
        let verified = gio::spawn_blocking(move || {
            location::verify_path_candidates(
                candidates,
                Some(&cwd),
                location::DEFAULT_MAX_STAT_PROBES,
            )
        })
        .await
        .unwrap_or_default();
        if gen_ref.get() != generation {
            return;
        }
        let Some(label) = weak_label.upgrade() else {
            return;
        };
        if verified != confident {
            let fg = link_foreground(adw::StyleManager::default().is_dark());
            let updated = location::linkify_detected_paths(&owned_text, &verified, &fg);
            *paths_ref.borrow_mut() = verified;
            label.set_markup(&updated);
        }
    });
}

fn retheme_linkified_label(
    label: &gtk4::Label,
    text: &str,
    dark: bool,
    cached_paths: &[location::DetectedPath],
) {
    if text.len() > TOOL_OUTPUT_LINKIFY_MAX_BYTES || cached_paths.is_empty() {
        return;
    }
    let markup = location::linkify_detected_paths(text, cached_paths, &link_foreground(dark));
    label.set_markup(&markup);
}

/// Truncate oversized tool output to a bounded UTF-8-safe preview (`<= 16 KiB` and `<= 200` lines).
pub fn truncate_tool_output_preview(raw: &str) -> (String, bool) {
    if raw.len() <= TOOL_OUTPUT_PREVIEW_BYTES {
        let line_count = raw.lines().count();
        if line_count <= TOOL_OUTPUT_PREVIEW_LINES {
            return (raw.to_owned(), false);
        }
    }
    let mut byte_end = 0usize;
    for (lines, segment) in raw.split_inclusive('\n').enumerate() {
        if lines >= TOOL_OUTPUT_PREVIEW_LINES {
            break;
        }
        if byte_end + segment.len() > TOOL_OUTPUT_PREVIEW_BYTES {
            let remaining = TOOL_OUTPUT_PREVIEW_BYTES.saturating_sub(byte_end);
            let mut safe = remaining;
            while safe > 0 && !raw.is_char_boundary(byte_end + safe) {
                safe -= 1;
            }
            byte_end += safe;
            break;
        }
        byte_end += segment.len();
    }
    let preview = raw[..byte_end].trim_end_matches('\n').to_owned();
    (preview, byte_end < raw.len())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolStatusTone {
    Neutral,
    Running,
    Error,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolStatusDisplay {
    pub label: String,
    pub tone: ToolStatusTone,
    pub raw_status: String,
}

impl ToolStatusTone {
    fn css_class(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Running => "running",
            Self::Error => "error",
        }
    }

    fn dot_class(self) -> &'static str {
        match self {
            Self::Neutral => "completed",
            Self::Running => "running",
            Self::Error => "failed",
        }
    }
}

pub fn localize_tool_status(raw: &str) -> ToolStatusDisplay {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (label, tone) = match lower.as_str() {
        "completed" | "done" | "succeeded" | "success" | "ok" => (
            text(Key::CompletedLabel).to_owned(),
            ToolStatusTone::Neutral,
        ),
        "in_progress" | "inprogress" | "running" | "working" => {
            (text(Key::RunningLabel).to_owned(), ToolStatusTone::Running)
        }
        "pending" => (text(Key::PendingLabel).to_owned(), ToolStatusTone::Running),
        "failed" | "error" => (
            text(Key::ChatTurnFailedLabel).to_owned(),
            ToolStatusTone::Error,
        ),
        "declined" | "rejected" | "denied" => (
            text(Key::ChatApprovalDeniedLabel).to_owned(),
            ToolStatusTone::Error,
        ),
        "aborted" | "cancelled" | "canceled" => (
            text(Key::ChatTurnCancelledLabel).to_owned(),
            ToolStatusTone::Error,
        ),
        "timeout" | "timed_out" | "timedout" => (
            text(Key::StatusTimedOutLabel).to_owned(),
            ToolStatusTone::Error,
        ),
        "expired" => (
            text(Key::ChatApprovalExpiredLabel).to_owned(),
            ToolStatusTone::Error,
        ),
        _ => (trimmed.to_owned(), ToolStatusTone::Neutral),
    };
    ToolStatusDisplay {
        label,
        tone,
        raw_status: trimmed.to_owned(),
    }
}

pub fn format_tool_output(content: &[String], structured_content: &[StructuredContent]) -> String {
    let mut seen = BTreeSet::new();
    let mut parts = Vec::new();
    for item in content {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            parts.push(trimmed.to_owned());
        }
    }
    for item in structured_content {
        let trimmed = item.0.trim();
        if trimmed.is_empty() {
            continue;
        }
        let formatted = if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Some(s) = value.as_str() {
                s.trim().to_owned()
            } else if let Some(text) = value.get("text").and_then(|v| v.as_str()) {
                text.trim().to_owned()
            } else if let Ok(pretty) = serde_json::to_string_pretty(&value) {
                pretty
            } else {
                trimmed.to_owned()
            }
        } else {
            trimmed.to_owned()
        };
        if !formatted.is_empty() && seen.insert(formatted.clone()) {
            parts.push(formatted);
        }
    }
    parts.join("\n")
}

fn nonblank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn resolve_tool_title(title: Option<&str>, kind: Option<&str>) -> String {
    nonblank(title)
        .or_else(|| nonblank(kind))
        .map(str::to_owned)
        .unwrap_or_else(|| text(Key::ChatToolLabel).to_owned())
}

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

struct OpenCodeFence<'a> {
    fence_char: char,
    fence_len: usize,
    info_start: usize,
    info_end: usize,
    lang: &'a str,
}

fn is_diagram_fence_language(lang: &str) -> bool {
    matches!(
        lang.to_ascii_lowercase().as_str(),
        "mermaid" | "mmd" | "dot" | "graphviz" | "d2" | "plantuml" | "puml"
    )
}

fn find_unclosed_code_fence(markdown: &str) -> Option<OpenCodeFence<'_>> {
    let mut open: Option<OpenCodeFence<'_>> = None;
    let mut offset = 0usize;
    for segment in markdown.split_inclusive('\n') {
        let line = segment.trim_end_matches(['\r', '\n']);
        let line_start = offset;
        let line_end = line_start + line.len();
        offset += segment.len();

        let indent = line.bytes().take_while(|b| *b == b' ').count();
        if indent > 3 {
            continue;
        }
        let rest = &line[indent..];
        let first = rest.chars().next();
        if let Some(active) = &open {
            if first == Some(active.fence_char) {
                let run = rest.chars().take_while(|c| *c == active.fence_char).count();
                if run >= active.fence_len && rest[run..].trim().is_empty() {
                    open = None;
                }
            }
        } else if matches!(first, Some('`' | '~')) {
            let fence_char = first.unwrap();
            let run = rest.chars().take_while(|c| *c == fence_char).count();
            if run >= 3 {
                let info = &rest[run..];
                if fence_char == '`' && info.contains('`') {
                    continue;
                }
                let lang = info
                    .split(|ch: char| ch.is_whitespace() || ch == ',')
                    .next()
                    .map(str::trim)
                    .unwrap_or("");
                open = Some(OpenCodeFence {
                    fence_char,
                    fence_len: run,
                    info_start: line_start + indent + run,
                    info_end: line_end,
                    lang,
                });
            }
        }
    }
    open
}

pub(crate) fn streaming_markdown_source(raw: &str) -> String {
    let Some(open) = find_unclosed_code_fence(raw) else {
        return raw.to_owned();
    };
    let closing: String = std::iter::repeat_n(open.fence_char, open.fence_len).collect();
    let needs_newline = !raw.ends_with('\n');
    let mut out = String::with_capacity(raw.len() + open.fence_len + 2);
    if is_diagram_fence_language(open.lang) {
        out.push_str(&raw[..open.info_start]);
        out.push_str(&raw[open.info_end..]);
    } else {
        out.push_str(raw);
    }
    if needs_newline {
        out.push('\n');
    }
    out.push_str(&closing);
    out
}

fn is_list_marker_line(rest: &str) -> bool {
    if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        return true;
    }
    let bytes = rest.as_bytes();
    let mut digits = 0usize;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    digits > 0
        && digits <= 9
        && bytes.get(digits).is_some_and(|b| matches!(b, b'.' | b')'))
        && bytes
            .get(digits + 1)
            .is_none_or(|b| matches!(b, b' ' | b'\t'))
}

fn is_top_level_block_starter(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with('#')
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || trimmed.starts_with('>')
        || trimmed.starts_with('|')
        || is_list_marker_line(trimmed)
}

/// Split streaming Markdown into `(frozen_closed_prefix, active_trailing_tail)`.
/// Only complete top-level blocks closed before a subsequent block are frozen so their GTK
/// widgets remain mounted and never lose selection on subsequent streaming deltas.
pub(crate) fn split_stable_markdown_prefix(raw: &str) -> (&str, &str) {
    if raw.is_empty() {
        return ("", "");
    }
    let mut offset = 0usize;
    let mut in_frontmatter = false;
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_quote_or_list = false;
    let mut last_blank_end: Option<usize> = None;
    let mut just_closed_fence_end: Option<usize> = None;
    let mut stable_end = 0usize;

    for (idx, segment) in raw.split_inclusive('\n').enumerate() {
        let complete = segment.ends_with('\n');
        let line = segment.trim_end_matches(['\r', '\n']);
        let line_end = offset + segment.len();
        offset = line_end;

        if idx == 0 && (line == "---" || line == "+++") {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if complete && (line == "---" || line == "..." || line == "+++") {
                in_frontmatter = false;
                stable_end = line_end;
            }
            continue;
        }

        let indent = line.bytes().take_while(|b| *b == b' ').count();
        let rest = &line[indent..];
        let first = rest.chars().next();

        if let Some((fence_char, fence_len)) = in_fence {
            if complete && indent <= 3 && first == Some(fence_char) {
                let run = rest.chars().take_while(|c| *c == fence_char).count();
                if run >= fence_len && rest[run..].trim().is_empty() {
                    in_fence = None;
                    in_quote_or_list = false;
                    just_closed_fence_end = Some(line_end);
                }
            }
            continue;
        }

        if line.trim().is_empty() {
            if complete {
                last_blank_end = Some(line_end);
                just_closed_fence_end = None;
            }
            continue;
        }

        let is_continuation =
            line.starts_with([' ', '\t']) || rest.starts_with('>') || is_list_marker_line(rest);

        if let Some(blank_end) = last_blank_end.take() {
            if !in_quote_or_list || !is_continuation {
                stable_end = blank_end;
                in_quote_or_list = false;
            }
        } else if let Some(closed_end) = just_closed_fence_end.take()
            && is_top_level_block_starter(line)
        {
            stable_end = closed_end;
            in_quote_or_list = false;
        }

        if indent <= 3 && matches!(first, Some('`' | '~')) {
            let fence_char = first.unwrap();
            let run = rest.chars().take_while(|c| *c == fence_char).count();
            if run >= 3 && (fence_char != '`' || !rest[run..].contains('`')) {
                in_fence = Some((fence_char, run));
                in_quote_or_list = false;
                continue;
            }
        }

        if rest.starts_with('>') || is_list_marker_line(rest) {
            in_quote_or_list = true;
        } else if !is_continuation {
            in_quote_or_list = false;
        }
    }

    (&raw[..stable_end], &raw[stable_end..])
}

fn has_reference_link_def(raw: &str) -> bool {
    let mut in_fence: Option<(char, usize)> = None;
    for line in raw.lines() {
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        let rest = &line[indent..];
        let first = rest.chars().next();
        if let Some((fence_char, fence_len)) = in_fence {
            if indent <= 3 && first == Some(fence_char) {
                let run = rest.chars().take_while(|c| *c == fence_char).count();
                if run >= fence_len && rest[run..].trim().is_empty() {
                    in_fence = None;
                }
            }
            continue;
        }
        if indent <= 3 && matches!(first, Some('`' | '~')) {
            let fence_char = first.unwrap();
            let run = rest.chars().take_while(|c| *c == fence_char).count();
            if run >= 3 && (fence_char != '`' || !rest[run..].contains('`')) {
                in_fence = Some((fence_char, run));
                continue;
            }
        }
        if indent <= 3
            && rest.starts_with('[')
            && let Some(pos) = rest.find("]:")
            && pos > 1
        {
            return true;
        }
    }
    false
}

pub struct UserBubble {
    pub widget: gtk4::Box,
    label: gtk4::Label,
    raw: String,
    cached_paths: Rc<RefCell<Vec<location::DetectedPath>>>,
    _link_gen: Rc<Cell<u64>>,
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
        let cached_paths = Rc::new(RefCell::new(Vec::new()));
        let link_gen = Rc::new(Cell::new(0u64));
        apply_linkified_text(&label, content, &cwd, dark, &link_gen, &cached_paths);
        label.set_wrap(true);
        label.set_wrap_mode(pango::WrapMode::WordChar);
        label.set_xalign(0.0);
        crate::selection::enable_exclusive_selection(&label);
        label.set_vexpand(false);
        connect_path_links(&label, cwd, home, on_open);

        bubble.append(&label);
        row.append(&bubble);

        Self {
            widget: row,
            label,
            raw: content.to_owned(),
            cached_paths,
            _link_gen: link_gen,
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        let cached = self.cached_paths.borrow();
        retheme_linkified_label(&self.label, &self.raw, dark, &cached);
    }
}

pub struct GovernanceCard {
    pub widget: gtk4::Box,
    body_label: gtk4::Label,
    raw: String,
    cached_paths: Rc<RefCell<Vec<location::DetectedPath>>>,
    _link_gen: Rc<Cell<u64>>,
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
        let cached_paths = Rc::new(RefCell::new(Vec::new()));
        let link_gen = Rc::new(Cell::new(0u64));
        apply_linkified_text(&body_label, content, &cwd, dark, &link_gen, &cached_paths);
        body_label.set_wrap(true);
        body_label.set_wrap_mode(pango::WrapMode::WordChar);
        body_label.set_xalign(0.0);
        crate::selection::enable_exclusive_selection(&body_label);
        body_label.set_vexpand(false);
        connect_path_links(&body_label, cwd, home, on_open);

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
            cached_paths,
            _link_gen: link_gen,
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        let cached = self.cached_paths.borrow();
        retheme_linkified_label(&self.body_label, &self.raw, dark, &cached);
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

pub struct PlanChecklistBar {
    pub widget: gtk4::Box,
    #[cfg(test)]
    toggle: gtk4::Button,
    chevron: gtk4::Image,
    count_label: gtk4::Label,
    current_label: gtk4::Label,
    revealer: gtk4::Revealer,
    explanation_label: gtk4::Label,
    steps_box: gtk4::Box,
    steps_scroll: gtk4::ScrolledWindow,
    entry_count: Cell<usize>,
    #[cfg(test)]
    step_texts: RefCell<Vec<String>>,
}

impl PlanChecklistBar {
    pub fn new() -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        widget.add_css_class("chat-plan-bar");
        widget.set_hexpand(true);
        widget.set_vexpand(false);
        widget.set_visible(false);

        let toggle = gtk4::Button::new();
        toggle.add_css_class("flat");
        toggle.add_css_class("chat-plan-toggle");
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        head.set_hexpand(true);

        let chevron = gtk4::Image::from_icon_name("pan-end-symbolic");
        chevron.add_css_class("chat-step-chevron");
        chevron.set_valign(gtk4::Align::Center);

        let icon = gtk4::Image::from_icon_name("view-list-symbolic");
        icon.set_pixel_size(14);
        icon.add_css_class("chat-plan-icon");
        icon.set_valign(gtk4::Align::Center);

        let title = gtk4::Label::new(Some(text(Key::ChatPlanTitle)));
        title.add_css_class("chat-plan-title");
        title.set_valign(gtk4::Align::Center);

        let count_label = gtk4::Label::new(None);
        count_label.add_css_class("chat-plan-count");
        count_label.add_css_class("numeric");
        count_label.set_valign(gtk4::Align::Center);

        let current_label = gtk4::Label::new(None);
        current_label.add_css_class("chat-plan-current");
        current_label.set_xalign(0.0);
        current_label.set_hexpand(true);
        current_label.set_single_line_mode(true);
        current_label.set_ellipsize(pango::EllipsizeMode::End);
        current_label.set_valign(gtk4::Align::Center);
        current_label.set_visible(false);

        head.append(&chevron);
        head.append(&icon);
        head.append(&title);
        head.append(&count_label);
        head.append(&current_label);
        toggle.set_child(Some(&head));
        widget.append(&toggle);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(140)
            .reveal_child(false)
            .build();

        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        body.add_css_class("chat-plan-body");

        let explanation_label = gtk4::Label::new(None);
        explanation_label.add_css_class("chat-plan-explanation");
        explanation_label.set_xalign(0.0);
        explanation_label.set_wrap(true);
        explanation_label.set_wrap_mode(pango::WrapMode::WordChar);
        explanation_label.set_visible(false);
        body.append(&explanation_label);

        let steps_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        steps_box.add_css_class("chat-plan-steps");
        let steps_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(150)
            .propagate_natural_height(true)
            .hexpand(true)
            .child(&steps_box)
            .build();
        steps_scroll.add_css_class("chat-plan-scroll");
        body.append(&steps_scroll);

        revealer.set_child(Some(&body));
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
            #[cfg(test)]
            toggle,
            chevron,
            count_label,
            current_label,
            revealer,
            explanation_label,
            steps_box,
            steps_scroll,
            entry_count: Cell::new(0),
            #[cfg(test)]
            step_texts: RefCell::new(Vec::new()),
        })
    }

    pub fn update(&self, explanation: Option<&str>, entries: &[PlanEntry]) {
        if entries.is_empty() {
            self.clear();
            return;
        }
        let completed = entries
            .iter()
            .filter(|entry| entry.status == PlanEntryStatus::Completed)
            .count();
        self.count_label
            .set_text(&format!("{completed}/{}", entries.len()));

        if let Some(current) = entries
            .iter()
            .find(|entry| entry.status == PlanEntryStatus::InProgress)
        {
            self.current_label
                .set_text(&format!("· {}", current.content.trim()));
            self.current_label
                .set_tooltip_text(Some(current.content.trim()));
            self.current_label.set_visible(true);
        } else {
            self.current_label.set_text("");
            self.current_label.set_visible(false);
        }

        if let Some(expl) = nonblank(explanation) {
            self.explanation_label.set_text(expl);
            self.explanation_label.set_visible(true);
        } else {
            self.explanation_label.set_text("");
            self.explanation_label.set_visible(false);
        }

        clear(&self.steps_box);
        #[cfg(test)]
        let mut texts = Vec::with_capacity(entries.len());
        for entry in entries {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            row.add_css_class("chat-plan-step");
            let (icon_name, status_key, tone_class) = plan_status_presentation(entry.status);
            let status_icon = gtk4::Image::from_icon_name(icon_name);
            status_icon.set_pixel_size(13);
            status_icon.add_css_class("chat-plan-step-icon");
            status_icon.add_css_class(tone_class);
            status_icon.set_valign(gtk4::Align::Start);
            status_icon.set_margin_top(2);
            status_icon.set_tooltip_text(Some(text(status_key)));
            status_icon.update_property(&[gtk4::accessible::Property::Label(text(status_key))]);
            row.append(&status_icon);

            let content = gtk4::Label::new(Some(&entry.content));
            content.add_css_class("chat-plan-step-text");
            if entry.status == PlanEntryStatus::Completed {
                content.add_css_class("completed");
            }
            content.set_xalign(0.0);
            content.set_hexpand(true);
            content.set_wrap(true);
            content.set_wrap_mode(pango::WrapMode::WordChar);
            row.append(&content);

            self.steps_box.append(&row);
            #[cfg(test)]
            texts.push(entry.content.clone());
        }
        #[cfg(test)]
        {
            *self.step_texts.borrow_mut() = texts;
        }
        self.entry_count.set(entries.len());
        self.steps_scroll.set_visible(true);
        self.widget.set_visible(true);
    }

    pub fn clear(&self) {
        clear(&self.steps_box);
        #[cfg(test)]
        self.step_texts.borrow_mut().clear();
        self.entry_count.set(0);
        self.count_label.set_text("");
        self.current_label.set_text("");
        self.current_label.set_visible(false);
        self.explanation_label.set_text("");
        self.explanation_label.set_visible(false);
        self.revealer.set_reveal_child(false);
        self.chevron.set_icon_name(Some("pan-end-symbolic"));
        self.widget.set_visible(false);
    }

    #[cfg(test)]
    pub fn is_visible(&self) -> bool {
        self.widget.is_visible()
    }

    #[cfg(test)]
    pub fn is_expanded(&self) -> bool {
        self.revealer.reveals_child()
    }

    #[cfg(test)]
    pub fn toggle_button(&self) -> &gtk4::Button {
        &self.toggle
    }

    #[cfg(test)]
    pub fn count_text(&self) -> String {
        self.count_label.text().to_string()
    }

    #[cfg(test)]
    pub fn current_step_text(&self) -> String {
        self.current_label.text().to_string()
    }

    #[cfg(test)]
    pub fn explanation_text(&self) -> String {
        self.explanation_label.text().to_string()
    }

    #[cfg(test)]
    pub fn step_count(&self) -> usize {
        self.entry_count.get()
    }

    #[cfg(test)]
    pub fn step_texts(&self) -> Vec<String> {
        self.step_texts.borrow().clone()
    }
}

fn plan_status_presentation(status: PlanEntryStatus) -> (&'static str, Key, &'static str) {
    match status {
        PlanEntryStatus::Pending => ("media-record-symbolic", Key::PendingLabel, "plan-pending"),
        PlanEntryStatus::InProgress => (
            "radio-checked-symbolic",
            Key::RunningLabel,
            "plan-in-progress",
        ),
        PlanEntryStatus::Completed => (
            "object-select-symbolic",
            Key::CompletedLabel,
            "plan-completed",
        ),
        PlanEntryStatus::Skipped => (
            "list-remove-symbolic",
            Key::StatusSkippedLabel,
            "plan-skipped",
        ),
        PlanEntryStatus::Failed => (
            "dialog-error-symbolic",
            Key::ChatTurnFailedLabel,
            "plan-failed",
        ),
    }
}

pub struct ThoughtRow {
    pub widget: gtk4::Box,
    body_label: gtk4::Label,
    raw: RefCell<String>,
    dirty: Cell<bool>,
    flush_timer: RefCell<Option<glib::SourceId>>,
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
        crate::selection::enable_exclusive_selection(&body_label);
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

        let row = Rc::new(Self {
            widget,
            body_label,
            raw: RefCell::new(String::new()),
            dirty: Cell::new(false),
            flush_timer: RefCell::new(None),
        });
        row.widget.connect_destroy(glib::clone!(
            #[weak]
            row,
            move |_| row.teardown()
        ));
        row
    }

    pub fn append_delta(self: &Rc<Self>, delta: &str) {
        if delta.is_empty() {
            return;
        }
        {
            let mut raw = self.raw.borrow_mut();
            raw.push_str(delta);
        }
        self.dirty.set(true);
        if self.flush_timer.borrow().is_some() {
            return;
        }
        let source = glib::timeout_add_local_once(
            Duration::from_millis(THOUGHT_STREAM_THROTTLE_MS),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.flush_timer.borrow_mut().take();
                    this.flush_now();
                }
            ),
        );
        *self.flush_timer.borrow_mut() = Some(source);
    }

    pub fn flush_now(&self) {
        if let Some(timer) = self.flush_timer.borrow_mut().take() {
            timer.remove();
        }
        if !self.dirty.replace(false) {
            return;
        }
        let text = self.raw.borrow().clone();
        self.body_label.set_text(&text);
    }

    pub fn teardown(&self) {
        if let Some(timer) = self.flush_timer.borrow_mut().take() {
            timer.remove();
        }
    }

    pub fn raw_text(&self) -> String {
        self.raw.borrow().clone()
    }
}

pub struct ToolRow {
    pub widget: gtk4::Box,
    status_dot: gtk4::Box,
    title_label: gtk4::Label,
    status_label: gtk4::Label,
    output_label: gtk4::Label,
    output_scroll: gtk4::ScrolledWindow,
    expand_output_btn: gtk4::Button,
    title: RefCell<Option<String>>,
    kind: RefCell<Option<String>>,
    status: RefCell<Option<String>>,
    raw_output: RefCell<String>,
    preview_output: RefCell<String>,
    output_truncated: Cell<bool>,
    output_expanded: Cell<bool>,
    cached_paths: Rc<RefCell<Vec<location::DetectedPath>>>,
    link_gen: Rc<Cell<u64>>,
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

        let status_label = gtk4::Label::new(None);
        status_label.add_css_class("chat-tool-status");
        status_label.set_valign(gtk4::Align::Center);
        status_label.set_single_line_mode(true);
        status_label.set_visible(false);

        head.append(&chevron);
        head.append(&status_dot);
        head.append(&title_label);
        head.append(&status_label);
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
        crate::selection::enable_exclusive_selection(&output_label);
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
        let expand_output_btn = gtk4::Button::with_label(text(Key::ChatDetailsLabel));
        expand_output_btn.add_css_class("flat");
        expand_output_btn.add_css_class("chat-gov-toggle");
        expand_output_btn.set_halign(gtk4::Align::Start);
        expand_output_btn.set_visible(false);
        let output_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        output_wrap.append(&output_scroll);
        output_wrap.append(&expand_output_btn);
        revealer.set_child(Some(&output_wrap));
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
            status_label,
            output_label,
            output_scroll,
            expand_output_btn: expand_output_btn.clone(),
            title: RefCell::new(None),
            kind: RefCell::new(None),
            status: RefCell::new(None),
            raw_output: RefCell::new(String::new()),
            preview_output: RefCell::new(String::new()),
            output_truncated: Cell::new(false),
            output_expanded: Cell::new(false),
            cached_paths: Rc::new(RefCell::new(Vec::new())),
            link_gen: Rc::new(Cell::new(0u64)),
            cwd,
            dark: Cell::new(dark),
        });
        expand_output_btn.connect_clicked(glib::clone!(
            #[weak]
            row,
            move |_| {
                let next = !row.output_expanded.get();
                row.output_expanded.set(next);
                row.expand_output_btn.set_label(text(if next {
                    Key::ChatHideDetailsLabel
                } else {
                    Key::ChatDetailsLabel
                }));
                row.refresh_output_markup();
            }
        ));
        row.apply_update(update);
        row
    }

    pub fn apply_update(&self, update: &ToolUpdate) {
        if let Some(title) = nonblank(update.title.as_deref()) {
            *self.title.borrow_mut() = Some(title.to_owned());
        }
        if let Some(kind) = nonblank(update.kind.as_deref()) {
            *self.kind.borrow_mut() = Some(kind.to_owned());
        }
        let display_title = self.display_title();
        self.title_label.set_text(&display_title);
        self.title_label.set_tooltip_text(Some(&display_title));

        if let Some(status) = nonblank(update.status.as_deref()) {
            *self.status.borrow_mut() = Some(status.to_owned());
        }

        self.status_dot.remove_css_class("running");
        self.status_dot.remove_css_class("completed");
        self.status_dot.remove_css_class("failed");
        self.status_label.remove_css_class("neutral");
        self.status_label.remove_css_class("running");
        self.status_label.remove_css_class("error");
        let localized = self.status.borrow().as_deref().map(localize_tool_status);
        if let Some(localized) = localized {
            self.status_dot.add_css_class(localized.tone.dot_class());
            self.status_label.set_text(&localized.label);
            self.status_label
                .set_tooltip_text(Some(&localized.raw_status));
            self.status_label.add_css_class(localized.tone.css_class());
            self.status_label.set_visible(true);
        } else {
            self.status_dot.add_css_class("running");
            self.status_label.set_visible(false);
        }

        let formatted = format_tool_output(&update.content, &update.structured_content);
        if !formatted.is_empty() {
            let (preview, truncated) = truncate_tool_output_preview(&formatted);
            *self.raw_output.borrow_mut() = formatted;
            *self.preview_output.borrow_mut() = preview;
            self.output_truncated.set(truncated);
            self.expand_output_btn.set_visible(truncated);
            self.expand_output_btn
                .set_label(text(if self.output_expanded.get() {
                    Key::ChatHideDetailsLabel
                } else {
                    Key::ChatDetailsLabel
                }));
            self.refresh_output_markup();
            self.output_scroll.set_visible(true);
        }
    }

    pub fn display_title(&self) -> String {
        let title = self.title.borrow();
        let kind = self.kind.borrow();
        resolve_tool_title(title.as_deref(), kind.as_deref())
    }

    pub fn snapshot(&self) -> TranscriptTool {
        let output = self.raw_output.borrow();
        TranscriptTool {
            title: self.title.borrow().clone(),
            kind: self.kind.borrow().clone(),
            status: self.status.borrow().clone(),
            output: (!output.is_empty()).then(|| output.clone()),
            subagent: None,
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        self.dark.set(dark);
        let displayed = self.displayed_output_text();
        if !displayed.is_empty() {
            let cached = self.cached_paths.borrow();
            retheme_linkified_label(&self.output_label, &displayed, dark, &cached);
        }
    }

    fn displayed_output_text(&self) -> String {
        if self.output_truncated.get() && !self.output_expanded.get() {
            self.preview_output.borrow().clone()
        } else {
            self.raw_output.borrow().clone()
        }
    }

    fn refresh_output_markup(&self) {
        let displayed = self.displayed_output_text();
        apply_linkified_text(
            &self.output_label,
            &displayed,
            &self.cwd,
            self.dark.get(),
            &self.link_gen,
            &self.cached_paths,
        );
    }

    #[cfg(test)]
    pub fn is_output_truncated(&self) -> bool {
        self.output_truncated.get()
    }

    #[cfg(test)]
    pub fn is_output_expanded(&self) -> bool {
        self.output_expanded.get()
    }

    #[cfg(test)]
    pub fn expand_output_button(&self) -> &gtk4::Button {
        &self.expand_output_btn
    }

    #[cfg(test)]
    pub fn displayed_output_len(&self) -> usize {
        self.output_label.text().len()
    }
}

pub struct SubagentCard {
    pub widget: gtk4::Box,
    item_id: ItemId,
    #[cfg(test)]
    toggle: gtk4::Button,
    title_label: gtk4::Label,
    tags_box: gtk4::Box,
    status_label: gtk4::Label,
    #[cfg(test)]
    revealer: gtk4::Revealer,
    prompt_section: gtk4::Box,
    prompt_label: gtk4::Label,
    output_section: gtk4::Box,
    output_label: gtk4::Label,
    tool_title: RefCell<Option<String>>,
    tool_kind: RefCell<Option<String>>,
    tool_status: RefCell<Option<String>>,
    raw_output: RefCell<String>,
    subagent: RefCell<SubagentInfo>,
    prompt_paths: Rc<RefCell<Vec<location::DetectedPath>>>,
    prompt_link_gen: Rc<Cell<u64>>,
    output_paths: Rc<RefCell<Vec<location::DetectedPath>>>,
    output_link_gen: Rc<Cell<u64>>,
    cwd: PathBuf,
    dark: Cell<bool>,
}

impl SubagentCard {
    pub fn new(
        item_id: ItemId,
        tool: TranscriptTool,
        subagent: SubagentInfo,
        cwd: PathBuf,
        home: PathBuf,
        dark: bool,
        on_open: OpenLocationCallback,
    ) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        widget.add_css_class("chat-subagent-card");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let toggle = gtk4::Button::new();
        toggle.add_css_class("flat");
        toggle.add_css_class("chat-subagent-toggle");
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        head.set_hexpand(true);

        let icon = gtk4::Image::from_icon_name("system-users-symbolic");
        icon.set_pixel_size(14);
        icon.add_css_class("chat-subagent-icon");
        icon.set_valign(gtk4::Align::Center);
        head.append(&icon);

        let title_label = gtk4::Label::new(Some(text(Key::ChatSubagentLabel)));
        title_label.add_css_class("chat-subagent-title");
        title_label.set_xalign(0.0);
        title_label.set_single_line_mode(true);
        title_label.set_ellipsize(pango::EllipsizeMode::End);
        title_label.set_valign(gtk4::Align::Center);
        head.append(&title_label);

        let tags_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        tags_box.add_css_class("chat-subagent-tags");
        tags_box.set_valign(gtk4::Align::Center);
        head.append(&tags_box);

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        head.append(&spacer);

        let status_label = gtk4::Label::new(None);
        status_label.add_css_class("chat-tool-status");
        status_label.set_single_line_mode(true);
        status_label.set_valign(gtk4::Align::Center);
        status_label.set_visible(false);
        head.append(&status_label);

        let chevron = gtk4::Image::from_icon_name("pan-end-symbolic");
        chevron.add_css_class("chat-step-chevron");
        chevron.set_valign(gtk4::Align::Center);
        head.append(&chevron);

        toggle.set_child(Some(&head));
        widget.append(&toggle);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(130)
            .reveal_child(false)
            .build();

        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        body.add_css_class("chat-subagent-body");

        let prompt_section = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        let prompt_heading = gtk4::Label::new(Some(text(Key::ChatSubagentTaskLabel)));
        prompt_heading.add_css_class("chat-subagent-section");
        prompt_heading.set_xalign(0.0);
        prompt_section.append(&prompt_heading);

        let prompt_label = gtk4::Label::new(None);
        prompt_label.add_css_class("chat-subagent-text");
        prompt_label.set_use_markup(true);
        prompt_label.set_wrap(true);
        prompt_label.set_wrap_mode(pango::WrapMode::WordChar);
        prompt_label.set_xalign(0.0);
        prompt_label.set_yalign(0.0);
        crate::selection::enable_exclusive_selection(&prompt_label);
        connect_path_links(&prompt_label, cwd.clone(), home.clone(), on_open.clone());
        let prompt_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(120)
            .propagate_natural_height(true)
            .hexpand(true)
            .child(&prompt_label)
            .build();
        prompt_scroll.add_css_class("chat-tool-scroll");
        prompt_section.append(&prompt_scroll);
        prompt_section.set_visible(false);
        body.append(&prompt_section);

        let output_section = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        let output_heading = gtk4::Label::new(Some(text(Key::ChatSubagentOutputLabel)));
        output_heading.add_css_class("chat-subagent-section");
        output_heading.set_xalign(0.0);
        output_section.append(&output_heading);

        let output_label = gtk4::Label::new(None);
        output_label.add_css_class("chat-tool-output");
        output_label.set_use_markup(true);
        output_label.set_wrap(true);
        output_label.set_wrap_mode(pango::WrapMode::WordChar);
        output_label.set_xalign(0.0);
        output_label.set_yalign(0.0);
        crate::selection::enable_exclusive_selection(&output_label);
        connect_path_links(&output_label, cwd.clone(), home, on_open);
        let output_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(140)
            .propagate_natural_height(true)
            .hexpand(true)
            .child(&output_label)
            .build();
        output_scroll.add_css_class("chat-tool-scroll");
        output_section.append(&output_scroll);
        output_section.set_visible(false);
        body.append(&output_section);

        revealer.set_child(Some(&body));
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

        let card = Rc::new(Self {
            widget,
            item_id,
            #[cfg(test)]
            toggle,
            title_label,
            tags_box,
            status_label,
            #[cfg(test)]
            revealer,
            prompt_section,
            prompt_label,
            output_section,
            output_label,
            tool_title: RefCell::new(tool.title),
            tool_kind: RefCell::new(tool.kind),
            tool_status: RefCell::new(tool.status),
            raw_output: RefCell::new(tool.output.unwrap_or_default()),
            subagent: RefCell::new(subagent),
            prompt_paths: Rc::new(RefCell::new(Vec::new())),
            prompt_link_gen: Rc::new(Cell::new(0u64)),
            output_paths: Rc::new(RefCell::new(Vec::new())),
            output_link_gen: Rc::new(Cell::new(0u64)),
            cwd,
            dark: Cell::new(dark),
        });
        card.sync_ui();
        card
    }

    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    pub fn apply_update(&self, update: &ToolUpdate) {
        if let Some(title) = nonblank(update.title.as_deref()) {
            *self.tool_title.borrow_mut() = Some(title.to_owned());
        }
        if let Some(kind) = nonblank(update.kind.as_deref()) {
            *self.tool_kind.borrow_mut() = Some(kind.to_owned());
        }
        if let Some(status) = nonblank(update.status.as_deref()) {
            *self.tool_status.borrow_mut() = Some(status.to_owned());
        }
        let formatted = format_tool_output(&update.content, &update.structured_content);
        if !formatted.is_empty() {
            *self.raw_output.borrow_mut() = formatted;
        }
        {
            let mut meta = self.subagent.borrow_mut();
            if let Some(next) = &update.subagent {
                if !next.action.trim().is_empty() {
                    meta.action = next.action.clone();
                }
                if next.role.is_some() {
                    meta.role = next.role.clone();
                }
                if next.agent_type.is_some() {
                    meta.agent_type = next.agent_type.clone();
                }
                if next.agent_id.is_some() {
                    meta.agent_id = next.agent_id.clone();
                }
                if next.prompt.is_some() {
                    meta.prompt = next.prompt.clone();
                }
                if let Some(status) = next
                    .agent_status
                    .as_deref()
                    .or(update.status.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    meta.agent_status = Some(status.to_owned());
                }
            } else if let Some(status) = nonblank(update.status.as_deref()) {
                meta.agent_status = Some(status.to_owned());
            }
        }
        self.sync_ui();
    }

    pub fn apply_theme(&self, dark: bool) {
        self.dark.set(dark);
        let prompt = self.subagent.borrow().prompt.clone();
        if let Some(prompt) = nonblank(prompt.as_deref()) {
            let cached = self.prompt_paths.borrow();
            retheme_linkified_label(&self.prompt_label, prompt, dark, &cached);
        }
        let output = self.raw_output.borrow().clone();
        if !output.trim().is_empty() {
            let cached = self.output_paths.borrow();
            retheme_linkified_label(&self.output_label, &output, dark, &cached);
        }
    }

    pub fn snapshot(&self) -> TranscriptTool {
        let output = self.raw_output.borrow();
        TranscriptTool {
            title: self.tool_title.borrow().clone(),
            kind: self.tool_kind.borrow().clone(),
            status: self.tool_status.borrow().clone(),
            output: (!output.is_empty()).then(|| output.clone()),
            subagent: Some(self.subagent.borrow().clone()),
        }
    }

    fn sync_ui(&self) {
        let (display_title, tags, localized_status) = {
            let meta = self.subagent.borrow();
            let tool_title = self.tool_title.borrow();
            let tool_kind = self.tool_kind.borrow();
            let tool_status = self.tool_status.borrow();
            let display_title = nonblank(meta.role.as_deref())
                .or_else(|| nonblank(meta.agent_type.as_deref()))
                .or_else(|| nonblank(tool_title.as_deref()))
                .or_else(|| nonblank(tool_kind.as_deref()))
                .unwrap_or_else(|| text(Key::ChatSubagentLabel))
                .to_owned();
            let mut seen = BTreeSet::new();
            seen.insert(display_title.clone());
            let mut tags = Vec::new();
            for tag in [
                nonblank(meta.agent_type.as_deref()),
                nonblank(Some(meta.action.as_str())),
            ]
            .into_iter()
            .flatten()
            {
                if seen.insert(tag.to_owned()) {
                    tags.push(tag.to_owned());
                }
            }
            let localized_status = nonblank(meta.agent_status.as_deref())
                .or_else(|| nonblank(tool_status.as_deref()))
                .map(localize_tool_status);
            (display_title, tags, localized_status)
        };

        self.title_label.set_text(&display_title);
        self.title_label.set_tooltip_text(Some(&display_title));

        clear(&self.tags_box);
        for tag in tags {
            let chip = gtk4::Label::new(Some(&tag));
            chip.add_css_class("chat-subagent-tag");
            chip.set_single_line_mode(true);
            chip.set_valign(gtk4::Align::Center);
            self.tags_box.append(&chip);
        }

        self.status_label.remove_css_class("neutral");
        self.status_label.remove_css_class("running");
        self.status_label.remove_css_class("error");
        if let Some(localized) = localized_status {
            self.status_label.set_text(&localized.label);
            self.status_label
                .set_tooltip_text(Some(&localized.raw_status));
            self.status_label.add_css_class(localized.tone.css_class());
            self.status_label.set_visible(true);
        } else {
            self.status_label.set_visible(false);
        }
        self.refresh_linkified_details();
    }

    fn refresh_linkified_details(&self) {
        let dark = self.dark.get();
        let prompt_text = {
            let prompt = self.subagent.borrow().prompt.clone();
            nonblank(prompt.as_deref()).map(str::to_owned)
        };
        if let Some(prompt) = prompt_text {
            apply_linkified_text(
                &self.prompt_label,
                &prompt,
                &self.cwd,
                dark,
                &self.prompt_link_gen,
                &self.prompt_paths,
            );
            self.prompt_section.set_visible(true);
        } else {
            self.prompt_section.set_visible(false);
        }

        let output_text = self.raw_output.borrow().clone();
        if !output_text.trim().is_empty() {
            apply_linkified_text(
                &self.output_label,
                &output_text,
                &self.cwd,
                dark,
                &self.output_link_gen,
                &self.output_paths,
            );
            self.output_section.set_visible(true);
        } else {
            self.output_section.set_visible(false);
        }
    }

    #[cfg(test)]
    pub fn title_text(&self) -> String {
        self.title_label.text().to_string()
    }

    #[cfg(test)]
    pub fn status_text(&self) -> String {
        self.status_label.text().to_string()
    }

    #[cfg(test)]
    pub fn prompt_text(&self) -> String {
        self.subagent.borrow().prompt.clone().unwrap_or_default()
    }

    #[cfg(test)]
    pub fn output_text(&self) -> String {
        self.raw_output.borrow().clone()
    }

    #[cfg(test)]
    pub fn is_expanded(&self) -> bool {
        self.revealer.reveals_child()
    }

    #[cfg(test)]
    pub fn toggle_button(&self) -> &gtk4::Button {
        &self.toggle
    }
}

enum TraceStep {
    Thought { item: ItemId, row: Rc<ThoughtRow> },
    Tool { item: ItemId, row: Rc<ToolRow> },
}

impl TraceStep {
    fn title(&self) -> String {
        match self {
            Self::Thought { .. } => text(Key::ChatThoughtLabel).to_owned(),
            Self::Tool { row, .. } => row.display_title(),
        }
    }

    fn widget(&self) -> gtk4::Widget {
        match self {
            Self::Thought { row, .. } => row.widget.clone().upcast(),
            Self::Tool { row, .. } => row.widget.clone().upcast(),
        }
    }
}

pub struct TraceGroup {
    pub widget: gtk4::Box,
    toggle: gtk4::Button,
    chevron: gtk4::Image,
    summary_label: gtk4::Label,
    revealer: gtk4::Revealer,
    steps_box: gtk4::Box,
    steps: RefCell<Vec<TraceStep>>,
    user_toggled: Rc<Cell<bool>>,
    is_active: Cell<bool>,
}

impl TraceGroup {
    pub fn new() -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        widget.add_css_class("chat-trace-group");
        widget.add_css_class("single-step");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let toggle = gtk4::Button::new();
        toggle.add_css_class("flat");
        toggle.add_css_class("chat-trace-toggle");
        toggle.set_visible(false);
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let chevron = gtk4::Image::from_icon_name("pan-down-symbolic");
        chevron.add_css_class("chat-step-chevron");
        let summary_label = gtk4::Label::new(Some(text(Key::ChatTraceRunningLabel)));
        summary_label.add_css_class("chat-trace-summary");
        summary_label.set_xalign(0.0);
        summary_label.set_hexpand(true);
        summary_label.set_single_line_mode(true);
        summary_label.set_ellipsize(pango::EllipsizeMode::End);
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
            toggle,
            chevron,
            summary_label,
            revealer,
            steps_box,
            steps: RefCell::new(Vec::new()),
            user_toggled,
            is_active: Cell::new(true),
        })
    }

    pub fn is_active(&self) -> bool {
        self.is_active.get()
    }

    pub fn push_thought(&self, item: ItemId, delta: &str) {
        let existing_row = {
            let steps = self.steps.borrow();
            match steps.last() {
                Some(TraceStep::Thought {
                    item: existing,
                    row,
                }) if *existing == item => Some(row.clone()),
                _ => None,
            }
        };
        if let Some(row) = existing_row {
            row.append_delta(delta);
            self.refresh_chrome();
            return;
        }
        let row = ThoughtRow::new();
        row.append_delta(delta);
        let widget = row.widget.clone();
        self.steps
            .borrow_mut()
            .push(TraceStep::Thought { item, row });
        self.steps_box.append(&widget);
        self.refresh_chrome();
    }

    pub fn push_tool(
        &self,
        update: &ToolUpdate,
        cwd: &Path,
        home: &Path,
        dark: bool,
        on_open: &OpenLocationCallback,
    ) {
        let row = ToolRow::new(
            update,
            cwd.to_path_buf(),
            home.to_path_buf(),
            dark,
            on_open.clone(),
        );
        let widget = row.widget.clone();
        self.steps.borrow_mut().push(TraceStep::Tool {
            item: update.item,
            row,
        });
        self.steps_box.append(&widget);
        self.refresh_chrome();
    }

    pub fn update_tool_if_present(&self, update: &ToolUpdate) -> bool {
        let target = self.steps.borrow().iter().find_map(|step| match step {
            TraceStep::Tool { item, row } if *item == update.item => Some(row.clone()),
            _ => None,
        });
        if let Some(row) = target {
            row.apply_update(update);
            self.refresh_chrome();
            true
        } else {
            false
        }
    }

    pub fn contains_tool(&self, item_id: ItemId) -> bool {
        self.steps
            .borrow()
            .iter()
            .any(|step| matches!(step, TraceStep::Tool { item, .. } if *item == item_id))
    }

    fn take_steps_splitting_tool(
        &self,
        item_id: ItemId,
    ) -> Option<(Vec<TraceStep>, Rc<ToolRow>, Vec<TraceStep>)> {
        let (before, removed, after) = {
            let mut steps = self.steps.borrow_mut();
            let pos = steps.iter().position(
                |step| matches!(step, TraceStep::Tool { item, .. } if *item == item_id),
            )?;
            let mut after = steps.split_off(pos);
            let removed = after.remove(0);
            let before = std::mem::take(&mut *steps);
            (before, removed, after)
        };
        for step in before
            .iter()
            .chain(std::iter::once(&removed))
            .chain(after.iter())
        {
            let widget = step.widget();
            if widget.parent().as_ref() == Some(self.steps_box.upcast_ref()) {
                self.steps_box.remove(&widget);
            }
        }
        let TraceStep::Tool { row, .. } = removed else {
            return None;
        };
        Some((before, row, after))
    }

    fn from_steps(
        steps: Vec<TraceStep>,
        is_active: bool,
        expanded: bool,
        user_toggled: bool,
    ) -> Rc<Self> {
        let group = Self::new();
        group.is_active.set(is_active);
        group.user_toggled.set(user_toggled);
        for step in &steps {
            group.steps_box.append(&step.widget());
        }
        *group.steps.borrow_mut() = steps;
        let multi = group.steps.borrow().len() > 1;
        let effective_expanded = if multi { expanded } else { true };
        group.revealer.set_reveal_child(effective_expanded);
        group.chevron.set_icon_name(Some(if effective_expanded {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        }));
        group.refresh_chrome();
        group
    }

    pub fn seal(&self) {
        let thoughts: Vec<Rc<ThoughtRow>> = self
            .steps
            .borrow()
            .iter()
            .filter_map(|step| match step {
                TraceStep::Thought { row, .. } => Some(row.clone()),
                TraceStep::Tool { .. } => None,
            })
            .collect();
        for row in thoughts {
            row.flush_now();
        }
        if !self.is_active.replace(false) {
            self.refresh_chrome();
            return;
        }
        let multi = self.steps.borrow().len() > 1;
        if multi && !self.user_toggled.get() {
            self.revealer.set_reveal_child(false);
            self.chevron.set_icon_name(Some("pan-end-symbolic"));
        }
        self.refresh_chrome();
    }

    pub fn teardown(&self) {
        let thoughts: Vec<Rc<ThoughtRow>> = self
            .steps
            .borrow()
            .iter()
            .filter_map(|step| match step {
                TraceStep::Thought { row, .. } => Some(row.clone()),
                TraceStep::Tool { .. } => None,
            })
            .collect();
        for row in thoughts {
            row.teardown();
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        let rows: Vec<Rc<ToolRow>> = self
            .steps
            .borrow()
            .iter()
            .filter_map(|step| match step {
                TraceStep::Tool { row, .. } => Some(row.clone()),
                TraceStep::Thought { .. } => None,
            })
            .collect();
        for row in rows {
            row.apply_theme(dark);
        }
    }

    pub fn snapshot_blocks(&self) -> Vec<TranscriptBlock> {
        let mut out = Vec::new();
        for step in self.steps.borrow().iter() {
            match step {
                TraceStep::Thought { row, .. } => {
                    let text = row.raw_text();
                    if !text.trim().is_empty() {
                        out.push(TranscriptBlock::Thought { text });
                    }
                }
                TraceStep::Tool { row, .. } => {
                    out.push(TranscriptBlock::Tool(row.snapshot()));
                }
            }
        }
        out
    }

    fn refresh_chrome(&self) {
        let (count, latest_title) = {
            let steps = self.steps.borrow();
            (steps.len(), steps.last().map(TraceStep::title))
        };
        let multi = count > 1;
        self.toggle.set_visible(multi);
        if multi {
            self.widget.remove_css_class("single-step");
        } else {
            self.widget.add_css_class("single-step");
            self.revealer.set_reveal_child(true);
        }
        if self.is_active.get() {
            if let Some(latest_title) = latest_title {
                if latest_title.trim().is_empty() {
                    self.summary_label
                        .set_text(text(Key::ChatTraceRunningLabel));
                } else {
                    self.summary_label.set_text(&crate::i18n::colon_pair(
                        Key::ChatTraceRunningPrefix,
                        &latest_title,
                    ));
                }
            } else {
                self.summary_label
                    .set_text(text(Key::ChatTraceRunningLabel));
            }
        } else {
            self.summary_label.set_text(&format!(
                "{} {count} {}",
                text(Key::ChatTraceCompletedPrefix),
                text(Key::ChatStepUnit)
            ));
        }
    }

    #[cfg(test)]
    pub fn is_expanded(&self) -> bool {
        self.revealer.reveals_child()
    }

    #[cfg(test)]
    pub fn shows_group_header(&self) -> bool {
        self.toggle.is_visible()
    }

    #[cfg(test)]
    pub fn step_count(&self) -> usize {
        self.steps.borrow().len()
    }

    #[cfg(test)]
    pub fn summary_text(&self) -> String {
        self.summary_label.text().to_string()
    }

    #[cfg(test)]
    pub fn toggle_button(&self) -> &gtk4::Button {
        &self.toggle
    }
}

/// Minimal inline hairline approval row: no card box, left accent hairline, compact icon buttons,
/// collapses to a calm single-line record once resolved.
pub struct ApprovalRow {
    pub widget: gtk4::Box,
    approval_id: Option<ApprovalId>,
    command_label: gtk4::Label,
    actions_box: gtk4::Box,
    buttons: Vec<gtk4::Button>,
    #[cfg(test)]
    offers_allow_once: bool,
    #[cfg(test)]
    offers_allow_always: bool,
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

        let offers_allow_once = request.options.is_empty()
            || request
                .options
                .iter()
                .any(|opt| opt.kind == ApprovalOptionKind::AllowOnce);
        let offers_allow_always = request
            .options
            .iter()
            .any(|opt| opt.kind == ApprovalOptionKind::AllowAlways);

        let mut buttons = Vec::new();
        let allow_once_btn = if offers_allow_once {
            let btn = gtk4::Button::from_icon_name("object-select-symbolic");
            btn.add_css_class("flat");
            btn.add_css_class("chat-approval-icon-btn");
            btn.add_css_class("chat-approval-allow");
            btn.set_tooltip_text(Some(text(Key::ChatApprovalAllowOnceBtn)));
            btn.update_property(&[gtk4::accessible::Property::Label(text(
                Key::ChatApprovalAllowOnceBtn,
            ))]);
            actions_box.append(&btn);
            buttons.push(btn.clone());
            Some(btn)
        } else {
            None
        };

        let deny_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        deny_btn.add_css_class("flat");
        deny_btn.add_css_class("chat-approval-icon-btn");
        deny_btn.add_css_class("chat-approval-deny");
        deny_btn.set_tooltip_text(Some(text(Key::DenyBtn)));
        deny_btn.update_property(&[gtk4::accessible::Property::Label(text(Key::DenyBtn))]);
        actions_box.append(&deny_btn);
        buttons.push(deny_btn.clone());

        let allow_always_btn = if offers_allow_always {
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

        if let Some(once) = &allow_once_btn {
            bind_decision(once, ApprovalDecision::AllowOnce, weak_buttons.clone());
        }
        bind_decision(&deny_btn, ApprovalDecision::Deny, weak_buttons.clone());
        if let Some(always) = &allow_always_btn {
            bind_decision(always, ApprovalDecision::AllowAlways, weak_buttons);
        }

        Rc::new(Self {
            widget,
            approval_id: Some(approval_id),
            command_label,
            actions_box,
            buttons,
            #[cfg(test)]
            offers_allow_once,
            #[cfg(test)]
            offers_allow_always,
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
            approval_id: None,
            command_label,
            actions_box,
            buttons: Vec::new(),
            #[cfg(test)]
            offers_allow_once: false,
            #[cfg(test)]
            offers_allow_always: false,
            command_text: command_text.to_owned(),
            decided: Rc::new(Cell::new(true)),
            disposition: Cell::new(None),
        });
        row.resolve(disposition);
        row
    }

    pub fn approval_id(&self) -> Option<ApprovalId> {
        self.approval_id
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
    pub fn offers_allow_once(&self) -> bool {
        self.offers_allow_once
    }

    #[cfg(test)]
    pub fn offers_allow_always(&self) -> bool {
        self.offers_allow_always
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

pub struct TextSegmentBlock {
    pub widget: gtk4::Box,
    item_id: Option<ItemId>,
    stream_label: gtk4::Label,
    frozen_box: gtk4::Box,
    active_box: gtk4::Box,
    frozen_surfaces: RefCell<Vec<Rc<MarkdownSurface>>>,
    frozen_prefix_len: Cell<usize>,
    surface: RefCell<Option<Rc<MarkdownSurface>>>,
    raw_text: RefCell<String>,
    cwd: PathBuf,
    dark: Cell<bool>,
    content_width: Cell<f64>,
    text_version: Cell<u64>,
    render_gen: Cell<u64>,
    finalized: Cell<bool>,
    stream_timer: RefCell<Option<glib::SourceId>>,
    on_open: OpenLocationCallback,
    on_rendered: RefCell<Option<Rc<dyn Fn()>>>,
}

impl TextSegmentBlock {
    fn new(
        item_id: Option<ItemId>,
        cwd: PathBuf,
        dark: bool,
        content_width: f64,
        on_open: OpenLocationCallback,
        on_rendered: Option<Rc<dyn Fn()>>,
    ) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        widget.add_css_class("chat-assistant-body");
        widget.add_css_class("chat-text-segment");
        widget.set_hexpand(true);
        widget.set_vexpand(false);
        widget.set_valign(gtk4::Align::Start);

        let stream_label = gtk4::Label::new(None);
        stream_label.add_css_class("chat-stream-label");
        stream_label.set_wrap(true);
        stream_label.set_wrap_mode(pango::WrapMode::WordChar);
        stream_label.set_xalign(0.0);
        stream_label.set_yalign(0.0);
        stream_label.set_hexpand(true);
        stream_label.set_vexpand(false);
        stream_label.set_valign(gtk4::Align::Start);
        crate::selection::enable_exclusive_selection(&stream_label);
        stream_label.set_visible(false);
        widget.append(&stream_label);

        let frozen_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        frozen_box.set_hexpand(true);
        frozen_box.set_vexpand(false);
        frozen_box.set_valign(gtk4::Align::Start);
        frozen_box.set_visible(false);
        widget.append(&frozen_box);

        let active_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        active_box.set_hexpand(true);
        active_box.set_vexpand(false);
        active_box.set_valign(gtk4::Align::Start);
        active_box.set_visible(false);
        widget.append(&active_box);

        Rc::new(Self {
            widget,
            item_id,
            stream_label,
            frozen_box,
            active_box,
            frozen_surfaces: RefCell::new(Vec::new()),
            frozen_prefix_len: Cell::new(0),
            surface: RefCell::new(None),
            raw_text: RefCell::new(String::new()),
            cwd,
            dark: Cell::new(dark),
            content_width: Cell::new(content_width.max(240.0)),
            text_version: Cell::new(0),
            render_gen: Cell::new(0),
            finalized: Cell::new(false),
            stream_timer: RefCell::new(None),
            on_open,
            on_rendered: RefCell::new(on_rendered),
        })
    }

    fn append_delta(self: &Rc<Self>, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let show_plain =
            self.surface.borrow().is_none() && self.frozen_surfaces.borrow().is_empty();
        {
            self.raw_text.borrow_mut().push_str(delta);
        }
        if show_plain && !self.stream_label.is_visible() {
            self.stream_label.set_visible(true);
        }
        self.text_version
            .set(self.text_version.get().wrapping_add(1));
        if !self.finalized.get() {
            self.schedule_stream_render();
        }
    }

    fn schedule_stream_render(self: &Rc<Self>) {
        if self.stream_timer.borrow().is_some() {
            return;
        }
        let source = glib::timeout_add_local_once(
            Duration::from_millis(STREAM_MARKDOWN_THROTTLE_MS),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.stream_timer.borrow_mut().take();
                    if this.finalized.get() {
                        return;
                    }
                    if this.raw_text.borrow().trim().is_empty() {
                        return;
                    }
                    this.render_markdown_async(false, false);
                }
            ),
        );
        *self.stream_timer.borrow_mut() = Some(source);
    }

    fn finalize_with_priority(self: &Rc<Self>, low_priority: bool) {
        self.finalized.set(true);
        if let Some(timer) = self.stream_timer.borrow_mut().take() {
            timer.remove();
        }
        if !self.raw_text.borrow().trim().is_empty() {
            self.render_markdown_async(true, low_priority);
        }
    }

    fn render_markdown_async(self: &Rc<Self>, is_final: bool, low_priority: bool) {
        let generation = self.render_gen.get().wrapping_add(1);
        self.render_gen.set(generation);
        let snapshot_version = self.text_version.get();
        let prev_frozen = self.frozen_prefix_len.get();
        let (rebuild_all, new_frozen, delta_frozen_src, tail_src) = {
            let raw = self.raw_text.borrow();
            if is_final && prev_frozen == 0 {
                (false, 0, None, raw.clone())
            } else if is_final && has_reference_link_def(&raw) {
                (true, 0, None, raw.clone())
            } else {
                let (prefix, _) = split_stable_markdown_prefix(&raw);
                let target_frozen = if is_final {
                    prev_frozen
                } else {
                    prefix.len().max(prev_frozen)
                };
                let delta_frozen = (target_frozen > prev_frozen)
                    .then(|| raw[prev_frozen..target_frozen].to_owned())
                    .filter(|s| !s.trim().is_empty());
                let tail_raw = &raw[target_frozen..];
                let tail = if tail_raw.trim().is_empty() {
                    String::new()
                } else if is_final {
                    tail_raw.to_owned()
                } else {
                    streaming_markdown_source(tail_raw)
                };
                (false, target_frozen, delta_frozen, tail)
            }
        };
        let dark = self.dark.get();
        let content_width = self.content_width.get().max(240.0);
        let base_dir = Some(self.cwd.clone());
        let weak_self = Rc::downgrade(self);

        enqueue_markdown_prep(
            low_priority,
            Box::new(move |permit| {
                let Some(this) = weak_self.upgrade() else {
                    drop(permit);
                    return;
                };
                if this.render_gen.get() != generation {
                    drop(permit);
                    return;
                }
                let weak_inner = weak_self;
                let options_frozen = RenderOptions {
                    style: RenderStyle::Compact,
                    dark,
                    content_width,
                    base_dir: base_dir.clone(),
                };
                let options_tail = RenderOptions {
                    style: RenderStyle::Compact,
                    dark,
                    content_width,
                    base_dir,
                };
                glib::MainContext::default().spawn_local(async move {
                    let (frozen_prep, tail_prep, engine) = gio::spawn_blocking(move || {
                        let engine = markdown::shared_diagram_engine();
                        let frozen_prep = delta_frozen_src.map(|src| {
                            markdown::prepare_markdown(&src, false, options_frozen, engine.as_ref())
                        });
                        let tail_prep = (!tail_src.is_empty()).then(|| {
                            markdown::prepare_markdown(
                                &tail_src,
                                false,
                                options_tail,
                                engine.as_ref(),
                            )
                        });
                        (frozen_prep, tail_prep, engine)
                    })
                    .await
                    .unwrap_or_else(|_| (None, None, None));
                    drop(permit);
                    let Some(this) = weak_inner.upgrade() else {
                        return;
                    };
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
                    let live_dark = adw::StyleManager::default().is_dark();
                    let live_width = this.content_width.get();

                    if rebuild_all {
                        clear(&this.frozen_box);
                        this.frozen_surfaces.borrow_mut().clear();
                        this.frozen_box.set_visible(false);
                        this.frozen_prefix_len.set(0);
                    }

                    let mut mounted_any = false;
                    if let Some(prep) = frozen_prep {
                        let surface = Rc::new(markdown::mount_prepared(
                            prep,
                            engine.clone(),
                            callbacks.clone(),
                        ));
                        if live_dark != dark {
                            surface.apply_theme(live_dark);
                        }
                        if (live_width - content_width).abs() > 2.0 {
                            surface.relayout_to_width(live_width);
                        }
                        this.frozen_box.append(&surface.widget);
                        this.frozen_box.set_visible(true);
                        this.frozen_surfaces.borrow_mut().push(surface);
                        mounted_any = true;
                    }
                    if new_frozen > this.frozen_prefix_len.get() {
                        this.frozen_prefix_len.set(new_frozen);
                    }

                    clear(&this.active_box);
                    if let Some(prep) = tail_prep {
                        let surface = Rc::new(markdown::mount_prepared(prep, engine, callbacks));
                        if live_dark != dark {
                            surface.apply_theme(live_dark);
                        }
                        if (live_width - content_width).abs() > 2.0 {
                            surface.relayout_to_width(live_width);
                        }
                        this.active_box.append(&surface.widget);
                        this.active_box.set_visible(true);
                        *this.surface.borrow_mut() = Some(surface);
                        mounted_any = true;
                    } else {
                        this.active_box.set_visible(false);
                        this.surface.borrow_mut().take();
                    }

                    if (mounted_any
                        || !this.frozen_surfaces.borrow().is_empty()
                        || this.surface.borrow().is_some())
                        && this.stream_label.parent().is_some()
                    {
                        this.widget.remove(&this.stream_label);
                    }

                    let cb = this.on_rendered.borrow().clone();
                    if let Some(cb) = cb {
                        cb();
                    }
                    if !is_final
                        && !this.finalized.get()
                        && this.text_version.get() != snapshot_version
                        && this.stream_timer.borrow().is_none()
                    {
                        this.schedule_stream_render();
                    }
                });
            }),
        );
    }

    fn apply_theme(&self, dark: bool) {
        self.dark.set(dark);
        let frozen = self.frozen_surfaces.borrow().clone();
        for surface in frozen {
            surface.apply_theme(dark);
        }
        let surface = self.surface.borrow().clone();
        if let Some(surface) = surface {
            surface.apply_theme(dark);
        }
    }

    pub(crate) fn update_content_width(&self, width: f64) {
        self.content_width.set(width.max(240.0));
    }

    fn relayout_to_width(&self, width: f64) {
        let clamped = width.max(240.0);
        self.content_width.set(clamped);
        let frozen = self.frozen_surfaces.borrow().clone();
        for surface in frozen {
            if surface.has_diagrams() {
                surface.relayout_to_width(clamped);
            }
        }
        let surface = self.surface.borrow().clone();
        if let Some(surface) = surface
            && surface.has_diagrams()
        {
            surface.relayout_to_width(clamped);
        }
    }

    fn has_diagrams(&self) -> bool {
        self.frozen_surfaces
            .borrow()
            .iter()
            .any(|s| s.has_diagrams())
            || self
                .surface
                .borrow()
                .as_ref()
                .is_some_and(|s| s.has_diagrams())
    }

    fn set_on_rendered(&self, callback: Option<Rc<dyn Fn()>>) {
        *self.on_rendered.borrow_mut() = callback;
    }

    fn raw_text(&self) -> String {
        self.raw_text.borrow().clone()
    }

    fn teardown(&self) {
        self.render_gen.set(self.render_gen.get().wrapping_add(1));
        if let Some(timer) = self.stream_timer.borrow_mut().take() {
            timer.remove();
        }
        self.frozen_surfaces.borrow_mut().clear();
        self.surface.borrow_mut().take();
        self.on_rendered.borrow_mut().take();
    }

    #[cfg(test)]
    pub fn surface(&self) -> Option<Rc<MarkdownSurface>> {
        self.surface
            .borrow()
            .clone()
            .or_else(|| self.frozen_surfaces.borrow().last().cloned())
    }

    #[cfg(test)]
    pub fn frozen_surfaces(&self) -> Vec<Rc<MarkdownSurface>> {
        self.frozen_surfaces.borrow().clone()
    }

    #[cfg(test)]
    pub fn stream_label(&self) -> &gtk4::Label {
        &self.stream_label
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.raw_text.borrow().clone()
    }
}

enum TurnBlockEntry {
    TraceGroup(Rc<TraceGroup>),
    Subagent(Rc<SubagentCard>),
    Approval(Rc<ApprovalRow>),
    UserInput(Rc<UserInputCard>),
    TextSegment(Rc<TextSegmentBlock>),
}

impl TurnBlockEntry {
    fn widget(&self) -> gtk4::Widget {
        match self {
            Self::TraceGroup(group) => group.widget.clone().upcast(),
            Self::Subagent(card) => card.widget.clone().upcast(),
            Self::Approval(row) => row.widget.clone().upcast(),
            Self::UserInput(card) => card.widget.clone().upcast(),
            Self::TextSegment(seg) => seg.widget.clone().upcast(),
        }
    }
}

/// Borderless assistant reply with chronologically interleaved blocks (`TraceGroup`,
/// `SubagentCard`, `ApprovalRow`, `UserInputCard`, `TextSegmentBlock`), throttled streaming
/// Markdown, and confirmed metadata footer.
pub struct AssistantTurnCard {
    pub widget: gtk4::Box,
    blocks_box: gtk4::Box,
    blocks: RefCell<Vec<TurnBlockEntry>>,
    footer_row: gtk4::Box,
    meta_label: gtk4::Label,
    cwd: PathBuf,
    home: PathBuf,
    dark: Cell<bool>,
    content_width: Cell<f64>,
    finalized: Cell<bool>,
    final_status: Cell<TurnStatus>,
    final_model: RefCell<Option<String>>,
    final_usage: RefCell<Option<TurnUsage>>,
    on_open: OpenLocationCallback,
    on_decide: ApprovalDecisionCallback,
    on_user_input_submit: RefCell<Option<UserInputSubmitCallback>>,
    on_user_input_decline: RefCell<Option<UserInputDeclineCallback>>,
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

        let blocks_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        blocks_box.add_css_class("chat-turn-blocks");
        blocks_box.set_hexpand(true);
        blocks_box.set_vexpand(false);
        blocks_box.set_valign(gtk4::Align::Start);
        widget.append(&blocks_box);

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
            blocks_box,
            blocks: RefCell::new(Vec::new()),
            footer_row,
            meta_label,
            cwd,
            home,
            dark: Cell::new(dark),
            content_width: Cell::new(content_width.max(240.0)),
            finalized: Cell::new(false),
            final_status: Cell::new(TurnStatus::Completed),
            final_model: RefCell::new(None),
            final_usage: RefCell::new(None),
            on_open,
            on_decide,
            on_user_input_submit: RefCell::new(None),
            on_user_input_decline: RefCell::new(None),
            on_rendered: RefCell::new(None),
        });

        copy_btn.connect_clicked(glib::clone!(
            #[weak]
            card,
            move |button| {
                let text_to_copy = card.combined_text();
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

    fn seal_trailing_trace_group(&self) {
        let group = match self.blocks.borrow().last() {
            Some(TurnBlockEntry::TraceGroup(group)) => Some(group.clone()),
            _ => None,
        };
        if let Some(group) = group {
            group.seal();
        }
    }

    fn ensure_active_trace_group(&self) -> Rc<TraceGroup> {
        {
            let blocks = self.blocks.borrow();
            if let Some(TurnBlockEntry::TraceGroup(group)) = blocks.last()
                && group.is_active()
            {
                return group.clone();
            }
        }
        let group = TraceGroup::new();
        let widget = group.widget.clone();
        self.blocks
            .borrow_mut()
            .push(TurnBlockEntry::TraceGroup(group.clone()));
        self.blocks_box.append(&widget);
        group
    }

    fn append_block(&self, entry: TurnBlockEntry) {
        self.seal_trailing_trace_group();
        let widget = entry.widget();
        self.blocks.borrow_mut().push(entry);
        self.blocks_box.append(&widget);
    }

    fn rebuild_blocks_box(&self) {
        let widgets: Vec<gtk4::Widget> = self
            .blocks
            .borrow()
            .iter()
            .map(TurnBlockEntry::widget)
            .collect();
        clear(&self.blocks_box);
        for widget in widgets {
            self.blocks_box.append(&widget);
        }
    }

    pub fn append_thought(&self, item: ItemId, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let trace = self.ensure_active_trace_group();
        trace.push_thought(item, delta);
    }

    pub fn upsert_tool(&self, update: &ToolUpdate) {
        // 1. Update existing SubagentCard or TraceGroup tool in place.
        let action = {
            let blocks = self.blocks.borrow();
            let mut found = None;
            for (index, block) in blocks.iter().enumerate() {
                match block {
                    TurnBlockEntry::Subagent(card) if card.item_id() == update.item => {
                        found = Some((index, Some(card.clone()), None));
                        break;
                    }
                    TurnBlockEntry::TraceGroup(group) if group.contains_tool(update.item) => {
                        found = Some((index, None, Some(group.clone())));
                        break;
                    }
                    _ => {}
                }
            }
            found
        };

        let mut upgrade_target: Option<(usize, Rc<TraceGroup>)> = None;
        if let Some((index, subagent, trace_group)) = action {
            if let Some(card) = subagent {
                card.apply_update(update);
                return;
            }
            if let Some(group) = trace_group {
                if update.subagent.is_some() {
                    upgrade_target = Some((index, group));
                } else if group.update_tool_if_present(update) {
                    return;
                }
            }
        }

        // Mid-flight upgrade: promote a tool inside a TraceGroup into a standalone SubagentCard.
        if let Some((index, group)) = upgrade_target
            && let Some(meta) = update.subagent.clone()
            && let Some((before, tool_row, after)) = group.take_steps_splitting_tool(update.item)
        {
            tool_row.apply_update(update);
            let was_active = group.is_active();
            let was_expanded = group.revealer.reveals_child();
            let user_toggled = group.user_toggled.get();
            let card = SubagentCard::new(
                update.item,
                tool_row.snapshot(),
                meta,
                self.cwd.clone(),
                self.home.clone(),
                self.dark.get(),
                self.on_open.clone(),
            );
            let mut rep = Vec::new();
            if !before.is_empty() {
                rep.push(TurnBlockEntry::TraceGroup(TraceGroup::from_steps(
                    before,
                    false,
                    user_toggled && was_expanded,
                    user_toggled,
                )));
            }
            rep.push(TurnBlockEntry::Subagent(card));
            if !after.is_empty() {
                rep.push(TurnBlockEntry::TraceGroup(TraceGroup::from_steps(
                    after,
                    was_active,
                    was_expanded,
                    user_toggled,
                )));
            }
            self.blocks.borrow_mut().splice(index..=index, rep);
            self.rebuild_blocks_box();
            return;
        }

        // 2. Append brand-new SubagentCard or normal tool step.
        if let Some(meta) = update.subagent.clone() {
            let output = format_tool_output(&update.content, &update.structured_content);
            let card = SubagentCard::new(
                update.item,
                TranscriptTool {
                    title: update.title.clone(),
                    kind: update.kind.clone(),
                    status: update.status.clone(),
                    output: (!output.is_empty()).then_some(output),
                    subagent: Some(meta.clone()),
                },
                meta,
                self.cwd.clone(),
                self.home.clone(),
                self.dark.get(),
                self.on_open.clone(),
            );
            self.append_block(TurnBlockEntry::Subagent(card));
        } else {
            let trace = self.ensure_active_trace_group();
            trace.push_tool(
                update,
                &self.cwd,
                &self.home,
                self.dark.get(),
                &self.on_open,
            );
        }
    }

    pub fn add_approval(&self, request: &ApprovalRequest) {
        if self.blocks.borrow().iter().any(|block| {
            matches!(block, TurnBlockEntry::Approval(row) if row.approval_id() == Some(request.id))
        }) {
            return;
        }
        let row = ApprovalRow::new(request, self.on_decide.clone());
        self.append_block(TurnBlockEntry::Approval(row));
    }

    pub fn resolve_approval(&self, id: ApprovalId, disposition: ApprovalDisposition) -> bool {
        let row = self.blocks.borrow().iter().find_map(|block| match block {
            TurnBlockEntry::Approval(row) if row.approval_id() == Some(id) => Some(row.clone()),
            _ => None,
        });
        if let Some(row) = row {
            row.resolve(disposition);
            true
        } else {
            false
        }
    }

    pub fn set_user_input_callbacks(
        &self,
        on_submit: UserInputSubmitCallback,
        on_decline: UserInputDeclineCallback,
    ) {
        *self.on_user_input_submit.borrow_mut() = Some(on_submit);
        *self.on_user_input_decline.borrow_mut() = Some(on_decline);
    }

    pub fn add_user_input(&self, request: &UserInputRequest) -> bool {
        if self.blocks.borrow().iter().any(|block| {
            matches!(block, TurnBlockEntry::UserInput(card) if card.request_id() == request.id)
        }) {
            return false;
        }
        let on_submit = self
            .on_user_input_submit
            .borrow()
            .clone()
            .unwrap_or_else(|| Rc::new(|_, _, _| {}));
        let on_decline = self
            .on_user_input_decline
            .borrow()
            .clone()
            .unwrap_or_else(|| Rc::new(|_| {}));
        let card = UserInputCard::new(request, on_submit, on_decline);
        self.append_block(TurnBlockEntry::UserInput(card));
        true
    }

    pub fn user_input_widget(&self, id: UserInputId) -> Option<gtk4::Widget> {
        self.blocks.borrow().iter().find_map(|block| match block {
            TurnBlockEntry::UserInput(card) if card.request_id() == id => {
                Some(card.widget.clone().upcast())
            }
            _ => None,
        })
    }

    pub fn resolve_user_input(
        &self,
        id: UserInputId,
        disposition: UserInputDisposition,
        summary: Option<&str>,
    ) -> bool {
        let card = self.blocks.borrow().iter().find_map(|block| match block {
            TurnBlockEntry::UserInput(card) if card.request_id() == id => Some(card.clone()),
            _ => None,
        });
        if let Some(card) = card {
            card.resolve(disposition, summary);
            true
        } else {
            false
        }
    }

    pub fn set_user_input_submitting(&self, id: UserInputId, submitting: bool) -> bool {
        let card = self.blocks.borrow().iter().find_map(|block| match block {
            TurnBlockEntry::UserInput(card) if card.request_id() == id => Some(card.clone()),
            _ => None,
        });
        if let Some(card) = card {
            card.set_submitting(submitting);
            true
        } else {
            false
        }
    }

    pub fn set_user_input_error(&self, id: UserInputId, message: &str) -> bool {
        let card = self.blocks.borrow().iter().find_map(|block| match block {
            TurnBlockEntry::UserInput(card) if card.request_id() == id => Some(card.clone()),
            _ => None,
        });
        if let Some(card) = card {
            card.set_error(message);
            true
        } else {
            false
        }
    }

    pub fn cancel_pending_user_inputs(&self) -> usize {
        let cards: Vec<Rc<UserInputCard>> = self
            .blocks
            .borrow()
            .iter()
            .filter_map(|block| match block {
                TurnBlockEntry::UserInput(card) if !card.is_resolved() => Some(card.clone()),
                _ => None,
            })
            .collect();
        let count = cards.len();
        for card in cards {
            card.resolve(UserInputDisposition::Cancelled, None);
        }
        count
    }

    pub fn has_focused_user_input_entry(&self) -> bool {
        self.blocks.borrow().iter().any(
            |block| matches!(block, TurnBlockEntry::UserInput(card) if card.has_focused_entry()),
        )
    }

    #[cfg(test)]
    pub fn user_input_card(&self, id: UserInputId) -> Option<Rc<UserInputCard>> {
        self.blocks.borrow().iter().find_map(|block| {
            if let TurnBlockEntry::UserInput(card) = block
                && card.request_id() == id
            {
                Some(card.clone())
            } else {
                None
            }
        })
    }

    pub fn append_text_item(&self, item: ItemId, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.seal_trailing_trace_group();
        let existing = {
            let blocks = self.blocks.borrow();
            match blocks.last() {
                Some(TurnBlockEntry::TextSegment(seg)) if seg.item_id == Some(item) => {
                    Some(seg.clone())
                }
                _ => None,
            }
        };
        if let Some(seg) = existing {
            seg.append_delta(delta);
        } else {
            let seg = TextSegmentBlock::new(
                Some(item),
                self.cwd.clone(),
                self.dark.get(),
                self.content_width.get(),
                self.on_open.clone(),
                self.on_rendered.borrow().clone(),
            );
            seg.append_delta(delta);
            self.blocks_box.append(&seg.widget);
            self.blocks
                .borrow_mut()
                .push(TurnBlockEntry::TextSegment(seg));
        }
    }

    #[cfg(test)]
    pub fn append_text(&self, delta: &str) {
        self.append_text_item(ItemId(0), delta);
    }

    pub fn set_on_rendered(&self, callback: Rc<dyn Fn()>) {
        *self.on_rendered.borrow_mut() = Some(callback.clone());
        for block in self.blocks.borrow().iter() {
            if let TurnBlockEntry::TextSegment(seg) = block {
                seg.set_on_rendered(Some(callback.clone()));
            }
        }
    }

    pub fn populate_from_transcript(self: &Rc<Self>, entry: &TranscriptAssistant) {
        let mut synthetic_id: u64 = 10_000;
        for block in entry.effective_blocks() {
            synthetic_id += 1;
            match block {
                TranscriptBlock::Thought { text } => {
                    self.append_thought(ItemId(synthetic_id), &text);
                }
                TranscriptBlock::Tool(tool) => {
                    let content = tool.output.into_iter().collect::<Vec<_>>();
                    self.upsert_tool(&ToolUpdate {
                        turn: TurnId(0),
                        item: ItemId(synthetic_id),
                        kind: tool.kind,
                        title: tool.title,
                        status: tool.status,
                        structured_content: Vec::new(),
                        content,
                        subagent: tool.subagent,
                    });
                }
                TranscriptBlock::Approval(appr) => {
                    let row = ApprovalRow::new_resolved(&appr.title, appr.disposition);
                    self.append_block(TurnBlockEntry::Approval(row));
                }
                TranscriptBlock::Text { item_id, text } => {
                    if !text.is_empty() {
                        self.append_text_item(ItemId(item_id.unwrap_or(synthetic_id)), &text);
                    }
                }
            }
        }
        self.finalize_with_priority(
            entry.status,
            entry.model.as_deref(),
            entry.usage.as_ref(),
            true,
        );
    }

    pub fn combined_text(&self) -> String {
        let mut parts = Vec::new();
        for block in self.blocks.borrow().iter() {
            if let TurnBlockEntry::TextSegment(seg) = block {
                let text = seg.raw_text();
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
        parts.join("\n\n")
    }

    pub fn snapshot(&self) -> TranscriptAssistant {
        let mut transcript_blocks = Vec::new();
        for block in self.blocks.borrow().iter() {
            match block {
                TurnBlockEntry::TraceGroup(group) => {
                    transcript_blocks.extend(group.snapshot_blocks());
                }
                TurnBlockEntry::Subagent(card) => {
                    transcript_blocks.push(TranscriptBlock::Tool(card.snapshot()));
                }
                TurnBlockEntry::Approval(row) => {
                    if let Some(appr) = row.resolved_snapshot() {
                        transcript_blocks.push(TranscriptBlock::Approval(appr));
                    }
                }
                // Never persist user-input answers (especially secrets) to transcripts.
                TurnBlockEntry::UserInput(_) => {}
                TurnBlockEntry::TextSegment(seg) => {
                    let text = seg.raw_text();
                    if !text.is_empty() {
                        transcript_blocks.push(TranscriptBlock::Text {
                            item_id: seg.item_id.map(|id| id.0),
                            text,
                        });
                    }
                }
            }
        }
        let mut assistant = TranscriptAssistant {
            text: String::new(),
            thoughts: Vec::new(),
            tools: Vec::new(),
            approvals: Vec::new(),
            blocks: transcript_blocks,
            status: self.final_status.get(),
            model: self.final_model.borrow().clone(),
            usage: self.final_usage.borrow().clone(),
        };
        sync_flat_fields_from_blocks(&mut assistant);
        assistant
    }

    pub fn finalize(
        self: &Rc<Self>,
        status: TurnStatus,
        resolved_model: Option<&str>,
        usage: Option<&TurnUsage>,
    ) {
        self.finalize_with_priority(status, resolved_model, usage, false);
    }

    fn finalize_with_priority(
        self: &Rc<Self>,
        status: TurnStatus,
        resolved_model: Option<&str>,
        usage: Option<&TurnUsage>,
        low_priority: bool,
    ) {
        self.finalized.set(true);
        self.final_status.set(status);
        *self.final_model.borrow_mut() = resolved_model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        *self.final_usage.borrow_mut() = usage.cloned();

        let (groups, segments): (Vec<Rc<TraceGroup>>, Vec<Rc<TextSegmentBlock>>) = {
            let blocks = self.blocks.borrow();
            let mut groups = Vec::new();
            let mut segs = Vec::new();
            for block in blocks.iter() {
                match block {
                    TurnBlockEntry::TraceGroup(group) => groups.push(group.clone()),
                    TurnBlockEntry::TextSegment(seg) => segs.push(seg.clone()),
                    TurnBlockEntry::Subagent(_)
                    | TurnBlockEntry::Approval(_)
                    | TurnBlockEntry::UserInput(_) => {}
                }
            }
            (groups, segs)
        };
        for group in &groups {
            group.seal();
        }
        for seg in &segments {
            seg.finalize_with_priority(low_priority);
        }

        let meta = format_turn_metadata(status, resolved_model, usage);
        let exact_tokens = usage
            .and_then(turn_usage_tokens)
            .map(|tokens| format!("{} {}", text(Key::TokensLabel), format_grouped(tokens)));
        self.meta_label.set_tooltip_text(exact_tokens.as_deref());
        let has_text = !self.combined_text().trim().is_empty();
        if !meta.is_empty() || has_text {
            self.meta_label.set_text(&meta);
            self.footer_row.set_visible(true);
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        self.dark.set(dark);
        let (groups, subagents, segments) = {
            let blocks = self.blocks.borrow();
            let mut groups = Vec::new();
            let mut subagents = Vec::new();
            let mut segments = Vec::new();
            for block in blocks.iter() {
                match block {
                    TurnBlockEntry::TraceGroup(group) => groups.push(group.clone()),
                    TurnBlockEntry::Subagent(card) => subagents.push(card.clone()),
                    TurnBlockEntry::TextSegment(seg) => segments.push(seg.clone()),
                    TurnBlockEntry::Approval(_) | TurnBlockEntry::UserInput(_) => {}
                }
            }
            (groups, subagents, segments)
        };
        for group in groups {
            group.apply_theme(dark);
        }
        for card in subagents {
            card.apply_theme(dark);
        }
        for seg in segments {
            seg.apply_theme(dark);
        }
    }

    pub fn update_content_width(&self, width: f64) {
        let clamped = width.max(240.0);
        self.content_width.set(clamped);
        let segments: Vec<Rc<TextSegmentBlock>> = self
            .blocks
            .borrow()
            .iter()
            .filter_map(|block| match block {
                TurnBlockEntry::TextSegment(seg) => Some(seg.clone()),
                _ => None,
            })
            .collect();
        for seg in segments {
            seg.update_content_width(clamped);
        }
    }

    pub fn has_diagrams(&self) -> bool {
        self.blocks
            .borrow()
            .iter()
            .any(|block| matches!(block, TurnBlockEntry::TextSegment(seg) if seg.has_diagrams()))
    }

    pub fn relayout_to_width(&self, width: f64) {
        let clamped = width.max(240.0);
        self.content_width.set(clamped);
        let segments: Vec<Rc<TextSegmentBlock>> = self
            .blocks
            .borrow()
            .iter()
            .filter_map(|block| match block {
                TurnBlockEntry::TextSegment(seg) => Some(seg.clone()),
                _ => None,
            })
            .collect();
        for seg in segments {
            seg.relayout_to_width(clamped);
        }
    }

    pub fn teardown(&self) {
        let blocks = std::mem::take(&mut *self.blocks.borrow_mut());
        for block in blocks {
            match block {
                TurnBlockEntry::TextSegment(seg) => seg.teardown(),
                TurnBlockEntry::UserInput(card) => card.clear_draft_and_secrets(),
                TurnBlockEntry::TraceGroup(group) => group.teardown(),
                TurnBlockEntry::Subagent(_) | TurnBlockEntry::Approval(_) => {}
            }
        }
        self.on_user_input_submit.borrow_mut().take();
        self.on_user_input_decline.borrow_mut().take();
        self.on_rendered.borrow_mut().take();
    }

    #[cfg(test)]
    pub fn block_kinds(&self) -> Vec<&'static str> {
        self.blocks
            .borrow()
            .iter()
            .map(|block| match block {
                TurnBlockEntry::TraceGroup(_) => "trace",
                TurnBlockEntry::Subagent(_) => "subagent",
                TurnBlockEntry::Approval(_) => "approval",
                TurnBlockEntry::UserInput(_) => "user_input",
                TurnBlockEntry::TextSegment(_) => "text",
            })
            .collect()
    }

    #[cfg(test)]
    pub fn surface(&self) -> Option<Rc<MarkdownSurface>> {
        self.blocks.borrow().iter().rev().find_map(|block| {
            if let TurnBlockEntry::TextSegment(seg) = block {
                seg.surface()
            } else {
                None
            }
        })
    }

    #[cfg(test)]
    pub fn stream_label(&self) -> gtk4::Label {
        self.blocks
            .borrow()
            .iter()
            .rev()
            .find_map(|block| {
                if let TurnBlockEntry::TextSegment(seg) = block {
                    Some(seg.stream_label().clone())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| gtk4::Label::new(None))
    }

    #[cfg(test)]
    pub fn trace_group(&self) -> Option<Rc<TraceGroup>> {
        self.blocks.borrow().iter().find_map(|block| {
            if let TurnBlockEntry::TraceGroup(group) = block {
                Some(group.clone())
            } else {
                None
            }
        })
    }

    #[cfg(test)]
    pub fn trace_groups(&self) -> Vec<Rc<TraceGroup>> {
        self.blocks
            .borrow()
            .iter()
            .filter_map(|block| {
                if let TurnBlockEntry::TraceGroup(group) = block {
                    Some(group.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    #[cfg(test)]
    pub fn subagent_cards(&self) -> Vec<Rc<SubagentCard>> {
        self.blocks
            .borrow()
            .iter()
            .filter_map(|block| {
                if let TurnBlockEntry::Subagent(card) = block {
                    Some(card.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    #[cfg(test)]
    pub fn text_segments(&self) -> Vec<Rc<TextSegmentBlock>> {
        self.blocks
            .borrow()
            .iter()
            .filter_map(|block| {
                if let TurnBlockEntry::TextSegment(seg) = block {
                    Some(seg.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    #[cfg(test)]
    pub fn approval_row(&self, id: ApprovalId) -> Option<Rc<ApprovalRow>> {
        self.blocks.borrow().iter().find_map(|block| {
            if let TurnBlockEntry::Approval(row) = block
                && row.approval_id() == Some(id)
            {
                Some(row.clone())
            } else {
                None
            }
        })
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
        if let Some(tokens) = turn_usage_tokens(usage) {
            parts.push(format!(
                "{} {}",
                text(Key::TokensLabel),
                crate::stats::format_compact_tokens(u128::from(tokens))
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

fn turn_usage_tokens(usage: &TurnUsage) -> Option<u64> {
    usage.total.or_else(|| match (usage.input, usage.output) {
        (Some(input), Some(output)) => Some(input.saturating_add(output)),
        (Some(input), None) => Some(input),
        (None, Some(output)) => Some(output),
        (None, None) => None,
    })
}
