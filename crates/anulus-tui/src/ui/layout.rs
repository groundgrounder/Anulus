//! Responsive three-breakpoint layout geometry, cell drawing helpers, and hit-testing.

use crate::app::state::{
    CompactPane, InspectorTab, LeftTab, SettingsTab, StatsExportFormat, StatsTab, StatsWindow,
};
use anulus_core::{
    SessionHistoryEntry,
    agent::{ApprovalDecision, ApprovalId, UserInputId},
};
use ratatui_core::{
    buffer::{Buffer, CellDiffOption},
    layout::Rect,
    style::{Color, Style},
};
use std::path::PathBuf;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub const THREE_PANE_MIN_COLS: u16 = 132;
pub const TWO_PANE_MIN_COLS: u16 = 92;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Breakpoint {
    Wide,
    Dual,
    Compact,
}

impl Breakpoint {
    pub const fn for_width(cols: u16) -> Self {
        if cols >= THREE_PANE_MIN_COLS {
            Self::Wide
        } else if cols >= TWO_PANE_MIN_COLS {
            Self::Dual
        } else {
            Self::Compact
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WorkbenchAreas {
    pub breakpoint: Breakpoint,
    pub compact_nav: Option<Rect>,
    pub left: Option<Rect>,
    pub center: Option<Rect>,
    pub right: Option<Rect>,
    pub status: Rect,
}

impl WorkbenchAreas {
    pub fn compute(
        total: Rect,
        left_visible: bool,
        right_visible: bool,
        compact_pane: CompactPane,
    ) -> Self {
        Self::compute_responsive(total, left_visible, right_visible, false, compact_pane)
    }

    pub fn compute_responsive(
        total: Rect,
        left_visible: bool,
        right_visible: bool,
        dual_show_right: bool,
        compact_pane: CompactPane,
    ) -> Self {
        let breakpoint = Breakpoint::for_width(total.width);
        let status_h = u16::from(total.height >= 2);
        let status = Rect::new(
            total.x,
            total.y + total.height.saturating_sub(status_h),
            total.width,
            status_h,
        );
        let mut body_y = total.y;
        let mut body_h = total.height.saturating_sub(status_h);

        let compact_nav = if breakpoint == Breakpoint::Compact && body_h >= 2 {
            let nav = Rect::new(total.x, body_y, total.width, 1);
            body_y += 1;
            body_h -= 1;
            Some(nav)
        } else {
            None
        };

        let body = Rect::new(total.x, body_y, total.width, body_h);
        match breakpoint {
            Breakpoint::Compact => {
                let (left, center, right) = match compact_pane {
                    CompactPane::Workspaces => (Some(body), None, None),
                    CompactPane::Session => (None, Some(body), None),
                    CompactPane::Files => (None, None, Some(body)),
                };
                Self {
                    breakpoint,
                    compact_nav,
                    left,
                    center,
                    right,
                    status,
                }
            }
            Breakpoint::Dual => {
                if dual_show_right && right_visible && body.width >= 60 {
                    let right_w = (body.width / 3).clamp(32, 46);
                    let center = Rect::new(
                        body.x,
                        body.y,
                        body.width.saturating_sub(right_w),
                        body.height,
                    );
                    let right = Rect::new(body.x + center.width, body.y, right_w, body.height);
                    Self {
                        breakpoint,
                        compact_nav,
                        left: None,
                        center: Some(center),
                        right: Some(right),
                        status,
                    }
                } else if left_visible && body.width >= 52 {
                    let left_w = (body.width / 4).clamp(26, 30);
                    let left = Rect::new(body.x, body.y, left_w, body.height);
                    let center = Rect::new(
                        body.x + left_w,
                        body.y,
                        body.width.saturating_sub(left_w),
                        body.height,
                    );
                    Self {
                        breakpoint,
                        compact_nav,
                        left: Some(left),
                        center: Some(center),
                        right: None,
                        status,
                    }
                } else {
                    Self {
                        breakpoint,
                        compact_nav,
                        left: None,
                        center: Some(body),
                        right: None,
                        status,
                    }
                }
            }
            Breakpoint::Wide => {
                let left_w = if left_visible {
                    (body.width / 5).clamp(26, 32)
                } else {
                    0
                };
                let right_w = if right_visible {
                    (body.width / 4).clamp(34, 44)
                } else {
                    0
                };
                let center_w = body.width.saturating_sub(left_w + right_w);
                let left = (left_w > 0).then(|| Rect::new(body.x, body.y, left_w, body.height));
                let center = Rect::new(body.x + left_w, body.y, center_w, body.height);
                let right = (right_w > 0)
                    .then(|| Rect::new(body.x + left_w + center_w, body.y, right_w, body.height));
                Self {
                    breakpoint,
                    compact_nav,
                    left,
                    center: Some(center),
                    right,
                    status,
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum HitAction {
    SelectLeftTab(LeftTab),
    SelectCompactPane(CompactPane),
    OpenNewSession,
    SelectWorkspace(String),
    SelectSession(String),
    RetryExited(String),
    DismissExited(String),
    ConfirmDispatch {
        job_id: String,
        allow: bool,
    },
    DismissReceipt(String),
    ActivateHistory(Box<SessionHistoryEntry>),
    CloseHistoryPreview,
    ToggleThought {
        turn: usize,
        thought: usize,
    },
    DecideApproval {
        id: ApprovalId,
        decision: ApprovalDecision,
    },
    SelectInputOption {
        input_id: UserInputId,
        field: usize,
        option: usize,
        multi: bool,
    },
    SelectInputOther {
        input_id: UserInputId,
        field: usize,
    },
    FocusInputField {
        input_id: UserInputId,
        field: usize,
    },
    SubmitUserInput(UserInputId),
    SkipUserInput(UserInputId),
    WithdrawQueued(u64),
    RemovePaste(u64),
    OpenModelPicker,
    OpenThoughtPicker,
    OpenPermissionPicker,
    PickItem(usize),
    PickRemotePeer(usize),
    SelectInspectorTab(InspectorTab),
    ToggleInspectorDir(PathBuf),
    OpenInspectorFile(PathBuf),
    OpenPath {
        path: PathBuf,
        line: Option<usize>,
    },
    ToggleInspectorSource,
    OpenExternalEditor,
    InspectorBack,
    OpenQuickJump,
    OpenStats,
    OpenSettings,
    CloseOverlay,
    QuickJumpPick(usize),
    SelectStatsTab(StatsTab),
    SelectStatsWindow(StatsWindow),
    ExportStats(StatsExportFormat),
    SelectSettingsTab(SettingsTab),
    SettingsToggleLanguage,
    SettingsCycleTheme,
    SettingsToggleKeymap,
    SettingsCycleProtocol,
    SettingsOpenCustomTheme,
    SettingsSaveCustomTheme,
    SettingsCancelCustomTheme,
    SettingsSelectCustomField(usize),
    SettingsToggleSharedDaemon,
    SettingsToggleClosePolicy,
    SettingsStepIdleTimeout(bool),
    SettingsPairClient,
    SettingsRevokeClient(String),
    SettingsProbeTool(String),
    SettingsSelectCandidate {
        profile_idx: usize,
        candidate_idx: usize,
    },
    SettingsPromoteProfile {
        profile_idx: usize,
        candidate_idx: usize,
    },
    SettingsEditConfig,
    FocusSidebar,
    FocusComposer,
    FocusFiles,
    Noop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HitPane {
    Sidebar,
    Center,
    Files,
}

/// Compute a centered frameless overlay rectangle clamped inside `total`.
pub fn centered_overlay_rect(total: Rect, max_w: u16, max_h: u16) -> Rect {
    let w = total
        .width
        .saturating_sub(4)
        .min(max_w)
        .max(20)
        .min(total.width);
    let h = total
        .height
        .saturating_sub(4)
        .min(max_h)
        .max(8)
        .min(total.height);
    let x = total.x + total.width.saturating_sub(w) / 2;
    let y = total.y + total.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

#[derive(Clone, Debug, Default)]
pub struct HitMap {
    regions: Vec<(Rect, HitAction)>,
}

impl HitMap {
    pub fn push(&mut self, rect: Rect, action: HitAction) {
        if rect.width > 0 && rect.height > 0 {
            self.regions.push((rect, action));
        }
    }

    pub fn hit_test(&self, col: u16, row: u16) -> Option<&HitAction> {
        self.regions.iter().rev().find_map(|(rect, action)| {
            let inside_x = col >= rect.x && col < rect.x.saturating_add(rect.width);
            let inside_y = row >= rect.y && row < rect.y.saturating_add(rect.height);
            (inside_x && inside_y).then_some(action)
        })
    }

    pub fn pane_at(&self, col: u16, row: u16) -> Option<HitPane> {
        self.regions.iter().rev().find_map(|(rect, action)| {
            let inside_x = col >= rect.x && col < rect.x.saturating_add(rect.width);
            let inside_y = row >= rect.y && row < rect.y.saturating_add(rect.height);
            if !(inside_x && inside_y) {
                return None;
            }
            match action {
                HitAction::FocusSidebar => Some(HitPane::Sidebar),
                HitAction::FocusComposer => Some(HitPane::Center),
                HitAction::FocusFiles => Some(HitPane::Files),
                _ => None,
            }
        })
    }
}

/// Fill `rect` with spaces using `bg` and `fg`.
pub fn fill_rect(buf: &mut Buffer, rect: Rect, bg: Color, fg: Color) {
    let style = Style::default().bg(bg).fg(fg);
    for y in rect.top()..rect.bottom() {
        for x in rect.left()..rect.right() {
            let cell = &mut buf[(x, y)];
            cell.set_symbol(" ");
            cell.set_style(style);
            cell.set_diff_option(CellDiffOption::None);
        }
    }
}

/// Draw a single-line styled span starting at `(x, y)` without exceeding `max_x`.
/// Expands `\t` to 4-column tab stops and preserves full grapheme clusters.
/// Returns the next column index after the written text.
pub fn put_text(buf: &mut Buffer, x: u16, y: u16, max_x: u16, text: &str, style: Style) -> u16 {
    if y >= buf.area.bottom() || x >= max_x || x >= buf.area.right() {
        return x;
    }
    let limit = max_x.min(buf.area.right());
    let mut cx = x;
    let mut tab_col = 0usize;
    for g in text.graphemes(true) {
        if g == "\n" || g == "\r" || g == "\r\n" {
            break;
        }
        if g == "\t" {
            let spaces = 4 - (tab_col % 4);
            for _ in 0..spaces {
                if cx >= limit {
                    return cx;
                }
                let cell = &mut buf[(cx, y)];
                cell.set_symbol(" ");
                cell.set_style(style);
                cell.set_diff_option(CellDiffOption::None);
                cx = cx.saturating_add(1);
                tab_col += 1;
            }
            continue;
        }
        let w = UnicodeWidthStr::width(g);
        if w == 0 {
            continue;
        }
        let cell_w = w.min(2) as u16;
        if cx.saturating_add(cell_w) > limit {
            break;
        }
        let cell = &mut buf[(cx, y)];
        cell.set_symbol(g);
        cell.set_style(style);
        cell.set_diff_option(CellDiffOption::None);
        if cell_w == 2 && cx + 1 < limit {
            let tail = &mut buf[(cx + 1, y)];
            tail.set_symbol("");
            tail.set_style(style);
            tail.set_diff_option(CellDiffOption::Skip);
        }
        cx = cx.saturating_add(cell_w);
        tab_col += cell_w as usize;
    }
    cx
}

/// Draw a horizontal divider using `─` across `rect.left()..rect.right()` at row `y`.
pub fn put_rule(buf: &mut Buffer, x: u16, y: u16, width: u16, fg: Color, bg: Color) {
    if y >= buf.area.bottom() || width == 0 {
        return;
    }
    let style = Style::default().fg(fg).bg(bg);
    let end = x.saturating_add(width).min(buf.area.right());
    for cx in x..end {
        let cell = &mut buf[(cx, y)];
        cell.set_symbol("─");
        cell.set_style(style);
        cell.set_diff_option(CellDiffOption::None);
    }
}

/// Compute display column width of a string, expanding `\t` on 4-column tab stops.
pub fn display_width(text: &str) -> usize {
    if !text.contains('\t') {
        return UnicodeWidthStr::width(text);
    }
    let mut col = 0usize;
    for g in text.graphemes(true) {
        if g == "\t" {
            col += 4 - (col % 4);
        } else {
            col += UnicodeWidthStr::width(g);
        }
    }
    col
}

/// Slice a single line horizontally starting at display column `scroll_x` for up to `max_cols`.
/// Expands `\t` to 4-column tab stops before slicing and never splits grapheme clusters.
pub fn slice_from_display_col(line: &str, scroll_x: usize, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let end_col = scroll_x.saturating_add(max_cols);
    let mut col = 0usize;
    let mut out = String::new();
    for g in line.graphemes(true) {
        if g == "\n" || g == "\r" || g == "\r\n" {
            break;
        }
        if g == "\t" {
            let spaces = 4 - (col % 4);
            for _ in 0..spaces {
                if col >= scroll_x && col < end_col {
                    out.push(' ');
                }
                col += 1;
                if col >= end_col {
                    return out;
                }
            }
            continue;
        }
        let gw = UnicodeWidthStr::width(g);
        if gw == 0 {
            continue;
        }
        let next_col = col + gw;
        if next_col <= scroll_x {
            col = next_col;
            continue;
        }
        if col < scroll_x {
            // Wide glyph straddles the left viewport edge: emit a pad space.
            if next_col <= end_col {
                out.push(' ');
            }
            col = next_col;
            continue;
        }
        if next_col > end_col {
            break;
        }
        out.push_str(g);
        col = next_col;
    }
    out
}

/// Truncate `text` to fit within `max_cols`, appending `…` when trimmed.
pub fn truncate_width(text: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if display_width(text) <= max_cols {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    let budget = max_cols.saturating_sub(1);
    for g in text.graphemes(true) {
        if g == "\t" {
            let spaces = 4 - (used % 4);
            if used + spaces > budget {
                break;
            }
            for _ in 0..spaces {
                out.push(' ');
            }
            used += spaces;
            continue;
        }
        let w = UnicodeWidthStr::width(g);
        if used + w > budget {
            break;
        }
        out.push_str(g);
        used += w;
    }
    out.push('…');
    out
}

/// Wrap text cleanly by terminal display columns, respecting explicit newlines.
pub fn wrap_text(text: &str, max_cols: usize) -> Vec<String> {
    let width = max_cols.max(1);
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut used = 0usize;
        for g in raw.graphemes(true) {
            if g == "\t" {
                let spaces = 4 - (used % 4);
                if used + spaces > width && !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                    used = 0;
                }
                for _ in 0..spaces.min(width) {
                    current.push(' ');
                }
                used += spaces.min(width);
                continue;
            }
            let cw = UnicodeWidthStr::width(g);
            if used + cw > width && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push_str(g);
            used += cw;
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}
