pub mod model;

use crate::{
    i18n::{Key, text},
    window::{Window, alert, scroll},
    worker::{Outcome, Worker, problem},
};
use anulus_core::{DiscoveredProtocolAgent, ProtocolKind, RuntimeSettings, config::EngineConfig};
use gtk4::{gio, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use model::{
    CommandProbe, EngineDraft, EnginePreset, SettingsSubmission, classify_host_save_error,
    filter_unconfigured_discovered, has_id_conflict, permission_option_label, permission_options,
    probe_command_in_path, protocol_label, unique_engine_id,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::{Rc, Weak},
};

struct SettingsSnapshot {
    runtime: RuntimeSettings,
    engines: BTreeMap<String, EngineConfig>,
}

type SaveCallback = Box<
    dyn Fn(SettingsSubmission, Box<dyn FnOnce(Result<Vec<String>, (Key, String)>) + 'static>)
        + 'static,
>;

type SavedCallback = Box<dyn Fn(Vec<String>) + 'static>;

pub fn open(window: &Rc<Window>) {
    window.worker.call::<Outcome<SettingsSnapshot>>(
        |state| {
            let host = state.host()?;
            Ok(SettingsSnapshot {
                runtime: host.runtime_settings(),
                engines: host.configured_engines(),
            })
        },
        glib::clone!(
            #[weak]
            window,
            move |result| match result {
                Ok(snapshot) => {
                    let worker = window.worker.clone();
                    let save_worker = worker.clone();
                    let on_save: SaveCallback = Box::new(move |submission, done| {
                        save_worker.call::<Result<Vec<String>, (Key, String)>>(
                            move |state| {
                                let (settings, engines) = submission.validate()?;
                                let engine_ids: Vec<String> = engines.keys().cloned().collect();
                                state
                                    .host()
                                    .and_then(|host| {
                                        host.update_settings_and_engines(
                                            settings,
                                            engines,
                                            Some(&state.config_path),
                                        )
                                        .map_err(problem)
                                    })
                                    .map_err(|detail| {
                                        (classify_host_save_error(&detail), detail)
                                    })?;
                                Ok(engine_ids)
                            },
                            done,
                        );
                    });
                    let on_saved: SavedCallback = Box::new(glib::clone!(
                        #[weak]
                        window,
                        move |engine_ids| {
                            window.refresh_engine_choices(engine_ids);
                            window.notice(Key::SavedMessage);
                        }
                    ));
                    let _ = present_dialog(
                        &window.widget,
                        worker,
                        snapshot.runtime,
                        snapshot.engines,
                        on_save,
                        on_saved,
                        true,
                    );
                }
                Err(error) => alert(&window.widget, Key::SettingsError, Some(&error)),
            }
        ),
    );
}

pub(crate) struct SettingsController {
    dialog: glib::WeakRef<adw::Dialog>,
    worker: Worker,
    #[cfg(test)]
    stack: adw::ViewStack,
    // General page controls
    confirm: adw::SwitchRow,
    direct: adw::SwitchRow,
    proxy: gtk4::TextBuffer,
    external: adw::EntryRow,
    // Tools page controls
    configured_list: gtk4::ListBox,
    discovered_group: adw::PreferencesGroup,
    discovered_list: gtk4::ListBox,
    detail_group: adw::PreferencesGroup,
    id_entry: adw::EntryRow,
    protocol_combo: adw::ComboRow,
    cmd_entry: adw::EntryRow,
    probe_icon: gtk4::Image,
    probe_label: gtk4::Label,
    probe_box: gtk4::Box,
    args_entry: adw::EntryRow,
    perm_combo: adw::ComboRow,
    env_expander: adw::ExpanderRow,
    env_add_buf: gtk4::TextBuffer,
    env_unset_buf: gtk4::TextBuffer,
    // Footer controls
    footer_status: gtk4::Label,
    save_btn: gtk4::Button,
    cancel_btn: gtk4::Button,
    // Mutable draft state
    drafts: RefCell<Vec<EngineDraft>>,
    selected_key: Cell<Option<u64>>,
    next_key: Cell<u64>,
    discovered: RefCell<Vec<DiscoveredProtocolAgent>>,
    configured_rows: RefCell<BTreeMap<u64, ConfiguredRowWidgets>>,
    syncing_form: Cell<bool>,
    probe_generation: Cell<u64>,
    saving: Cell<bool>,
    on_save: SaveCallback,
    on_saved: SavedCallback,
}

struct ConfiguredRowWidgets {
    row: adw::ActionRow,
    radio: gtk4::CenterBox,
}

fn present_dialog(
    parent: &impl IsA<gtk4::Widget>,
    worker: Worker,
    settings: RuntimeSettings,
    engines: BTreeMap<String, EngineConfig>,
    on_save: SaveCallback,
    on_saved: SavedCallback,
    auto_discover: bool,
) -> Option<(Weak<SettingsController>, glib::WeakRef<adw::Dialog>)> {
    let Ok(proxy_source) = settings.proxy_toml() else {
        alert(parent, Key::SettingsError, None);
        return None;
    };

    let dialog = adw::Dialog::builder()
        .title(text(Key::SettingsTitle))
        .content_width(680)
        .content_height(640)
        .build();
    dialog.add_css_class("settings-dialog");

    let stack = adw::ViewStack::new();
    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();

    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(true);
    header.set_title_widget(Some(&switcher));

    let toolbar = adw::ToolbarView::new();
    toolbar.set_top_bar_style(adw::ToolbarStyle::Raised);
    toolbar.set_bottom_bar_style(adw::ToolbarStyle::Raised);
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&stack));

    // Page 1: General
    let general_page = adw::PreferencesPage::new();
    let policy_group = adw::PreferencesGroup::builder()
        .title(text(Key::DispatchSection))
        .build();
    let confirm = adw::SwitchRow::builder()
        .title(text(Key::DispatchConfirmLabel))
        .active(settings.confirm_before_dispatch)
        .build();
    policy_group.add(&confirm);
    general_page.add(&policy_group);

    let proxy_group = adw::PreferencesGroup::builder()
        .title(text(Key::ProxyLabel))
        .build();
    let direct = adw::SwitchRow::builder()
        .title(text(Key::DirectLabel))
        .active(settings.proxy.strict_direct)
        .build();
    proxy_group.add(&direct);

    let proxy_row = adw::ExpanderRow::builder()
        .title(text(Key::ProxyRulesLabel))
        .subtitle(text(Key::ProxyRulesHint))
        .build();
    let proxy_view = gtk4::TextView::new();
    proxy_view.set_monospace(true);
    proxy_view.set_top_margin(8);
    proxy_view.set_bottom_margin(8);
    proxy_view.set_left_margin(10);
    proxy_view.set_right_margin(10);
    let proxy_scroll = scroll(&proxy_view);
    proxy_scroll.set_min_content_height(170);
    proxy_row.add_row(&proxy_scroll);
    proxy_group.add(&proxy_row);
    let proxy = proxy_view.buffer();
    proxy.set_text(&proxy_source);
    general_page.add(&proxy_group);

    let files_group = adw::PreferencesGroup::builder()
        .title(text(Key::FilesTitle))
        .description(text(Key::EditorHint))
        .build();
    let external = adw::EntryRow::builder()
        .title(text(Key::EditorLabel))
        .build();
    if let Some(command) = settings.external_editor {
        external.set_text(&shell_words::join(command));
    }
    files_group.add(&external);
    general_page.add(&files_group);

    stack.add_titled_with_icon(
        &general_page,
        Some("general"),
        text(Key::SettingsGeneralTab),
        "preferences-system-symbolic",
    );

    // Page 2: Tools (Engines)
    let tools_page = adw::PreferencesPage::new();

    // Group 1: Configured engines
    let configured_group = adw::PreferencesGroup::builder()
        .title(text(Key::SettingsConfiguredSection))
        .build();
    let add_menu_btn = gtk4::MenuButton::new();
    add_menu_btn.add_css_class("flat");
    add_menu_btn.add_css_class("settings-add-btn");
    add_menu_btn.set_valign(gtk4::Align::Center);
    let add_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    add_btn_box.set_valign(gtk4::Align::Center);
    add_btn_box.append(&gtk4::Image::from_icon_name("list-add-symbolic"));
    add_btn_box.append(&gtk4::Label::new(Some(text(Key::SettingsAddBtn))));
    add_menu_btn.set_child(Some(&add_btn_box));
    let add_popover = gtk4::Popover::new();
    add_popover.add_css_class("chat-control-popover");
    let add_pop_body = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    add_pop_body.add_css_class("chat-pop-body");
    add_pop_body.set_width_request(196);
    add_popover.set_child(Some(&add_pop_body));
    add_menu_btn.set_popover(Some(&add_popover));
    configured_group.set_header_suffix(Some(&add_menu_btn));

    let configured_list = gtk4::ListBox::new();
    configured_list.set_selection_mode(gtk4::SelectionMode::None);
    configured_list.add_css_class("boxed-list");
    configured_group.add(&configured_list);
    tools_page.add(&configured_group);

    // Group 2: Discovered local protocol CLIs (auto-hidden when empty)
    let discovered_group = adw::PreferencesGroup::builder()
        .title(text(Key::SettingsDiscoveredSection))
        .visible(false)
        .build();
    let rescan_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    rescan_btn.add_css_class("flat");
    rescan_btn.set_valign(gtk4::Align::Center);
    rescan_btn.set_tooltip_text(Some(text(Key::SettingsRescanBtn)));
    rescan_btn.update_property(&[gtk4::accessible::Property::Label(text(
        Key::SettingsRescanBtn,
    ))]);
    discovered_group.set_header_suffix(Some(&rescan_btn));

    let discovered_list = gtk4::ListBox::new();
    discovered_list.set_selection_mode(gtk4::SelectionMode::None);
    discovered_list.add_css_class("boxed-list");
    discovered_group.add(&discovered_list);
    tools_page.add(&discovered_group);

    // Group 3: Selected engine detail form
    let detail_group = adw::PreferencesGroup::builder().visible(false).build();

    let id_entry = adw::EntryRow::builder()
        .title(text(Key::SettingsEngineIdLabel))
        .build();
    detail_group.add(&id_entry);

    let protocol_combo = adw::ComboRow::builder()
        .title(text(Key::SettingsProtocolLabel))
        .model(&gtk4::StringList::new(&[
            text(Key::ProtocolAcpLabel),
            text(Key::ProtocolCodexLabel),
        ]))
        .build();
    detail_group.add(&protocol_combo);

    let cmd_entry = adw::EntryRow::builder()
        .title(text(Key::SettingsCommandLabel))
        .build();
    cmd_entry.add_css_class("settings-mono-entry");
    let browse_btn = gtk4::Button::with_label(text(Key::SettingsBrowseBtn));
    browse_btn.add_css_class("settings-browse-btn");
    browse_btn.set_valign(gtk4::Align::Center);
    cmd_entry.add_suffix(&browse_btn);
    detail_group.add(&cmd_entry);

    let probe_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    probe_box.add_css_class("settings-probe-row");
    let probe_icon = gtk4::Image::from_icon_name("object-select-symbolic");
    probe_icon.set_pixel_size(14);
    let probe_label = gtk4::Label::new(Some(text(Key::SettingsProbeChecking)));
    probe_label.add_css_class("settings-probe-label");
    probe_label.set_xalign(0.0);
    probe_label.set_hexpand(true);
    probe_label.set_single_line_mode(true);
    probe_label.set_ellipsize(pango::EllipsizeMode::Middle);
    probe_box.append(&probe_icon);
    probe_box.append(&probe_label);
    let probe_row = gtk4::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&probe_box)
        .build();
    probe_row.add_css_class("settings-probe-list-row");
    detail_group.add(&probe_row);

    let args_entry = adw::EntryRow::builder()
        .title(text(Key::SettingsArgsLabel))
        .build();
    args_entry.add_css_class("settings-mono-entry");
    detail_group.add(&args_entry);

    let perm_combo = adw::ComboRow::builder()
        .title(text(Key::SettingsDefaultPermissionLabel))
        .build();
    detail_group.add(&perm_combo);

    let env_expander = adw::ExpanderRow::builder()
        .title(text(Key::SettingsEnvSection))
        .expanded(false)
        .build();
    let env_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    env_box.add_css_class("settings-env-box");

    let env_add_buf = append_env_editor(
        &env_box,
        Key::SettingsEnvAddLabel,
        Key::SettingsEnvAddHint,
        68,
    );
    let env_unset_buf = append_env_editor(
        &env_box,
        Key::SettingsRemoveBtn,
        Key::SettingsEnvUnsetHint,
        54,
    );
    let env_row = gtk4::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&env_box)
        .build();
    env_expander.add_row(&env_row);
    detail_group.add(&env_expander);

    tools_page.add(&detail_group);

    stack.add_titled_with_icon(
        &tools_page,
        Some("engines"),
        text(Key::SettingsToolsTab),
        "system-run-symbolic",
    );

    // Bottom action bar
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    footer.add_css_class("settings-footer");
    let footer_status = gtk4::Label::new(Some(text(Key::SettingsFooterHint)));
    footer_status.add_css_class("settings-footer-status");
    footer_status.add_css_class("dim-label");
    footer_status.set_xalign(0.0);
    footer_status.set_hexpand(true);
    footer_status.set_wrap(true);
    footer.append(&footer_status);

    let footer_buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    footer_buttons.set_valign(gtk4::Align::Center);
    let cancel_btn = gtk4::Button::with_label(text(Key::CancelBtn));
    let save_btn = gtk4::Button::with_label(text(Key::SaveBtn));
    save_btn.add_css_class("suggested-action");
    footer_buttons.append(&cancel_btn);
    footer_buttons.append(&save_btn);
    footer.append(&footer_buttons);
    toolbar.add_bottom_bar(&footer);

    dialog.set_child(Some(&toolbar));

    // Seed initial drafts from configured engines
    let mut initial_drafts = Vec::with_capacity(engines.len());
    let mut seq = 1u64;
    for (id, config) in engines {
        initial_drafts.push(EngineDraft::from_existing(seq, id, config));
        seq += 1;
    }
    let initial_selected = initial_drafts.first().map(|draft| draft.key);

    let controller = Rc::new(SettingsController {
        dialog: dialog.downgrade(),
        worker,
        #[cfg(test)]
        stack,
        confirm,
        direct,
        proxy,
        external,
        configured_list,
        discovered_group,
        discovered_list,
        detail_group,
        id_entry,
        protocol_combo,
        cmd_entry,
        probe_icon,
        probe_label,
        probe_box,
        args_entry,
        perm_combo,
        env_expander,
        env_add_buf,
        env_unset_buf,
        footer_status,
        save_btn,
        cancel_btn,
        drafts: RefCell::new(initial_drafts),
        selected_key: Cell::new(initial_selected),
        next_key: Cell::new(seq),
        discovered: RefCell::new(Vec::new()),
        configured_rows: RefCell::new(BTreeMap::new()),
        syncing_form: Cell::new(false),
        probe_generation: Cell::new(0),
        saving: Cell::new(false),
        on_save,
        on_saved,
    });

    // Populate "+ Add" preset menu items using weak references only.
    for preset in EnginePreset::ALL {
        if preset == EnginePreset::Custom {
            let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
            sep.add_css_class("chat-pop-sep");
            add_pop_body.append(&sep);
        }
        let item = gtk4::Button::new();
        item.add_css_class("flat");
        item.add_css_class("chat-pop-item");
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let lbl = gtk4::Label::new(Some(text(preset.label_key())));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        row.append(&lbl);
        if let Some(badge_key) = preset.protocol_badge() {
            let badge = gtk4::Label::new(Some(text(badge_key)));
            badge.add_css_class("history-pop-tag");
            row.append(&badge);
        }
        item.set_child(Some(&row));
        item.connect_clicked(glib::clone!(
            #[weak]
            controller,
            #[weak]
            add_popover,
            move |_| {
                add_popover.popdown();
                controller.add_preset(preset);
            }
        ));
        add_pop_body.append(&item);
    }

    controller.wire_signals(&rescan_btn, &browse_btn);
    controller.rebuild_configured_list();
    controller.populate_detail_form();
    if auto_discover {
        controller.rescan_discovered();
    }

    let weak_controller = Rc::downgrade(&controller);
    let weak_dialog = dialog.downgrade();

    // Own the single strong Rc<SettingsController> here and release it immediately when closed.
    let owner = RefCell::new(Some(controller));
    dialog.connect_closed(move |_| {
        let _ = owner.borrow_mut().take();
    });

    dialog.present(Some(parent));
    Some((weak_controller, weak_dialog))
}

fn append_env_editor(
    parent: &gtk4::Box,
    title_key: Key,
    hint_key: Key,
    min_height: i32,
) -> gtk4::TextBuffer {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title = gtk4::Label::new(Some(text(title_key)));
    title.add_css_class("settings-env-heading");
    title.set_xalign(0.0);
    let hint = gtk4::Label::new(Some(text(hint_key)));
    hint.add_css_class("settings-env-hint");
    hint.add_css_class("dim-label");
    hint.set_xalign(0.0);
    hint.set_hexpand(true);
    hint.set_ellipsize(pango::EllipsizeMode::End);
    header.append(&title);
    header.append(&hint);
    section.append(&header);

    let view = gtk4::TextView::new();
    view.set_monospace(true);
    view.set_top_margin(6);
    view.set_bottom_margin(6);
    view.set_left_margin(8);
    view.set_right_margin(8);
    let scroller = scroll(&view);
    scroller.add_css_class("settings-env-scroll");
    scroller.set_min_content_height(min_height);
    section.append(&scroller);
    parent.append(&section);
    view.buffer()
}

impl SettingsController {
    fn wire_signals(self: &Rc<Self>, rescan_btn: &gtk4::Button, browse_btn: &gtk4::Button) {
        self.cancel_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(dialog) = this.dialog.upgrade() {
                    dialog.close();
                }
            }
        ));

        self.save_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.trigger_save();
            }
        ));

        rescan_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.rescan_discovered();
            }
        ));

        browse_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.browse_command();
            }
        ));

        self.id_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                if this.syncing_form.get() {
                    return;
                }
                let Some(key) = this.selected_key.get() else {
                    return;
                };
                let value: String = entry.text().into();
                {
                    let mut drafts = this.drafts.borrow_mut();
                    if let Some(draft) = drafts.iter_mut().find(|d| d.key == key) {
                        draft.id = value;
                    }
                }
                this.sync_selected_summary();
                this.sync_id_validation_style();
                this.refresh_discovered_list();
                this.clear_footer_error();
            }
        ));

        self.protocol_combo.connect_selected_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |combo| {
                if this.syncing_form.get() {
                    return;
                }
                let Some(key) = this.selected_key.get() else {
                    return;
                };
                let protocol = match combo.selected() {
                    1 => ProtocolKind::Codex,
                    _ => ProtocolKind::Acp,
                };
                {
                    let mut drafts = this.drafts.borrow_mut();
                    if let Some(draft) = drafts.iter_mut().find(|d| d.key == key) {
                        draft.protocol = protocol;
                        if protocol == ProtocolKind::Acp
                            && draft.permission_mode
                                == Some(anulus_core::ProtocolPermissionMode::ReadOnly)
                        {
                            draft.permission_mode = None;
                        }
                    }
                }
                this.sync_protocol_dependent_controls();
                this.sync_selected_summary();
                this.clear_footer_error();
            }
        ));

        self.cmd_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                if this.syncing_form.get() {
                    return;
                }
                let Some(key) = this.selected_key.get() else {
                    return;
                };
                let value: String = entry.text().into();
                {
                    let mut drafts = this.drafts.borrow_mut();
                    if let Some(draft) = drafts.iter_mut().find(|d| d.key == key) {
                        draft.program = value.clone();
                    }
                }
                this.sync_selected_summary();
                this.refresh_discovered_list();
                this.trigger_command_probe(value);
                this.clear_footer_error();
            }
        ));

        self.args_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                if this.syncing_form.get() {
                    return;
                }
                let Some(key) = this.selected_key.get() else {
                    return;
                };
                let value: String = entry.text().into();
                let invalid_quotes =
                    !value.trim().is_empty() && shell_words::split(&value).is_err();
                if invalid_quotes {
                    entry.add_css_class("error");
                } else {
                    entry.remove_css_class("error");
                }
                {
                    let mut drafts = this.drafts.borrow_mut();
                    if let Some(draft) = drafts.iter_mut().find(|d| d.key == key) {
                        draft.args_text = value;
                    }
                }
                this.clear_footer_error();
            }
        ));

        self.perm_combo.connect_selected_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |combo| {
                if this.syncing_form.get() {
                    return;
                }
                let Some(key) = this.selected_key.get() else {
                    return;
                };
                let mut drafts = this.drafts.borrow_mut();
                if let Some(draft) = drafts.iter_mut().find(|d| d.key == key) {
                    let options = permission_options(draft.protocol);
                    let selected = combo.selected() as usize;
                    if let Some(&mode) = options.get(selected) {
                        draft.permission_mode = mode;
                    }
                }
                drop(drafts);
                this.clear_footer_error();
            }
        ));

        self.env_add_buf.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |buffer| {
                if this.syncing_form.get() {
                    return;
                }
                let Some(key) = this.selected_key.get() else {
                    return;
                };
                let value = buffer_text(buffer);
                {
                    let mut drafts = this.drafts.borrow_mut();
                    if let Some(draft) = drafts.iter_mut().find(|d| d.key == key) {
                        draft.env_add_text = value;
                    }
                }
                this.sync_env_summary();
                this.clear_footer_error();
            }
        ));

        self.env_unset_buf.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |buffer| {
                if this.syncing_form.get() {
                    return;
                }
                let Some(key) = this.selected_key.get() else {
                    return;
                };
                let value = buffer_text(buffer);
                {
                    let mut drafts = this.drafts.borrow_mut();
                    if let Some(draft) = drafts.iter_mut().find(|d| d.key == key) {
                        draft.env_unset_text = value;
                    }
                }
                this.sync_env_summary();
                this.clear_footer_error();
            }
        ));
    }

    fn alloc_key(&self) -> u64 {
        let key = self.next_key.get();
        self.next_key.set(key + 1);
        key
    }

    pub(crate) fn add_preset(self: &Rc<Self>, preset: EnginePreset) {
        let key = self.alloc_key();
        let draft = {
            let drafts = self.drafts.borrow();
            let id = unique_engine_id(preset.base_id(), &drafts);
            EngineDraft::from_preset(key, id, preset)
        };
        self.drafts.borrow_mut().push(draft);
        self.selected_key.set(Some(key));
        self.rebuild_configured_list();
        self.refresh_discovered_list();
        self.populate_detail_form();
        self.clear_footer_error();
    }

    pub(crate) fn add_discovered(self: &Rc<Self>, agent: &DiscoveredProtocolAgent) {
        let key = self.alloc_key();
        let draft = {
            let drafts = self.drafts.borrow();
            let id = unique_engine_id(&agent.id, &drafts);
            EngineDraft::from_discovered(key, id, agent)
        };
        self.drafts.borrow_mut().push(draft);
        self.selected_key.set(Some(key));
        self.rebuild_configured_list();
        self.refresh_discovered_list();
        self.populate_detail_form();
        self.clear_footer_error();
    }

    pub(crate) fn select_engine(self: &Rc<Self>, key: u64) {
        if self.selected_key.get() == Some(key) {
            return;
        }
        self.selected_key.set(Some(key));
        self.update_selected_row_styles();
        self.populate_detail_form();
    }

    pub(crate) fn remove_engine(self: &Rc<Self>, key: u64) {
        let next_selected = {
            let mut drafts = self.drafts.borrow_mut();
            let Some(pos) = drafts.iter().position(|draft| draft.key == key) else {
                return;
            };
            drafts.remove(pos);
            if self.selected_key.get() == Some(key) {
                drafts
                    .get(pos)
                    .or_else(|| pos.checked_sub(1).and_then(|idx| drafts.get(idx)))
                    .map(|draft| draft.key)
            } else {
                self.selected_key.get()
            }
        };
        self.selected_key.set(next_selected);
        self.rebuild_configured_list();
        self.refresh_discovered_list();
        self.populate_detail_form();
        self.clear_footer_error();
    }

    pub(crate) fn rescan_discovered(self: &Rc<Self>) {
        self.worker.call::<Vec<DiscoveredProtocolAgent>>(
            |_| anulus_core::discover_protocol_agents(None),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |agents| {
                    this.set_discovered_agents(agents);
                }
            ),
        );
    }

    pub(crate) fn set_discovered_agents(self: &Rc<Self>, agents: Vec<DiscoveredProtocolAgent>) {
        *self.discovered.borrow_mut() = agents;
        self.refresh_discovered_list();
    }

    fn rebuild_configured_list(self: &Rc<Self>) {
        clear_listbox(&self.configured_list);
        self.configured_rows.borrow_mut().clear();

        let drafts = self.drafts.borrow().clone();
        if drafts.is_empty() {
            let empty = adw::ActionRow::builder()
                .title(text(Key::SettingsEmptyConfigured))
                .activatable(false)
                .use_markup(false)
                .build();
            empty.add_css_class("dim-label");
            self.configured_list.append(&empty);
            return;
        }

        let selected = self.selected_key.get();
        let mut map = BTreeMap::new();
        for draft in drafts {
            let key = draft.key;
            let row = adw::ActionRow::builder()
                .title(draft.display_id())
                .subtitle(draft.subtitle())
                .activatable(true)
                .use_markup(false)
                .subtitle_lines(1)
                .build();
            row.add_css_class("settings-engine-row");

            let radio = gtk4::CenterBox::new();
            radio.add_css_class("settings-radio-dot");
            radio.set_size_request(16, 16);
            radio.set_halign(gtk4::Align::Center);
            radio.set_valign(gtk4::Align::Center);
            let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            inner.add_css_class("settings-radio-inner");
            inner.set_size_request(6, 6);
            inner.set_halign(gtk4::Align::Center);
            inner.set_valign(gtk4::Align::Center);
            radio.set_center_widget(Some(&inner));
            row.add_prefix(&radio);

            if selected == Some(key) {
                row.add_css_class("settings-engine-selected");
                radio.add_css_class("selected");
            }

            let remove_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
            remove_btn.add_css_class("flat");
            remove_btn.add_css_class("settings-remove-btn");
            remove_btn.set_valign(gtk4::Align::Center);
            remove_btn.set_tooltip_text(Some(text(Key::SettingsRemoveBtn)));
            remove_btn.update_property(&[gtk4::accessible::Property::Label(text(
                Key::SettingsRemoveBtn,
            ))]);
            remove_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.remove_engine(key);
                }
            ));
            row.add_suffix(&remove_btn);

            row.connect_activated(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.select_engine(key);
                }
            ));

            self.configured_list.append(&row);
            map.insert(key, ConfiguredRowWidgets { row, radio });
        }
        *self.configured_rows.borrow_mut() = map;
    }

    fn update_selected_row_styles(&self) {
        let selected = self.selected_key.get();
        for (&key, widgets) in self.configured_rows.borrow().iter() {
            if selected == Some(key) {
                widgets.row.add_css_class("settings-engine-selected");
                widgets.radio.add_css_class("selected");
            } else {
                widgets.row.remove_css_class("settings-engine-selected");
                widgets.radio.remove_css_class("selected");
            }
        }
    }

    fn refresh_discovered_list(self: &Rc<Self>) {
        clear_listbox(&self.discovered_list);
        let filtered = {
            let discovered = self.discovered.borrow();
            let drafts = self.drafts.borrow();
            filter_unconfigured_discovered(&discovered, &drafts, None)
        };
        self.discovered_group.set_visible(!filtered.is_empty());
        for agent in filtered {
            let subtitle = format!(
                "{} · {}",
                protocol_label(agent.protocol),
                agent.resolved_path.display()
            );
            let row = adw::ActionRow::builder()
                .title(&agent.display_name)
                .subtitle(&subtitle)
                .activatable(false)
                .use_markup(false)
                .subtitle_lines(1)
                .build();
            let add_btn = gtk4::Button::with_label(text(Key::SettingsAddBtn));
            add_btn.add_css_class("settings-quick-add-btn");
            add_btn.set_valign(gtk4::Align::Center);
            add_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.add_discovered(&agent);
                }
            ));
            row.add_suffix(&add_btn);
            self.discovered_list.append(&row);
        }
    }

    fn populate_detail_form(self: &Rc<Self>) {
        let selected = self.selected_key.get().and_then(|key| {
            self.drafts
                .borrow()
                .iter()
                .find(|draft| draft.key == key)
                .cloned()
        });
        let Some(draft) = selected else {
            self.detail_group.set_visible(false);
            return;
        };

        self.syncing_form.set(true);
        self.detail_group.set_visible(true);
        self.detail_group.set_title(draft.display_id());
        self.id_entry.set_text(&draft.id);
        self.protocol_combo.set_selected(match draft.protocol {
            ProtocolKind::Acp => 0,
            ProtocolKind::Codex => 1,
        });
        self.cmd_entry.set_text(&draft.program);
        self.args_entry.set_text(&draft.args_text);
        let invalid_quotes =
            !draft.args_text.trim().is_empty() && shell_words::split(&draft.args_text).is_err();
        if invalid_quotes {
            self.args_entry.add_css_class("error");
        } else {
            self.args_entry.remove_css_class("error");
        }
        self.env_add_buf.set_text(&draft.env_add_text);
        self.env_unset_buf.set_text(&draft.env_unset_text);
        self.syncing_form.set(false);

        self.sync_protocol_dependent_controls();
        self.sync_id_validation_style();
        self.sync_env_summary();
        self.trigger_command_probe(draft.program);
    }

    fn sync_protocol_dependent_controls(&self) {
        let Some(key) = self.selected_key.get() else {
            return;
        };
        let Some(draft) = self
            .drafts
            .borrow()
            .iter()
            .find(|draft| draft.key == key)
            .cloned()
        else {
            return;
        };

        self.syncing_form.set(true);
        let options = permission_options(draft.protocol);
        let labels: Vec<&str> = options
            .iter()
            .map(|&mode| permission_option_label(mode))
            .collect();
        self.perm_combo
            .set_model(Some(&gtk4::StringList::new(&labels)));
        let selected_index = options
            .iter()
            .position(|&mode| mode == draft.permission_mode)
            .unwrap_or(0);
        self.perm_combo.set_selected(selected_index as u32);

        if draft.has_codex_specific_options() {
            let hint = match draft.protocol {
                ProtocolKind::Codex => text(Key::SettingsCodexOptionsWillClearHint),
                ProtocolKind::Acp => text(Key::SettingsCodexOptionsClearedHint),
            };
            self.protocol_combo.set_subtitle(hint);
        } else {
            self.protocol_combo.set_subtitle("");
        }
        self.syncing_form.set(false);
    }

    fn sync_selected_summary(&self) {
        let Some(key) = self.selected_key.get() else {
            return;
        };
        let Some(draft) = self
            .drafts
            .borrow()
            .iter()
            .find(|draft| draft.key == key)
            .cloned()
        else {
            return;
        };
        self.detail_group.set_title(draft.display_id());
        if let Some(widgets) = self.configured_rows.borrow().get(&key) {
            widgets.row.set_title(draft.display_id());
            widgets.row.set_subtitle(&draft.subtitle());
        }
    }

    fn sync_id_validation_style(&self) {
        let Some(key) = self.selected_key.get() else {
            self.id_entry.remove_css_class("error");
            return;
        };
        let invalid = has_id_conflict(key, &self.drafts.borrow());
        if invalid {
            self.id_entry.add_css_class("error");
        } else {
            self.id_entry.remove_css_class("error");
        }
    }

    fn sync_env_summary(&self) {
        let Some(key) = self.selected_key.get() else {
            self.env_expander.set_subtitle("");
            return;
        };
        let count = self
            .drafts
            .borrow()
            .iter()
            .find(|draft| draft.key == key)
            .map(EngineDraft::env_entry_count)
            .unwrap_or(0);
        if count > 0 {
            self.env_expander.set_subtitle(&format!(
                "{} {} {}",
                text(Key::SettingsEnvSummaryPrefix),
                count,
                text(Key::SettingsItemUnit)
            ));
        } else {
            self.env_expander.set_subtitle("");
        }
    }

    fn trigger_command_probe(self: &Rc<Self>, command: String) {
        let generation = self.probe_generation.get().wrapping_add(1);
        self.probe_generation.set(generation);

        if command.trim().is_empty() {
            self.apply_probe_result(CommandProbe::Empty);
            return;
        }
        self.probe_box.remove_css_class("probe-ok");
        self.probe_box.remove_css_class("probe-warn");
        self.probe_icon.set_icon_name(Some("view-refresh-symbolic"));
        self.probe_label.set_text(text(Key::SettingsProbeChecking));

        self.worker.call::<CommandProbe>(
            move |_| probe_command_in_path(&command, None),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |probe| {
                    if this.probe_generation.get() == generation {
                        this.apply_probe_result(probe);
                    }
                }
            ),
        );
    }

    fn apply_probe_result(&self, probe: CommandProbe) {
        self.probe_box.remove_css_class("probe-ok");
        self.probe_box.remove_css_class("probe-warn");
        match probe {
            CommandProbe::Found(resolved) => {
                self.probe_box.add_css_class("probe-ok");
                self.probe_icon
                    .set_icon_name(Some("object-select-symbolic"));
                let display = resolved.display().to_string();
                self.probe_label.set_text(&display);
                self.probe_label.set_tooltip_text(Some(&display));
            }
            CommandProbe::Empty | CommandProbe::NotFound => {
                self.probe_box.add_css_class("probe-warn");
                self.probe_icon
                    .set_icon_name(Some("dialog-warning-symbolic"));
                self.probe_label.set_text(text(Key::SettingsProbeNotFound));
                self.probe_label.set_tooltip_text(None);
            }
        }
    }

    fn browse_command(self: &Rc<Self>) {
        let parent_window = self
            .dialog
            .upgrade()
            .and_then(|dialog| dialog.root())
            .and_then(|root| root.downcast::<gtk4::Window>().ok());
        let chooser = gtk4::FileDialog::builder()
            .title(text(Key::SettingsBrowseTitle))
            .build();
        chooser.open(
            parent_window.as_ref(),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if let Ok(file) = result
                        && let Some(path) = file.path()
                    {
                        this.cmd_entry.set_text(&path.display().to_string());
                    }
                }
            ),
        );
    }

    fn clear_footer_error(&self) {
        self.footer_status.remove_css_class("error");
        self.footer_status.add_css_class("dim-label");
        self.footer_status.set_text(text(Key::SettingsFooterHint));
        self.footer_status.set_tooltip_text(None);
    }

    fn show_footer_error(&self, message: Key, detail: &str) {
        self.footer_status.remove_css_class("dim-label");
        self.footer_status.add_css_class("error");
        self.footer_status.set_text(text(message));
        self.footer_status.set_tooltip_text(Some(detail));
    }

    fn submission(&self) -> SettingsSubmission {
        SettingsSubmission {
            confirm: self.confirm.is_active(),
            direct: self.direct.is_active(),
            proxy: buffer_text(&self.proxy),
            external: self.external.text().into(),
            drafts: self.drafts.borrow().clone(),
        }
    }

    pub(crate) fn trigger_save(self: &Rc<Self>) {
        if self.saving.replace(true) {
            return;
        }
        self.save_btn.set_sensitive(false);
        self.clear_footer_error();
        let submission = self.submission();
        let done = Box::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |result: Result<Vec<String>, (Key, String)>| {
                this.saving.set(false);
                this.save_btn.set_sensitive(true);
                match result {
                    Ok(engine_ids) => {
                        (this.on_saved)(engine_ids);
                        if let Some(dialog) = this.dialog.upgrade() {
                            dialog.close();
                        }
                    }
                    Err((message, detail)) => {
                        this.show_footer_error(message, &detail);
                    }
                }
            }
        ));
        (self.on_save)(submission, done);
    }
}

fn clear_listbox(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn buffer_text(buffer: &gtk4::TextBuffer) -> String {
    buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .into()
}

#[cfg(test)]
pub(crate) struct SettingsTestHandle {
    controller: Weak<SettingsController>,
    dialog: glib::WeakRef<adw::Dialog>,
}

#[cfg(test)]
impl SettingsTestHandle {
    pub(crate) fn open_with_host(
        parent: &impl IsA<gtk4::Widget>,
        worker: Worker,
        settings: RuntimeSettings,
        engines: BTreeMap<String, EngineConfig>,
        on_saved: impl Fn(Vec<String>) + 'static,
        auto_discover: bool,
    ) -> Self {
        let save_worker = worker.clone();
        let on_save: SaveCallback = Box::new(move |submission, done| {
            save_worker.call::<Result<Vec<String>, (Key, String)>>(
                move |state| {
                    let (settings, engines) = submission.validate()?;
                    let engine_ids: Vec<String> = engines.keys().cloned().collect();
                    state
                        .host()
                        .and_then(|host| {
                            host.update_settings_and_engines(
                                settings,
                                engines,
                                Some(&state.config_path),
                            )
                            .map_err(problem)
                        })
                        .map_err(|detail| (classify_host_save_error(&detail), detail))?;
                    Ok(engine_ids)
                },
                done,
            );
        });
        let (controller, dialog) = present_dialog(
            parent,
            worker,
            settings,
            engines,
            on_save,
            Box::new(on_saved),
            auto_discover,
        )
        .expect("settings dialog should present");
        Self { controller, dialog }
    }

    pub(crate) fn controller(&self) -> Option<Rc<SettingsController>> {
        self.controller.upgrade()
    }

    pub(crate) fn dialog(&self) -> Option<adw::Dialog> {
        self.dialog.upgrade()
    }
}

#[cfg(test)]
impl SettingsController {
    pub(crate) fn set_visible_page(&self, name: &str) {
        self.stack.set_visible_child_name(name);
    }

    pub(crate) fn drafts_snapshot(&self) -> Vec<EngineDraft> {
        self.drafts.borrow().clone()
    }

    pub(crate) fn selected_id(&self) -> Option<String> {
        let key = self.selected_key.get()?;
        self.drafts
            .borrow()
            .iter()
            .find(|draft| draft.key == key)
            .map(|draft| draft.id.clone())
    }

    pub(crate) fn discovered_group_visible(&self) -> bool {
        self.discovered_group.is_visible()
    }

    pub(crate) fn discovered_row_count(&self) -> usize {
        let mut count = 0;
        let mut child = self.discovered_list.first_child();
        while let Some(widget) = child {
            count += 1;
            child = widget.next_sibling();
        }
        count
    }

    pub(crate) fn detail_group_visible(&self) -> bool {
        self.detail_group.is_visible()
    }

    pub(crate) fn detail_group_title(&self) -> String {
        self.detail_group.title().into()
    }

    pub(crate) fn set_id_text(&self, value: &str) {
        self.id_entry.set_text(value);
    }

    pub(crate) fn set_protocol_index(&self, index: u32) {
        self.protocol_combo.set_selected(index);
    }

    pub(crate) fn protocol_subtitle(&self) -> String {
        self.protocol_combo
            .subtitle()
            .map(Into::into)
            .unwrap_or_default()
    }

    pub(crate) fn set_command_text(&self, value: &str) {
        self.cmd_entry.set_text(value);
    }

    pub(crate) fn probe_text(&self) -> String {
        self.probe_label.text().into()
    }

    pub(crate) fn probe_is_ok(&self) -> bool {
        self.probe_box.has_css_class("probe-ok")
    }

    pub(crate) fn set_args_text(&self, value: &str) {
        self.args_entry.set_text(value);
    }

    pub(crate) fn perm_option_count(&self) -> u32 {
        self.perm_combo
            .model()
            .map(|model| model.n_items())
            .unwrap_or(0)
    }

    pub(crate) fn set_env_add_text(&self, value: &str) {
        self.env_add_buf.set_text(value);
    }

    pub(crate) fn set_env_unset_text(&self, value: &str) {
        self.env_unset_buf.set_text(value);
    }

    pub(crate) fn env_expanded(&self) -> bool {
        self.env_expander.is_expanded()
    }

    pub(crate) fn set_proxy_text(&self, value: &str) {
        self.proxy.set_text(value);
    }

    pub(crate) fn footer_status_text(&self) -> String {
        self.footer_status.text().into()
    }

    pub(crate) fn footer_has_error(&self) -> bool {
        self.footer_status.has_css_class("error")
    }

    pub(crate) fn is_saving(&self) -> bool {
        self.saving.get()
    }

    pub(crate) fn find_key_by_id(&self, id: &str) -> Option<u64> {
        self.drafts
            .borrow()
            .iter()
            .find(|draft| draft.id == id)
            .map(|draft| draft.key)
    }
}
