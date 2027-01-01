//! Frameless elevated overlay coordinator (`Quick Jump`, `Statistics`, `Settings`).

use super::{
    layout::{
        HitAction, HitMap, centered_overlay_rect, display_width, fill_rect, put_rule, put_text,
        truncate_width,
    },
    settings::render_settings_overlay,
    stats::render_stats_overlay,
};
use crate::{
    app::state::{AppState, OverlayState, QuickJumpKind, QuickJumpState},
    i18n::{Key, text},
};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

pub fn render_overlay(state: &AppState, buf: &mut Buffer, hits: &mut HitMap) -> Option<(u16, u16)> {
    let overlay = state.overlay.as_ref()?;
    match overlay {
        OverlayState::QuickJump(qj) => render_quick_jump(state, qj, buf, hits),
        OverlayState::Stats(st) => {
            render_stats_overlay(state, st, buf, hits);
            None
        }
        OverlayState::Settings(cfg) => render_settings_overlay(state, cfg, buf, hits),
    }
}

fn render_quick_jump(
    state: &AppState,
    qj: &QuickJumpState,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    let rect = centered_overlay_rect(buf.area, 76, 22);
    fill_rect(buf, rect, theme.mantle, theme.fg);
    hits.push(rect, HitAction::Noop);
    // Register full panel region as inert background so clicks inside do not dismiss.
    let max_x = rect.right().saturating_sub(2);
    let inner_x = rect.left().saturating_add(2);
    let inner_w = rect.width.saturating_sub(4) as usize;
    let mut y = rect.top();
    let bottom = rect.bottom();

    // Header
    let title_end = put_text(
        buf,
        inner_x,
        y,
        max_x,
        text(state.lang, Key::QuickJumpTitle),
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    let close_hint = text(state.lang, Key::CloseHintLabel);
    let cw = display_width(close_hint) as u16;
    if max_x > title_end.saturating_add(cw + 2) {
        let cx = max_x.saturating_sub(cw);
        let end = put_text(
            buf,
            cx,
            y,
            max_x,
            close_hint,
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        hits.push(
            Rect::new(cx, y, end.saturating_sub(cx), 1),
            HitAction::CloseOverlay,
        );
    }
    if !qj.filtered.is_empty() {
        let counter = format!("{}/{}", qj.selected + 1, qj.filtered.len());
        let cnt_w = display_width(&counter) as u16;
        let cnt_x = title_end.saturating_add(2);
        if max_x > cnt_x.saturating_add(cnt_w + cw + 2) {
            put_text(
                buf,
                cnt_x,
                y,
                max_x,
                &counter,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
    }
    y += 1;

    // Input bar (`surface` tier)
    let mut cursor_pos = None;
    if y < bottom {
        let input_rect = Rect::new(inner_x, y, rect.width.saturating_sub(4), 1);
        fill_rect(buf, input_rect, theme.surface, theme.fg);
        let prompt_end = put_text(
            buf,
            inner_x + 1,
            y,
            max_x,
            "› ",
            Style::default().fg(theme.accent).bg(theme.surface),
        );
        if qj.query.is_empty() {
            put_text(
                buf,
                prompt_end,
                y,
                max_x,
                &truncate_width(
                    text(state.lang, Key::QuickJumpPlaceholder),
                    inner_w.saturating_sub(3),
                ),
                Style::default().fg(theme.muted).bg(theme.surface),
            );
            cursor_pos = Some((prompt_end, y));
        } else {
            let shown = truncate_width(&qj.query, inner_w.saturating_sub(3));
            let end = put_text(
                buf,
                prompt_end,
                y,
                max_x,
                &shown,
                Style::default().fg(theme.fg).bg(theme.surface),
            );
            cursor_pos = Some((end.min(max_x), y));
        }
        y += 1;
    }

    if y < bottom {
        put_rule(
            buf,
            rect.left() + 1,
            y,
            rect.width.saturating_sub(2),
            theme.rule,
            theme.mantle,
        );
        y += 1;
    }

    if qj.filtered.is_empty() {
        if y < bottom {
            put_text(
                buf,
                inner_x,
                y,
                max_x,
                text(state.lang, Key::QuickJumpEmpty),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
        return cursor_pos;
    }

    let list_h = bottom.saturating_sub(y) as usize;
    let scroll = if qj.selected >= list_h && list_h > 0 {
        qj.selected + 1 - list_h
    } else {
        0
    };

    for (offset, &item_idx) in qj.filtered.iter().skip(scroll).take(list_h).enumerate() {
        let Some(item) = qj.items.get(item_idx) else {
            continue;
        };
        let ry = y + offset as u16;
        let filtered_idx = scroll + offset;
        let selected = filtered_idx == qj.selected;
        let bg = if selected {
            theme.row_active
        } else {
            theme.mantle
        };
        fill_rect(
            buf,
            Rect::new(rect.left() + 1, ry, rect.width.saturating_sub(2), 1),
            bg,
            theme.fg,
        );
        let kind_key = match item.kind {
            QuickJumpKind::Command => Key::QuickJumpKindCommand,
            QuickJumpKind::Session => Key::QuickJumpKindSession,
            QuickJumpKind::History => Key::QuickJumpKindHistory,
            QuickJumpKind::File => Key::QuickJumpKindFile,
        };
        let kind_label = text(state.lang, kind_key);
        let kw = display_width(kind_label) as u16;
        let kx = max_x.saturating_sub(kw);
        let mark = if selected { "› " } else { "  " };
        let line = if item.detail.is_empty() {
            format!("{mark}{}", item.label)
        } else {
            format!("{mark}{}  {}", item.label, item.detail)
        };
        let budget = kx.saturating_sub(inner_x).saturating_sub(1) as usize;
        put_text(
            buf,
            inner_x,
            ry,
            kx,
            &truncate_width(&line, budget),
            Style::default()
                .fg(if selected {
                    theme.accent
                } else {
                    theme.fg_secondary
                })
                .bg(bg),
        );
        put_text(
            buf,
            kx,
            ry,
            max_x,
            kind_label,
            Style::default().fg(theme.muted).bg(bg),
        );
        hits.push(
            Rect::new(rect.left() + 1, ry, rect.width.saturating_sub(2), 1),
            HitAction::QuickJumpPick(filtered_idx),
        );
    }

    cursor_pos
}
