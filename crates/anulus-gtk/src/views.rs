use crate::{
    i18n::{Key, text},
    sidebar::label,
    window::{Window, alert, clear, message, scroll},
    worker::{Outcome, problem},
};
use anulus_core::{
    ApprovalMode, ApprovalPolicy, RuntimeSettings, StatsFilter, StatsReport,
    config::ProxyConfig,
    stats::{Metrics, export_csv, export_json, export_markdown},
};
use gtk4::{gio, prelude::*};
use libadwaita::prelude::*;
use std::{cell::RefCell, rc::Rc};

pub fn settings(window: &Rc<Window>) {
    window.worker.call::<Outcome<RuntimeSettings>>(
        |state| state.host().map(|host| host.runtime_settings()),
        glib::clone!(
            #[weak]
            window,
            move |result| {
                match result {
                    Ok(settings) => settings_view(&window, settings),
                    Err(error) => alert(&window.widget, Key::SettingsError, Some(&error)),
                }
            }
        ),
    );
}

fn dialog(title: Key, width: i32, height: i32) -> libadwaita::Dialog {
    libadwaita::Dialog::builder()
        .title(text(title))
        .content_width(width)
        .content_height(height)
        .build()
}

fn toolbar(dialog: &libadwaita::Dialog, body: &impl IsA<gtk4::Widget>) -> libadwaita::HeaderBar {
    let toolbar = libadwaita::ToolbarView::new();
    let head = libadwaita::HeaderBar::new();
    toolbar.add_top_bar(&head);
    toolbar.set_content(Some(body));
    dialog.set_child(Some(&toolbar));
    head
}

fn section(parent: &gtk4::Box, title: Key) -> libadwaita::PreferencesGroup {
    let group = libadwaita::PreferencesGroup::builder()
        .title(text(title))
        .build();
    parent.append(&group);
    group
}

fn switch(group: &libadwaita::PreferencesGroup, key: Key, enabled: bool) -> libadwaita::SwitchRow {
    let row = libadwaita::SwitchRow::builder()
        .title(text(key))
        .active(enabled)
        .build();
    group.add(&row);
    row
}

fn text_editor(
    group: &libadwaita::PreferencesGroup,
    key: Key,
    hint: Option<Key>,
    value: &str,
    min_height: i32,
) -> gtk4::TextBuffer {
    let row = libadwaita::ExpanderRow::builder().title(text(key)).build();
    if let Some(hint) = hint {
        row.set_subtitle(text(hint));
    }
    let view = gtk4::TextView::new();
    view.set_monospace(true);
    view.set_top_margin(8);
    view.set_bottom_margin(8);
    view.set_left_margin(10);
    view.set_right_margin(10);
    let viewport = scroll(&view);
    viewport.set_min_content_height(min_height);
    row.add_row(&viewport);
    group.add(&row);
    let buffer = view.buffer();
    buffer.set_text(value);
    buffer
}

fn settings_view(window: &Rc<Window>, settings: RuntimeSettings) {
    let Ok(proxy_source) = settings.proxy_toml() else {
        alert(&window.widget, Key::SettingsError, None);
        return;
    };
    let dialog = dialog(Key::SettingsTitle, 660, 570);
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 18);
    page.add_css_class("dialog-page");
    let header = toolbar(&dialog, &scroll(&page));
    let apply = gtk4::Button::with_label(text(Key::SaveBtn));
    apply.add_css_class("suggested-action");
    header.pack_start(&apply);

    let dispatch = section(&page, Key::DispatchSection);
    let confirm = switch(
        &dispatch,
        Key::DispatchConfirmLabel,
        settings.confirm_before_dispatch,
    );
    let approval = section(&page, Key::ApprovalModeLabel);
    let modes = gtk4::StringList::new(&[
        text(Key::ManualLabel),
        text(Key::AllowlistLabel),
        text(Key::DenylistLabel),
    ]);
    let mode = libadwaita::ComboRow::builder()
        .title(text(Key::ModeLabel))
        .model(&modes)
        .selected(match settings.approval.mode {
            ApprovalMode::Manual => 0,
            ApprovalMode::Allowlist => 1,
            ApprovalMode::Denylist => 2,
        })
        .build();
    approval.add(&mode);
    let allow = settings
        .approval
        .allowlist_patterns()
        .collect::<Vec<_>>()
        .join("\n");
    let deny = settings
        .approval
        .denylist_patterns()
        .collect::<Vec<_>>()
        .join("\n");
    let allow = text_editor(
        &approval,
        Key::AllowPatternsLabel,
        Some(Key::PatternHint),
        &allow,
        98,
    );
    let deny = text_editor(
        &approval,
        Key::DenyPatternsLabel,
        Some(Key::PatternHint),
        &deny,
        98,
    );

    let network = section(&page, Key::ProxyLabel);
    let direct = switch(&network, Key::DirectLabel, settings.proxy.strict_direct);
    let proxy = text_editor(
        &network,
        Key::ProxyRulesLabel,
        Some(Key::ProxyRulesHint),
        &proxy_source,
        180,
    );
    let files = section(&page, Key::FilesTitle);
    let external = libadwaita::EntryRow::builder()
        .title(text(Key::EditorLabel))
        .build();
    files.add(&external);
    files.set_description(Some(text(Key::EditorHint)));
    if let Some(command) = settings.external_editor {
        external.set_text(&shell_words::join(command));
    }
    let fields = SettingsFields {
        confirm,
        mode,
        allow,
        deny,
        direct,
        proxy,
        external,
    };
    let error = gtk4::Label::new(None);
    error.add_css_class("error");
    error.set_wrap(true);
    error.set_xalign(0.0);
    page.append(&error);
    apply.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[weak]
        dialog,
        move |button| {
            let input = fields.input();
            let error = error.clone();
            button.set_sensitive(false);
            error.set_text("");
            window.worker.call::<Result<(), (Key, String)>>(
                move |state| {
                    let settings = input.validate()?;
                    state
                        .host()
                        .and_then(|host| {
                            host.update_runtime_settings(settings, Some(&state.config_path))
                                .map_err(problem)
                        })
                        .map_err(|detail| (Key::SettingsError, detail))
                },
                glib::clone!(
                    #[weak]
                    dialog,
                    #[weak]
                    button,
                    move |result| {
                        button.set_sensitive(true);
                        match result {
                            Ok(()) => {
                                dialog.close();
                            }
                            Err((message, detail)) => {
                                error.set_text(text(message));
                                error.set_tooltip_text(Some(&detail));
                            }
                        }
                    }
                ),
            );
        }
    ));
    dialog.present(Some(&window.widget));
}

struct SettingsFields {
    confirm: libadwaita::SwitchRow,
    mode: libadwaita::ComboRow,
    allow: gtk4::TextBuffer,
    deny: gtk4::TextBuffer,
    direct: libadwaita::SwitchRow,
    proxy: gtk4::TextBuffer,
    external: libadwaita::EntryRow,
}

struct SettingsInput {
    confirm: bool,
    mode: ApprovalMode,
    allow: String,
    deny: String,
    direct: bool,
    proxy: String,
    external: String,
}

impl SettingsFields {
    fn input(&self) -> SettingsInput {
        let content = |buffer: &gtk4::TextBuffer| {
            buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .into()
        };
        SettingsInput {
            confirm: self.confirm.is_active(),
            mode: match self.mode.selected() {
                1 => ApprovalMode::Allowlist,
                2 => ApprovalMode::Denylist,
                _ => ApprovalMode::Manual,
            },
            allow: content(&self.allow),
            deny: content(&self.deny),
            direct: self.direct.is_active(),
            proxy: content(&self.proxy),
            external: self.external.text().into(),
        }
    }
}

impl SettingsInput {
    fn validate(self) -> Result<RuntimeSettings, (Key, String)> {
        let external_editor = if self.external.trim().is_empty() {
            None
        } else {
            Some(
                shell_words::split(&self.external)
                    .map_err(|error| (Key::EditorError, problem(error)))?,
            )
        };
        let rules = |input: &str| {
            input
                .lines()
                .map(str::trim)
                .filter(|rule| !rule.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let approval = ApprovalPolicy::new(self.mode, &rules(&self.allow), &rules(&self.deny))
            .map_err(|error| (Key::PatternError, problem(error)))?;
        let mut proxy = toml::from_str::<ProxyConfig>(&self.proxy)
            .map_err(|error| (Key::ProxyError, problem(error)))?;
        proxy.strict_direct = self.direct;
        Ok(RuntimeSettings {
            confirm_before_dispatch: self.confirm,
            approval,
            proxy,
            external_editor,
        })
    }
}

pub fn stats(window: &Rc<Window>) {
    let dialog = dialog(Key::StatsTitle, 790, 620);
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    page.add_css_class("dialog-page");
    page.append(&message(Key::Loading));
    let header = toolbar(&dialog, &scroll(&page));
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    actions.set_sensitive(false);
    header.pack_start(&actions);
    let report = Rc::new(RefCell::new(None::<StatsReport>));
    for (key, format) in [
        (Key::JsonBtn, Format::Json),
        (Key::CsvBtn, Format::Csv),
        (Key::MarkdownBtn, Format::Markdown),
    ] {
        let button = gtk4::Button::with_label(text(key));
        button.add_css_class("flat");
        button.connect_clicked(glib::clone!(
            #[weak]
            window,
            #[strong]
            report,
            move |_| {
                if let Some(report) = report.borrow().as_ref() {
                    export(&window, report.clone(), format);
                }
            }
        ));
        actions.append(&button);
    }
    dialog.present(Some(&window.widget));
    window.worker.call::<Outcome<StatsReport>>(
        |state| {
            state
                .host()
                .and_then(|host| host.stats_report(&StatsFilter::default()).map_err(problem))
        },
        glib::clone!(
            #[weak]
            window,
            #[weak]
            page,
            #[weak]
            actions,
            move |result| {
                clear(&page);
                match result {
                    Ok(result) => {
                        stats_data(&page, &result);
                        *report.borrow_mut() = Some(result);
                        actions.set_sensitive(true);
                    }
                    Err(error) => {
                        page.append(&message(Key::StatsError));
                        alert(&window.widget, Key::StatsError, Some(&error));
                    }
                }
            }
        ),
    );
}

fn metrics(metrics: &Metrics) -> String {
    let duration = metrics
        .mean_duration_sec
        .map(|duration| format!(" · {:.1} {}", duration, text(Key::SecondsLabel)))
        .unwrap_or_default();
    format!(
        "{} {} · {} {} · {} {}{}",
        text(Key::RecordsLabel),
        metrics.total_runs,
        text(Key::ReworksLabel),
        metrics.verify_rework,
        text(Key::FailuresLabel),
        metrics.failures,
        duration
    )
}

fn set_metric_row(row: &libadwaita::ActionRow, metrics: &Metrics) {
    row.set_subtitle(&self::metrics(metrics));
    row.set_subtitle_lines(2);
    row.set_use_markup(false);
}

fn metric_row(name: &str, metrics: &Metrics) -> libadwaita::ActionRow {
    let row = libadwaita::ActionRow::builder()
        .title(name)
        .use_markup(false)
        .build();
    set_metric_row(&row, metrics);
    row
}

fn stats_data(page: &gtk4::Box, report: &StatsReport) {
    let cards = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    cards.set_homogeneous(true);
    let counts = [
        (Key::RecordsLabel, report.overall.total_runs.to_string()),
        (Key::ReworksLabel, report.overall.verify_rework.to_string()),
        (Key::FailuresLabel, report.overall.failures.to_string()),
        (
            Key::DurationLabel,
            report
                .overall
                .mean_duration_sec
                .map(|value| format!("{value:.1} {}", text(Key::SecondsLabel)))
                .unwrap_or_else(|| text(Key::UnknownLabel).into()),
        ),
        (
            Key::TokensLabel,
            report
                .overall
                .tokens
                .input
                .saturating_add(report.overall.tokens.output)
                .to_string(),
        ),
        (
            Key::CostLabel,
            format!(
                "${:.3}",
                report.overall.cost.actual_usd + report.overall.cost.estimated_usd
            ),
        ),
    ];
    for (key, value) in counts {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("summary-card");
        let value = label(&value);
        value.add_css_class("title-2");
        card.append(&value);
        let caption = label(text(key));
        caption.add_css_class("dim-label");
        card.append(&caption);
        cards.append(&card);
    }
    section(page, Key::SummaryTitle).add(&cards);
    let families = section(page, Key::FamilyTitle);
    for family in &report.by_model_family {
        let row = libadwaita::ExpanderRow::builder()
            .title(display_family(&family.name))
            .use_markup(false)
            .subtitle(metrics(&family.metrics))
            .build();
        for model in &family.models {
            row.add_row(&metric_row(&model_name(model), &model.metrics));
        }
        families.add(&row);
    }
    if report.by_model_family.is_empty() {
        families.add(&message(Key::NoStats));
    }
    let models = section(page, Key::ModelsTitle);
    for model in &report.by_model {
        models.add(&metric_row(&model_name(model), &model.metrics));
    }
    for (key, group) in [
        (Key::EnginesTitle, &report.by_engine),
        (Key::ProfilesTitle, &report.by_profile),
        (Key::WorkspacesTitle, &report.by_workspace),
    ] {
        let panel = section(page, key);
        for row in group {
            panel.add(&metric_row(
                row.name.as_deref().unwrap_or(text(Key::UnknownLabel)),
                &row.metrics,
            ));
        }
        if group.is_empty() {
            panel.add(&message(Key::NoStats));
        }
    }
    let quality = section(page, Key::QualityTitle);
    for record in &report.l3_attributed_quality {
        let name = format!(
            "{} · {}",
            display_family(&record.model_family),
            record.model.as_deref().unwrap_or(text(Key::UnknownLabel))
        );
        let body = format!(
            "{} {} · {} {} · {} {} · {} {:.1}%",
            text(Key::PassLabel),
            record.verify_passed,
            text(Key::ReworksLabel),
            record.verify_rework,
            text(Key::DefectsLabel),
            record.tech_bug,
            text(Key::ReworkRateLabel),
            record.rework_rate * 100.0
        );
        quality.add(
            &libadwaita::ActionRow::builder()
                .title(name)
                .subtitle(body)
                .use_markup(false)
                .build(),
        );
    }
    if report.l3_attributed_quality.is_empty() {
        quality.add(&message(Key::NoStats));
    }
}

fn display_family(family: &str) -> &str {
    if family == anulus_core::routing::UNKNOWN_FAMILY {
        text(Key::UnknownLabel)
    } else {
        family
    }
}

fn model_name(model: &anulus_core::stats::ModelStats) -> String {
    let name = model.name.as_deref().unwrap_or(text(Key::UnknownLabel));
    if model.is_trial {
        format!("{} · {}", name, text(Key::TrialLabel))
    } else {
        name.to_owned()
    }
}

#[derive(Clone, Copy)]
enum Format {
    Json,
    Csv,
    Markdown,
}

fn export(window: &Rc<Window>, report: StatsReport, format: Format) {
    let suffix = match format {
        Format::Json => "json",
        Format::Csv => "csv",
        Format::Markdown => "md",
    };
    let dialog = gtk4::FileDialog::builder()
        .title(text(Key::ExportTitle))
        .accept_label(text(Key::SaveBtn))
        .initial_name(format!("anulus-stats.{suffix}"))
        .build();
    dialog.save(
        Some(&window.widget),
        gio::Cancellable::NONE,
        glib::clone!(
            #[weak]
            window,
            move |file| {
                if let Ok(file) = file
                    && let Some(path) = file.path()
                {
                    window.worker.call::<Outcome<()>>(
                        move |_| {
                            let result = match format {
                                Format::Json => export_json(&report).map_err(problem),
                                Format::Csv => export_csv(&report).map_err(problem),
                                Format::Markdown => Ok(export_markdown(&report)),
                            }?;
                            std::fs::write(path, result).map_err(problem)
                        },
                        glib::clone!(
                            #[weak]
                            window,
                            move |result| {
                                if let Err(error) = result {
                                    alert(&window.widget, Key::SaveError, Some(&error));
                                } else {
                                    window.notice(Key::SavedMessage);
                                }
                            }
                        ),
                    );
                }
            }
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> SettingsInput {
        SettingsInput {
            confirm: true,
            mode: ApprovalMode::Denylist,
            allow: "^git status$".into(),
            deny: "^git log$".into(),
            direct: true,
            proxy: r#"
[profiles.local.env]
HTTP_PROXY = "http://127.0.0.1:9"
[[rules]]
engines = ["sample"]
models = ["mini*"]
profile = "local"
"#
            .into(),
            external: r#"editor --wait "one argument""#.into(),
        }
    }

    #[test]
    fn settings_parse_model_and_tool_rules_and_reject_invalid_fields() {
        let settings = input().validate().unwrap();
        assert!(settings.confirm_before_dispatch);
        assert!(settings.proxy.strict_direct);
        assert_eq!(settings.proxy.rules[0].engines, ["sample"]);
        assert_eq!(settings.proxy.rules[0].models, ["mini*"]);
        assert_eq!(settings.approval.mode, ApprovalMode::Denylist);
        assert_eq!(
            settings.approval.denylist_patterns().next(),
            Some("^git log$")
        );
        assert_eq!(
            settings.external_editor.unwrap(),
            ["editor", "--wait", "one argument"]
        );

        let mut invalid = input();
        invalid.proxy.push_str("\n[[");
        assert_eq!(invalid.validate().unwrap_err().0, Key::ProxyError);
        let mut invalid = input();
        invalid.allow.push_str("\n[");
        assert_eq!(invalid.validate().unwrap_err().0, Key::PatternError);
        let mut invalid = input();
        invalid.external.push('"');
        assert_eq!(invalid.validate().unwrap_err().0, Key::EditorError);
    }
}
