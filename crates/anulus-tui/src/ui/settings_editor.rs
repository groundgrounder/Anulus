//! Scrollable custom theme editor sub-view with clickable fields, cursor tracking, and discard notice.

use super::layout::{
    HitAction, HitMap, display_width, fill_rect, put_text, slice_from_display_col, truncate_width,
};
use crate::{
    app::state::{AppState, CustomThemeEditor},
    i18n::{Key, text},
};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

pub fn render_custom_theme_editor(
    state: &AppState,
    custom: &CustomThemeEditor,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    let bottom = area.bottom();
    let max_x = area.right();
    let action_y = bottom.saturating_sub(1);
    let notice_text = custom.error.as_deref().or_else(|| {
        custom
            .discard_armed
            .then(|| text(state.lang, Key::SettingsCustomDiscardConfirm))
    });
    let err_h = u16::from(notice_text.is_some());
    let list_end = action_y.saturating_sub(err_h);
    let list_h = list_end.saturating_sub(area.top()) as usize;
    let total_rows = custom.fields.len() + 1;
    let start_row = if list_h > 0 && custom.selected >= list_h {
        (custom.selected + 1 - list_h).min(total_rows.saturating_sub(list_h))
    } else {
        0
    };

    let mut cursor = None;
    for (y, row_idx) in (area.top()..).zip(start_row..total_rows) {
        if y >= list_end {
            break;
        }
        if row_idx == 0 {
            let is_sel = custom.selected == 0;
            let bg = if is_sel {
                theme.row_active
            } else {
                theme.mantle
            };
            fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
            let prefix = if is_sel { "› " } else { "  " };
            let line = format!(
                "{prefix}{}  {}",
                text(state.lang, Key::SettingsCustomInheritsLabel),
                custom.inherits
            );
            put_text(
                buf,
                area.left(),
                y,
                max_x,
                &truncate_width(&line, area.width as usize),
                Style::default().fg(theme.accent).bg(bg),
            );
            hits.push(
                Rect::new(area.left(), y, area.width, 1),
                HitAction::SettingsSelectCustomField(0),
            );
        } else {
            let (key, value) = &custom.fields[row_idx - 1];
            let is_sel = custom.selected == row_idx;
            let bg = if is_sel { theme.surface } else { theme.mantle };
            fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
            let prefix = if is_sel { "› " } else { "  " };
            let key_label = format!("{prefix}{key:<10} ");
            let key_end = put_text(
                buf,
                area.left(),
                y,
                max_x,
                &key_label,
                Style::default().fg(theme.fg_secondary).bg(bg),
            );
            let val_budget = max_x.saturating_sub(key_end) as usize;
            let cur_char = custom.cursor.min(value.chars().count());
            let cur_prefix: String = value.chars().take(cur_char).collect();
            let cur_col = display_width(&cur_prefix);
            let scroll_x = if val_budget > 0 && cur_col >= val_budget {
                cur_col + 1 - val_budget
            } else {
                0
            };
            let visible = slice_from_display_col(value, scroll_x, val_budget);
            put_text(
                buf,
                key_end,
                y,
                max_x,
                &visible,
                Style::default().fg(theme.fg).bg(bg),
            );
            hits.push(
                Rect::new(area.left(), y, area.width, 1),
                HitAction::SettingsSelectCustomField(row_idx),
            );
            if is_sel {
                let cx = key_end
                    .saturating_add(cur_col.saturating_sub(scroll_x) as u16)
                    .min(max_x.saturating_sub(1));
                cursor = Some((cx, y));
            }
        }
    }

    if list_h > 0 && total_rows > list_h {
        let up_mark = if start_row > 0 { "↑" } else { "" };
        let down_mark = if start_row + list_h < total_rows {
            "↓"
        } else {
            ""
        };
        let ind = format!("{up_mark}{down_mark} {}/{total_rows}", custom.selected + 1);
        let iw = display_width(&ind) as u16;
        if action_y < bottom && max_x > area.left() + iw + 18 {
            put_text(
                buf,
                max_x.saturating_sub(iw),
                action_y,
                max_x,
                &ind,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
    }

    if let Some(msg) = notice_text
        && list_end < action_y
    {
        let fg = if custom.error.is_some() {
            theme.err
        } else {
            theme.warn
        };
        put_text(
            buf,
            area.left(),
            list_end,
            max_x,
            &truncate_width(msg, area.width as usize),
            Style::default().fg(fg).bg(theme.mantle),
        );
    }

    if action_y < bottom {
        let save = text(state.lang, Key::SettingsCustomSaveBtn);
        let se = put_text(
            buf,
            area.left(),
            action_y,
            max_x,
            save,
            Style::default()
                .fg(theme.ok)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        hits.push(
            Rect::new(area.left(), action_y, se.saturating_sub(area.left()), 1),
            HitAction::SettingsSaveCustomTheme,
        );
        let cx = se.saturating_add(3);
        let ce = put_text(
            buf,
            cx,
            action_y,
            max_x,
            text(state.lang, Key::SettingsCustomCancelBtn),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        hits.push(
            Rect::new(cx, action_y, ce.saturating_sub(cx), 1),
            HitAction::SettingsCancelCustomTheme,
        );
    }

    cursor
}
