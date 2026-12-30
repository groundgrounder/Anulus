//! Frameless four-tab settings overlay (`Appearance`, `Host Sync`, `Tools`, `Routing`).

use super::layout::{
    HitAction, HitMap, centered_overlay_rect, display_width, fill_rect, put_rule, put_text,
    truncate_width,
};
use crate::{
    app::state::{AppState, CustomThemeEditor, ProbeStatus, SettingsState, SettingsTab},
    i18n::{Key, fmt1, text},
};
use anulus_core::{HostUiClosePolicy, TuiGraphicsProtocol, TuiKeymapMode, TuiLanguage};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

pub fn render_settings_overlay(
    state: &AppState,
    cfg: &SettingsState,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    let rect = centered_overlay_rect(buf.area, 92, 26);
    fill_rect(buf, rect, theme.mantle, theme.fg);
    hits.push(rect, HitAction::Noop);
    let inner_x = rect.left().saturating_add(2);
    let max_x = rect.right().saturating_sub(2);
    let inner_w = rect.width.saturating_sub(4) as usize;
    let mut y = rect.top();
    let bottom = rect.bottom();

    // Header
    put_text(
        buf,
        inner_x,
        y,
        max_x,
        text(state.lang, Key::SettingsTitle),
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    let close_hint = text(state.lang, Key::CloseHintLabel);
    let cw = display_width(close_hint) as u16;
    if max_x > inner_x + cw + 12 {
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
    y += 1;

    // Tab strip
    if y < bottom {
        let mut tx = inner_x;
        for (tab, key) in [
            (SettingsTab::Appearance, Key::SettingsTabAppearance),
            (SettingsTab::HostSync, Key::SettingsTabHostSync),
            (SettingsTab::Tools, Key::SettingsTabTools),
            (SettingsTab::Routing, Key::SettingsTabRouting),
        ] {
            let active = cfg.tab == tab;
            let style = if active {
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.mantle)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted).bg(theme.mantle)
            };
            let start = tx;
            tx = put_text(buf, tx, y, max_x, text(state.lang, key), style);
            hits.push(
                Rect::new(start, y, tx.saturating_sub(start), 1),
                HitAction::SelectSettingsTab(tab),
            );
            tx = tx.saturating_add(3);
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

    let footer_y = bottom.saturating_sub(1);
    let body = Rect::new(
        inner_x,
        y,
        rect.width.saturating_sub(4),
        footer_y.saturating_sub(y),
    );
    let cursor = if let Some(custom) = &cfg.custom_theme_editor {
        render_custom_theme_editor(state, custom, body, buf, hits)
    } else {
        match cfg.tab {
            SettingsTab::Appearance => {
                render_appearance(state, cfg, body, buf, hits);
                None
            }
            SettingsTab::HostSync => {
                render_host_sync(state, cfg, body, buf, hits);
                None
            }
            SettingsTab::Tools => {
                render_tools(state, cfg, body, buf, hits);
                None
            }
            SettingsTab::Routing => {
                render_routing(state, cfg, body, buf, hits);
                None
            }
        }
    };

    // Bottom action bar: `Edit Configuration`
    if footer_y < bottom && cfg.custom_theme_editor.is_none() {
        let btn = text(state.lang, Key::SettingsEditConfigBtn);
        let end = put_text(
            buf,
            inner_x,
            footer_y,
            max_x,
            btn,
            Style::default()
                .fg(theme.link)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        hits.push(
            Rect::new(inner_x, footer_y, end.saturating_sub(inner_x), 1),
            HitAction::SettingsEditConfig,
        );
        if let Some(notice) = &cfg.notice {
            let nx = end.saturating_add(3);
            if nx < max_x {
                put_text(
                    buf,
                    nx,
                    footer_y,
                    max_x,
                    &truncate_width(notice, inner_w.saturating_sub(display_width(btn) + 3)),
                    Style::default().fg(theme.muted).bg(theme.mantle),
                );
            }
        }
    }

    cursor
}

struct SettingRow<'a> {
    area: Rect,
    y: u16,
    selected: bool,
    label: &'a str,
    value: &'a str,
    action: HitAction,
}

fn render_setting_row(state: &AppState, row: SettingRow<'_>, buf: &mut Buffer, hits: &mut HitMap) {
    let SettingRow {
        area,
        y,
        selected,
        label,
        value,
        action,
    } = row;
    let theme = &state.theme;
    let bg = if selected {
        theme.row_active
    } else {
        theme.mantle
    };
    fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
    let max_x = area.right();
    let mark = if selected { "› " } else { "  " };
    let left = format!("{mark}{label}");
    put_text(
        buf,
        area.left(),
        y,
        max_x,
        &left,
        Style::default()
            .fg(if selected {
                theme.fg
            } else {
                theme.fg_secondary
            })
            .bg(bg),
    );
    let vw = display_width(value) as u16;
    if max_x > area.left() + vw + 12 {
        put_text(
            buf,
            max_x.saturating_sub(vw + 1),
            y,
            max_x,
            value,
            Style::default()
                .fg(theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        );
    }
    hits.push(Rect::new(area.left(), y, area.width, 1), action);
}

fn render_appearance(
    state: &AppState,
    cfg: &SettingsState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let lang_val = match cfg.tui_draft.language {
        TuiLanguage::En => text(state.lang, Key::SettingsLangEn),
        TuiLanguage::Zh => text(state.lang, Key::SettingsLangZh),
    };
    let keymap_val = match cfg.tui_draft.keymap {
        TuiKeymapMode::Default => text(state.lang, Key::SettingsKeymapDefault),
        TuiKeymapMode::Vim => text(state.lang, Key::SettingsKeymapVim),
    };
    let proto_val = match cfg.tui_draft.graphics_protocol {
        TuiGraphicsProtocol::Auto => text(state.lang, Key::SettingsDiagramsAuto),
        TuiGraphicsProtocol::KittyUnicode => text(state.lang, Key::SettingsDiagramsGraphics),
        TuiGraphicsProtocol::Ascii => text(state.lang, Key::SettingsDiagramsAscii),
    };

    let rows = [
        (
            text(state.lang, Key::SettingsLanguageLabel),
            lang_val,
            HitAction::SettingsToggleLanguage,
        ),
        (
            text(state.lang, Key::SettingsThemeLabel),
            cfg.tui_draft.theme.as_str(),
            HitAction::SettingsCycleTheme,
        ),
        (
            text(state.lang, Key::SettingsKeymapLabel),
            keymap_val,
            HitAction::SettingsToggleKeymap,
        ),
        (
            text(state.lang, Key::SettingsDiagramsLabel),
            proto_val,
            HitAction::SettingsCycleProtocol,
        ),
        (
            text(state.lang, Key::SettingsCustomThemeBtn),
            "›",
            HitAction::SettingsOpenCustomTheme,
        ),
    ];
    for (idx, (label, val, action)) in rows.into_iter().enumerate() {
        let ry = area.top() + (idx as u16) * 2;
        if ry >= area.bottom() {
            break;
        }
        render_setting_row(
            state,
            SettingRow {
                area,
                y: ry,
                selected: cfg.selected == idx,
                label,
                value: val,
                action,
            },
            buf,
            hits,
        );
    }
}

fn render_custom_theme_editor(
    state: &AppState,
    custom: &CustomThemeEditor,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    let mut y = area.top();
    let bottom = area.bottom();
    let max_x = area.right();
    let mut cursor = None;

    if y < bottom {
        let bg = if custom.selected == 0 {
            theme.row_active
        } else {
            theme.mantle
        };
        fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
        let line = format!(
            "{}  {}",
            text(state.lang, Key::SettingsCustomInheritsLabel),
            custom.inherits
        );
        put_text(
            buf,
            area.left(),
            y,
            max_x,
            &line,
            Style::default().fg(theme.accent).bg(bg),
        );
        y += 1;
    }

    let action_y = bottom.saturating_sub(1);
    let err_h = u16::from(custom.error.is_some());
    let list_end = action_y.saturating_sub(err_h);

    for (idx, (key, value)) in custom.fields.iter().enumerate() {
        if y >= list_end {
            break;
        }
        let is_sel = custom.selected == idx + 1;
        let bg = if is_sel { theme.surface } else { theme.mantle };
        fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
        let prefix = if is_sel { "› " } else { "  " };
        let key_end = put_text(
            buf,
            area.left(),
            y,
            max_x,
            &format!("{prefix}{key:<10} "),
            Style::default().fg(theme.fg_secondary).bg(bg),
        );
        let val_end = put_text(
            buf,
            key_end,
            y,
            max_x,
            value,
            Style::default().fg(theme.fg).bg(bg),
        );
        if is_sel {
            cursor = Some((val_end.min(max_x.saturating_sub(1)), y));
        }
        y += 1;
    }

    if let Some(err) = &custom.error
        && list_end < action_y
    {
        put_text(
            buf,
            area.left(),
            list_end,
            max_x,
            &truncate_width(err, area.width as usize),
            Style::default().fg(theme.err).bg(theme.mantle),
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

fn render_host_sync(
    state: &AppState,
    cfg: &SettingsState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    let attach_val = if state.is_remote_host {
        text(state.lang, Key::HostModeShared)
    } else {
        text(state.lang, Key::HostModeLocal)
    };
    let mut y = area.top();
    if y < area.bottom() {
        let line = format!(
            "  {}: {attach_val}",
            text(state.lang, Key::SettingsHostModeLabel)
        );
        put_text(
            buf,
            area.left(),
            y,
            area.right(),
            &line,
            Style::default().fg(theme.fg_secondary).bg(theme.mantle),
        );
        y += 2;
    }
    if y < area.bottom() {
        let shared = if cfg.host_draft.shared_daemon {
            text(state.lang, Key::SettingsEnabledOn)
        } else {
            text(state.lang, Key::SettingsEnabledOff)
        };
        render_setting_row(
            state,
            SettingRow {
                area,
                y,
                selected: cfg.selected == 0,
                label: text(state.lang, Key::SettingsSharedDaemonLabel),
                value: shared,
                action: HitAction::SettingsToggleSharedDaemon,
            },
            buf,
            hits,
        );
        y += 2;
    }
    if y < area.bottom() {
        let policy = match cfg.host_draft.on_ui_close {
            HostUiClosePolicy::Detach => text(state.lang, Key::SettingsPolicyDetach),
            HostUiClosePolicy::AutoStop => text(state.lang, Key::SettingsPolicyAutoStop),
        };
        render_setting_row(
            state,
            SettingRow {
                area,
                y,
                selected: cfg.selected == 1,
                label: text(state.lang, Key::SettingsClosePolicyLabel),
                value: policy,
                action: HitAction::SettingsToggleClosePolicy,
            },
            buf,
            hits,
        );
    }
}

fn render_tools(
    state: &AppState,
    cfg: &SettingsState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    if cfg.tools.is_empty() {
        put_text(
            buf,
            area.left(),
            area.top(),
            area.right(),
            text(state.lang, Key::SettingsNoToolsEmpty),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        return;
    }
    for (y, (idx, tool)) in (area.top()..).zip(cfg.tools.iter().enumerate()) {
        if y >= area.bottom() {
            break;
        }
        let selected = cfg.selected == idx;
        let bg = if selected {
            theme.row_active
        } else {
            theme.mantle
        };
        fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
        let mark = if selected { "› " } else { "  " };
        let origin = if tool.configured {
            text(state.lang, Key::SettingsToolsConfigured)
        } else {
            text(state.lang, Key::SettingsToolsDiscovered)
        };
        let (status_str, status_color) = match &tool.probe {
            ProbeStatus::Idle => (text(state.lang, Key::SettingsProbeIdle).into(), theme.muted),
            ProbeStatus::Probing => (
                text(state.lang, Key::SettingsProbeRunning).into(),
                theme.accent,
            ),
            ProbeStatus::Ok {
                server,
                model_count,
            } => (
                format!(
                    "{} · {server} · {}",
                    text(state.lang, Key::SettingsProbeOk),
                    fmt1(
                        state.lang,
                        Key::SettingsProbeModels,
                        &model_count.to_string()
                    )
                ),
                theme.ok,
            ),
            ProbeStatus::Failed(err) => (
                format!("{} · {err}", text(state.lang, Key::SettingsProbeFailed)),
                theme.err,
            ),
        };
        let left = format!("{mark}{} ({origin})  {status_str}", tool.id);
        let btn_w = if tool.configured {
            display_width(text(state.lang, Key::SettingsProbeBtn)) as u16 + 2
        } else {
            0
        };
        put_text(
            buf,
            area.left(),
            y,
            area.right().saturating_sub(btn_w),
            &truncate_width(&left, area.width.saturating_sub(btn_w) as usize),
            Style::default().fg(status_color).bg(bg),
        );
        if tool.configured {
            let btn = text(state.lang, Key::SettingsProbeBtn);
            let bx = area.right().saturating_sub(btn_w);
            let end = put_text(
                buf,
                bx,
                y,
                area.right(),
                btn,
                Style::default()
                    .fg(theme.link)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            );
            hits.push(
                Rect::new(bx, y, end.saturating_sub(bx), 1),
                HitAction::SettingsProbeTool(tool.id.clone()),
            );
        }
    }
}

fn render_routing(
    state: &AppState,
    cfg: &SettingsState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    let keys = cfg.profile_keys();
    if keys.is_empty() {
        put_text(
            buf,
            area.left(),
            area.top(),
            area.right(),
            text(state.lang, Key::SettingsNoProfilesEmpty),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        return;
    }
    let mut y = area.top();
    for (p_idx, name) in keys.iter().enumerate() {
        if y >= area.bottom() {
            break;
        }
        let is_active_profile = p_idx == cfg.routing_profile_idx;
        let desc = cfg
            .profile_descriptions
            .get(name)
            .map(String::as_str)
            .unwrap_or("");
        let heading = if desc.is_empty() {
            name.clone()
        } else {
            format!("{name}  {desc}")
        };
        put_text(
            buf,
            area.left(),
            y,
            area.right(),
            &truncate_width(&heading, area.width as usize),
            Style::default()
                .fg(if is_active_profile {
                    theme.heading
                } else {
                    theme.muted
                })
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        y += 1;
        if let Some(chain) = cfg.profiles.get(name) {
            for (c_idx, cand) in chain.iter().enumerate() {
                if y >= area.bottom() {
                    break;
                }
                let is_sel = is_active_profile && c_idx == cfg.routing_candidate_idx;
                let bg = if is_sel {
                    theme.row_active
                } else {
                    theme.mantle
                };
                fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
                let model = cand
                    .model
                    .as_deref()
                    .unwrap_or_else(|| text(state.lang, Key::ModelDefaultLabel));
                let label = format!("  {}. {} · {model}", c_idx + 1, cand.engine);
                let btn = text(state.lang, Key::SettingsPromoteBtn);
                let bw = if c_idx > 0 {
                    display_width(btn) as u16 + 1
                } else {
                    0
                };
                put_text(
                    buf,
                    area.left(),
                    y,
                    area.right().saturating_sub(bw),
                    &truncate_width(&label, area.width.saturating_sub(bw) as usize),
                    Style::default()
                        .fg(if c_idx == 0 {
                            theme.ok
                        } else {
                            theme.fg_secondary
                        })
                        .bg(bg),
                );
                if c_idx > 0 {
                    let bx = area.right().saturating_sub(bw);
                    let end = put_text(
                        buf,
                        bx,
                        y,
                        area.right(),
                        btn,
                        Style::default().fg(theme.link).bg(bg),
                    );
                    hits.push(
                        Rect::new(bx, y, end.saturating_sub(bx), 1),
                        HitAction::SettingsPromoteProfile {
                            profile_idx: p_idx,
                            candidate_idx: c_idx,
                        },
                    );
                }
                y += 1;
            }
        }
        y = y.saturating_add(1);
    }
}
