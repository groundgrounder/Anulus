//! Frameless inline approval and multi-question user input cards (`mantle` surface).

use super::layout::{HitAction, HitMap, display_width, fill_rect, put_text, truncate_width};
use crate::{
    app::state::{AppState, FieldDraft, Focus, UserInputFormState},
    i18n::{Key, TuiLanguage, text},
    theme::Theme,
};
use anulus_core::agent::{ApprovalDecision, ApprovalRequest, UserInputFieldKind};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

/// Compute rows needed to render active inline prompts for the current session.
pub fn prompt_height(state: &AppState) -> u16 {
    if state.history_preview.is_some() {
        return 0;
    }
    let Some(transcript) = state.active_transcript() else {
        return 0;
    };
    let mut rows: u16 = 0;
    if transcript.pending_approvals.values().next().is_some() {
        rows = rows.saturating_add(4);
    }
    if let Some(form) = transcript.pending_user_inputs.values().next() {
        rows = rows.saturating_add(estimate_form_rows(form));
    }
    rows
}

fn estimate_form_rows(form: &UserInputFormState) -> u16 {
    // Header + padding + each field + optional notice/error + submit bar.
    let mut rows: u16 = 3;
    for field in &form.request.fields {
        rows = rows.saturating_add(1); // label
        match field.kind {
            UserInputFieldKind::SingleSelect | UserInputFieldKind::MultiSelect => {
                rows = rows.saturating_add(field.options.len() as u16);
                if field.allow_other {
                    rows = rows.saturating_add(1);
                }
            }
            UserInputFieldKind::Boolean
            | UserInputFieldKind::Text
            | UserInputFieldKind::Integer
            | UserInputFieldKind::Number => {
                rows = rows.saturating_add(1);
            }
        }
    }
    if form.confirm_blank_optional {
        rows = rows.saturating_add(1);
    }
    if form.error.is_some() {
        rows = rows.saturating_add(1);
    }
    rows.clamp(4, 18)
}

/// Render the top pending approval or user input card within `area`.
pub fn render_prompts(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    if state.history_preview.is_some() || area.height == 0 || area.width < 12 {
        return;
    }
    let Some(transcript) = state.active_transcript() else {
        return;
    };
    let mut y = area.top();
    let bottom = area.bottom();

    if let Some(req) = transcript.pending_approvals.values().next() {
        let card_h = 4u16.min(bottom.saturating_sub(y));
        if card_h > 0 {
            let card = Rect::new(area.left(), y, area.width, card_h);
            let focused_btn = (state.focus == Focus::Composer && state.composer.is_empty())
                .then_some(state.approval_selected);
            render_approval_card(req, focused_btn, card, &state.theme, state.lang, buf, hits);
            y = y.saturating_add(card_h);
        }
    }

    if let Some(form) = transcript.pending_user_inputs.values().next()
        && y < bottom
    {
        let card_h = bottom.saturating_sub(y);
        let card = Rect::new(area.left(), y, area.width, card_h);
        render_user_input_card(form, card, &state.theme, state.lang, buf, hits);
    }
}

fn render_approval_card(
    req: &ApprovalRequest,
    focused_btn: Option<usize>,
    area: Rect,
    theme: &Theme,
    lang: TuiLanguage,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    fill_rect(buf, area, theme.mantle, theme.fg);
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(4) as usize;
    let id = req.id;

    for row in area.top()..area.bottom() {
        put_text(
            buf,
            area.left(),
            row,
            area.right(),
            "▍",
            Style::default().fg(theme.warn).bg(theme.mantle),
        );
    }

    let y0 = area.top();
    put_text(
        buf,
        area.left() + 2,
        y0,
        max_x,
        text(lang, Key::ApprovalTitle),
        Style::default()
            .fg(theme.warn)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    if y0 + 1 < area.bottom() {
        let title = req
            .title
            .as_deref()
            .unwrap_or_else(|| text(lang, Key::ApprovalTitle));
        put_text(
            buf,
            area.left() + 2,
            y0 + 1,
            max_x,
            &truncate_width(title, inner_w),
            Style::default().fg(theme.fg).bg(theme.mantle),
        );
    }
    if y0 + 2 < area.bottom() {
        let ay = y0 + 2;
        let mut cx = area.left() + 2;
        for (idx, (label_key, hotkey, color, decision)) in [
            (
                Key::AllowOnceBtn,
                " [y]",
                theme.ok,
                ApprovalDecision::AllowOnce,
            ),
            (
                Key::AlwaysAllowBtn,
                " [a]",
                theme.accent,
                ApprovalDecision::AllowAlways,
            ),
            (Key::DenyBtn, " [n]", theme.err, ApprovalDecision::Deny),
        ]
        .into_iter()
        .enumerate()
        {
            let is_sel = focused_btn == Some(idx);
            let bg = if is_sel { theme.surface } else { theme.mantle };
            let label = text(lang, label_key);
            let start = cx;
            if is_sel {
                cx = put_text(
                    buf,
                    cx,
                    ay,
                    max_x,
                    "› ",
                    Style::default()
                        .fg(color)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                );
            }
            let mut label_style = Style::default()
                .fg(color)
                .bg(bg)
                .add_modifier(Modifier::BOLD);
            if is_sel {
                label_style = label_style.add_modifier(Modifier::UNDERLINED);
            }
            cx = put_text(buf, cx, ay, max_x, label, label_style);
            cx = put_text(
                buf,
                cx,
                ay,
                max_x,
                hotkey,
                Style::default().fg(theme.muted).bg(bg),
            );
            hits.push(
                Rect::new(start, ay, cx.saturating_sub(start), 1),
                HitAction::DecideApproval { id, decision },
            );
            cx = cx.saturating_add(3);
        }
    }
}

fn render_user_input_card(
    form: &UserInputFormState,
    area: Rect,
    theme: &Theme,
    lang: TuiLanguage,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    fill_rect(buf, area, theme.mantle, theme.fg);
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(4) as usize;
    let input_id = form.request.id;

    for row in area.top()..area.bottom() {
        put_text(
            buf,
            area.left(),
            row,
            area.right(),
            "▍",
            Style::default().fg(theme.accent).bg(theme.mantle),
        );
    }

    let mut y = area.top();
    let bottom = area.bottom();
    let title = form
        .request
        .title
        .as_deref()
        .unwrap_or_else(|| text(lang, Key::UserInputTitle));
    put_text(
        buf,
        area.left() + 2,
        y,
        max_x,
        &truncate_width(title, inner_w),
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    y += 1;

    // Reserve footer space for notice/error + action bar.
    let footer_h = 1u16 + u16::from(form.confirm_blank_optional) + u16::from(form.error.is_some());
    let fields_bottom = bottom.saturating_sub(footer_h);

    for (f_idx, field) in form.request.fields.iter().enumerate() {
        if y >= fields_bottom {
            break;
        }
        let active_field = f_idx == form.field_cursor;
        let tag = if field.required {
            text(lang, Key::RequiredTag)
        } else {
            text(lang, Key::OptionalTag)
        };
        let prefix = if active_field { "› " } else { "  " };
        let header_line = format!("{prefix}{} ({tag})", field.label);
        let head_style = if active_field {
            Style::default()
                .fg(theme.fg)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg_secondary).bg(theme.mantle)
        };
        put_text(
            buf,
            area.left() + 2,
            y,
            max_x,
            &truncate_width(&header_line, inner_w),
            head_style,
        );
        y += 1;

        let Some(draft) = form.drafts.get(f_idx) else {
            continue;
        };
        match (field.kind, draft) {
            (
                UserInputFieldKind::SingleSelect,
                FieldDraft::SingleSelect {
                    selected,
                    using_other,
                    other_text,
                },
            ) => {
                for (o_idx, opt) in field.options.iter().enumerate() {
                    if y >= fields_bottom {
                        break;
                    }
                    let checked = *selected == Some(o_idx) && !*using_other;
                    let focused = active_field && form.option_cursor == o_idx;
                    let mark = if checked { "●" } else { "○" };
                    let row_text = format!("  {mark} {}. {}", o_idx + 1, opt.label);
                    let st = if checked {
                        Style::default().fg(theme.accent).bg(theme.mantle)
                    } else if focused {
                        Style::default().fg(theme.fg).bg(theme.row_active)
                    } else {
                        Style::default().fg(theme.fg_secondary).bg(theme.mantle)
                    };
                    let end = put_text(
                        buf,
                        area.left() + 3,
                        y,
                        max_x,
                        &truncate_width(&row_text, inner_w.saturating_sub(2)),
                        st,
                    );
                    hits.push(
                        Rect::new(area.left() + 3, y, end.saturating_sub(area.left() + 3), 1),
                        HitAction::SelectInputOption {
                            input_id,
                            field: f_idx,
                            option: o_idx,
                            multi: false,
                        },
                    );
                    y += 1;
                }
                if field.allow_other && y < fields_bottom {
                    let mark = if *using_other { "●" } else { "○" };
                    let row_text = format!(
                        "  {mark} {}: {}",
                        text(lang, Key::OtherOptionLabel),
                        other_text
                    );
                    let st = if *using_other {
                        Style::default().fg(theme.accent).bg(theme.mantle)
                    } else {
                        Style::default().fg(theme.muted).bg(theme.mantle)
                    };
                    let end = put_text(
                        buf,
                        area.left() + 3,
                        y,
                        max_x,
                        &truncate_width(&row_text, inner_w.saturating_sub(2)),
                        st,
                    );
                    hits.push(
                        Rect::new(area.left() + 3, y, end.saturating_sub(area.left() + 3), 1),
                        HitAction::SelectInputOther {
                            input_id,
                            field: f_idx,
                        },
                    );
                    y += 1;
                }
            }
            (UserInputFieldKind::MultiSelect, FieldDraft::MultiSelect { selected }) => {
                for (o_idx, opt) in field.options.iter().enumerate() {
                    if y >= fields_bottom {
                        break;
                    }
                    let checked = selected.contains(&o_idx);
                    let focused = active_field && form.option_cursor == o_idx;
                    let mark = if checked { "☑" } else { "☐" };
                    let row_text = format!("  {mark} {}. {}", o_idx + 1, opt.label);
                    let st = if checked {
                        Style::default().fg(theme.accent).bg(theme.mantle)
                    } else if focused {
                        Style::default().fg(theme.fg).bg(theme.row_active)
                    } else {
                        Style::default().fg(theme.fg_secondary).bg(theme.mantle)
                    };
                    let end = put_text(
                        buf,
                        area.left() + 3,
                        y,
                        max_x,
                        &truncate_width(&row_text, inner_w.saturating_sub(2)),
                        st,
                    );
                    hits.push(
                        Rect::new(area.left() + 3, y, end.saturating_sub(area.left() + 3), 1),
                        HitAction::SelectInputOption {
                            input_id,
                            field: f_idx,
                            option: o_idx,
                            multi: true,
                        },
                    );
                    y += 1;
                }
            }
            (UserInputFieldKind::Boolean, FieldDraft::Boolean { value }) => {
                if y < fields_bottom {
                    let yes_mark = if *value == Some(true) { "●" } else { "○" };
                    let no_mark = if *value == Some(false) { "●" } else { "○" };
                    let mut cx = area.left() + 4;
                    let y_start = cx;
                    let y_txt = format!("{yes_mark} {}", text(lang, Key::YesOptionLabel));
                    cx = put_text(
                        buf,
                        cx,
                        y,
                        max_x,
                        &y_txt,
                        Style::default()
                            .fg(if *value == Some(true) {
                                theme.accent
                            } else {
                                theme.fg_secondary
                            })
                            .bg(theme.mantle),
                    );
                    hits.push(
                        Rect::new(y_start, y, cx.saturating_sub(y_start), 1),
                        HitAction::SelectInputOption {
                            input_id,
                            field: f_idx,
                            option: 0,
                            multi: false,
                        },
                    );
                    cx = cx.saturating_add(3);
                    let n_start = cx;
                    let n_txt = format!("{no_mark} {}", text(lang, Key::NoOptionLabel));
                    cx = put_text(
                        buf,
                        cx,
                        y,
                        max_x,
                        &n_txt,
                        Style::default()
                            .fg(if *value == Some(false) {
                                theme.accent
                            } else {
                                theme.fg_secondary
                            })
                            .bg(theme.mantle),
                    );
                    hits.push(
                        Rect::new(n_start, y, cx.saturating_sub(n_start), 1),
                        HitAction::SelectInputOption {
                            input_id,
                            field: f_idx,
                            option: 1,
                            multi: false,
                        },
                    );
                    y += 1;
                }
            }
            (UserInputFieldKind::Text, FieldDraft::Text { value }) => {
                if y < fields_bottom {
                    let display = if field.is_secret && !value.is_empty() {
                        text(lang, Key::UserInputSecretMask).to_owned()
                    } else if value.is_empty() {
                        "▏".into()
                    } else {
                        format!("{value}▏")
                    };
                    put_text(
                        buf,
                        area.left() + 4,
                        y,
                        max_x,
                        &truncate_width(&display, inner_w.saturating_sub(2)),
                        Style::default().fg(theme.fg).bg(theme.surface),
                    );
                    y += 1;
                }
            }
            (
                UserInputFieldKind::Integer | UserInputFieldKind::Number,
                FieldDraft::Number { value },
            ) if y < fields_bottom => {
                let display = if value.is_empty() {
                    "▏".into()
                } else {
                    format!("{value}▏")
                };
                put_text(
                    buf,
                    area.left() + 4,
                    y,
                    max_x,
                    &truncate_width(&display, inner_w.saturating_sub(2)),
                    Style::default().fg(theme.fg).bg(theme.surface),
                );
                y += 1;
            }
            _ => {}
        }
    }

    let mut fy = fields_bottom;
    if form.confirm_blank_optional && fy < bottom {
        fill_rect(
            buf,
            Rect::new(area.left() + 1, fy, area.width.saturating_sub(2), 1),
            theme.warn_wash,
            theme.warn,
        );
        put_text(
            buf,
            area.left() + 2,
            fy,
            max_x,
            &truncate_width(text(lang, Key::UserInputBlankOptionalNotice), inner_w),
            Style::default().fg(theme.warn).bg(theme.warn_wash),
        );
        fy += 1;
    }
    if let Some(err) = &form.error
        && fy < bottom
    {
        put_text(
            buf,
            area.left() + 2,
            fy,
            max_x,
            &truncate_width(err, inner_w),
            Style::default().fg(theme.err).bg(theme.mantle),
        );
        fy += 1;
    }
    if fy < bottom {
        let mut cx = area.left() + 2;
        let sub_focused = form.is_submit_focused();
        let sub_bg = if sub_focused {
            theme.surface
        } else {
            theme.mantle
        };
        let sub_start = cx;
        if sub_focused {
            cx = put_text(
                buf,
                cx,
                fy,
                max_x,
                "› ",
                Style::default()
                    .fg(theme.accent)
                    .bg(sub_bg)
                    .add_modifier(Modifier::BOLD),
            );
        }
        let mut sub_style = Style::default()
            .fg(theme.accent)
            .bg(sub_bg)
            .add_modifier(Modifier::BOLD);
        if sub_focused {
            sub_style = sub_style.add_modifier(Modifier::UNDERLINED);
        }
        let sub_label = text(lang, Key::SubmitBtn);
        let s_end = put_text(buf, cx, fy, max_x, sub_label, sub_style);
        hits.push(
            Rect::new(sub_start, fy, s_end.saturating_sub(sub_start), 1),
            HitAction::SubmitUserInput(input_id),
        );
        cx = s_end.saturating_add(3);
        let skip_focused = form.is_skip_focused();
        let skip_bg = if skip_focused {
            theme.surface
        } else {
            theme.mantle
        };
        let skip_start = cx;
        if skip_focused {
            cx = put_text(
                buf,
                cx,
                fy,
                max_x,
                "› ",
                Style::default()
                    .fg(theme.warn)
                    .bg(skip_bg)
                    .add_modifier(Modifier::BOLD),
            );
        }
        let skip_style = if skip_focused {
            Style::default()
                .fg(theme.warn)
                .bg(skip_bg)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(theme.muted).bg(skip_bg)
        };
        let skip_label = text(lang, Key::SkipBtn);
        let k_end = put_text(buf, cx, fy, max_x, skip_label, skip_style);
        hits.push(
            Rect::new(skip_start, fy, k_end.saturating_sub(skip_start), 1),
            HitAction::SkipUserInput(input_id),
        );
        let hint = text(lang, Key::UserInputHintKeys);
        let hw = display_width(hint) as u16;
        if max_x > k_end.saturating_add(hw + 2) {
            put_text(
                buf,
                max_x.saturating_sub(hw),
                fy,
                max_x,
                hint,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
    }
}
