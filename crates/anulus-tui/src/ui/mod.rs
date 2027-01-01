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
