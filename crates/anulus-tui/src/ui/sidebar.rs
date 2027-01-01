//! Frameless left navigation rail (`Workspaces` / `History`) on `mantle` surface.

use super::layout::{HitAction, HitMap, fill_rect, put_text, truncate_width};
use crate::{
    app::{
        input_rails::{SidebarItem, sidebar_items},
        state::{AppState, Focus, LeftTab},
    },
    i18n::{Key, fmt1, history_status, role_badge, text},
};
use anulus_core::{Role, SessionHistoryEntry, SessionOverview, agent::SessionState};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SidebarSection {
    None,
    PendingDispatches,
    UndeliveredReceipts,
    Tier(Role),
}

fn item_section(state: &AppState, item: &SidebarItem) -> SidebarSection {
    match item {
        SidebarItem::PendingDispatch { .. } => SidebarSection::PendingDispatches,
        SidebarItem::UndeliveredReceipt { .. } => SidebarSection::UndeliveredReceipts,
        SidebarItem::Workspace { id } => state
            .overview
            .workspaces
            .iter()
            .find(|w| w.id == *id)
            .map_or(SidebarSection::None, |w| SidebarSection::Tier(w.role)),
        SidebarItem::Session { session_id, .. } => state
            .overview
            .sessions
            .iter()
            .find(|s| s.session_id == *session_id)
            .and_then(|s| {
                state
                    .overview
                    .workspaces
                    .iter()
                    .find(|w| w.id == s.workspace)
                    .map(|w| SidebarSection::Tier(w.role))
            })
            .unwrap_or(SidebarSection::None),
        SidebarItem::History { .. } => SidebarSection::None,
    }
}

fn exited_wraps(state: &AppState, area_w: u16, indent: u16) -> bool {
    let retry_w = super::layout::display_width(text(state.lang, Key::RetryConnectBtn)) as u16;
    let remove_w = super::layout::display_width(text(state.lang, Key::RemoveFromListBtn)) as u16;
    let avail = area_w.saturating_sub(indent + 2);
    retry_w.saturating_add(2).saturating_add(remove_w) > avail
}

fn item_height(state: &AppState, item: &SidebarItem, max_h: usize, area_w: u16) -> usize {
    match item {
        SidebarItem::PendingDispatch { .. } | SidebarItem::UndeliveredReceipt { .. } => 2,
        SidebarItem::Workspace { .. } => 1,
        SidebarItem::Session {
            exited: true,
            parent_session_id,
            ..
        } => {
            let indent = if parent_session_id.is_some() { 3 } else { 2 };
            if exited_wraps(state, area_w, indent) {
                3
            } else {
                2
            }
        }
        SidebarItem::Session { exited: false, .. } => 1,
        SidebarItem::History { .. } => {
            if max_h >= 2 {
                2
            } else {
                1
            }
        }
    }
}

fn rows_for_range(
    state: &AppState,
    items: &[SidebarItem],
    start: usize,
    end: usize,
    h: usize,
    area_w: u16,
) -> usize {
    let mut rows = 0usize;
    let mut prev_sec: Option<SidebarSection> = None;
    for item in &items[start..=end] {
        let sec = item_section(state, item);
        if prev_sec != Some(sec) {
            if prev_sec.is_some() {
                rows += 1;
            }
            if sec != SidebarSection::None {
                rows += 1;
            }
            prev_sec = Some(sec);
        }
        rows += item_height(state, item, h, area_w);
    }
    rows
}

fn effective_scroll(state: &AppState, items: &[SidebarItem], view_h: usize, area_w: u16) -> usize {
    if items.is_empty() || view_h == 0 {
        return 0;
    }
    let mut scroll = state.sidebar_scroll.min(items.len() - 1);
    if state.focus != Focus::Sidebar {
        return scroll;
    }
    let sel = state.sidebar_selected.min(items.len() - 1);
    if sel < scroll {
        scroll = sel;
    }
    while scroll < sel && rows_for_range(state, items, scroll, sel, view_h, area_w) > view_h {
        scroll += 1;
    }
    scroll
}

pub fn render_sidebar(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    fill_rect(buf, area, theme.mantle, theme.fg_secondary);
    hits.push(area, HitAction::FocusSidebar);
    if area.height == 0 || area.width < 12 {
        return;
    }

    // Header tab row: optional `▍ ` focus marker + `Workspaces`  `History`   `+ New`
    // Automatically tightens spacing so `+ New` fits cleanly in 25-26 col Dual English sidebars.
    let y = area.top();
    let max_x = area.right();
    let ws_label = text(state.lang, Key::WorkspacesTab);
    let hist_label = text(state.lang, Key::HistoryTab);
    let new_label = text(state.lang, Key::NewSessionBtn);
    let ws_w = super::layout::display_width(ws_label) as u16;
    let hist_w = super::layout::display_width(hist_label) as u16;
    let new_w = super::layout::display_width(new_label) as u16;
    let wide_header = 2 + ws_w + 2 + hist_w + 2 + new_w <= area.width;
    let gap = if wide_header { 2u16 } else { 1u16 };
    let mut cx = if state.focus == Focus::Sidebar {
        let mark = if wide_header { "▍ " } else { "▍" };
        put_text(
            buf,
            area.left(),
            y,
            max_x,
            mark,
            Style::default().fg(theme.accent).bg(theme.mantle),
        )
    } else if wide_header {
        area.left().saturating_add(1)
    } else {
        area.left()
    };

    let ws_style = if state.left_tab == LeftTab::Workspaces {
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted).bg(theme.mantle)
    };
    let ws_end = put_text(buf, cx, y, max_x, ws_label, ws_style);
    hits.push(
        Rect::new(cx, y, ws_end.saturating_sub(cx), 1),
        HitAction::SelectLeftTab(LeftTab::Workspaces),
    );
    cx = ws_end.saturating_add(gap);

    let hist_style = if state.left_tab == LeftTab::History {
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted).bg(theme.mantle)
    };
    let hist_end = put_text(buf, cx, y, max_x, hist_label, hist_style);
    hits.push(
        Rect::new(cx, y, hist_end.saturating_sub(cx), 1),
        HitAction::SelectLeftTab(LeftTab::History),
    );

    if max_x >= hist_end.saturating_add(new_w + 1) {
        let right_pad = u16::from(max_x > hist_end.saturating_add(new_w + 1));
        let nx = max_x.saturating_sub(new_w + right_pad);
        let end = put_text(
            buf,
            nx,
            y,
            max_x,
            new_label,
            Style::default().fg(theme.accent).bg(theme.mantle),
        );
        hits.push(
            Rect::new(nx, y, end.saturating_sub(nx), 1),
            HitAction::OpenNewSession,
        );
    }

    if let Some(peer_id) = &state.remote_peer_id
        && area.height >= 2
    {
        let badge = format!("@{peer_id}");
        put_text(
            buf,
            area.left().saturating_add(1),
            y.saturating_add(1),
            max_x,
            &truncate_width(&badge, area.width.saturating_sub(2) as usize),
            Style::default().fg(theme.heading).bg(theme.mantle),
        );
    }

    let body = Rect::new(
        area.left(),
        area.top().saturating_add(2),
        area.width,
        area.height.saturating_sub(2),
    );
    if body.height == 0 {
        return;
    }

    let items = sidebar_items(state);
    match state.left_tab {
        LeftTab::Workspaces => render_workspaces(state, &items, body, buf, hits),
        LeftTab::History => render_history(state, &items, body, buf, hits),
    }
}

fn render_section_header(
    state: &AppState,
    section: SidebarSection,
    area: Rect,
    y: u16,
    buf: &mut Buffer,
) {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let (key, color, bold) = match section {
        SidebarSection::PendingDispatches => (Key::PendingDispatchSection, theme.warn, true),
        SidebarSection::UndeliveredReceipts => (Key::UndeliveredReceiptSection, theme.warn, true),
        SidebarSection::Tier(Role::L1) => (Key::Level1Section, theme.muted, false),
        SidebarSection::Tier(Role::L2Interactive) => (Key::Level2Section, theme.muted, false),
        SidebarSection::Tier(Role::L3) => (Key::Level3Section, theme.muted, false),
        _ => return,
    };
    let mut style = Style::default().fg(color).bg(theme.mantle);
    if bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    put_text(buf, area.left() + 1, y, max_x, text(state.lang, key), style);
}

fn render_workspaces(
    state: &AppState,
    items: &[SidebarItem],
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    let mut y = area.top();
    let bottom = area.bottom();
    let inner_w = area.width.saturating_sub(2) as usize;
    let max_x = area.right().saturating_sub(1);
    let focused = state.focus == Focus::Sidebar;
    let selected = state.sidebar_selected.min(items.len().saturating_sub(1));
    let scroll = effective_scroll(state, items, area.height as usize, area.width);
    let mut prev_section: Option<SidebarSection> = None;

    for (idx, item) in items.iter().enumerate().skip(scroll) {
        if y >= bottom {
            break;
        }
        let sec = item_section(state, item);
        if prev_section != Some(sec) {
            if prev_section.is_some() {
                y = y.saturating_add(1);
                if y >= bottom {
                    break;
                }
            }
            if sec != SidebarSection::None {
                render_section_header(state, sec, area, y, buf);
                y += 1;
                if y >= bottom {
                    break;
                }
            }
            prev_section = Some(sec);
        }

        let is_sel = focused && idx == selected;
        match item {
            SidebarItem::PendingDispatch { job_id } => {
                if let Some(dispatch) = state
                    .overview
                    .pending_dispatches
                    .iter()
                    .find(|d| d.job_id == *job_id)
                {
                    let bg = if is_sel { theme.surface } else { theme.mantle };
                    fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
                    let marker = if is_sel { "› " } else { "" };
                    let summary = format!("{marker}{} -> {}", dispatch.task_id, dispatch.target);
                    put_text(
                        buf,
                        area.left() + 1,
                        y,
                        max_x,
                        &truncate_width(&summary, inner_w),
                        Style::default().fg(theme.fg).bg(bg),
                    );
                    y += 1;
                    if y < bottom {
                        let allow_txt = text(state.lang, Key::AllowDispatchBtn);
                        let deny_txt = text(state.lang, Key::DenyBtn);
                        let ax = area.left() + 2;
                        let a_end = put_text(
                            buf,
                            ax,
                            y,
                            max_x,
                            allow_txt,
                            Style::default().fg(theme.ok).bg(bg),
                        );
                        hits.push(
                            Rect::new(ax, y, a_end.saturating_sub(ax), 1),
                            HitAction::ConfirmDispatch {
                                job_id: dispatch.job_id.clone(),
                                allow: true,
                            },
                        );
                        let dx = a_end.saturating_add(2);
                        let d_end = put_text(
                            buf,
                            dx,
                            y,
                            max_x,
                            deny_txt,
                            Style::default().fg(theme.err).bg(bg),
                        );
                        hits.push(
                            Rect::new(dx, y, d_end.saturating_sub(dx), 1),
                            HitAction::ConfirmDispatch {
                                job_id: dispatch.job_id.clone(),
                                allow: false,
                            },
                        );
                        let hint_x = d_end.saturating_add(2);
                        let hint_txt = text(state.lang, Key::SidebarDispatchKeys);
                        if max_x > hint_x + super::layout::display_width(hint_txt) as u16 {
                            put_text(
                                buf,
                                hint_x,
                                y,
                                max_x,
                                hint_txt,
                                Style::default().fg(theme.muted).bg(bg),
                            );
                        }
                        y += 1;
                    }
                }
            }
            SidebarItem::UndeliveredReceipt { receipt_id } => {
                if let Some(receipt) = state
                    .overview
                    .undelivered_receipts
                    .iter()
                    .find(|r| r.receipt_id == *receipt_id)
                {
                    let bg = if is_sel { theme.surface } else { theme.mantle };
                    fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
                    let marker = if is_sel { "› " } else { "" };
                    let label = format!("{marker}{} · {}", receipt.task_id, receipt.status);
                    put_text(
                        buf,
                        area.left() + 1,
                        y,
                        max_x,
                        &truncate_width(&label, inner_w),
                        Style::default().fg(theme.fg).bg(bg),
                    );
                    y += 1;
                    if y < bottom {
                        let btn = text(state.lang, Key::MarkHandledBtn);
                        let bx = area.left() + 2;
                        let b_end = put_text(
                            buf,
                            bx,
                            y,
                            max_x,
                            btn,
                            Style::default().fg(theme.link).bg(bg),
                        );
                        hits.push(
                            Rect::new(bx, y, b_end.saturating_sub(bx), 1),
                            HitAction::DismissReceipt(receipt.receipt_id.clone()),
                        );
                        let hint_x = b_end.saturating_add(2);
                        let hint_txt = text(state.lang, Key::SidebarReceiptKeys);
                        if max_x > hint_x + super::layout::display_width(hint_txt) as u16 {
                            put_text(
                                buf,
                                hint_x,
                                y,
                                max_x,
                                hint_txt,
                                Style::default().fg(theme.muted).bg(bg),
                            );
                        }
                        y += 1;
                    }
                }
            }
            SidebarItem::Workspace { id } => {
                if let Some(ws) = state.overview.workspaces.iter().find(|w| w.id == *id) {
                    let is_active_ws = state.selected_workspace.as_deref() == Some(ws.id.as_str());
                    let bg = if is_sel { theme.surface } else { theme.mantle };
                    if is_sel {
                        fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
                    }
                    let marker = if is_sel { "› " } else { "" };
                    let ws_style = if is_active_ws || is_sel {
                        Style::default()
                            .fg(theme.fg)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.fg_secondary).bg(bg)
                    };
                    put_text(
                        buf,
                        area.left() + 1,
                        y,
                        max_x,
                        &truncate_width(&format!("{marker}{}", ws.id), inner_w),
                        ws_style,
                    );
                    hits.push(
                        Rect::new(area.left(), y, area.width, 1),
                        HitAction::SelectWorkspace(ws.id.clone()),
                    );
                    y += 1;
                }
            }
            SidebarItem::Session { session_id, .. } => {
                if let Some(session) = state
                    .overview
                    .sessions
                    .iter()
                    .find(|s| s.session_id == *session_id)
                {
                    y = render_session_row(state, session, is_sel, area, y, bottom, buf, hits);
                }
            }
            SidebarItem::History { .. } => {}
        }
    }

    if state.overview.sessions.is_empty() && y < bottom {
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(text(state.lang, Key::NoSessionsEmpty), inner_w),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_session_row(
    state: &AppState,
    session: &SessionOverview,
    is_sel: bool,
    area: Rect,
    mut y: u16,
    bottom: u16,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> u16 {
    let theme = &state.theme;
    let is_active = state.history_preview.is_none()
        && state.active_session_id.as_deref() == Some(session.session_id.as_str());
    let bg = if is_sel {
        theme.surface
    } else if is_active {
        theme.row_active
    } else {
        theme.mantle
    };
    fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);

    let indent = if session.parent_session_id.is_some() {
        3u16
    } else {
        2u16
    };
    let dot_color = session_state_color(session, theme);
    let max_x = area.right().saturating_sub(1);
    let badge = role_badge(session.role);
    let badge_w = badge.len() as u16 + 1;
    if is_sel {
        put_text(
            buf,
            area.left(),
            y,
            max_x,
            "›",
            Style::default()
                .fg(theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        );
    }
    let dot_x = area.left().saturating_add(indent);
    put_text(
        buf,
        dot_x,
        y,
        max_x,
        "●",
        Style::default().fg(dot_color).bg(bg),
    );

    let title = session
        .title
        .as_deref()
        .or(session.label.as_deref())
        .or(session.task_id.as_deref())
        .unwrap_or(&session.session_id);
    let name_x = dot_x.saturating_add(2);
    let name_budget = max_x.saturating_sub(name_x).saturating_sub(badge_w) as usize;
    let name_style = if is_active || is_sel {
        Style::default()
            .fg(theme.fg)
            .bg(bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_secondary).bg(bg)
    };
    put_text(
        buf,
        name_x,
        y,
        max_x,
        &truncate_width(title, name_budget),
        name_style,
    );
    if max_x > badge_w + name_x {
        put_text(
            buf,
            max_x.saturating_sub(badge.len() as u16),
            y,
            max_x,
            badge,
            Style::default().fg(theme.muted).bg(bg),
        );
    }
    hits.push(
        Rect::new(area.left(), y, area.width, 1),
        HitAction::SelectSession(session.session_id.clone()),
    );
    y += 1;

    if (session.protocol.state == SessionState::Exited || session.protocol.exit.is_some())
        && y < bottom
    {
        let retry_txt = text(state.lang, Key::RetryConnectBtn);
        let remove_txt = text(state.lang, Key::RemoveFromListBtn);
        let rx = area.left() + indent + 1;
        let wraps = exited_wraps(state, area.width, indent);
        let r_end = put_text(
            buf,
            rx,
            y,
            max_x,
            retry_txt,
            Style::default().fg(theme.accent).bg(theme.mantle),
        );
        hits.push(
            Rect::new(rx, y, r_end.saturating_sub(rx), 1),
            HitAction::RetryExited(session.session_id.clone()),
        );
        if wraps {
            y += 1;
            if y < bottom {
                let d_end = put_text(
                    buf,
                    rx,
                    y,
                    max_x,
                    remove_txt,
                    Style::default().fg(theme.err).bg(theme.mantle),
                );
                hits.push(
                    Rect::new(rx, y, d_end.saturating_sub(rx), 1),
                    HitAction::DismissExited(session.session_id.clone()),
                );
                y += 1;
            }
        } else {
            let dx = r_end.saturating_add(2);
            if dx < max_x {
                let d_end = put_text(
                    buf,
                    dx,
                    y,
                    max_x,
                    remove_txt,
                    Style::default().fg(theme.err).bg(theme.mantle),
                );
                hits.push(
                    Rect::new(dx, y, d_end.saturating_sub(dx), 1),
                    HitAction::DismissExited(session.session_id.clone()),
                );
            }
            y += 1;
        }
    }

    y
}

fn render_history(
    state: &AppState,
    items: &[SidebarItem],
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let mut y = area.top();
    let bottom = area.bottom();

    if items.is_empty() {
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(text(state.lang, Key::HistoryEmpty), inner_w),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        return;
    }

    let focused = state.focus == Focus::Sidebar;
    let selected = state.sidebar_selected.min(items.len().saturating_sub(1));
    let scroll = effective_scroll(state, items, area.height as usize, area.width);

    for (idx, item) in items.iter().enumerate().skip(scroll) {
        if y >= bottom {
            return;
        }
        let SidebarItem::History { entry } = item else {
            continue;
        };
        let is_sel = focused && idx == selected;
        y = render_history_row(
            state, entry, is_sel, area, y, bottom, inner_w, max_x, buf, hits,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_history_row(
    state: &AppState,
    entry: &SessionHistoryEntry,
    is_sel: bool,
    area: Rect,
    y: u16,
    bottom: u16,
    inner_w: usize,
    max_x: u16,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> u16 {
    let theme = &state.theme;
    let is_previewing = state
        .history_preview
        .as_ref()
        .is_some_and(|p| p.session_id == entry.session_id);
    let bg = if is_sel {
        theme.surface
    } else if is_previewing {
        theme.row_active
    } else {
        theme.mantle
    };
    let row_h = if y + 1 < bottom { 2 } else { 1 };
    fill_rect(
        buf,
        Rect::new(area.left(), y, area.width, row_h),
        bg,
        theme.fg,
    );

    let badge = role_badge(entry.role);
    let title = if entry.title.trim().is_empty() {
        &entry.session_id
    } else {
        &entry.title
    };
    let marker = if is_sel { "› " } else { "" };
    let title_budget = inner_w.saturating_sub(badge.len() + 2);
    put_text(
        buf,
        area.left() + 1,
        y,
        max_x,
        &truncate_width(&format!("{marker}{title}"), title_budget),
        Style::default()
            .fg(if is_sel { theme.fg } else { theme.fg_secondary })
            .bg(bg),
    );
    put_text(
        buf,
        max_x.saturating_sub(badge.len() as u16),
        y,
        max_x,
        badge,
        Style::default().fg(theme.muted).bg(bg),
    );

    if row_h == 2 {
        let meta = format!(
            "{} · {}",
            history_status(state.lang, entry.status),
            format_relative_time(state.lang, entry.updated_at_ms)
        );
        put_text(
            buf,
            area.left() + 2,
            y + 1,
            max_x,
            &truncate_width(&meta, inner_w.saturating_sub(1)),
            Style::default().fg(theme.muted).bg(bg),
        );
    }

    hits.push(
        Rect::new(area.left(), y, area.width, row_h),
        HitAction::ActivateHistory(Box::new(entry.clone())),
    );
    y + row_h
}

pub fn session_state_color(
    session: &SessionOverview,
    theme: &crate::theme::Theme,
) -> ratatui_core::style::Color {
    if session.protocol.exit.is_some() || session.protocol.state == SessionState::Exited {
        theme.err
    } else if !session.protocol.pending_approvals.is_empty()
        || session.protocol.state == SessionState::AwaitingApproval
        || session.waiting_reply
    {
        theme.warn
    } else if session.protocol.state == SessionState::Running
        || session.protocol.active_turn.is_some()
    {
        theme.accent
    } else {
        theme.ok
    }
}

pub fn session_state_key(session: &SessionOverview) -> Key {
    if session.protocol.exit.is_some() || session.protocol.state == SessionState::Exited {
        Key::StateExited
    } else if session.waiting_reply {
        Key::StateAwaitingReply
    } else if !session.protocol.pending_approvals.is_empty()
        || session.protocol.state == SessionState::AwaitingApproval
    {
        Key::StatePendingConfirm
    } else {
        match session.protocol.state {
            SessionState::Starting | SessionState::Handshaking | SessionState::Opening => {
                Key::StateConnecting
            }
            SessionState::Running => Key::StateRunning,
            SessionState::Cancelling | SessionState::Closing => Key::StateStopping,
            SessionState::Ready => Key::StateReady,
            SessionState::AwaitingApproval => Key::StatePendingConfirm,
            SessionState::Exited => Key::StateExited,
        }
    }
}

fn format_relative_time(lang: crate::i18n::TuiLanguage, updated_at_ms: i64) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let delta_sec = (now_ms - updated_at_ms).max(0) / 1000;
    if delta_sec < 60 {
        text(lang, Key::HistoryJustNow).into()
    } else if delta_sec < 3600 {
        fmt1(lang, Key::HistoryMinutesAgo, &(delta_sec / 60).to_string())
    } else if delta_sec < 86_400 {
        fmt1(lang, Key::HistoryHoursAgo, &(delta_sec / 3600).to_string())
    } else {
        fmt1(lang, Key::HistoryDaysAgo, &(delta_sec / 86_400).to_string())
    }
}
