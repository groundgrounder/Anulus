//! Frameless left navigation rail (`Workspaces` / `History`) on `mantle` surface.

use super::layout::{HitAction, HitMap, fill_rect, put_text, truncate_width};
use crate::{
    app::state::{AppState, LeftTab},
    i18n::{Key, fmt1, history_status, role_badge, text},
};
use anulus_core::{Role, SessionOverview, agent::SessionState};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn render_sidebar(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    fill_rect(buf, area, theme.mantle, theme.fg_secondary);
    if area.height == 0 || area.width < 12 {
        return;
    }

    // Header tab row: `Workspaces`  `History`   `+ New`
    let y = area.top();
    let max_x = area.right().saturating_sub(1);
    let mut cx = area.left().saturating_add(1);

    let ws_label = text(state.lang, Key::WorkspacesTab);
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
    cx = ws_end.saturating_add(2);

    let hist_label = text(state.lang, Key::HistoryTab);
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

    let new_label = text(state.lang, Key::NewSessionBtn);
    let new_w = super::layout::display_width(new_label) as u16;
    if max_x > hist_end.saturating_add(new_w + 1) {
        let nx = max_x.saturating_sub(new_w);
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

    let body = Rect::new(
        area.left(),
        area.top().saturating_add(2),
        area.width,
        area.height.saturating_sub(2),
    );
    if body.height == 0 {
        return;
    }

    match state.left_tab {
        LeftTab::Workspaces => render_workspaces(state, body, buf, hits),
        LeftTab::History => render_history(state, body, buf, hits),
    }
}

fn render_workspaces(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    let mut y = area.top();
    let bottom = area.bottom();
    let inner_w = area.width.saturating_sub(2) as usize;
    let max_x = area.right().saturating_sub(1);

    // Pending dispatches section
    if !state.overview.pending_dispatches.is_empty() && y < bottom {
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            text(state.lang, Key::PendingDispatchSection),
            Style::default()
                .fg(theme.warn)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        y += 1;
        for dispatch in &state.overview.pending_dispatches {
            if y >= bottom {
                return;
            }
            let summary = format!("{} -> {}", dispatch.task_id, dispatch.target);
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(&summary, inner_w),
                Style::default().fg(theme.fg).bg(theme.mantle),
            );
            y += 1;
            if y >= bottom {
                return;
            }
            let allow_txt = text(state.lang, Key::AllowDispatchBtn);
            let deny_txt = text(state.lang, Key::DenyBtn);
            let ax = area.left() + 2;
            let a_end = put_text(
                buf,
                ax,
                y,
                max_x,
                allow_txt,
                Style::default().fg(theme.ok).bg(theme.mantle),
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
                Style::default().fg(theme.err).bg(theme.mantle),
            );
            hits.push(
                Rect::new(dx, y, d_end.saturating_sub(dx), 1),
                HitAction::ConfirmDispatch {
                    job_id: dispatch.job_id.clone(),
                    allow: false,
                },
            );
            y += 1;
        }
        y = y.saturating_add(1);
    }

    // Undelivered receipts section
    if !state.overview.undelivered_receipts.is_empty() && y < bottom {
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            text(state.lang, Key::UndeliveredReceiptSection),
            Style::default()
                .fg(theme.warn)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        y += 1;
        for receipt in &state.overview.undelivered_receipts {
            if y >= bottom {
                return;
            }
            let label = format!("{} · {}", receipt.task_id, receipt.status);
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(&label, inner_w),
                Style::default().fg(theme.fg).bg(theme.mantle),
            );
            y += 1;
            if y >= bottom {
                return;
            }
            let btn = text(state.lang, Key::MarkHandledBtn);
            let bx = area.left() + 2;
            let b_end = put_text(
                buf,
                bx,
                y,
                max_x,
                btn,
                Style::default().fg(theme.link).bg(theme.mantle),
            );
            hits.push(
                Rect::new(bx, y, b_end.saturating_sub(bx), 1),
                HitAction::DismissReceipt(receipt.receipt_id.clone()),
            );
            y += 1;
        }
        y = y.saturating_add(1);
    }

    // Workspace tiers: Level 1, Level 2, Level 3
    for (tier_role, tier_key) in [
        (Role::L1, Key::Level1Section),
        (Role::L2Interactive, Key::Level2Section),
        (Role::L3, Key::Level3Section),
    ] {
        let workspaces: Vec<_> = state
            .overview
            .workspaces
            .iter()
            .filter(|w| w.role == tier_role)
            .collect();
        if workspaces.is_empty() || y >= bottom {
            continue;
        }
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            text(state.lang, tier_key),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        y += 1;

        for ws in workspaces {
            if y >= bottom {
                return;
            }
            let selected = state.selected_workspace.as_deref() == Some(ws.id.as_str());
            let ws_style = if selected {
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.mantle)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_secondary).bg(theme.mantle)
            };
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(&ws.id, inner_w),
                ws_style,
            );
            hits.push(
                Rect::new(area.left(), y, area.width, 1),
                HitAction::SelectWorkspace(ws.id.clone()),
            );
            y += 1;

            let sessions: Vec<_> = state
                .overview
                .sessions
                .iter()
                .filter(|s| s.workspace == ws.id)
                .collect();
            for session in sessions {
                if y >= bottom {
                    return;
                }
                y = render_session_row(state, session, area, y, bottom, buf, hits);
            }
        }
        y = y.saturating_add(1);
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

fn render_session_row(
    state: &AppState,
    session: &SessionOverview,
    area: Rect,
    mut y: u16,
    bottom: u16,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> u16 {
    let theme = &state.theme;
    let is_active = state.history_preview.is_none()
        && state.active_session_id.as_deref() == Some(session.session_id.as_str());
    let bg = if is_active {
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
    let name_style = if is_active {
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

    // Abnormal exited retained sessions offer inline Retry Connection and Remove from List actions.
    if (session.protocol.state == SessionState::Exited || session.protocol.exit.is_some())
        && y < bottom
    {
        let retry_txt = text(state.lang, Key::RetryConnectBtn);
        let remove_txt = text(state.lang, Key::RemoveFromListBtn);
        let rx = area.left() + indent + 1;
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

    y
}

fn render_history(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let mut y = area.top();
    let bottom = area.bottom();

    if state.history_entries.is_empty() {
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

    for entry in &state.history_entries {
        if y >= bottom {
            return;
        }
        let is_previewing = state
            .history_preview
            .as_ref()
            .is_some_and(|p| p.session_id == entry.session_id);
        let bg = if is_previewing {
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
        let title_budget = inner_w.saturating_sub(badge.len() + 2);
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(title, title_budget),
            Style::default().fg(theme.fg_secondary).bg(bg),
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
        y += row_h;
    }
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
