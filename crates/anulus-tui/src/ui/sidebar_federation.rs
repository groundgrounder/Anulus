//! Sidebar federation rendering helpers: plain-text `@<peer_id>` tags and bottom offline notice.

use super::layout::{HitAction, HitMap, display_width, fill_rect, put_text, truncate_width};
use crate::{
    app::state::AppState,
    i18n::{Key, fmt1, role_badge},
};
use anulus_core::SessionOverview;
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};

const OFFLINE_FOOTER_MIN_HEIGHT: u16 = 8;

/// Return `true` when the left sidebar should reserve 1 bottom row for offline peer status.
pub(super) fn should_show_offline_footer(state: &AppState, area: Rect) -> bool {
    !state.is_remote_peer
        && area.height >= OFFLINE_FOOTER_MIN_HEIGHT
        && state.federation.peers.iter().any(|peer| !peer.online)
}

/// Render the single-row subtle offline notice at the bottom of the left sidebar.
pub(super) fn render_offline_footer(state: &AppState, area: Rect, buf: &mut Buffer) {
    if !should_show_offline_footer(state, area) {
        return;
    }
    let theme = &state.theme;
    let y = area.bottom().saturating_sub(1);
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let offline_names: Vec<&str> = state
        .federation
        .peers
        .iter()
        .filter(|peer| !peer.online)
        .map(|peer| peer.peer_id.as_str())
        .collect();
    if offline_names.is_empty() {
        return;
    }
    let joined = offline_names.join(", ");
    let notice = fmt1(state.lang, Key::SidebarPeerOfflineNotice, &joined);
    put_text(
        buf,
        area.left().saturating_add(1),
        y,
        max_x,
        &truncate_width(&notice, inner_w),
        Style::default().fg(theme.muted).bg(theme.mantle),
    );
}

/// Render a workspace header row, adding plain-text muted `@<peer>` for remote-only workspaces.
pub(super) fn render_workspace_row(
    state: &AppState,
    ws_id: &str,
    is_sel: bool,
    area: Rect,
    y: u16,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let is_active_ws = state.selected_workspace.as_deref() == Some(ws_id);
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
    let title = format!("{marker}{ws_id}");
    let remote_peer = (!state.is_remote_peer)
        .then(|| state.federation.remote_only_workspaces.get(ws_id))
        .flatten()
        .map(String::as_str);

    if let Some(peer_id) = remote_peer {
        render_titled_with_peer_tag(
            buf,
            area.left().saturating_add(1),
            y,
            max_x,
            &title,
            ws_style,
            None,
            peer_id,
            Style::default().fg(theme.muted).bg(bg),
        );
    } else {
        put_text(
            buf,
            area.left().saturating_add(1),
            y,
            max_x,
            &truncate_width(&title, inner_w),
            ws_style,
        );
    }
    hits.push(
        Rect::new(area.left(), y, area.width, 1),
        HitAction::SelectWorkspace(ws_id.to_owned()),
    );
}

/// Render a session's title and right-aligned role badge plus optional plain-text `@<peer>` tag.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_session_title_and_tags(
    state: &AppState,
    session: &SessionOverview,
    is_active: bool,
    is_sel: bool,
    bg: Color,
    name_x: u16,
    y: u16,
    max_x: u16,
    buf: &mut Buffer,
) {
    let theme = &state.theme;
    let title = session
        .title
        .as_deref()
        .or(session.label.as_deref())
        .or(session.task_id.as_deref())
        .unwrap_or(&session.session_id);
    let badge = role_badge(session.role);
    let name_style = if is_active || is_sel {
        Style::default()
            .fg(theme.fg)
            .bg(bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_secondary).bg(bg)
    };
    let muted_style = Style::default().fg(theme.muted).bg(bg);

    if let Some(peer_id) = state.session_peer_id(&session.session_id) {
        render_titled_with_peer_tag(
            buf,
            name_x,
            y,
            max_x,
            title,
            name_style,
            Some(badge),
            peer_id,
            muted_style,
        );
        return;
    }

    let badge_w = badge.len() as u16 + 1;
    let name_budget = max_x.saturating_sub(name_x).saturating_sub(badge_w) as usize;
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
            muted_style,
        );
    }
}

/// Draw a primary title on the left and a muted plain-text `@<peer_id>` (plus optional badge) on
/// the right, truncating the title first while staying grapheme- and CJK-width safe.
#[allow(clippy::too_many_arguments)]
fn render_titled_with_peer_tag(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    max_x: u16,
    title: &str,
    title_style: Style,
    badge: Option<&str>,
    peer_id: &str,
    tag_style: Style,
) {
    let avail = max_x.saturating_sub(x) as usize;
    if avail == 0 {
        return;
    }
    let peer_tag = format!("@{peer_id}");
    let peer_w = display_width(&peer_tag);
    let badge_w = badge.map_or(0, display_width);

    // Prefer keeping both badge and full `@peer` when enough room remains for the title.
    if let Some(badge_str) = badge
        && avail >= peer_w + badge_w + 6
    {
        let tail = format!("{badge_str} {peer_tag}");
        let tail_w = display_width(&tail);
        let title_budget = avail.saturating_sub(tail_w + 1);
        put_text(
            buf,
            x,
            y,
            max_x,
            &truncate_width(title, title_budget),
            title_style,
        );
        put_text(
            buf,
            max_x.saturating_sub(tail_w as u16),
            y,
            max_x,
            &tail,
            tag_style,
        );
        return;
    }

    // Tight width: drop badge first and keep full `@peer`, truncating title.
    if avail >= peer_w + 4 {
        let title_budget = avail.saturating_sub(peer_w + 1);
        put_text(
            buf,
            x,
            y,
            max_x,
            &truncate_width(title, title_budget),
            title_style,
        );
        put_text(
            buf,
            max_x.saturating_sub(peer_w as u16),
            y,
            max_x,
            &peer_tag,
            tag_style,
        );
        return;
    }

    // Very narrow width: compactly truncate `@peer` while preserving a readable title prefix.
    if avail >= 6 {
        let tag_budget = (avail / 2).max(3);
        let compact_tag = truncate_width(&peer_tag, tag_budget);
        let actual_tag_w = display_width(&compact_tag);
        let title_budget = avail.saturating_sub(actual_tag_w + 1);
        put_text(
            buf,
            x,
            y,
            max_x,
            &truncate_width(title, title_budget),
            title_style,
        );
        put_text(
            buf,
            max_x.saturating_sub(actual_tag_w as u16),
            y,
            max_x,
            &compact_tag,
            tag_style,
        );
        return;
    }

    put_text(buf, x, y, max_x, &truncate_width(title, avail), title_style);
}
