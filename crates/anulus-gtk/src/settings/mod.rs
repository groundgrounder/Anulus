pub mod model;

use crate::{
    i18n::{Key, text},
    window::{Window, alert, scroll},
    worker::{
        Backend, Choices, Outcome, Worker, redact_literal_secrets, sanitize_credentials_in_error,
    },
};
use anulus_core::{
    Config, DiscoveredProtocolAgent, ProtocolKind, RuntimeSettings, WorkspacesConfig,
    config::EngineConfig, routing::Profiles,
};
use gtk4::{gio, glib, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use model::{
    CommandProbe, ConfigFingerprint, EngineDraft, EnginePreset, ExecutionWorkspaceDraft,
    RouteCandidateDraft, RouteProfileDraft, RoutingSection, SettingsSaveError, SettingsSubmission,
    SettingsTab, WorkspaceDraft, WorkspacesDraft, abbreviate_home_path, classify_host_save_error,
    filter_unconfigured_discovered, has_id_conflict, permission_option_label, permission_options,
    probe_command_in_path, protocol_label, read_config_fingerprint, suggested_workspace_id_for_dir,
    unique_engine_id, unique_profile_id, unique_workspace_id,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::Duration,
};

struct SettingsSnapshot {
    runtime: RuntimeSettings,
    workspaces: WorkspacesConfig,
    engines: BTreeMap<String, EngineConfig>,
    profiles: Profiles,
    config_path: PathBuf,
    fingerprint: Option<ConfigFingerprint>,
}

type SaveCallback = Box<
    dyn Fn(SettingsSubmission, Box<dyn FnOnce(Result<Choices, SettingsSaveError>) + 'static>)
        + 'static,
>;

type SavedCallback = Box<dyn Fn(Choices) + 'static>;

pub fn open(window: &Rc<Window>) {
    let home = window.home_dir().to_path_buf();
    window.worker.call::<Outcome<SettingsSnapshot>>(
        |state| {
            let host = state.host()?;
            let config_path = state.config_path.clone();
            let fingerprint =
                (!config_path.as_os_str().is_empty()).then(|| read_config_fingerprint(&config_path));
            Ok(SettingsSnapshot {
                runtime: host.runtime_settings(),
                workspaces: host.configured_workspaces(),
                engines: host.configured_engines(),
                profiles: host.configured_profiles(),
                config_path,
                fingerprint,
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
                        save_worker.call::<Result<Choices, SettingsSaveError>>(
                            move |state| save_settings_submission(state, submission),
                            done,
                        );
                    });
                    let on_saved: SavedCallback = Box::new(glib::clone!(
                        #[weak]
                        window,
                        move |choices| {
                            window.refresh_choices(choices);
                            window.notice(Key::SavedMessage);
                        }
                    ));
                    let _ = present_dialog(
                        &window.widget,
                        worker,
                        home,
                        snapshot,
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
    home: PathBuf,
    config_path: PathBuf,
    loaded_fingerprint: RefCell<Option<ConfigFingerprint>>,
    // Shell & navigation controls
    nav_list: gtk4::ListBox,
    nav_rows: Vec<(SettingsTab, gtk4::ListBoxRow)>,
    stack: gtk4::Stack,
    external_banner: gtk4::Box,
    active_tab: Cell<SettingsTab>,
    // Tab 1: General controls
    confirm: adw::SwitchRow,
    direct: adw::SwitchRow,
    proxy: gtk4::TextBuffer,
    external: adw::EntryRow,
    // Tab 2: Workspaces controls
    ws_l1_id: gtk4::Entry,
    ws_l1_path: gtk4::Entry,
    ws_l2_list: gtk4::ListBox,
    ws_l3_list: gtk4::ListBox,
    // Tab 3: Tools controls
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
    // Tab 4: Routing controls
    route_exec_list: gtk4::ListBox,
    route_verify_list: gtk4::ListBox,
    route_detail_box: gtk4::Box,
    // Footer controls
    footer_status: gtk4::Label,
    save_btn: gtk4::Button,
    cancel_btn: gtk4::Button,
    // Mutable draft state
    workspaces: RefCell<WorkspacesDraft>,
    drafts: RefCell<Vec<EngineDraft>>,
    selected_key: Cell<Option<u64>>,
    profiles: RefCell<Vec<RouteProfileDraft>>,
    selected_profile_key: Cell<Option<u64>>,
    next_key: Cell<u64>,
    discovered: RefCell<Vec<DiscoveredProtocolAgent>>,
    configured_rows: RefCell<BTreeMap<u64, ConfiguredRowWidgets>>,
    syncing_form: Cell<bool>,
    probe_generation: Cell<u64>,
    checking_external: Cell<bool>,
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
    home: PathBuf,
    snapshot: SettingsSnapshot,
    on_save: SaveCallback,
    on_saved: SavedCallback,
    auto_discover: bool,
) -> Option<(Weak<SettingsController>, glib::WeakRef<adw::Dialog>)> {
    let Ok(proxy_source) = snapshot.runtime.proxy_toml() else {
        alert(parent, Key::SettingsError, None);
        return None;
    };

    let dialog = adw::Dialog::builder()
        .title(text(Key::SettingsTitle))
        .content_width(860)
        .content_height(620)
        .build();
    dialog.add_css_class("settings-dialog");

    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(true);
    header.set_title_widget(Some(&adw::WindowTitle::new(text(Key::SettingsTitle), "")));

    let toolbar = adw::ToolbarView::new();
    toolbar.set_top_bar_style(adw::ToolbarStyle::Raised);
    toolbar.set_bottom_bar_style(adw::ToolbarStyle::Raised);
    toolbar.add_top_bar(&header);

    // Body: Left navigation sidebar + vertical divider + Right banner/stack
    let body = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    body.set_hexpand(true);
    body.set_vexpand(true);

    let nav_list = gtk4::ListBox::new();
    nav_list.add_css_class("navigation-sidebar");
    nav_list.add_css_class("settings-nav-sidebar");
    nav_list.set_selection_mode(gtk4::SelectionMode::Single);
    nav_list.set_vexpand(true);
    nav_list.set_width_request(176);

    let mut nav_rows = Vec::with_capacity(SettingsTab::ALL.len());
    for tab in SettingsTab::ALL {
        let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row_box.add_css_class("settings-nav-row-box");
        let icon = gtk4::Image::from_icon_name(tab.icon_name());
        icon.set_pixel_size(16);
        let title = gtk4::Label::new(Some(text(tab.title_key())));
        title.set_xalign(0.0);
        title.set_hexpand(true);
        row_box.append(&icon);
        row_box.append(&title);
        let row = gtk4::ListBoxRow::builder().child(&row_box).build();
        row.add_css_class("settings-nav-row");
        nav_list.append(&row);
        nav_rows.push((tab, row));
    }

    let nav_scroll = scroll(&nav_list);
    nav_scroll.set_hexpand(false);
    nav_scroll.set_width_request(176);
    nav_scroll.add_css_class("settings-nav-pane");
    body.append(&nav_scroll);

    let nav_sep = gtk4::Separator::new(gtk4::Orientation::Vertical);
    body.append(&nav_sep);

    let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    right_col.set_hexpand(true);
    right_col.set_vexpand(true);

    // External config.toml change banner (hidden until change detected)
    let external_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    external_banner.add_css_class("settings-external-banner");
    external_banner.set_visible(false);
    let warn_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
    warn_icon.add_css_class("warning-icon");
    warn_icon.set_valign(gtk4::Align::Center);
    let banner_label = gtk4::Label::new(Some(text(Key::SettingsExternalChangeMessage)));
    banner_label.set_wrap(true);
    banner_label.set_xalign(0.0);
    banner_label.set_hexpand(true);
    banner_label.add_css_class("settings-external-banner-text");
    let reload_btn = gtk4::Button::with_label(text(Key::ReloadBtn));
    reload_btn.add_css_class("compact-btn");
    reload_btn.add_css_class("suggested-action");
    reload_btn.set_valign(gtk4::Align::Center);
    external_banner.append(&warn_icon);
    external_banner.append(&banner_label);
    external_banner.append(&reload_btn);
    right_col.append(&external_banner);

    let stack = gtk4::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.set_transition_type(gtk4::StackTransitionType::None);
    right_col.append(&stack);
    body.append(&right_col);
    toolbar.set_content(Some(&body));

    // ===== Tab 1: General =====
    let general_page = adw::PreferencesPage::new();
    let policy_group = adw::PreferencesGroup::builder()
        .title(text(Key::DispatchSection))
        .build();
    let confirm = adw::SwitchRow::builder()
        .title(text(Key::DispatchConfirmLabel))
        .active(snapshot.runtime.confirm_before_dispatch)
        .build();
    policy_group.add(&confirm);
    general_page.add(&policy_group);

    let proxy_group = adw::PreferencesGroup::builder()
        .title(text(Key::ProxyLabel))
        .build();
    let direct = adw::SwitchRow::builder()
        .title(text(Key::DirectLabel))
        .active(snapshot.runtime.proxy.strict_direct)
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
    proxy_scroll.set_min_content_height(160);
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
    if let Some(command) = snapshot.runtime.external_editor {
        external.set_text(&shell_words::join(command));
    }
    files_group.add(&external);
    general_page.add(&files_group);
    stack.add_named(&general_page, Some(SettingsTab::General.as_name()));

    // ===== Tab 2: Workspaces =====
    let workspaces_page = adw::PreferencesPage::new();

    // L1 Group
    let ws_l1_group = adw::PreferencesGroup::builder()
        .title(text(Key::L1Section))
        .build();
    let ws_l1_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    ws_l1_box.add_css_class("card");
    ws_l1_box.add_css_class("settings-ws-card");
    ws_l1_box.append(&workspace_column_header(false));
    ws_l1_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    let ws_l1_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    ws_l1_row.add_css_class("settings-ws-row");
    let ws_l1_id = gtk4::Entry::builder()
        .placeholder_text(text(Key::SettingsWorkspaceIdLabel))
        .width_chars(14)
        .max_width_chars(16)
        .width_request(156)
        .build();
    ws_l1_id.add_css_class("settings-mono-input");
    let ws_l1_path = gtk4::Entry::builder()
        .placeholder_text(text(Key::SettingsWorkspacePathLabel))
        .hexpand(true)
        .build();
    ws_l1_path.add_css_class("settings-mono-input");
    let ws_l1_browse = gtk4::Button::from_icon_name("folder-open-symbolic");
    ws_l1_browse.add_css_class("flat");
    ws_l1_browse.set_tooltip_text(Some(text(Key::SettingsWorkspaceBrowseTooltip)));
    ws_l1_browse.update_property(&[gtk4::accessible::Property::Label(text(
        Key::SettingsWorkspaceBrowseTooltip,
    ))]);
    ws_l1_row.append(&ws_l1_id);
    ws_l1_row.append(&ws_l1_path);
    ws_l1_row.append(&ws_l1_browse);
    ws_l1_box.append(&ws_l1_row);
    ws_l1_group.add(&ws_l1_box);
    workspaces_page.add(&ws_l1_group);

    // L2 Group
    let ws_l2_group = adw::PreferencesGroup::builder()
        .title(text(Key::L2Section))
        .build();
    let ws_l2_add_btn = add_inline_button(Key::SettingsWorkspaceAddBtn);
    ws_l2_group.set_header_suffix(Some(&ws_l2_add_btn));
    let ws_l2_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    ws_l2_card.add_css_class("card");
    ws_l2_card.add_css_class("settings-ws-card");
    ws_l2_card.append(&workspace_column_header(false));
    ws_l2_card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let ws_l2_list = gtk4::ListBox::new();
    ws_l2_list.set_selection_mode(gtk4::SelectionMode::None);
    ws_l2_list.add_css_class("settings-ws-list");
    ws_l2_card.append(&ws_l2_list);
    ws_l2_group.add(&ws_l2_card);
    workspaces_page.add(&ws_l2_group);

    // L3 Group
    let ws_l3_group = adw::PreferencesGroup::builder()
        .title(text(Key::L3Section))
        .description(text(Key::SettingsWorkspacePathHint))
        .build();
    let ws_l3_add_btn = add_inline_button(Key::SettingsWorkspaceAddBtn);
    ws_l3_group.set_header_suffix(Some(&ws_l3_add_btn));
    let ws_l3_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    ws_l3_card.add_css_class("card");
    ws_l3_card.add_css_class("settings-ws-card");
    ws_l3_card.append(&workspace_column_header(true));
    ws_l3_card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let ws_l3_list = gtk4::ListBox::new();
    ws_l3_list.set_selection_mode(gtk4::SelectionMode::None);
    ws_l3_list.add_css_class("settings-ws-list");
    ws_l3_card.append(&ws_l3_list);
    ws_l3_group.add(&ws_l3_card);
    workspaces_page.add(&ws_l3_group);

    stack.add_named(&workspaces_page, Some(SettingsTab::Workspaces.as_name()));

    // ===== Tab 3: Tools =====
    let tools_page = adw::PreferencesPage::new();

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
    stack.add_named(&tools_page, Some(SettingsTab::Tools.as_name()));

    // ===== Tab 4: Routing (Master-Detail) =====
    let routing_page = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    routing_page.add_css_class("settings-routing-page");
    routing_page.set_hexpand(true);
    routing_page.set_vexpand(true);

    let route_master_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    route_master_box.add_css_class("settings-route-master");

    let (exec_header, add_exec_btn) = route_section_header(RoutingSection::Execution);
    route_master_box.append(&exec_header);
    let route_exec_list = gtk4::ListBox::new();
    route_exec_list.set_selection_mode(gtk4::SelectionMode::None);
    route_exec_list.add_css_class("boxed-list");
    route_master_box.append(&route_exec_list);

    let (verify_header, add_verify_btn) = route_section_header(RoutingSection::Verification);
    route_master_box.append(&verify_header);
    let route_verify_list = gtk4::ListBox::new();
    route_verify_list.set_selection_mode(gtk4::SelectionMode::None);
    route_verify_list.add_css_class("boxed-list");
    route_master_box.append(&route_verify_list);

    let route_master_scroll = scroll(&route_master_box);
    route_master_scroll.set_hexpand(false);
    route_master_scroll.set_width_request(210);
    routing_page.append(&route_master_scroll);

    let route_detail_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    route_detail_box.add_css_class("settings-route-detail");
    route_detail_box.set_hexpand(true);
    let route_detail_scroll = scroll(&route_detail_box);
    route_detail_scroll.set_hexpand(true);
    routing_page.append(&route_detail_scroll);

    stack.add_named(&routing_page, Some(SettingsTab::Routing.as_name()));

    // ===== Bottom action bar =====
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

    // Seed initial drafts from snapshot
    let mut seq = 1u64;
    let initial_workspaces = WorkspacesDraft::from_config(&snapshot.workspaces, &mut seq);
    let mut initial_drafts = Vec::with_capacity(snapshot.engines.len());
    for (id, config) in snapshot.engines {
        initial_drafts.push(EngineDraft::from_existing(seq, id, config));
        seq += 1;
    }
    let initial_selected_engine = initial_drafts.first().map(|draft| draft.key);
    let initial_profiles =
        RouteProfileDraft::from_profiles(&snapshot.profiles, &initial_drafts, &mut seq);
    let initial_selected_profile = initial_profiles.first().map(|p| p.key);

    let controller = Rc::new(SettingsController {
        dialog: dialog.downgrade(),
        worker,
        home,
        config_path: snapshot.config_path,
        loaded_fingerprint: RefCell::new(snapshot.fingerprint),
        nav_list,
        nav_rows,
        stack,
        external_banner,
        active_tab: Cell::new(SettingsTab::General),
        confirm,
        direct,
        proxy,
        external,
        ws_l1_id,
        ws_l1_path,
        ws_l2_list,
        ws_l3_list,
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
        route_exec_list,
        route_verify_list,
        route_detail_box,
        footer_status,
        save_btn,
        cancel_btn,
        workspaces: RefCell::new(initial_workspaces),
        drafts: RefCell::new(initial_drafts),
        selected_key: Cell::new(initial_selected_engine),
        profiles: RefCell::new(initial_profiles),
        selected_profile_key: Cell::new(initial_selected_profile),
        next_key: Cell::new(seq),
        discovered: RefCell::new(Vec::new()),
        configured_rows: RefCell::new(BTreeMap::new()),
        syncing_form: Cell::new(false),
        probe_generation: Cell::new(0),
        checking_external: Cell::new(false),
        saving: Cell::new(false),
        on_save,
        on_saved,
    });

    // Populate "+ Add" tool preset popover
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

    controller.wire_signals(
        &reload_btn,
        &ws_l1_browse,
        &ws_l2_add_btn,
        &ws_l3_add_btn,
        &rescan_btn,
        &browse_btn,
        &add_exec_btn,
        &add_verify_btn,
    );
    controller.switch_to_tab(SettingsTab::General);
    controller.populate_workspaces_ui();
    controller.rebuild_configured_list();
    controller.populate_detail_form();
    controller.rebuild_routing_ui();
    if auto_discover {
        controller.rescan_discovered();
    }

    // Periodic external config.toml change detection while open
    let mut poll_source = None;
    if !controller.config_path.as_os_str().is_empty() {
        poll_source = Some(glib::timeout_add_local(
            Duration::from_millis(800),
            glib::clone!(
                #[weak]
                controller,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    controller.check_external_change();
                    glib::ControlFlow::Continue
                }
            ),
        ));
        if let Some(win) = parent
            .root()
            .and_then(|root| root.downcast::<gtk4::Window>().ok())
        {
            win.connect_is_active_notify(glib::clone!(
                #[weak]
                controller,
                move |win| {
                    if win.is_active() {
                        controller.check_external_change();
                    }
                }
            ));
        }
    }

    let weak_controller = Rc::downgrade(&controller);
    let weak_dialog = dialog.downgrade();

    // Own the single strong Rc<SettingsController> here and release it immediately when closed.
    let owner = RefCell::new(Some(controller));
    let poll_slot = RefCell::new(poll_source);
    dialog.connect_closed(move |_| {
        if let Some(source) = poll_slot.borrow_mut().take() {
            source.remove();
        }
        let _ = owner.borrow_mut().take();
    });

    dialog.present(Some(parent));
    Some((weak_controller, weak_dialog))
}

fn add_inline_button(label_key: Key) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("flat");
    btn.add_css_class("settings-add-btn");
    btn.set_valign(gtk4::Align::Center);
    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    inner.set_valign(gtk4::Align::Center);
    inner.append(&gtk4::Image::from_icon_name("list-add-symbolic"));
    inner.append(&gtk4::Label::new(Some(text(label_key))));
    btn.set_child(Some(&inner));
    btn
}

fn workspace_column_header(has_parent: bool) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("settings-ws-header");
    let id_col = gtk4::Label::new(Some(text(Key::SettingsWorkspaceIdLabel)));
    id_col.add_css_class("caption-heading");
    id_col.add_css_class("dim-label");
    id_col.set_xalign(0.0);
    id_col.set_width_request(156);
    row.append(&id_col);
    if has_parent {
        let parent_col = gtk4::Label::new(Some(text(Key::SettingsWorkspaceParentLabel)));
        parent_col.add_css_class("caption-heading");
        parent_col.add_css_class("dim-label");
        parent_col.set_xalign(0.0);
        parent_col.set_width_request(132);
        row.append(&parent_col);
    }
    let path_col = gtk4::Label::new(Some(text(Key::SettingsWorkspacePathLabel)));
    path_col.add_css_class("caption-heading");
    path_col.add_css_class("dim-label");
    path_col.set_xalign(0.0);
    path_col.set_hexpand(true);
    row.append(&path_col);
    row
}

fn route_section_header(section: RoutingSection) -> (gtk4::Box, gtk4::Button) {
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    header.add_css_class("settings-route-section-head");
    let title = gtk4::Label::new(Some(text(section.title_key())));
    title.add_css_class("caption-heading");
    title.add_css_class("dim-label");
    title.set_xalign(0.0);
    title.set_hexpand(true);
    let add_btn = gtk4::Button::from_icon_name("list-add-symbolic");
    add_btn.add_css_class("flat");
    add_btn.add_css_class("settings-route-add-btn");
    add_btn.set_tooltip_text(Some(text(Key::SettingsRouteAddProfileBtn)));
    add_btn.update_property(&[gtk4::accessible::Property::Label(text(
        Key::SettingsRouteAddProfileBtn,
    ))]);
    header.append(&title);
    header.append(&add_btn);
    (header, add_btn)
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
    #[allow(clippy::too_many_arguments)]
    fn wire_signals(
        self: &Rc<Self>,
        reload_btn: &gtk4::Button,
        ws_l1_browse: &gtk4::Button,
        ws_l2_add_btn: &gtk4::Button,
        ws_l3_add_btn: &gtk4::Button,
        rescan_btn: &gtk4::Button,
        browse_btn: &gtk4::Button,
        add_exec_btn: &gtk4::Button,
        add_verify_btn: &gtk4::Button,
    ) {
        self.nav_list.connect_row_selected(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, row| {
                if let Some(row) = row
                    && let Some((tab, _)) = this.nav_rows.iter().find(|(_, r)| r == row)
                {
                    this.active_tab.set(*tab);
                    this.stack.set_visible_child_name(tab.as_name());
                }
            }
        ));

        reload_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.reload_from_disk();
            }
        ));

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

        // Workspaces L1 signals
        self.ws_l1_id.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                if this.syncing_form.get() {
                    return;
                }
                this.workspaces.borrow_mut().level1.id = entry.text().into();
                this.clear_footer_error();
            }
        ));
        self.ws_l1_path.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                if this.syncing_form.get() {
                    return;
                }
                this.workspaces.borrow_mut().level1.path = entry.text().into();
                this.clear_footer_error();
            }
        ));
        ws_l1_browse.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                let key = this.workspaces.borrow().level1.key;
                this.browse_workspace_folder(WorkspaceTarget::Level1(key));
            }
        ));
        ws_l2_add_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.add_level2_workspace();
            }
        ));
        ws_l3_add_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.add_level3_workspace();
            }
        ));

        // Tools signals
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
                this.rebuild_routing_detail();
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
                    let options = permission_options();
                    let selected = combo.selected() as usize;
                    if let Some(&mode) = options.get(selected) {
                        draft.permission_mode = mode;
                        draft.permission_modified = true;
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

        // Routing add-profile signals
        add_exec_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.add_route_profile(RoutingSection::Execution);
            }
        ));
        add_verify_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.add_route_profile(RoutingSection::Verification);
            }
        ));
    }

    fn alloc_key(&self) -> u64 {
        let key = self.next_key.get();
        self.next_key.set(key + 1);
        key
    }

    pub(crate) fn switch_to_tab(&self, tab: SettingsTab) {
        self.active_tab.set(tab);
        self.stack.set_visible_child_name(tab.as_name());
        if let Some((_, row)) = self.nav_rows.iter().find(|(t, _)| *t == tab) {
            self.nav_list.select_row(Some(row));
        }
    }

    // ===== External config.toml change detection & reload =====

    pub(crate) fn check_external_change(self: &Rc<Self>) {
        if self.config_path.as_os_str().is_empty() || self.saving.get() {
            return;
        }
        let expected = self.loaded_fingerprint.borrow().clone();
        let Some(expected) = expected else {
            return;
        };
        if self.checking_external.replace(true) {
            return;
        }
        let path = self.config_path.clone();
        self.worker.call::<ConfigFingerprint>(
            move |_| read_config_fingerprint(&path),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |actual| {
                    this.checking_external.set(false);
                    if this.loaded_fingerprint.borrow().as_ref() == Some(&expected) {
                        this.external_banner.set_visible(actual != expected);
                    }
                }
            ),
        );
    }

    pub(crate) fn reload_from_disk(self: &Rc<Self>) {
        if self.config_path.as_os_str().is_empty() || self.saving.get() {
            return;
        }
        let path = self.config_path.clone();
        let home = self.home.clone();
        self.worker.call::<Outcome<SettingsSnapshot>>(
            move |state| {
                let fingerprint = read_config_fingerprint(&path);
                let config = Config::load(&path, &home).map_err(|error| state.error(error))?;
                Ok(SettingsSnapshot {
                    runtime: config.runtime_settings(),
                    workspaces: config.configured_workspaces().clone(),
                    engines: config.engines,
                    profiles: config.profiles,
                    config_path: path,
                    fingerprint: Some(fingerprint),
                })
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(snapshot) => {
                        this.apply_reloaded_snapshot(snapshot);
                    }
                    Err(detail) => {
                        this.show_footer_error(Key::SettingsError, &detail);
                    }
                }
            ),
        );
    }

    fn apply_reloaded_snapshot(self: &Rc<Self>, snapshot: SettingsSnapshot) {
        let Ok(proxy_source) = snapshot.runtime.proxy_toml() else {
            self.show_footer_error(Key::ProxyError, "failed to serialize proxy config");
            return;
        };
        *self.loaded_fingerprint.borrow_mut() = snapshot.fingerprint;
        self.external_banner.set_visible(false);

        self.syncing_form.set(true);
        self.confirm
            .set_active(snapshot.runtime.confirm_before_dispatch);
        self.direct.set_active(snapshot.runtime.proxy.strict_direct);
        self.proxy.set_text(&proxy_source);
        self.external.set_text(
            &snapshot
                .runtime
                .external_editor
                .map(shell_words::join)
                .unwrap_or_default(),
        );
        self.syncing_form.set(false);

        let mut seq = self.next_key.get();
        let ws = WorkspacesDraft::from_config(&snapshot.workspaces, &mut seq);
        let mut drafts = Vec::with_capacity(snapshot.engines.len());
        for (id, config) in snapshot.engines {
            drafts.push(EngineDraft::from_existing(seq, id, config));
            seq += 1;
        }
        let profiles = RouteProfileDraft::from_profiles(&snapshot.profiles, &drafts, &mut seq);
        self.next_key.set(seq);

        *self.workspaces.borrow_mut() = ws;
        self.selected_key.set(drafts.first().map(|d| d.key));
        *self.drafts.borrow_mut() = drafts;
        self.selected_profile_key.set(profiles.first().map(|p| p.key));
        *self.profiles.borrow_mut() = profiles;

        self.populate_workspaces_ui();
        self.rebuild_configured_list();
        self.refresh_discovered_list();
        self.populate_detail_form();
        self.rebuild_routing_ui();
        self.clear_footer_error();
    }

    // ===== Workspaces tab methods =====

    fn populate_workspaces_ui(self: &Rc<Self>) {
        self.syncing_form.set(true);
        let (l1_id, l1_path) = {
            let ws = self.workspaces.borrow();
            (ws.level1.id.clone(), ws.level1.path.clone())
        };
        self.ws_l1_id.set_text(&l1_id);
        self.ws_l1_path.set_text(&l1_path);
        self.syncing_form.set(false);
        self.rebuild_level2_list();
        self.rebuild_level3_list();
    }

    pub(crate) fn add_level2_workspace(self: &Rc<Self>) {
        let key = self.alloc_key();
        {
            let mut ws = self.workspaces.borrow_mut();
            let id = unique_workspace_id("workspace", &ws.existing_ids(None));
            ws.level2.push(WorkspaceDraft {
                key,
                id,
                path: String::new(),
            });
        }
        self.rebuild_level2_list();
        self.rebuild_level3_list();
        self.clear_footer_error();
    }

    pub(crate) fn remove_level2_workspace(self: &Rc<Self>, key: u64) {
        self.workspaces
            .borrow_mut()
            .level2
            .retain(|entry| entry.key != key);
        self.rebuild_level2_list();
        self.rebuild_level3_list();
        self.clear_footer_error();
    }

    pub(crate) fn add_level3_workspace(self: &Rc<Self>) {
        let key = self.alloc_key();
        {
            let mut ws = self.workspaces.borrow_mut();
            let parent = ws.available_level2_ids().into_iter().next().unwrap_or_default();
            let base = if parent.is_empty() {
                "repo".to_owned()
            } else {
                format!("{parent}/repo")
            };
            let id = unique_workspace_id(&base, &ws.existing_ids(None));
            ws.level3.push(ExecutionWorkspaceDraft {
                key,
                id,
                path: String::new(),
                level2: parent,
            });
        }
        self.rebuild_level3_list();
        self.clear_footer_error();
    }

    pub(crate) fn remove_level3_workspace(self: &Rc<Self>, key: u64) {
        self.workspaces
            .borrow_mut()
            .level3
            .retain(|entry| entry.key != key);
        self.rebuild_level3_list();
        self.clear_footer_error();
    }

    fn apply_selected_folder(self: &Rc<Self>, target: WorkspaceTarget, dir: &Path) {
        let abbreviated = abbreviate_home_path(dir, &self.home);
        match target {
            WorkspaceTarget::Level1(key) => {
                let next_id = {
                    let mut ws = self.workspaces.borrow_mut();
                    let existing = ws.existing_ids(Some(key));
                    let suggested = if is_default_placeholder_id(&ws.level1.id) {
                        Some(suggested_workspace_id_for_dir(dir, &existing))
                    } else {
                        None
                    };
                    ws.level1.path = abbreviated.clone();
                    if let Some(id) = suggested.clone() {
                        ws.level1.id = id;
                    }
                    suggested
                };
                self.syncing_form.set(true);
                self.ws_l1_path.set_text(&abbreviated);
                if let Some(id) = next_id {
                    self.ws_l1_id.set_text(&id);
                }
                self.syncing_form.set(false);
            }
            WorkspaceTarget::Level2(key) => {
                {
                    let mut ws = self.workspaces.borrow_mut();
                    let existing = ws.existing_ids(Some(key));
                    let old_id = ws
                        .level2
                        .iter()
                        .find(|entry| entry.key == key)
                        .map(|entry| entry.id.trim().to_owned())
                        .unwrap_or_default();
                    let mut renamed_to = None;
                    if let Some(entry) = ws.level2.iter_mut().find(|entry| entry.key == key) {
                        entry.path = abbreviated;
                        if is_default_placeholder_id(&entry.id) {
                            let new_id = suggested_workspace_id_for_dir(dir, &existing);
                            entry.id = new_id.clone();
                            renamed_to = Some(new_id);
                        }
                    }
                    if let Some(new_id) = renamed_to
                        && !old_id.is_empty()
                        && old_id != new_id
                    {
                        for child in &mut ws.level3 {
                            if child.level2.trim() == old_id {
                                child.level2 = new_id.clone();
                            }
                        }
                    }
                }
                self.rebuild_level2_list();
                self.rebuild_level3_list();
            }
            WorkspaceTarget::Level3(key) => {
                {
                    let mut ws = self.workspaces.borrow_mut();
                    let existing = ws.existing_ids(Some(key));
                    if let Some(entry) = ws.level3.iter_mut().find(|entry| entry.key == key) {
                        entry.path = abbreviated;
                        if is_default_placeholder_id(&entry.id) {
                            entry.id = suggested_workspace_id_for_dir(dir, &existing);
                        }
                    }
                }
                self.rebuild_level3_list();
            }
        }
        self.clear_footer_error();
    }

    fn browse_workspace_folder(self: &Rc<Self>, target: WorkspaceTarget) {
        let parent_window = self
            .dialog
            .upgrade()
            .and_then(|dialog| dialog.root())
            .and_then(|root| root.downcast::<gtk4::Window>().ok());
        let chooser = gtk4::FileDialog::builder()
            .title(text(Key::SettingsWorkspaceBrowseTitle))
            .build();
        chooser.select_folder(
            parent_window.as_ref(),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if let Ok(file) = result
                        && let Some(path) = file.path()
                    {
                        this.apply_selected_folder(target, &path);
                    }
                }
            ),
        );
    }

    fn rebuild_level2_list(self: &Rc<Self>) {
        clear_listbox(&self.ws_l2_list);
        let items = self.workspaces.borrow().level2.clone();
        if items.is_empty() {
            let empty = gtk4::Label::new(Some(text(Key::SettingsWorkspaceEmpty)));
            empty.add_css_class("dim-label");
            empty.add_css_class("settings-ws-empty");
            empty.set_xalign(0.0);
            let row = gtk4::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&empty)
                .build();
            self.ws_l2_list.append(&row);
            return;
        }
        for item in items {
            let key = item.key;
            let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row_box.add_css_class("settings-ws-row");

            let id_entry = gtk4::Entry::builder()
                .text(&item.id)
                .placeholder_text(text(Key::SettingsWorkspaceIdLabel))
                .width_chars(14)
                .max_width_chars(16)
                .width_request(156)
                .build();
            id_entry.add_css_class("settings-mono-input");
            id_entry.connect_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |entry| {
                    let next_id: String = entry.text().into();
                    {
                        let mut ws = this.workspaces.borrow_mut();
                        if let Some(target) = ws.level2.iter_mut().find(|w| w.key == key) {
                            target.id = next_id;
                        }
                    }
                    this.rebuild_level3_list();
                    this.clear_footer_error();
                }
            ));

            let path_entry = gtk4::Entry::builder()
                .text(&item.path)
                .placeholder_text(text(Key::SettingsWorkspacePathLabel))
                .hexpand(true)
                .build();
            path_entry.add_css_class("settings-mono-input");
            path_entry.connect_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |entry| {
                    let next_path: String = entry.text().into();
                    let mut ws = this.workspaces.borrow_mut();
                    if let Some(target) = ws.level2.iter_mut().find(|w| w.key == key) {
                        target.path = next_path;
                    }
                    drop(ws);
                    this.clear_footer_error();
                }
            ));

            let browse_btn = gtk4::Button::from_icon_name("folder-open-symbolic");
            browse_btn.add_css_class("flat");
            browse_btn.set_tooltip_text(Some(text(Key::SettingsWorkspaceBrowseTooltip)));
            browse_btn.update_property(&[gtk4::accessible::Property::Label(text(
                Key::SettingsWorkspaceBrowseTooltip,
            ))]);
            browse_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.browse_workspace_folder(WorkspaceTarget::Level2(key));
                }
            ));

            let remove_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
            remove_btn.add_css_class("flat");
            remove_btn.add_css_class("settings-remove-btn");
            remove_btn.set_tooltip_text(Some(text(Key::SettingsWorkspaceRemoveTooltip)));
            remove_btn.update_property(&[gtk4::accessible::Property::Label(text(
                Key::SettingsWorkspaceRemoveTooltip,
            ))]);
            remove_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.remove_level2_workspace(key);
                }
            ));

            row_box.append(&id_entry);
            row_box.append(&path_entry);
            row_box.append(&browse_btn);
            row_box.append(&remove_btn);
            let row = gtk4::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&row_box)
                .build();
            self.ws_l2_list.append(&row);
        }
    }

    fn rebuild_level3_list(self: &Rc<Self>) {
        clear_listbox(&self.ws_l3_list);
        let (items, l2_choices) = {
            let ws = self.workspaces.borrow();
            (ws.level3.clone(), ws.available_level2_ids())
        };
        if items.is_empty() {
            let empty = gtk4::Label::new(Some(text(Key::SettingsWorkspaceEmpty)));
            empty.add_css_class("dim-label");
            empty.add_css_class("settings-ws-empty");
            empty.set_xalign(0.0);
            let row = gtk4::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&empty)
                .build();
            self.ws_l3_list.append(&row);
            return;
        }
        for item in items {
            let key = item.key;
            let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row_box.add_css_class("settings-ws-row");

            let id_entry = gtk4::Entry::builder()
                .text(&item.id)
                .placeholder_text(text(Key::SettingsWorkspaceIdLabel))
                .width_chars(14)
                .max_width_chars(16)
                .width_request(156)
                .build();
            id_entry.add_css_class("settings-mono-input");
            id_entry.connect_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |entry| {
                    let next_id: String = entry.text().into();
                    let mut ws = this.workspaces.borrow_mut();
                    if let Some(target) = ws.level3.iter_mut().find(|w| w.key == key) {
                        target.id = next_id;
                    }
                    drop(ws);
                    this.clear_footer_error();
                }
            ));

            // Parent Level 2 selector
            let mut options = vec![String::new()];
            let mut labels = vec![text(Key::SettingsWorkspaceParentNone).to_owned()];
            for l2_id in &l2_choices {
                options.push(l2_id.clone());
                labels.push(l2_id.clone());
            }
            let current_parent = item.level2.trim().to_owned();
            if !current_parent.is_empty() && !options.iter().any(|opt| opt == &current_parent) {
                options.push(current_parent.clone());
                labels.push(current_parent.clone());
            }
            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            let parent_dropdown = gtk4::DropDown::from_strings(&label_refs);
            parent_dropdown.set_width_request(132);
            let selected_idx = options
                .iter()
                .position(|opt| opt == &current_parent)
                .unwrap_or(0);
            parent_dropdown.set_selected(selected_idx as u32);
            parent_dropdown.connect_selected_notify(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |dropdown| {
                    let idx = dropdown.selected() as usize;
                    if let Some(chosen) = options.get(idx) {
                        let mut ws = this.workspaces.borrow_mut();
                        if let Some(target) = ws.level3.iter_mut().find(|w| w.key == key) {
                            target.level2 = chosen.clone();
                        }
                        drop(ws);
                        this.clear_footer_error();
                    }
                }
            ));

            let path_entry = gtk4::Entry::builder()
                .text(&item.path)
                .placeholder_text(text(Key::SettingsWorkspacePathLabel))
                .hexpand(true)
                .build();
            path_entry.add_css_class("settings-mono-input");
            path_entry.connect_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |entry| {
                    let next_path: String = entry.text().into();
                    let mut ws = this.workspaces.borrow_mut();
                    if let Some(target) = ws.level3.iter_mut().find(|w| w.key == key) {
                        target.path = next_path;
                    }
                    drop(ws);
                    this.clear_footer_error();
                }
            ));

            let browse_btn = gtk4::Button::from_icon_name("folder-open-symbolic");
            browse_btn.add_css_class("flat");
            browse_btn.set_tooltip_text(Some(text(Key::SettingsWorkspaceBrowseTooltip)));
            browse_btn.update_property(&[gtk4::accessible::Property::Label(text(
                Key::SettingsWorkspaceBrowseTooltip,
            ))]);
            browse_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.browse_workspace_folder(WorkspaceTarget::Level3(key));
                }
            ));

            let remove_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
            remove_btn.add_css_class("flat");
            remove_btn.add_css_class("settings-remove-btn");
            remove_btn.set_tooltip_text(Some(text(Key::SettingsWorkspaceRemoveTooltip)));
            remove_btn.update_property(&[gtk4::accessible::Property::Label(text(
                Key::SettingsWorkspaceRemoveTooltip,
            ))]);
            remove_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.remove_level3_workspace(key);
                }
            ));

            row_box.append(&id_entry);
            row_box.append(&parent_dropdown);
            row_box.append(&path_entry);
            row_box.append(&browse_btn);
            row_box.append(&remove_btn);
            let row = gtk4::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&row_box)
                .build();
            self.ws_l3_list.append(&row);
        }
    }

    // ===== Tools tab methods =====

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
        self.rebuild_routing_detail();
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
        self.rebuild_routing_detail();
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
        let (removed_id, next_selected) = {
            let mut drafts = self.drafts.borrow_mut();
            let Some(pos) = drafts.iter().position(|draft| draft.key == key) else {
                return;
            };
            let removed = drafts.remove(pos);
            let next = if self.selected_key.get() == Some(key) {
                drafts
                    .get(pos)
                    .or_else(|| pos.checked_sub(1).and_then(|idx| drafts.get(idx)))
                    .map(|draft| draft.key)
            } else {
                self.selected_key.get()
            };
            (removed.id, next)
        };
        // Mark referencing routing candidates as dangling so save catches missing engine refs cleanly.
        {
            let mut profiles = self.profiles.borrow_mut();
            for profile in profiles.iter_mut() {
                for candidate in &mut profile.candidates {
                    if candidate.engine_key == Some(key) {
                        candidate.engine_key = None;
                        candidate.dangling_engine = Some(removed_id.clone());
                    }
                }
            }
        }
        self.selected_key.set(next_selected);
        self.rebuild_configured_list();
        self.refresh_discovered_list();
        self.populate_detail_form();
        self.rebuild_routing_detail();
        self.clear_footer_error();
    }

    pub(crate) fn rescan_discovered(self: &Rc<Self>) {
        self.worker.call::<Vec<DiscoveredProtocolAgent>>(
            |state| anulus_core::discover_protocol_agents(state.resolved_path_env()),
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
        let options = permission_options();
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
            move |state| probe_command_in_path(&command, state.resolved_path_env()),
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

    // ===== Routing tab methods =====

    pub(crate) fn select_profile(self: &Rc<Self>, key: u64) {
        if self.selected_profile_key.get() == Some(key) {
            return;
        }
        self.selected_profile_key.set(Some(key));
        self.rebuild_routing_ui();
    }

    pub(crate) fn add_route_profile(self: &Rc<Self>, section: RoutingSection) {
        let key = self.alloc_key();
        let cand_key = self.alloc_key();
        let first_engine = self.drafts.borrow().first().map(|d| d.key);
        let candidates = first_engine
            .map(|engine_key| {
                vec![RouteCandidateDraft {
                    key: cand_key,
                    engine_key: Some(engine_key),
                    dangling_engine: None,
                    model: String::new(),
                    thought_level: String::new(),
                    model_family: None,
                }]
            })
            .unwrap_or_default();
        {
            let mut profiles = self.profiles.borrow_mut();
            let name = unique_profile_id(section.default_profile_id(), &profiles);
            profiles.push(RouteProfileDraft {
                key,
                name,
                is_builtin: false,
                candidates,
            });
        }
        self.selected_profile_key.set(Some(key));
        self.rebuild_routing_ui();
        self.clear_footer_error();
    }

    pub(crate) fn delete_route_profile(self: &Rc<Self>, key: u64) {
        let next_selected = {
            let mut profiles = self.profiles.borrow_mut();
            let Some(pos) = profiles.iter().position(|p| p.key == key) else {
                return;
            };
            if profiles[pos].is_builtin {
                return;
            }
            let section = profiles[pos].section();
            profiles.remove(pos);
            if self.selected_profile_key.get() == Some(key) {
                profiles
                    .iter()
                    .find(|p| p.section() == section)
                    .or_else(|| profiles.first())
                    .map(|p| p.key)
            } else {
                self.selected_profile_key.get()
            }
        };
        self.selected_profile_key.set(next_selected);
        self.rebuild_routing_ui();
        self.clear_footer_error();
    }

    pub(crate) fn add_route_candidate(self: &Rc<Self>, profile_key: u64) {
        let Some(first_engine) = self.drafts.borrow().first().map(|d| d.key) else {
            return;
        };
        let cand_key = self.alloc_key();
        {
            let mut profiles = self.profiles.borrow_mut();
            if let Some(profile) = profiles.iter_mut().find(|p| p.key == profile_key) {
                profile.candidates.push(RouteCandidateDraft {
                    key: cand_key,
                    engine_key: Some(first_engine),
                    dangling_engine: None,
                    model: String::new(),
                    thought_level: String::new(),
                    model_family: None,
                });
            }
        }
        self.rebuild_routing_ui();
        self.clear_footer_error();
    }

    pub(crate) fn move_route_candidate(
        self: &Rc<Self>,
        profile_key: u64,
        candidate_key: u64,
        delta: isize,
    ) {
        {
            let mut profiles = self.profiles.borrow_mut();
            if let Some(profile) = profiles.iter_mut().find(|p| p.key == profile_key)
                && let Some(pos) = profile
                    .candidates
                    .iter()
                    .position(|c| c.key == candidate_key)
                && let Some(target) = pos.checked_add_signed(delta)
                && target < profile.candidates.len()
            {
                profile.candidates.swap(pos, target);
            }
        }
        self.rebuild_routing_detail();
        self.clear_footer_error();
    }

    pub(crate) fn remove_route_candidate(
        self: &Rc<Self>,
        profile_key: u64,
        candidate_key: u64,
    ) {
        {
            let mut profiles = self.profiles.borrow_mut();
            if let Some(profile) = profiles.iter_mut().find(|p| p.key == profile_key) {
                profile.candidates.retain(|c| c.key != candidate_key);
            }
        }
        self.rebuild_routing_ui();
        self.clear_footer_error();
    }

    fn rebuild_routing_ui(self: &Rc<Self>) {
        self.rebuild_routing_lists();
        self.rebuild_routing_detail();
    }

    fn rebuild_routing_lists(self: &Rc<Self>) {
        clear_listbox(&self.route_exec_list);
        clear_listbox(&self.route_verify_list);
        let selected = self.selected_profile_key.get();
        let profiles = self.profiles.borrow().clone();

        for profile in profiles {
            let key = profile.key;
            let list = match profile.section() {
                RoutingSection::Execution => &self.route_exec_list,
                RoutingSection::Verification => &self.route_verify_list,
            };
            let title_text = if profile.name.trim().is_empty() {
                text(Key::SettingsUnnamedTool).to_owned()
            } else {
                profile.name.clone()
            };
            let mut builder = adw::ActionRow::builder()
                .title(&title_text)
                .activatable(true)
                .use_markup(false);
            if let Some(desc_key) = profile.description_key() {
                builder = builder.subtitle(text(desc_key)).subtitle_lines(1);
            }
            let row = builder.build();
            row.add_css_class("settings-route-row");
            if selected == Some(key) {
                row.add_css_class("settings-engine-selected");
            }
            let count_badge = gtk4::Label::new(Some(&profile.candidates.len().to_string()));
            count_badge.add_css_class("history-pop-tag");
            count_badge.add_css_class("numeric");
            count_badge.set_valign(gtk4::Align::Center);
            row.add_suffix(&count_badge);
            row.connect_activated(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.select_profile(key);
                }
            ));
            list.append(&row);
        }
    }

    fn rebuild_routing_detail(self: &Rc<Self>) {
        crate::window::clear(&self.route_detail_box);
        let selected = self.selected_profile_key.get().and_then(|key| {
            self.profiles
                .borrow()
                .iter()
                .find(|p| p.key == key)
                .cloned()
        });
        let Some(profile) = selected else {
            return;
        };
        let profile_key = profile.key;
        let engine_choices: Vec<(u64, String)> = self
            .drafts
            .borrow()
            .iter()
            .map(|d| (d.key, d.display_id().to_owned()))
            .collect();

        // Header bar
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        head.set_valign(gtk4::Align::Center);
        if profile.is_builtin {
            let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            title_col.set_hexpand(true);
            let name_lbl = gtk4::Label::new(Some(&profile.name));
            name_lbl.add_css_class("title-3");
            name_lbl.add_css_class("settings-route-title");
            name_lbl.set_xalign(0.0);
            title_col.append(&name_lbl);
            if let Some(desc_key) = profile.description_key() {
                let desc = gtk4::Label::new(Some(text(desc_key)));
                desc.add_css_class("dim-label");
                desc.add_css_class("caption");
                desc.set_xalign(0.0);
                title_col.append(&desc);
            }
            head.append(&title_col);
        } else {
            let id_entry = gtk4::Entry::builder()
                .text(&profile.name)
                .placeholder_text(text(Key::SettingsRouteProfileIdLabel))
                .hexpand(true)
                .build();
            id_entry.add_css_class("settings-mono-input");
            id_entry.connect_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |entry| {
                    let next_name: String = entry.text().into();
                    {
                        let mut profiles = this.profiles.borrow_mut();
                        if let Some(target) = profiles.iter_mut().find(|p| p.key == profile_key) {
                            target.name = next_name;
                        }
                    }
                    this.rebuild_routing_lists();
                    this.clear_footer_error();
                }
            ));
            head.append(&id_entry);

            let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
            del_btn.add_css_class("flat");
            del_btn.add_css_class("settings-remove-btn");
            del_btn.set_tooltip_text(Some(text(Key::SettingsRouteRemoveProfileBtn)));
            del_btn.update_property(&[gtk4::accessible::Property::Label(text(
                Key::SettingsRouteRemoveProfileBtn,
            ))]);
            del_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.delete_route_profile(profile_key);
                }
            ));
            head.append(&del_btn);
        }

        let add_cand_btn = add_inline_button(Key::SettingsRouteAddCandidateBtn);
        add_cand_btn.set_sensitive(!engine_choices.is_empty());
        add_cand_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.add_route_candidate(profile_key);
            }
        ));
        head.append(&add_cand_btn);
        self.route_detail_box.append(&head);

        if !profile.is_builtin {
            let hint = gtk4::Label::new(Some(text(Key::SettingsRouteCustomHint)));
            hint.add_css_class("dim-label");
            hint.add_css_class("caption");
            hint.set_xalign(0.0);
            hint.set_wrap(true);
            self.route_detail_box.append(&hint);
        }

        if profile.candidates.is_empty() {
            let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            empty_box.add_css_class("card");
            empty_box.add_css_class("settings-ws-card");
            let empty_lbl = gtk4::Label::new(Some(text(Key::SettingsRouteUnconfigured)));
            empty_lbl.add_css_class("dim-label");
            empty_lbl.add_css_class("settings-ws-empty");
            empty_lbl.set_xalign(0.0);
            empty_box.append(&empty_lbl);
            self.route_detail_box.append(&empty_box);
        } else {
            let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            card.add_css_class("card");
            card.add_css_class("settings-ws-card");

            let col_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            col_head.add_css_class("settings-ws-header");
            let c_tool = gtk4::Label::new(Some(text(Key::EngineLabel)));
            c_tool.add_css_class("caption-heading");
            c_tool.add_css_class("dim-label");
            c_tool.set_xalign(0.0);
            c_tool.set_width_request(112);
            let c_model = gtk4::Label::new(Some(text(Key::ModelLabel)));
            c_model.add_css_class("caption-heading");
            c_model.add_css_class("dim-label");
            c_model.set_xalign(0.0);
            c_model.set_hexpand(true);
            let c_thought = gtk4::Label::new(Some(text(Key::SettingsRouteThoughtLabel)));
            c_thought.add_css_class("caption-heading");
            c_thought.add_css_class("dim-label");
            c_thought.set_xalign(0.0);
            c_thought.set_width_request(86);
            col_head.append(&c_tool);
            col_head.append(&c_model);
            col_head.append(&c_thought);
            let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            spacer.set_width_request(88);
            col_head.append(&spacer);
            card.append(&col_head);

            let total = profile.candidates.len();
            for (idx, candidate) in profile.candidates.iter().enumerate() {
                card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
                let cand_key = candidate.key;
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                row.add_css_class("settings-ws-row");

                // Tool selector
                let mut opt_keys: Vec<Option<u64>> = Vec::new();
                let mut opt_labels: Vec<String> = Vec::new();
                if candidate.engine_key.is_none() {
                    opt_keys.push(None);
                    opt_labels.push(text(Key::SettingsRouteNoToolOption).to_owned());
                }
                for (ekey, elabel) in &engine_choices {
                    opt_keys.push(Some(*ekey));
                    opt_labels.push(elabel.clone());
                }
                if opt_labels.is_empty() {
                    opt_keys.push(None);
                    opt_labels.push(text(Key::SettingsRouteNoToolOption).to_owned());
                }
                let label_refs: Vec<&str> = opt_labels.iter().map(String::as_str).collect();
                let tool_dd = gtk4::DropDown::from_strings(&label_refs);
                tool_dd.set_width_request(112);
                let sel = opt_keys
                    .iter()
                    .position(|k| *k == candidate.engine_key)
                    .unwrap_or(0);
                tool_dd.set_selected(sel as u32);
                tool_dd.connect_selected_notify(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |dd| {
                        let chosen = opt_keys.get(dd.selected() as usize).copied().flatten();
                        let mut profiles = this.profiles.borrow_mut();
                        if let Some(p) = profiles.iter_mut().find(|p| p.key == profile_key)
                            && let Some(c) = p.candidates.iter_mut().find(|c| c.key == cand_key)
                        {
                            c.engine_key = chosen;
                            if chosen.is_some() {
                                c.dangling_engine = None;
                            }
                        }
                        drop(profiles);
                        this.clear_footer_error();
                    }
                ));

                // Model entry
                let model_entry = gtk4::Entry::builder()
                    .text(&candidate.model)
                    .placeholder_text(text(Key::SettingsRouteModelPlaceholder))
                    .width_chars(12)
                    .hexpand(true)
                    .build();
                model_entry.add_css_class("settings-mono-input");
                model_entry.connect_changed(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |entry| {
                        let val: String = entry.text().into();
                        let mut profiles = this.profiles.borrow_mut();
                        if let Some(p) = profiles.iter_mut().find(|p| p.key == profile_key)
                            && let Some(c) = p.candidates.iter_mut().find(|c| c.key == cand_key)
                        {
                            c.model = val;
                        }
                        drop(profiles);
                        this.clear_footer_error();
                    }
                ));

                // Thought level entry
                let thought_entry = gtk4::Entry::builder()
                    .text(&candidate.thought_level)
                    .placeholder_text(text(Key::SettingsRouteDefaultPlaceholder))
                    .width_chars(8)
                    .max_width_chars(10)
                    .width_request(86)
                    .build();
                thought_entry.add_css_class("settings-mono-input");
                thought_entry.connect_changed(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |entry| {
                        let val: String = entry.text().into();
                        let mut profiles = this.profiles.borrow_mut();
                        if let Some(p) = profiles.iter_mut().find(|p| p.key == profile_key)
                            && let Some(c) = p.candidates.iter_mut().find(|c| c.key == cand_key)
                        {
                            c.thought_level = val;
                        }
                        drop(profiles);
                        this.clear_footer_error();
                    }
                ));

                let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("flat");
                up_btn.add_css_class("settings-route-icon-btn");
                up_btn.set_sensitive(idx > 0);
                up_btn.set_tooltip_text(Some(text(Key::SettingsRouteMoveUpBtn)));
                up_btn.update_property(&[gtk4::accessible::Property::Label(text(
                    Key::SettingsRouteMoveUpBtn,
                ))]);
                up_btn.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        this.move_route_candidate(profile_key, cand_key, -1);
                    }
                ));

                let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                down_btn.add_css_class("flat");
                down_btn.add_css_class("settings-route-icon-btn");
                down_btn.set_sensitive(idx + 1 < total);
                down_btn.set_tooltip_text(Some(text(Key::SettingsRouteMoveDownBtn)));
                down_btn.update_property(&[gtk4::accessible::Property::Label(text(
                    Key::SettingsRouteMoveDownBtn,
                ))]);
                down_btn.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        this.move_route_candidate(profile_key, cand_key, 1);
                    }
                ));

                let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
                del_btn.add_css_class("flat");
                del_btn.add_css_class("settings-remove-btn");
                del_btn.add_css_class("settings-route-icon-btn");
                del_btn.set_tooltip_text(Some(text(Key::SettingsRouteRemoveCandidateBtn)));
                del_btn.update_property(&[gtk4::accessible::Property::Label(text(
                    Key::SettingsRouteRemoveCandidateBtn,
                ))]);
                del_btn.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        this.remove_route_candidate(profile_key, cand_key);
                    }
                ));

                row.append(&tool_dd);
                row.append(&model_entry);
                row.append(&thought_entry);
                row.append(&up_btn);
                row.append(&down_btn);
                row.append(&del_btn);
                card.append(&row);
            }
            self.route_detail_box.append(&card);
        }

        let order_hint = gtk4::Label::new(Some(text(Key::SettingsRouteOrderHint)));
        order_hint.add_css_class("dim-label");
        order_hint.add_css_class("caption");
        order_hint.set_xalign(0.0);
        order_hint.set_wrap(true);
        self.route_detail_box.append(&order_hint);
    }

    // ===== Footer & Save =====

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
            workspaces: self.workspaces.borrow().clone(),
            drafts: self.drafts.borrow().clone(),
            profiles: self.profiles.borrow().clone(),
            expected_fingerprint: self.loaded_fingerprint.borrow().clone(),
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
            move |result: Result<Choices, SettingsSaveError>| {
                this.saving.set(false);
                this.save_btn.set_sensitive(true);
                match result {
                    Ok(choices) => {
                        (this.on_saved)(choices);
                        if let Some(dialog) = this.dialog.upgrade() {
                            dialog.close();
                        }
                    }
                    Err(error) => {
                        if error.external_conflict {
                            this.external_banner.set_visible(true);
                        }
                        this.switch_to_tab(error.tab);
                        if let Some(engine_key) = error.engine_key {
                            this.select_engine(engine_key);
                        }
                        if let Some(profile_key) = error.profile_key {
                            this.select_profile(profile_key);
                        }
                        this.show_footer_error(error.key, &error.detail);
                    }
                }
            }
        ));
        (self.on_save)(submission, done);
    }
}

#[derive(Clone, Copy)]
enum WorkspaceTarget {
    Level1(u64),
    Level2(u64),
    Level3(u64),
}

fn is_default_placeholder_id(id: &str) -> bool {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return true;
    }
    let leaf = trimmed.rsplit('/').next().unwrap_or(trimmed);
    leaf == "workspace"
        || leaf == "repo"
        || leaf
            .strip_prefix("workspace-")
            .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
        || leaf
            .strip_prefix("repo-")
            .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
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

fn collect_submission_secrets(submission: &SettingsSubmission) -> Vec<String> {
    let mut secrets = Vec::new();
    for draft in &submission.drafts {
        for raw_line in draft.env_add_text.lines() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if let Some((_, value)) = line.split_once('=') {
                let trimmed = value.trim();
                if trimmed.chars().take(6).count() == 6 {
                    secrets.push(trimmed.to_owned());
                }
            }
        }
    }
    secrets.sort_by_key(|v| std::cmp::Reverse(v.len()));
    secrets.dedup();
    secrets
}

pub(crate) fn save_settings_submission(
    state: &Backend,
    submission: SettingsSubmission,
) -> Result<Choices, SettingsSaveError> {
    let extra_secrets = collect_submission_secrets(&submission);
    let scrub_detail = |detail: String| {
        sanitize_credentials_in_error(redact_literal_secrets(
            state.redact_text(detail),
            &extra_secrets,
        ))
    };

    if let Some(expected) = submission.expected_fingerprint.as_ref()
        && !state.config_path.as_os_str().is_empty()
    {
        let current = read_config_fingerprint(&state.config_path);
        if &current != expected {
            return Err(SettingsSaveError::new(
                SettingsTab::General,
                Key::SettingsDiskConflictError,
                "config.toml changed externally on disk".to_owned(),
            ));
        }
    }

    let validated = submission.validate().map_err(|mut err| {
        err.detail = scrub_detail(err.detail);
        err
    })?;
    let choices = Choices {
        profiles: validated.profiles.keys().cloned().collect(),
        engines: validated.engines.keys().cloned().collect(),
    };
    state
        .host()
        .and_then(|host| {
            host.update_full_settings(
                validated.runtime,
                validated.workspaces,
                validated.engines,
                validated.profiles,
                &state.config_path,
            )
            .map_err(|error| state.error(error))
        })
        .map_err(|detail| {
            let safe = scrub_detail(detail);
            let (tab, key) = classify_host_save_error(&safe);
            SettingsSaveError::new(tab, key, safe)
        })?;
    Ok(choices)
}

#[cfg(test)]
pub(crate) struct SettingsTestHandle {
    controller: Weak<SettingsController>,
    dialog: glib::WeakRef<adw::Dialog>,
}

#[cfg(test)]
impl SettingsTestHandle {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_full_with_host(
        parent: &impl IsA<gtk4::Widget>,
        worker: Worker,
        home: PathBuf,
        config_path: PathBuf,
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        profiles: Profiles,
        on_saved: impl Fn(Choices) + 'static,
        auto_discover: bool,
    ) -> Self {
        let save_worker = worker.clone();
        let on_save: SaveCallback = Box::new(move |submission, done| {
            save_worker.call::<Result<Choices, SettingsSaveError>>(
                move |state| save_settings_submission(state, submission),
                done,
            );
        });
        let fingerprint =
            (!config_path.as_os_str().is_empty()).then(|| read_config_fingerprint(&config_path));
        let snapshot = SettingsSnapshot {
            runtime: settings,
            workspaces,
            engines,
            profiles,
            config_path,
            fingerprint,
        };
        let (controller, dialog) = present_dialog(
            parent,
            worker,
            home,
            snapshot,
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
        if let Some(tab) = SettingsTab::from_name(name) {
            self.switch_to_tab(tab);
        }
    }

    pub(crate) fn active_tab(&self) -> SettingsTab {
        self.active_tab.get()
    }

    pub(crate) fn external_banner_visible(&self) -> bool {
        self.external_banner.is_visible()
    }

    pub(crate) fn confirm_active(&self) -> bool {
        self.confirm.is_active()
    }

    pub(crate) fn mutate_workspaces(self: &Rc<Self>, f: impl FnOnce(&mut WorkspacesDraft)) {
        f(&mut self.workspaces.borrow_mut());
        self.populate_workspaces_ui();
    }

    pub(crate) fn drafts_snapshot(&self) -> Vec<EngineDraft> {
        self.drafts.borrow().clone()
    }

    pub(crate) fn profiles_snapshot(&self) -> Vec<RouteProfileDraft> {
        self.profiles.borrow().clone()
    }

    pub(crate) fn mutate_profiles(self: &Rc<Self>, f: impl FnOnce(&mut Vec<RouteProfileDraft>)) {
        f(&mut self.profiles.borrow_mut());
        self.rebuild_routing_ui();
    }

    pub(crate) fn find_profile_key_by_name(&self, name: &str) -> Option<u64> {
        self.profiles
            .borrow()
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.key)
    }

    pub(crate) fn selected_profile_name(&self) -> Option<String> {
        let key = self.selected_profile_key.get()?;
        self.profiles
            .borrow()
            .iter()
            .find(|p| p.key == key)
            .map(|p| p.name.clone())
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

    pub(crate) fn perm_selected_index(&self) -> u32 {
        self.perm_combo.selected()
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

    pub(crate) fn footer_tooltip(&self) -> Option<String> {
        self.footer_status.tooltip_text().map(Into::into)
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
