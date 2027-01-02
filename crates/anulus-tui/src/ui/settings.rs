//! Frameless four-tab settings overlay (`Appearance`, `Host Sync`, `Tools`, `Routing`).

use super::{
    layout::{
        HitAction, HitMap, centered_overlay_rect, display_width, fill_rect, put_rule, put_text,
        truncate_width,
    },
    settings_editor::render_custom_theme_editor,
};
use crate::{
    app::state::{AppState, ProbeStatus, SettingsState, SettingsTab},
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
    let close_key = if cfg.custom_theme_editor.is_some() {
        Key::CloseHintCustomEditor
    } else {
        Key::CloseHintLabel
    };
    let close_hint = text(state.lang, close_key);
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
            if cfg.custom_theme_editor.is_some() {
                HitAction::SettingsCancelCustomTheme
            } else {
                HitAction::CloseOverlay
            },
        );
    }
    y += 1;

    // Adaptive tab strip so all 4 tabs stay visible and clickable even at 40x14.
    if y < bottom {
        let full_tabs = [
            (SettingsTab::Appearance, Key::SettingsTabAppearance),
            (SettingsTab::HostSync, Key::SettingsTabHostSync),
            (SettingsTab::Tools, Key::SettingsTabTools),
            (SettingsTab::Routing, Key::SettingsTabRouting),
        ];
        let short_tabs = [
            (SettingsTab::Appearance, Key::SettingsTabAppearanceShort),
            (SettingsTab::HostSync, Key::SettingsTabHostSyncShort),
            (SettingsTab::Tools, Key::SettingsTabToolsShort),
            (SettingsTab::Routing, Key::SettingsTabRoutingShort),
        ];
        let full_needed: usize = full_tabs
            .iter()
            .map(|(_, k)| display_width(text(state.lang, *k)))
            .sum::<usize>()
            + 3 * 3;
        let full_tight: usize = full_tabs
            .iter()
            .map(|(_, k)| display_width(text(state.lang, *k)))
            .sum::<usize>()
            + 3;
        let (tabs, gap) = if full_needed <= inner_w {
            (full_tabs, 3u16)
        } else if full_tight <= inner_w {
            (full_tabs, 1u16)
        } else {
            (short_tabs, 1u16)
        };

        let mut tx = inner_x;
        for (tab, key) in tabs {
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
            tx = tx.saturating_add(gap);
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
    let val_max = (area.width as usize / 2).max(6);
    let shown_val = truncate_width(value, val_max);
    let vw = display_width(&shown_val) as u16;
    let label_budget = area.width.saturating_sub(vw + 3) as usize;
    let left = truncate_width(&format!("{mark}{label}"), label_budget.max(4));
    put_text(
        buf,
        area.left(),
        y,
        max_x.saturating_sub(vw + 1),
        &left,
        Style::default()
            .fg(if selected {
                theme.fg
            } else {
                theme.fg_secondary
            })
            .bg(bg),
    );
    let val_x = max_x.saturating_sub(vw + 1);
    if val_x > area.left() {
        put_text(
            buf,
            val_x,
            y,
            max_x,
            &shown_val,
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

    let step = if area.height >= 10 { 2u16 } else { 1u16 };
    let vis_count = ((area.height as usize) / step as usize).max(1);
    let sel = cfg.selected.min(rows.len() - 1);
    let start = if sel >= vis_count {
        (sel + 1 - vis_count).min(rows.len().saturating_sub(vis_count))
    } else {
        0
    };

    for (offset, (idx, (label, val, action))) in rows
        .into_iter()
        .enumerate()
        .skip(start)
        .take(vis_count)
        .enumerate()
    {
        let ry = area.top() + (offset as u16) * step;
        if ry >= area.bottom() {
            break;
        }
        render_setting_row(
            state,
            SettingRow {
                area,
                y: ry,
                selected: sel == idx,
                label,
                value: val,
                action,
            },
            buf,
            hits,
        );
    }
}

fn render_host_sync(
    state: &AppState,
    cfg: &SettingsState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    let attach_val = if let Some(peer) = &state.remote_peer_id {
        format!("@{peer}")
    } else if state.is_remote_host {
        text(state.lang, Key::HostModeShared).to_owned()
    } else {
        text(state.lang, Key::HostModeLocal).to_owned()
    };
    let mut y = area.top();
    let max_x = area.right();
    let w = area.width as usize;
    if y < area.bottom() {
        let line = format!(
            "  {}: {attach_val}",
            text(state.lang, Key::SettingsHostModeLabel)
        );
        put_text(
            buf,
            area.left(),
            y,
            max_x,
            &truncate_width(&line, w),
            Style::default().fg(theme.fg_secondary).bg(theme.mantle),
        );
        y += 1;
    }
    let shared = text(
        state.lang,
        if cfg.host_draft.shared_daemon {
            Key::SettingsEnabledOn
        } else {
            Key::SettingsEnabledOff
        },
    );
    let policy = text(
        state.lang,
        match cfg.host_draft.on_ui_close {
            HostUiClosePolicy::Detach => Key::SettingsPolicyDetach,
            HostUiClosePolicy::AutoStop => Key::SettingsPolicyAutoStop,
        },
    );
    let idle_val = format!("{}s", cfg.host_draft.idle_timeout_sec);
    let rows = [
        (
            text(state.lang, Key::SettingsSharedDaemonLabel),
            shared,
            HitAction::SettingsToggleSharedDaemon,
        ),
        (
            text(state.lang, Key::SettingsClosePolicyLabel),
            policy,
            HitAction::SettingsToggleClosePolicy,
        ),
        (
            text(state.lang, Key::SettingsIdleTimeoutLabel),
            idle_val.as_str(),
            HitAction::SettingsStepIdleTimeout(true),
        ),
    ];
    let selected_host = (cfg.selected < rows.len()).then_some(cfg.selected);
    let selected_client = cfg.selected.checked_sub(rows.len());
    for (idx, (label, val, action)) in rows.into_iter().enumerate() {
        if y >= area.bottom() {
            break;
        }
        render_setting_row(
            state,
            SettingRow {
                area,
                y,
                selected: selected_host == Some(idx),
                label,
                value: val,
                action,
            },
            buf,
            hits,
        );
        y += 1;
    }
    y = super::render_host_sync_federation(state, area, y, selected_client, buf, hits);
    let note_y = area.bottom().saturating_sub(1);
    if note_y >= y && note_y < area.bottom() {
        let hint = if state.is_remote_peer {
            Key::SettingsRemoteReadOnlyToast
        } else {
            Key::SettingsHostSyncHint
        };
        put_text(
            buf,
            area.left(),
            note_y,
            max_x,
            &truncate_width(text(state.lang, hint), w),
            Style::default().fg(theme.muted).bg(theme.mantle),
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

    let sel = cfg.selected.min(cfg.tools.len() - 1);
    let detail_text = match cfg.tools.get(sel).map(|r| &r.probe) {
        Some(ProbeStatus::Failed(err)) => Some((
            format!("{} · {err}", text(state.lang, Key::SettingsProbeFailed)),
            theme.err,
        )),
        Some(ProbeStatus::Ok {
            server,
            model_count,
        }) => Some((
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
        )),
        _ => None,
    };
    let detail_h = u16::from(detail_text.is_some() && area.height >= 3);
    let list_bottom = area.bottom().saturating_sub(detail_h);
    let vis = list_bottom.saturating_sub(area.top()) as usize;
    let start = if vis > 0 && sel >= vis {
        (sel + 1 - vis).min(cfg.tools.len().saturating_sub(vis))
    } else {
        0
    };

    for (offset, (idx, tool)) in cfg
        .tools
        .iter()
        .enumerate()
        .skip(start)
        .take(vis)
        .enumerate()
    {
        let y = area.top() + offset as u16;
        if y >= list_bottom {
            break;
        }
        let selected = sel == idx;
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
        let can_probe = tool.configured && !state.is_remote_peer;
        let btn_w = if can_probe {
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
        if can_probe {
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

    if detail_h == 1
        && let Some((msg, color)) = detail_text
    {
        put_text(
            buf,
            area.left(),
            list_bottom,
            area.right(),
            &truncate_width(&msg, area.width as usize),
            Style::default().fg(color).bg(theme.mantle),
        );
    }
}

enum RoutingLine {
    Header {
        p_idx: usize,
        text: String,
    },
    Candidate {
        p_idx: usize,
        c_idx: usize,
        text: String,
    },
    Gap,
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

    let mut lines = Vec::new();
    let mut focus_idx = 0usize;
    for (p_idx, name) in keys.iter().enumerate() {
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
        if p_idx == cfg.routing_profile_idx && cfg.routing_candidate_idx == 0 {
            focus_idx = lines.len();
        }
        lines.push(RoutingLine::Header {
            p_idx,
            text: heading,
        });
        if let Some(chain) = cfg.profiles.get(name) {
            for (c_idx, cand) in chain.iter().enumerate() {
                let model = cand
                    .model
                    .as_deref()
                    .unwrap_or_else(|| text(state.lang, Key::ModelDefaultLabel));
                let label = format!("  {}. {} · {model}", c_idx + 1, cand.engine);
                if p_idx == cfg.routing_profile_idx && c_idx == cfg.routing_candidate_idx {
                    focus_idx = lines.len();
                }
                lines.push(RoutingLine::Candidate {
                    p_idx,
                    c_idx,
                    text: label,
                });
            }
        }
        lines.push(RoutingLine::Gap);
    }

    let vis = area.height as usize;
    let start = if vis > 0 && focus_idx >= vis {
        (focus_idx + 1 - vis).min(lines.len().saturating_sub(vis))
    } else {
        0
    };

    for (offset, item) in lines.iter().skip(start).take(vis).enumerate() {
        let y = area.top() + offset as u16;
        if y >= area.bottom() {
            break;
        }
        match item {
            RoutingLine::Gap => {}
            RoutingLine::Header { p_idx, text: head } => {
                let is_active_profile = *p_idx == cfg.routing_profile_idx;
                put_text(
                    buf,
                    area.left(),
                    y,
                    area.right(),
                    &truncate_width(head, area.width as usize),
                    Style::default()
                        .fg(if is_active_profile {
                            theme.heading
                        } else {
                            theme.muted
                        })
                        .bg(theme.mantle)
                        .add_modifier(Modifier::BOLD),
                );
            }
            RoutingLine::Candidate {
                p_idx,
                c_idx,
                text: label,
            } => {
                let is_sel =
                    *p_idx == cfg.routing_profile_idx && *c_idx == cfg.routing_candidate_idx;
                let bg = if is_sel {
                    theme.row_active
                } else {
                    theme.mantle
                };
                fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
                let btn = text(state.lang, Key::SettingsPromoteBtn);
                let can_promote = *c_idx > 0 && !state.is_remote_peer;
                let bw = if can_promote {
                    display_width(btn) as u16 + 1
                } else {
                    0
                };
                put_text(
                    buf,
                    area.left(),
                    y,
                    area.right().saturating_sub(bw),
                    &truncate_width(label, area.width.saturating_sub(bw) as usize),
                    Style::default()
                        .fg(if *c_idx == 0 {
                            theme.ok
                        } else {
                            theme.fg_secondary
                        })
                        .bg(bg),
                );
                hits.push(
                    Rect::new(area.left(), y, area.width.saturating_sub(bw), 1),
                    HitAction::SettingsSelectCandidate {
                        profile_idx: *p_idx,
                        candidate_idx: *c_idx,
                    },
                );
                if can_promote {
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
                            profile_idx: *p_idx,
                            candidate_idx: *c_idx,
                        },
                    );
                }
            }
        }
    }
}
