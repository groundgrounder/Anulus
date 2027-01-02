//! Frameless terminal workbench rendering entry point.

pub mod composer;
pub mod inspector;
pub mod layout;
pub mod markdown;
pub mod overlays;
pub mod picker;
pub mod prompts;
pub mod settings;
pub mod settings_editor;
pub mod sidebar;
pub mod sidebar_federation;
pub mod stats;
pub mod stream;

use self::{
    composer::render_statusline,
    inspector::render_inspector,
    layout::{HitAction, HitMap, WorkbenchAreas, fill_rect, put_text},
    overlays::render_overlay,
    sidebar::render_sidebar,
    stream::render_center,
};
use crate::{
    app::state::{AppState, Focus, InspectorTab, PreviewMode},
    i18n::{Key, text},
};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

/// Render the entire workbench into `buf`, returning interactive hit regions and optional cursor.
pub fn render(state: &AppState, buf: &mut Buffer) -> (HitMap, Option<(u16, u16)>) {
    let mut hits = HitMap::default();
    let areas = WorkbenchAreas::compute_responsive(
        buf.area,
        state.left_visible,
        state.right_visible,
        state.dual_show_right,
        state.compact_pane,
    );

    if let Some(nav) = areas.compact_nav {
        render_compact_nav(state, nav, buf, &mut hits);
    }
    if let Some(left) = areas.left {
        render_sidebar(state, left, buf, &mut hits);
    }
    let center_cursor = areas
        .center
        .and_then(|center| render_center(state, center, buf, &mut hits));
    let right_cursor = areas
        .right
        .and_then(|right| render_inspector(state, right, buf, &mut hits));
    let status_cursor = render_statusline(state, areas.status, buf, &mut hits);

    if state.overlay.is_some() {
        let mut overlay_hits = HitMap::default();
        let overlay_cursor = render_overlay(state, buf, &mut overlay_hits);
        return (overlay_hits, overlay_cursor);
    }

    let cursor = if state.vim.prompt_text().is_some() {
        center_cursor.or(status_cursor)
    } else {
        match state.focus {
            Focus::Files
                if state.inspector.tab == InspectorTab::Preview
                    && state.inspector.mode == PreviewMode::Source =>
            {
                right_cursor
            }
            Focus::Composer => center_cursor,
            Focus::Sidebar | Focus::Stream | Focus::Files => None,
        }
    };

    (hits, cursor)
}

fn render_compact_nav(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    fill_rect(buf, area, theme.crust, theme.muted);
    let y = area.top();
    let max_x = area.right().saturating_sub(1);
    let mut cx = area.left().saturating_add(1);
    let avail = max_x.saturating_sub(cx) as usize;

    let items = [
        (
            crate::app::state::CompactPane::Workspaces,
            Key::WorkspacesTab,
            " 1",
        ),
        (
            crate::app::state::CompactPane::Session,
            Key::SessionTab,
            " 2",
        ),
        (crate::app::state::CompactPane::Files, Key::FilesTab, " 3"),
    ];

    let full_w: usize = items
        .iter()
        .map(|(_, k, h)| layout::display_width(text(state.lang, *k)) + layout::display_width(h))
        .sum::<usize>()
        + 3 * (items.len() - 1);
    let show_hints = full_w <= avail;
    let sep = if show_hints { " · " } else { " " };
    let compact_w: usize = items
        .iter()
        .map(|(_, k, _)| layout::display_width(text(state.lang, *k)))
        .sum::<usize>()
        + (items.len() - 1);
    let sep = if !show_hints && compact_w + 4 <= avail {
        " · "
    } else {
        sep
    };

    for (idx, (pane, label_key, key_hint)) in items.into_iter().enumerate() {
        if idx > 0 {
            cx = put_text(
                buf,
                cx,
                y,
                max_x,
                sep,
                Style::default().fg(theme.rule_strong).bg(theme.crust),
            );
        }
        let active = state.compact_pane == pane;
        let label_style = if active {
            Style::default()
                .fg(theme.accent)
                .bg(theme.crust)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg_secondary).bg(theme.crust)
        };
        let start = cx;
        cx = put_text(buf, cx, y, max_x, text(state.lang, label_key), label_style);
        if show_hints {
            cx = put_text(
                buf,
                cx,
                y,
                max_x,
                key_hint,
                Style::default().fg(theme.muted).bg(theme.crust),
            );
        }
        hits.push(
            Rect::new(start, y, cx.saturating_sub(start), 1),
            HitAction::SelectCompactPane(pane),
        );
    }
}

pub(super) fn render_host_sync_federation(
    state: &AppState,
    area: Rect,
    mut y: u16,
    selected_client: Option<usize>,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> u16 {
    let theme = &state.theme;
    let max_x = area.right();
    let w = area.width as usize;
    y += 1;
    if y < area.bottom() {
        put_text(
            buf,
            area.left(),
            y,
            max_x,
            text(state.lang, Key::SettingsPeersSection),
            Style::default()
                .fg(theme.heading)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        y += 1;
    }
    if !state.is_remote_peer && !state.federation.peers.is_empty() {
        for peer in state.federation.peers.iter().take(4) {
            if y >= area.bottom() {
                break;
            }
            let transport = peer_transport_name(peer.transport);
            let status_tag = text(
                state.lang,
                if peer.online {
                    Key::SettingsPeerOnlineTag
                } else {
                    Key::SettingsPeerOfflineTag
                },
            );
            let dot_color = if peer.online { theme.ok } else { theme.warn };
            let cx = put_text(
                buf,
                area.left(),
                y,
                max_x,
                "  ● ",
                Style::default().fg(dot_color).bg(theme.mantle),
            );
            let row = format!(
                "@{} · {transport} · {} · {status_tag}",
                peer.peer_id, peer.target
            );
            let text_fg = if peer.online {
                theme.fg_secondary
            } else {
                theme.muted
            };
            put_text(
                buf,
                cx,
                y,
                max_x,
                &layout::truncate_width(&row, max_x.saturating_sub(cx) as usize),
                Style::default().fg(text_fg).bg(theme.mantle),
            );
            y += 1;
        }
    } else if state.configured_peers.is_empty() && y < area.bottom() {
        put_text(
            buf,
            area.left(),
            y,
            max_x,
            &format!("  {}", text(state.lang, Key::SettingsNoPeersEmpty)),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        y += 1;
    } else {
        for (peer_id, transport, target) in state.configured_peers.iter().take(4) {
            if y >= area.bottom() {
                break;
            }
            let row = format!("  @{peer_id} · {transport} · {target}");
            put_text(
                buf,
                area.left(),
                y,
                max_x,
                &layout::truncate_width(&row, w),
                Style::default().fg(theme.fg_secondary).bg(theme.mantle),
            );
            y += 1;
        }
    }
    if !state.is_remote_peer && y + 1 < area.bottom() {
        y += 1;
        let sec = text(state.lang, Key::SettingsPairedClientsSection);
        let btn = text(state.lang, Key::SettingsPairClientBtn);
        let bw = layout::display_width(btn) as u16;
        put_text(
            buf,
            area.left(),
            y,
            max_x.saturating_sub(bw + 1),
            sec,
            Style::default()
                .fg(theme.heading)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        let bx = max_x.saturating_sub(bw);
        let end = put_text(
            buf,
            bx,
            y,
            max_x,
            btn,
            Style::default()
                .fg(theme.link)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        hits.push(
            Rect::new(bx, y, end.saturating_sub(bx), 1),
            HitAction::SettingsPairClient,
        );
        y += 1;
        if state.paired_clients.is_empty() && y < area.bottom() {
            put_text(
                buf,
                area.left(),
                y,
                max_x,
                &format!("  {}", text(state.lang, Key::SettingsNoClientsEmpty)),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
            y += 1;
        } else {
            let start = selected_client
                .filter(|&sel| sel >= 4)
                .map_or(0, |sel| sel + 1 - 4);
            for (idx, client) in state.paired_clients.iter().enumerate().skip(start).take(4) {
                if y >= area.bottom() {
                    break;
                }
                let is_selected = selected_client == Some(idx);
                let bg = if is_selected {
                    theme.row_active
                } else {
                    theme.mantle
                };
                if is_selected {
                    fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
                }
                let tag = text(
                    state.lang,
                    if client.revoked {
                        Key::SettingsClientRevokedTag
                    } else {
                        Key::SettingsClientActiveTag
                    },
                );
                let rev_btn = text(state.lang, Key::SettingsRevokeClientBtn);
                let rw = if client.revoked {
                    0
                } else {
                    layout::display_width(rev_btn) as u16 + 1
                };
                let prefix = if is_selected { "› " } else { "  " };
                let line = format!("{prefix}{} · {} · {tag}", client.label, client.client_id);
                put_text(
                    buf,
                    area.left(),
                    y,
                    max_x.saturating_sub(rw),
                    &layout::truncate_width(&line, w.saturating_sub(rw as usize)),
                    Style::default()
                        .fg(if client.revoked {
                            theme.muted
                        } else if is_selected {
                            theme.fg
                        } else {
                            theme.fg_secondary
                        })
                        .bg(bg),
                );
                if !client.revoked {
                    let rx = max_x.saturating_sub(rw);
                    let rend = put_text(
                        buf,
                        rx,
                        y,
                        max_x,
                        rev_btn,
                        Style::default().fg(theme.err).bg(bg),
                    );
                    hits.push(
                        Rect::new(rx, y, rend.saturating_sub(rx), 1),
                        HitAction::SettingsRevokeClient(client.client_id.clone()),
                    );
                }
                y += 1;
            }
        }
        if let Some(bundle) = &state.last_pairing {
            for (k, v) in [
                (Key::SettingsPairingClientIdLabel, bundle.client_id.as_str()),
                (Key::SettingsPairingAddressLabel, bundle.listen.as_str()),
                (
                    Key::SettingsPairingFingerprintLabel,
                    bundle.cert_sha256.as_str(),
                ),
                (Key::SettingsPairingTokenLabel, bundle.token.as_str()),
            ] {
                if y >= area.bottom() {
                    break;
                }
                let line = format!("  {}: {v}", text(state.lang, k));
                put_text(
                    buf,
                    area.left(),
                    y,
                    max_x,
                    &layout::truncate_width(&line, w),
                    Style::default().fg(theme.accent).bg(theme.mantle),
                );
                y += 1;
            }
        }
    }
    y
}

const fn peer_transport_name(transport: anulus_core::PeerTransport) -> &'static str {
    match transport {
        anulus_core::PeerTransport::Ssh => "ssh",
        anulus_core::PeerTransport::Tls => "tls",
    }
}
