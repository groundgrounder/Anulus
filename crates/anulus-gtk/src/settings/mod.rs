pub mod model;

use crate::{
    chat::errors::localize_host_error_with_filter,
    i18n::{Key, text},
    sidebar, ui,
    window::{Window, alert, scroll},
    worker::{
        Backend, Choices, Outcome, PairingBundleView, Worker, redact_literal_secrets,
        sanitize_credentials_in_error, scrub_engine_catalog_entry,
    },
};
use anulus_core::{
    DiscoveredProtocolAgent, EngineCatalogEntry, PeerConnectionStatus, PeerTransport,
    ProtocolAgentPreset, ProtocolKind, RuntimeSettings, WorkspacesConfig,
    agent::{ModelOption, ThoughtLevelOption},
    config::EngineConfig,
    daemon::PairedClientInfo,
    routing::{ProfileDescriptions, Profiles},
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use model::{
    CommandProbe, ConfigFingerprint, ConnectionProbeState, ConnectionProbeSuccess, EngineDraft,
    ExecutionWorkspaceDraft, PersistedLaunchSnapshot, RouteCandidateDraft, RouteProfileDraft,
    RoutingSection, SettingsSaveError, SettingsSubmission, SettingsTab, WorkspaceDraft,
    WorkspacesDraft, abbreviate_home_path, cached_models_for_engine,
    cached_thought_levels_for_engine, classify_catalog_probe_error,
    classify_connection_probe_error, classify_host_save_error,
    filter_unconfigured_discovered_cached, has_id_conflict, permission_option_label,
    permission_options, probe_command_in_path, protocol_label, read_config_fingerprint,
    resolve_programs_in_path, suggested_workspace_id_for_dir, unique_engine_id, unique_profile_id,
    unique_workspace_id, validate_draft_for_connection_probe,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const CONNECTION_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

struct SettingsSnapshot {
    runtime: RuntimeSettings,
    workspaces: WorkspacesConfig,
    engines: BTreeMap<String, EngineConfig>,
    profiles: Profiles,
    profile_descriptions: ProfileDescriptions,
    engine_catalog: Vec<EngineCatalogEntry>,
    config_path: PathBuf,
    fingerprint: Option<ConfigFingerprint>,
    reloaded_choices: Option<Choices>,
    reload_error: Option<String>,
    federation_peers: Vec<PeerConnectionStatus>,
    paired_clients: Vec<PairedClientInfo>,
}

type SaveCallback = Box<
    dyn Fn(SettingsSubmission, Box<dyn FnOnce(Result<Choices, SettingsSaveError>) + 'static>)
        + 'static,
>;

type SavedCallback = Box<dyn Fn(Choices) + 'static>;

pub fn open(window: &Rc<Window>) {
    open_tab(window, SettingsTab::General);
}

pub fn open_tab(window: &Rc<Window>, initial_tab: SettingsTab) {
    if window.existing_settings_dialog().is_some() {
        if let Some(ctrl) = window.existing_settings_controller() {
            ctrl.switch_to_tab(initial_tab);
        }
        return;
    }
    if !window.begin_settings_open() {
        return;
    }
    let home = window.home_dir().to_path_buf();
    window.worker.call::<Outcome<SettingsSnapshot>>(
        |state| {
            let config_path = state.config_path.clone();
            let mut reloaded_choices = None;
            let mut reload_error = None;
            let current_fp = (!config_path.as_os_str().is_empty())
                .then(|| read_config_fingerprint(&config_path));
            if let (Some(prev), Some(curr)) =
                (state.config_fingerprint.as_ref(), current_fp.as_ref())
                && prev != curr
            {
                match state.reload_config() {
                    Ok(choices) => {
                        reloaded_choices = Some(choices);
                    }
                    Err(error) => {
                        reload_error = Some(error);
                    }
                }
            }
            let host = state.host()?;
            let fingerprint = state
                .config_fingerprint
                .clone()
                .or_else(|| current_fp.filter(|_| reload_error.is_none()));
            let federation_peers = state
                .federation_overview()
                .map(|overview| overview.peers)
                .unwrap_or_default();
            let paired_clients = state.list_paired_clients().unwrap_or_default();
            Ok(SettingsSnapshot {
                runtime: host.runtime_settings(),
                workspaces: host.configured_workspaces(),
                engines: host.configured_engines(),
                profiles: host.configured_profiles(),
                profile_descriptions: host.configured_profile_descriptions(),
                engine_catalog: state.cached_engine_catalog(),
                config_path,
                fingerprint,
                reloaded_choices,
                reload_error,
                federation_peers,
                paired_clients,
            })
        },
        glib::clone!(
            #[weak]
            window,
            move |result| {
                if window.is_closing() {
                    window.clear_settings_dialog();
                    return;
                }
                if window.existing_settings_dialog().is_some() {
                    if let Some(ctrl) = window.existing_settings_controller() {
                        ctrl.switch_to_tab(initial_tab);
                    }
                    window.finish_settings_open(None, None);
                    return;
                }
                match result {
                    Ok(mut snapshot) => {
                        if let Some(choices) = snapshot.reloaded_choices.take() {
                            window.refresh_choices(choices);
                        }
                        let worker = window.worker.clone();
                        let save_worker = worker.clone();
                        let on_save: SaveCallback = Box::new(move |submission, done| {
                            save_worker.call::<Result<Choices, SettingsSaveError>>(
                                move |state| save_and_record_fingerprint(state, submission),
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
                        let on_reloaded: SavedCallback = Box::new(glib::clone!(
                            #[weak]
                            window,
                            move |choices| {
                                window.refresh_choices(choices);
                                window.notice(Key::ConfigReloadedToast);
                            }
                        ));
                        let on_closed: Box<dyn FnOnce() + 'static> = Box::new(glib::clone!(
                            #[weak]
                            window,
                            move || {
                                window.clear_settings_dialog();
                            }
                        ));
                        if let Some((weak_ctrl, weak_dialog)) = present_dialog(
                            &window.widget,
                            worker,
                            home,
                            snapshot,
                            initial_tab,
                            on_save,
                            on_saved,
                            Some(on_reloaded),
                            Some(on_closed),
                            true,
                        ) {
                            window.finish_settings_open(Some(weak_dialog), Some(weak_ctrl));
                        } else {
                            window.clear_settings_dialog();
                        }
                    }
                    Err(error) => {
                        window.clear_settings_dialog();
                        alert(&window.widget, Key::SettingsError, Some(&error));
                    }
                }
            }
        ),
    );
}

pub(crate) struct SettingsController {
    dialog: glib::WeakRef<adw::PreferencesDialog>,
    worker: Worker,
    home: PathBuf,
    config_path: PathBuf,
    loaded_fingerprint: RefCell<Option<ConfigFingerprint>>,
    last_config_stamp: RefCell<Option<Option<crate::settings::model::FileMetaStamp>>>,
    // Shell & navigation controls
    external_banner: adw::Banner,
    active_tab: Cell<SettingsTab>,
    // Tab 1: General controls
    confirm: adw::SwitchRow,
    skip_auto_verify: adw::SwitchRow,
    direct: adw::SwitchRow,
    proxy: gtk4::TextBuffer,
    external: adw::EntryRow,
    remote_peers_group: adw::PreferencesGroup,
    remote_peers_list: gtk4::ListBox,
    remote_peers: RefCell<Vec<PeerConnectionStatus>>,
    #[cfg(test)]
    pairing_group: adw::PreferencesGroup,
    pairing_label_entry: adw::EntryRow,
    pairing_create_btn: gtk4::Button,
    pairing_error_label: gtk4::Label,
    pairing_bundle_box: gtk4::Box,
    pairing_clients_list: gtk4::ListBox,
    pairing_bundle: RefCell<Option<PairingBundleView>>,
    pairing_clients: RefCell<Vec<PairedClientInfo>>,
    pairing_req_gen: Cell<u64>,
    pairing_busy: Cell<bool>,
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
    conn_group: adw::PreferencesGroup,
    conn_status_label: gtk4::Label,
    conn_test_btn: gtk4::Button,
    conn_cancel_btn: gtk4::Button,
    conn_result_sep: gtk4::Separator,
    conn_result_box: gtk4::Box,
    catalog_group: adw::PreferencesGroup,
    catalog_toggle_icon: gtk4::Image,
    catalog_summary_label: gtk4::Label,
    catalog_probe_btn: gtk4::Button,
    catalog_error_sep: gtk4::Separator,
    catalog_error_box: gtk4::Box,
    catalog_error_label: gtk4::Label,
    catalog_body_sep: gtk4::Separator,
    catalog_body_box: gtk4::Box,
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
    catalog_by_engine: RefCell<BTreeMap<String, EngineCatalogEntry>>,
    catalog_expanded: RefCell<BTreeSet<u64>>,
    probing_drafts: RefCell<BTreeSet<u64>>,
    catalog_errors: RefCell<BTreeMap<u64, (Key, String)>>,
    catalog_probe_generations: RefCell<BTreeMap<u64, u64>>,
    catalog_probe_seq: Cell<u64>,
    conn_probe_states: RefCell<BTreeMap<u64, ConnectionProbeState>>,
    conn_probe_generations: RefCell<BTreeMap<u64, u64>>,
    conn_probe_cancellations: RefCell<BTreeMap<u64, Arc<AtomicBool>>>,
    conn_probe_seq: Cell<u64>,
    profiles: RefCell<Vec<RouteProfileDraft>>,
    selected_profile_key: Cell<Option<u64>>,
    next_key: Cell<u64>,
    discovered: RefCell<Vec<DiscoveredProtocolAgent>>,
    resolved_programs: RefCell<BTreeMap<String, PathBuf>>,
    configured_rows: RefCell<BTreeMap<u64, ConfiguredRowWidgets>>,
    syncing_form: Cell<bool>,
    probe_generation: Cell<u64>,
    reload_generation: Cell<u64>,
    discover_generation: Cell<u64>,
    checking_external: Cell<bool>,
    saving: Cell<bool>,
    closed: Cell<bool>,
    on_save: SaveCallback,
    on_saved: SavedCallback,
    on_reloaded: Option<SavedCallback>,
}

struct ConfiguredRowWidgets {
    row: adw::ActionRow,
    radio: gtk4::CheckButton,
}

fn find_first_descendant<T: IsA<gtk4::Widget>>(root: &gtk4::Widget) -> Option<T> {
    if let Ok(found) = root.clone().downcast::<T>() {
        return Some(found);
    }
    if let Ok(dialog) = root.clone().downcast::<adw::Dialog>()
        && let Some(child) = dialog.child()
        && let Some(found) = find_first_descendant::<T>(&child)
    {
        return Some(found);
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_first_descendant::<T>(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn stabilize_single_line_action_row(row: &adw::ActionRow) {
    fn visit(widget: &gtk4::Widget) {
        if let Ok(label) = widget.clone().downcast::<gtk4::Label>() {
            label.set_wrap(false);
            label.set_single_line_mode(true);
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            visit(&next);
            child = next.next_sibling();
        }
    }
    row.set_title_lines(1);
    visit(row.upcast_ref());
}

fn build_preferences_page(tab: SettingsTab, max_clamp_width: i32) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .name(tab.as_name())
        .title(text(tab.title_key()))
        .icon_name(tab.icon_name())
        .build();
    let tightening = max_clamp_width.saturating_sub(80);
    if let Some(clamp) = find_first_descendant::<adw::ClampScrollable>(page.upcast_ref()) {
        clamp.set_maximum_size(max_clamp_width);
        clamp.set_tightening_threshold(tightening);
    } else if let Some(clamp) = find_first_descendant::<adw::Clamp>(page.upcast_ref()) {
        clamp.set_maximum_size(max_clamp_width);
        clamp.set_tightening_threshold(tightening);
    }
    page
}

#[allow(clippy::too_many_arguments)]
fn present_dialog(
    parent: &impl IsA<gtk4::Widget>,
    worker: Worker,
    home: PathBuf,
    snapshot: SettingsSnapshot,
    initial_tab: SettingsTab,
    on_save: SaveCallback,
    on_saved: SavedCallback,
    on_reloaded: Option<SavedCallback>,
    on_closed: Option<Box<dyn FnOnce() + 'static>>,
    auto_discover: bool,
) -> Option<(
    Weak<SettingsController>,
    glib::WeakRef<adw::PreferencesDialog>,
)> {
    let Ok(proxy_source) = snapshot.runtime.proxy_toml() else {
        alert(parent, Key::SettingsError, None);
        return None;
    };

    let dialog = adw::PreferencesDialog::builder()
        .title(text(Key::SettingsTitle))
        .content_width(880)
        .content_height(640)
        .follows_content_size(false)
        .search_enabled(false)
        .build();
    dialog.add_css_class("settings-dialog");

    // External config.toml change banner (hidden until change detected)
    let external_banner = ui::adw_banner(
        text(Key::SettingsExternalChangeMessage),
        Some(Key::ReloadBtn),
        None,
    );

    // ===== Tab 1: General =====
    let general_page = build_preferences_page(SettingsTab::General, 780);
    let policy_group = adw::PreferencesGroup::builder()
        .title(text(Key::DispatchSection))
        .build();
    let confirm = adw::SwitchRow::builder()
        .title(text(Key::DispatchConfirmLabel))
        .active(snapshot.runtime.confirm_before_dispatch)
        .build();
    policy_group.add(&confirm);
    let skip_auto_verify = adw::SwitchRow::builder()
        .title(text(Key::SkipAutoVerifyLabel))
        .active(snapshot.runtime.skip_auto_verify)
        .build();
    policy_group.add(&skip_auto_verify);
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

    let remote_peers_group = adw::PreferencesGroup::builder()
        .title(text(Key::SettingsRemotePeersGroupTitle))
        .visible(!snapshot.federation_peers.is_empty())
        .build();
    let remote_peers_list = gtk4::ListBox::new();
    remote_peers_list.set_selection_mode(gtk4::SelectionMode::None);
    remote_peers_list.add_css_class("boxed-list");
    remote_peers_group.add(&remote_peers_list);
    general_page.add(&remote_peers_group);

    let pairing_group = adw::PreferencesGroup::builder()
        .title(text(Key::PairingGroupTitle))
        .build();
    let pairing_label_entry = adw::EntryRow::builder()
        .title(text(Key::PairingLabelPlaceholder))
        .build();
    let pairing_create_btn = gtk4::Button::with_label(text(Key::PairingCreateBtn));
    pairing_create_btn.add_css_class("suggested-action");
    pairing_create_btn.set_valign(gtk4::Align::Center);
    pairing_label_entry.add_suffix(&pairing_create_btn);
    pairing_group.add(&pairing_label_entry);

    let pairing_error_label = ui::wrapping_label_styled(None, &["pairing-error-label"]);
    pairing_error_label.set_visible(false);
    pairing_error_label.set_margin_top(6);
    pairing_group.add(&pairing_error_label);

    let pairing_bundle_box = ui::vbox(0, &["pairing-bundle-wrap"]);
    pairing_bundle_box.set_visible(false);
    pairing_bundle_box.set_margin_top(8);
    pairing_group.add(&pairing_bundle_box);

    let pairing_clients_list = gtk4::ListBox::new();
    pairing_clients_list.set_selection_mode(gtk4::SelectionMode::None);
    pairing_clients_list.add_css_class("boxed-list");
    pairing_clients_list.set_margin_top(8);
    pairing_group.add(&pairing_clients_list);

    general_page.add(&pairing_group);
    dialog.add(&general_page);

    // ===== Tab 2: Workspaces =====
    let workspaces_page = build_preferences_page(SettingsTab::Workspaces, 820);

    // L1 Group
    let ws_l1_group = adw::PreferencesGroup::builder()
        .title(text(Key::L1Section))
        .build();
    let ws_l1_box = ui::vbox(0, &["card", "settings-ws-card"]);
    ws_l1_box.append(&workspace_column_header(false));
    ws_l1_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    let ws_l1_row = ui::hbox(8, &["settings-ws-row"]);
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
    let ws_l1_browse = ui::icon_button(
        "folder-open-symbolic",
        Key::SettingsWorkspaceBrowseTooltip,
        &[],
    );
    ws_l1_row.append(&ws_l1_id);
    ws_l1_row.append(&ws_l1_path);
    ws_l1_row.append(&ws_l1_browse);
    ws_l1_box.append(&ws_l1_row);
    ws_l1_group.add(&ws_l1_box);
    workspaces_page.add(&ws_l1_group);

    let build_ws_group = |title_key: Key, desc_key: Option<Key>, has_parent: bool| {
        let group = adw::PreferencesGroup::builder()
            .title(text(title_key))
            .build();
        if let Some(desc) = desc_key {
            group.set_description(Some(text(desc)));
        }
        let add_btn = add_inline_button(Key::SettingsWorkspaceAddBtn);
        group.set_header_suffix(Some(&add_btn));
        let card = ui::vbox(0, &["card", "settings-ws-card"]);
        card.append(&workspace_column_header(has_parent));
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        let list = gtk4::ListBox::new();
        list.set_selection_mode(gtk4::SelectionMode::None);
        list.add_css_class("settings-ws-list");
        card.append(&list);
        group.add(&card);
        workspaces_page.add(&group);
        (add_btn, list)
    };
    let (ws_l2_add_btn, ws_l2_list) = build_ws_group(Key::L2Section, None, false);
    let (ws_l3_add_btn, ws_l3_list) =
        build_ws_group(Key::L3Section, Some(Key::SettingsWorkspacePathHint), true);

    dialog.add(&workspaces_page);

    // ===== Tab 3: Tools =====
    let tools_page = build_preferences_page(SettingsTab::Tools, 780);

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
    let rescan_btn = ui::icon_button("view-refresh-symbolic", Key::SettingsRescanBtn, &[]);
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

    let probe_box = ui::hbox(6, &["settings-probe-row"]);
    let probe_icon = gtk4::Image::from_icon_name("object-select-symbolic");
    probe_icon.set_pixel_size(14);
    let probe_label = ui::ellipsized_label(
        Some(text(Key::SettingsProbeChecking)),
        &["settings-probe-label"],
        0.0,
        true,
        pango::EllipsizeMode::Middle,
    );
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
    let env_box = ui::vbox(10, &["settings-env-box"]);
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

    // On-demand Connection Test card (explicit click only; supports unsaved drafts)
    let conn_group = adw::PreferencesGroup::builder().visible(false).build();
    let conn_card = ui::vbox(0, &["card", "settings-conn-card"]);
    conn_card.set_overflow(gtk4::Overflow::Hidden);

    let conn_header = ui::hbox(8, &["settings-conn-header"]);
    let conn_text_col = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    conn_text_col.set_hexpand(true);
    conn_text_col.set_valign(gtk4::Align::Center);
    let conn_title_lbl = ui::label(
        Some(text(Key::SettingsConnectionTitle)),
        &["settings-catalog-title"],
        0.0,
    );
    let conn_status_label = ui::ellipsized_label(
        Some(text(Key::SettingsConnectionIdleHint)),
        &["dim-label", "settings-catalog-summary"],
        0.0,
        true,
        pango::EllipsizeMode::End,
    );
    conn_text_col.append(&conn_title_lbl);
    conn_text_col.append(&conn_status_label);

    let conn_test_btn = gtk4::Button::with_label(text(Key::SettingsConnectionTestBtn));
    conn_test_btn.add_css_class("settings-catalog-probe-btn");
    conn_test_btn.set_valign(gtk4::Align::Center);

    let conn_cancel_btn = gtk4::Button::with_label(text(Key::CancelBtn));
    conn_cancel_btn.add_css_class("settings-catalog-probe-btn");
    conn_cancel_btn.set_valign(gtk4::Align::Center);
    conn_cancel_btn.set_visible(false);

    conn_header.append(&conn_text_col);
    conn_header.append(&conn_cancel_btn);
    conn_header.append(&conn_test_btn);
    conn_card.append(&conn_header);

    let conn_result_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    conn_result_sep.set_visible(false);
    conn_card.append(&conn_result_sep);

    let conn_result_box = ui::hbox(8, &["settings-conn-result"]);
    conn_result_box.set_visible(false);
    conn_card.append(&conn_result_box);

    conn_group.add(&conn_card);
    tools_page.add(&conn_group);

    // Collapsible Available Models catalog card (default collapsed, manual probe on demand)
    let catalog_group = adw::PreferencesGroup::builder().visible(false).build();
    let catalog_card = ui::vbox(0, &["card", "settings-catalog-card"]);
    catalog_card.set_overflow(gtk4::Overflow::Hidden);

    let catalog_header = ui::hbox(8, &["settings-catalog-header"]);

    let (catalog_toggle_btn, catalog_toggle_row, catalog_toggle_icon) =
        ui::disclosure_toggle("settings-catalog-toggle");
    catalog_toggle_btn.set_hexpand(true);
    catalog_toggle_row.set_spacing(8);
    catalog_toggle_row.set_valign(gtk4::Align::Center);
    catalog_toggle_icon.set_pixel_size(14);
    let catalog_title_lbl = ui::label(
        Some(text(Key::SettingsCatalogTitle)),
        &["settings-catalog-title"],
        0.0,
    );
    let catalog_summary_label = ui::ellipsized_label(
        Some(text(Key::SettingsCatalogNotCached)),
        &["dim-label", "settings-catalog-summary"],
        0.0,
        true,
        pango::EllipsizeMode::End,
    );
    catalog_toggle_row.append(&catalog_toggle_icon);
    catalog_toggle_row.append(&catalog_title_lbl);
    catalog_toggle_row.append(&catalog_summary_label);

    let catalog_probe_btn = gtk4::Button::with_label(text(Key::SettingsCatalogProbeBtn));
    catalog_probe_btn.add_css_class("settings-catalog-probe-btn");
    catalog_probe_btn.set_valign(gtk4::Align::Center);

    catalog_header.append(&catalog_toggle_btn);
    catalog_header.append(&catalog_probe_btn);
    catalog_card.append(&catalog_header);

    let catalog_error_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    catalog_error_sep.set_visible(false);
    catalog_card.append(&catalog_error_sep);

    let catalog_error_banner = ui::InlineBanner::horizontal(
        "settings-catalog-error",
        "dialog-warning-symbolic",
        "warning-icon",
        None,
        "settings-catalog-error-text",
        true,
    );
    catalog_error_banner.finalize_dismiss();
    let catalog_error_dismiss_btn = catalog_error_banner
        .dismiss_btn
        .expect("dismissible inline banner");
    let catalog_error_box = catalog_error_banner.widget;
    let catalog_error_label = catalog_error_banner.label;
    catalog_card.append(&catalog_error_box);

    let catalog_body_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    catalog_body_sep.set_visible(false);
    catalog_card.append(&catalog_body_sep);

    let catalog_body_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    catalog_body_box.set_visible(false);
    catalog_card.append(&catalog_body_box);

    catalog_group.add(&catalog_card);
    tools_page.add(&catalog_group);

    dialog.add(&tools_page);

    // ===== Tab 4: Routing (Master-Detail inside native PreferencesPage) =====
    let routing_prefs_page = build_preferences_page(SettingsTab::Routing, 820);
    let routing_group = adw::PreferencesGroup::new();
    let routing_page = ui::hbox(14, &["settings-routing-page"]);
    routing_page.set_hexpand(true);

    let route_master_box = ui::vbox(10, &["settings-route-master"]);
    route_master_box.set_width_request(208);
    route_master_box.set_valign(gtk4::Align::Start);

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
    let route_master_clamp = adw::Clamp::builder()
        .maximum_size(216)
        .tightening_threshold(208)
        .hexpand(false)
        .valign(gtk4::Align::Start)
        .child(&route_master_box)
        .build();
    routing_page.append(&route_master_clamp);

    let route_detail_box = ui::vbox(12, &["settings-route-detail"]);
    route_detail_box.set_hexpand(true);
    let route_detail_scroll = ui::h_scroll_with_vertical_passthrough(&route_detail_box, None);
    routing_page.append(&route_detail_scroll);

    routing_group.add(&routing_page);
    routing_prefs_page.add(&routing_group);
    dialog.add(&routing_prefs_page);

    // ===== Bottom action bar =====
    let footer = ui::hbox(12, &["settings-footer"]);
    let footer_status = ui::wrapping_label_styled(
        Some(text(Key::SettingsFooterHint)),
        &["settings-footer-status", "dim-label"],
    );
    footer.append(&footer_status);

    let footer_buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    footer_buttons.set_valign(gtk4::Align::Center);
    let cancel_btn = gtk4::Button::with_label(text(Key::CancelBtn));
    let save_btn = gtk4::Button::with_label(text(Key::SaveBtn));
    save_btn.add_css_class("suggested-action");
    footer_buttons.append(&cancel_btn);
    footer_buttons.append(&save_btn);
    footer.append(&footer_buttons);

    if let Some(toolbar) = find_first_descendant::<adw::ToolbarView>(dialog.upcast_ref()) {
        toolbar.set_bottom_bar_style(adw::ToolbarStyle::Raised);
        toolbar.add_top_bar(&external_banner);
        toolbar.add_bottom_bar(&footer);
    }

    // Seed initial drafts from snapshot
    let mut seq = 1u64;
    let initial_workspaces = WorkspacesDraft::from_config(&snapshot.workspaces, &mut seq);
    let mut initial_drafts = Vec::with_capacity(snapshot.engines.len());
    for (id, config) in snapshot.engines {
        initial_drafts.push(EngineDraft::from_existing(seq, id, config));
        seq += 1;
    }
    let initial_catalog: BTreeMap<String, EngineCatalogEntry> = snapshot
        .engine_catalog
        .into_iter()
        .map(|entry| (entry.engine.clone(), entry))
        .collect();
    let initial_selected_engine = initial_drafts.first().map(|draft| draft.key);
    let initial_profiles = RouteProfileDraft::from_profiles(
        &snapshot.profiles,
        &snapshot.profile_descriptions,
        &initial_drafts,
        &mut seq,
    );
    let initial_selected_profile = initial_profiles.first().map(|p| p.key);

    let initial_stamp = (!snapshot.config_path.as_os_str().is_empty())
        .then(|| crate::settings::model::read_file_meta_stamp(&snapshot.config_path));
    let initial_remote_peers = snapshot.federation_peers;
    let initial_paired_clients = snapshot.paired_clients;
    let controller = Rc::new(SettingsController {
        dialog: dialog.downgrade(),
        worker,
        home,
        config_path: snapshot.config_path,
        loaded_fingerprint: RefCell::new(snapshot.fingerprint),
        last_config_stamp: RefCell::new(initial_stamp),
        external_banner,
        active_tab: Cell::new(initial_tab),
        confirm,
        skip_auto_verify,
        direct,
        proxy,
        external,
        remote_peers_group,
        remote_peers_list,
        remote_peers: RefCell::new(initial_remote_peers),
        #[cfg(test)]
        pairing_group,
        pairing_label_entry,
        pairing_create_btn,
        pairing_error_label,
        pairing_bundle_box,
        pairing_clients_list,
        pairing_bundle: RefCell::new(None),
        pairing_clients: RefCell::new(initial_paired_clients),
        pairing_req_gen: Cell::new(0),
        pairing_busy: Cell::new(false),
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
        conn_group,
        conn_status_label,
        conn_test_btn,
        conn_cancel_btn,
        conn_result_sep,
        conn_result_box,
        catalog_group,
        catalog_toggle_icon,
        catalog_summary_label,
        catalog_probe_btn,
        catalog_error_sep,
        catalog_error_box,
        catalog_error_label,
        catalog_body_sep,
        catalog_body_box,
        route_exec_list,
        route_verify_list,
        route_detail_box,
        footer_status,
        save_btn,
        cancel_btn,
        workspaces: RefCell::new(initial_workspaces),
        drafts: RefCell::new(initial_drafts),
        selected_key: Cell::new(initial_selected_engine),
        catalog_by_engine: RefCell::new(initial_catalog),
        catalog_expanded: RefCell::new(BTreeSet::new()),
        probing_drafts: RefCell::new(BTreeSet::new()),
        catalog_errors: RefCell::new(BTreeMap::new()),
        catalog_probe_generations: RefCell::new(BTreeMap::new()),
        catalog_probe_seq: Cell::new(0),
        conn_probe_states: RefCell::new(BTreeMap::new()),
        conn_probe_generations: RefCell::new(BTreeMap::new()),
        conn_probe_cancellations: RefCell::new(BTreeMap::new()),
        conn_probe_seq: Cell::new(0),
        profiles: RefCell::new(initial_profiles),
        selected_profile_key: Cell::new(initial_selected_profile),
        next_key: Cell::new(seq),
        discovered: RefCell::new(Vec::new()),
        resolved_programs: RefCell::new(BTreeMap::new()),
        configured_rows: RefCell::new(BTreeMap::new()),
        syncing_form: Cell::new(false),
        probe_generation: Cell::new(0),
        reload_generation: Cell::new(0),
        discover_generation: Cell::new(0),
        checking_external: Cell::new(false),
        saving: Cell::new(false),
        closed: Cell::new(false),
        on_save,
        on_saved,
        on_reloaded,
    });

    // Populate "+ Add" tool preset menu via declarative gio::Menu + gtk4::PopoverMenu
    let preset_actions: Vec<ui::MenuAction> = anulus_core::protocol_agent_presets()
        .iter()
        .enumerate()
        .map(|(idx, preset)| {
            ui::MenuAction::new(
                format!("preset-{idx}"),
                preset.display_name,
                true,
                glib::clone!(
                    #[weak]
                    controller,
                    move || controller.add_protocol_preset(preset)
                ),
            )
        })
        .collect();
    let custom_section = vec![ui::MenuAction::new(
        "custom",
        text(Key::SettingsCustomPresetLabel),
        true,
        glib::clone!(
            #[weak]
            controller,
            move || controller.add_custom_engine()
        ),
    )];
    let (add_popover, _add_actions) =
        ui::build_popover_menu("settings-add", vec![preset_actions, custom_section]);
    add_menu_btn.set_popover(Some(&add_popover));

    controller.wire_signals(
        &dialog,
        &ws_l1_browse,
        &ws_l2_add_btn,
        &ws_l3_add_btn,
        &rescan_btn,
        &browse_btn,
        &catalog_toggle_btn,
        &catalog_error_dismiss_btn,
        &add_exec_btn,
        &add_verify_btn,
    );
    controller.switch_to_tab(initial_tab);
    controller.rebuild_remote_peers_list();
    controller.rebuild_pairing_clients_list();
    controller.populate_workspaces_ui();
    controller.rebuild_configured_list();
    controller.populate_detail_form();
    controller.rebuild_routing_ui();
    if let Some(detail) = snapshot.reload_error.as_deref() {
        controller.external_banner.set_revealed(true);
        let localized = localize_host_error_with_filter(detail, None);
        controller.show_footer_error_text(localized.message, &localized.technical_detail);
    }
    if auto_discover {
        controller.rescan_discovered();
    }

    // Ctrl+S saves settings; Ctrl+W closes dialog (Escape is handled natively by AdwDialog).
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Bubble);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        controller,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, state| {
            let ctrl_only = state.contains(gdk::ModifierType::CONTROL_MASK)
                && !state.contains(gdk::ModifierType::ALT_MASK)
                && !state.contains(gdk::ModifierType::SHIFT_MASK)
                && !state.contains(gdk::ModifierType::SUPER_MASK);
            if ctrl_only && matches!(key, gdk::Key::s | gdk::Key::S) {
                controller.trigger_save();
                return glib::Propagation::Stop;
            }
            if ctrl_only && matches!(key, gdk::Key::w | gdk::Key::W) {
                let _ = dialog.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    dialog.add_controller(keys);

    // Event-driven config.toml change detection via gio::FileMonitor + lightweight metadata precheck
    let mut poll_source = None;
    let mut config_monitor: Option<(gio::FileMonitor, glib::SignalHandlerId)> = None;
    let mut parent_active_sig: Option<(glib::WeakRef<gtk4::Window>, glib::SignalHandlerId)> = None;
    if !controller.config_path.as_os_str().is_empty() {
        let gfile = gio::File::for_path(&controller.config_path);
        if let Ok(monitor) = gfile.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            let sig = monitor.connect_changed(glib::clone!(
                #[weak]
                controller,
                move |_, _, _, event| {
                    if matches!(
                        event,
                        gio::FileMonitorEvent::Changed
                            | gio::FileMonitorEvent::ChangesDoneHint
                            | gio::FileMonitorEvent::Created
                            | gio::FileMonitorEvent::Deleted
                            | gio::FileMonitorEvent::MovedIn
                            | gio::FileMonitorEvent::MovedOut
                            | gio::FileMonitorEvent::Renamed
                    ) {
                        controller.check_external_change();
                    }
                }
            ));
            config_monitor = Some((monitor, sig));
        }
        // Lightweight metadata-only (mtime, len) fallback for mounts without inotify.
        poll_source = Some(glib::timeout_add_local(
            Duration::from_millis(1500),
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
        if let Some(parent_win) = parent
            .upcast_ref::<gtk4::Widget>()
            .downcast_ref::<gtk4::Window>()
            .cloned()
            .or_else(|| {
                parent
                    .root()
                    .and_then(|r| r.downcast::<gtk4::Window>().ok())
            })
        {
            let sig = parent_win.connect_is_active_notify(glib::clone!(
                #[weak]
                controller,
                move |win| {
                    if win.is_active() {
                        controller.check_external_change();
                    }
                }
            ));
            parent_active_sig = Some((parent_win.downgrade(), sig));
        }
    }

    let weak_controller = Rc::downgrade(&controller);
    let weak_dialog = dialog.downgrade();

    // Own the single strong Rc<SettingsController> here and release it immediately when closed or destroyed.
    let teardown: Rc<dyn Fn()> = Rc::new({
        let owner = RefCell::new(Some(controller));
        let poll_slot = RefCell::new(poll_source);
        let monitor_slot = RefCell::new(config_monitor);
        let parent_sig_slot = RefCell::new(parent_active_sig);
        let closed_cb = RefCell::new(on_closed);
        move || {
            let source = poll_slot.borrow_mut().take();
            if let Some(source) = source {
                source.remove();
            }
            if let Some((monitor, sig)) = monitor_slot.borrow_mut().take() {
                monitor.disconnect(sig);
                monitor.cancel();
            }
            if let Some((weak_win, sig)) = parent_sig_slot.borrow_mut().take()
                && let Some(win) = weak_win.upgrade()
            {
                win.disconnect(sig);
            }
            let ctrl = owner.borrow_mut().take();
            if let Some(ctrl) = ctrl {
                ctrl.mark_closed();
            }
            let cb = closed_cb.borrow_mut().take();
            if let Some(cb) = cb {
                cb();
            }
        }
    });
    let teardown_on_close = teardown.clone();
    dialog.connect_closed(move |_| {
        teardown_on_close();
    });
    dialog.connect_destroy(move |_| {
        teardown();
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
    let row = ui::hbox(8, &["settings-ws-header"]);
    let col = |key: Key, width: Option<i32>| {
        let lbl = ui::label(Some(text(key)), &["caption-heading", "dim-label"], 0.0);
        if let Some(w) = width {
            lbl.set_width_request(w);
        } else {
            lbl.set_hexpand(true);
        }
        lbl
    };
    row.append(&col(Key::SettingsWorkspaceIdLabel, Some(156)));
    if has_parent {
        row.append(&col(Key::SettingsWorkspaceParentLabel, Some(132)));
    }
    row.append(&col(Key::SettingsWorkspacePathLabel, None));
    row
}

fn route_section_header(section: RoutingSection) -> (gtk4::Box, gtk4::Button) {
    let header = ui::hbox(4, &["settings-route-section-head"]);
    let title = ui::label(
        Some(text(section.title_key())),
        &["caption-heading", "dim-label"],
        0.0,
    );
    title.set_hexpand(true);
    let add_btn = ui::icon_button(
        "list-add-symbolic",
        Key::SettingsRouteAddProfileBtn,
        &["settings-route-add-btn"],
    );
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
    header.append(&ui::label(
        Some(text(title_key)),
        &["settings-env-heading"],
        0.0,
    ));
    header.append(&ui::ellipsized_label(
        Some(text(hint_key)),
        &["settings-env-hint", "dim-label"],
        0.0,
        true,
        pango::EllipsizeMode::End,
    ));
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
    fn mark_closed(&self) {
        self.closed.set(true);
        self.clear_pairing_bundle();
        self.pairing_req_gen
            .set(self.pairing_req_gen.get().wrapping_add(1));
        self.probe_generation
            .set(self.probe_generation.get().wrapping_add(1));
        self.reload_generation
            .set(self.reload_generation.get().wrapping_add(1));
        self.discover_generation
            .set(self.discover_generation.get().wrapping_add(1));
        self.catalog_probe_generations.borrow_mut().clear();
        self.probing_drafts.borrow_mut().clear();
        self.invalidate_all_connection_probes(true);
        self.worker.call(
            |state| {
                if let Ok(host) = state.host() {
                    host.invalidate_engine_catalog_probes();
                }
            },
            |()| {},
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn wire_signals(
        self: &Rc<Self>,
        dialog: &adw::PreferencesDialog,
        ws_l1_browse: &gtk4::Button,
        ws_l2_add_btn: &gtk4::Button,
        ws_l3_add_btn: &gtk4::Button,
        rescan_btn: &gtk4::Button,
        browse_btn: &gtk4::Button,
        catalog_toggle_btn: &gtk4::Button,
        catalog_error_dismiss_btn: &gtk4::Button,
        add_exec_btn: &gtk4::Button,
        add_verify_btn: &gtk4::Button,
    ) {
        dialog.connect_visible_page_name_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |dlg| {
                if let Some(name) = dlg.visible_page_name()
                    && let Some(tab) = SettingsTab::ALL
                        .into_iter()
                        .find(|tab| tab.as_name() == name.as_str())
                {
                    this.active_tab.set(tab);
                }
            }
        ));

        self.external_banner.connect_button_clicked(glib::clone!(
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
                    let _ = dialog.close();
                }
            }
        ));

        macro_rules! on_click {
            ($btn:expr, |$this:ident| $body:expr) => {
                $btn.connect_clicked(glib::clone!(
                    #[weak(rename_to = $this)]
                    self,
                    move |_| {
                        $body;
                    }
                ));
            };
        }

        on_click!(self.save_btn, |this| this.trigger_save());
        let invalidate_proxy = |this: &Rc<Self>| {
            if !this.syncing_form.get() {
                this.invalidate_all_connection_probes(false);
                this.invalidate_all_catalog_probes();
                this.clear_footer_error();
            }
        };
        self.direct.connect_active_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| invalidate_proxy(&this)
        ));
        self.skip_auto_verify.connect_active_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if !this.syncing_form.get() {
                    this.clear_footer_error();
                }
            }
        ));
        self.proxy.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| invalidate_proxy(&this)
        ));

        // Pairing signals
        on_click!(self.pairing_create_btn, |this| this.create_paired_client());
        self.pairing_label_entry
            .connect_entry_activated(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.create_paired_client()
            ));
        self.pairing_label_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.pairing_error_label.set_visible(false);
            }
        ));

        // Workspaces L1 signals
        self.ws_l1_id.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                if !this.syncing_form.get() {
                    this.workspaces.borrow_mut().level1.id = entry.text().into();
                    this.clear_footer_error();
                }
            }
        ));
        self.ws_l1_path.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                if !this.syncing_form.get() {
                    this.workspaces.borrow_mut().level1.path = entry.text().into();
                    this.clear_footer_error();
                }
            }
        ));
        on_click!(ws_l1_browse, |this| {
            let key = this.workspaces.borrow().level1.key;
            this.browse_workspace_folder(WorkspaceTarget::Level1(key));
        });
        on_click!(ws_l2_add_btn, |this| this.add_level2_workspace());
        on_click!(ws_l3_add_btn, |this| this.add_level3_workspace());

        // Tools signals
        on_click!(rescan_btn, |this| this.rescan_discovered());
        on_click!(browse_btn, |this| this.browse_command());
        on_click!(catalog_toggle_btn, |this| this.toggle_catalog_expanded());
        on_click!(self.conn_test_btn, |this| this.test_selected_connection());
        on_click!(self.conn_cancel_btn, |this| this
            .cancel_selected_connection_test());
        on_click!(self.catalog_probe_btn, |this| this
            .probe_selected_engine_catalog());
        on_click!(catalog_error_dismiss_btn, |this| this
            .dismiss_selected_catalog_error());

        self.id_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                let value: String = entry.text().into();
                if this.update_selected_draft(true, |d| d.id = value) {
                    this.sync_selected_summary();
                    this.sync_id_validation_style();
                    this.sync_catalog_card();
                    this.refresh_discovered_list();
                    this.rebuild_routing_detail();
                }
            }
        ));

        self.protocol_combo.connect_selected_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |combo| {
                let protocol = match combo.selected() {
                    1 => ProtocolKind::Codex,
                    _ => ProtocolKind::Acp,
                };
                if this.update_selected_draft(true, |d| d.protocol = protocol) {
                    this.sync_protocol_dependent_controls();
                    this.sync_selected_summary();
                }
            }
        ));

        self.cmd_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                let value: String = entry.text().into();
                if this.update_selected_draft(true, |d| d.program = value.clone()) {
                    this.sync_selected_summary();
                    this.refresh_discovered_list();
                    this.trigger_command_probe(value);
                }
            }
        ));

        self.args_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                let value: String = entry.text().into();
                if !this.syncing_form.get() {
                    let invalid = !value.trim().is_empty() && shell_words::split(&value).is_err();
                    if invalid {
                        entry.add_css_class("error");
                    } else {
                        entry.remove_css_class("error");
                    }
                }
                this.update_selected_draft(true, |d| d.args_text = value);
            }
        ));

        self.perm_combo.connect_selected_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |combo| {
                let selected = combo.selected() as usize;
                this.update_selected_draft(false, |d| {
                    if let Some(&mode) = permission_options().get(selected) {
                        d.permission_mode = mode;
                        d.permission_modified = true;
                    }
                });
            }
        ));

        self.env_add_buf.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |buffer| {
                let value = buffer_text(buffer);
                if this.update_selected_draft(true, |d| d.env_add_text = value) {
                    this.sync_env_summary();
                }
            }
        ));

        self.env_unset_buf.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |buffer| {
                let value = buffer_text(buffer);
                if this.update_selected_draft(true, |d| d.env_unset_text = value) {
                    this.sync_env_summary();
                }
            }
        ));

        // Routing add-profile signals
        add_exec_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.add_route_profile(RoutingSection::Execution)
        ));
        add_verify_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.add_route_profile(RoutingSection::Verification)
        ));
    }

    fn update_selected_draft(
        &self,
        invalidate_conn: bool,
        mutate: impl FnOnce(&mut EngineDraft),
    ) -> bool {
        if self.syncing_form.get() {
            return false;
        }
        let Some(key) = self.selected_key.get() else {
            return false;
        };
        if let Some(draft) = self.drafts.borrow_mut().iter_mut().find(|d| d.key == key) {
            mutate(draft);
        }
        if invalidate_conn {
            self.invalidate_connection_probe(key, false);
        }
        self.invalidate_catalog_probe(key);
        self.clear_footer_error();
        true
    }

    fn alloc_key(&self) -> u64 {
        let key = self.next_key.get();
        self.next_key.set(key + 1);
        key
    }

    pub(crate) fn switch_to_tab(&self, tab: SettingsTab) {
        self.active_tab.set(tab);
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_visible_page_name(tab.as_name());
        }
    }

    fn host_window(&self) -> Option<gtk4::Window> {
        self.dialog
            .upgrade()
            .and_then(|dialog| dialog.root())
            .and_then(|root| root.downcast::<gtk4::Window>().ok())
    }

    // ===== Client pairing (local host only) =====

    fn clear_pairing_bundle(&self) {
        if let Some(mut bundle) = self.pairing_bundle.borrow_mut().take() {
            bundle.token.clear();
        }
        crate::window::clear(&self.pairing_bundle_box);
        self.pairing_bundle_box.set_visible(false);
    }

    fn show_pairing_error(&self, message: &str, detail: Option<&str>) {
        self.pairing_error_label.set_text(message);
        self.pairing_error_label.set_tooltip_text(detail);
        self.pairing_error_label.set_visible(true);
    }

    fn create_paired_client(self: &Rc<Self>) {
        if self.closed.get() || self.pairing_busy.get() {
            return;
        }
        let label = self.pairing_label_entry.text().trim().to_owned();
        if label.is_empty() {
            self.show_pairing_error(text(Key::PairingLabelRequired), None);
            return;
        }
        self.pairing_error_label.set_visible(false);
        self.pairing_busy.set(true);
        self.pairing_create_btn.set_sensitive(false);
        let req_gen = self.pairing_req_gen.get().wrapping_add(1);
        self.pairing_req_gen.set(req_gen);
        self.worker
            .call::<Outcome<(PairingBundleView, Vec<PairedClientInfo>)>>(
                move |state| {
                    let bundle = state.pair_remote_client(&label)?;
                    let clients = state.list_paired_clients()?;
                    Ok((bundle, clients))
                },
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |result| {
                        if this.closed.get() || this.pairing_req_gen.get() != req_gen {
                            return;
                        }
                        this.pairing_busy.set(false);
                        this.pairing_create_btn.set_sensitive(true);
                        match result {
                            Ok((bundle, clients)) => {
                                this.pairing_label_entry.set_text("");
                                this.pairing_error_label.set_visible(false);
                                *this.pairing_clients.borrow_mut() = clients;
                                this.rebuild_pairing_clients_list();
                                this.render_pairing_bundle(bundle);
                            }
                            Err(detail) => {
                                this.show_pairing_error(text(Key::PairingError), Some(&detail));
                            }
                        }
                    }
                ),
            );
    }

    fn revoke_paired_client(self: &Rc<Self>, client_id: String) {
        if self.closed.get() || self.pairing_busy.get() {
            return;
        }
        self.pairing_error_label.set_visible(false);
        self.pairing_busy.set(true);
        let req_gen = self.pairing_req_gen.get().wrapping_add(1);
        self.pairing_req_gen.set(req_gen);
        let revoked_id = client_id.clone();
        self.worker.call::<Outcome<(bool, Vec<PairedClientInfo>)>>(
            move |state| {
                let ok = state.revoke_paired_client(&client_id)?;
                let clients = state.list_paired_clients()?;
                Ok((ok, clients))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.closed.get() || this.pairing_req_gen.get() != req_gen {
                        return;
                    }
                    this.pairing_busy.set(false);
                    match result {
                        Ok((_, clients)) => {
                            let clear_bundle = this
                                .pairing_bundle
                                .borrow()
                                .as_ref()
                                .is_some_and(|b| b.client_id == revoked_id);
                            if clear_bundle {
                                this.clear_pairing_bundle();
                            }
                            *this.pairing_clients.borrow_mut() = clients;
                            this.rebuild_pairing_clients_list();
                        }
                        Err(detail) => {
                            this.show_pairing_error(text(Key::PairingError), Some(&detail));
                        }
                    }
                }
            ),
        );
    }

    fn copy_pairing_value(&self, value: &str) {
        if value.is_empty() {
            return;
        }
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(value);
        }
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.add_toast(adw::Toast::new(text(Key::CopiedMessage)));
        }
    }

    fn render_pairing_bundle(self: &Rc<Self>, bundle: PairingBundleView) {
        crate::window::clear(&self.pairing_bundle_box);
        let card = ui::vbox(0, &["card", "pairing-bundle-card"]);
        let header = ui::hbox(8, &["pairing-bundle-header"]);
        let title = ui::label(Some(text(Key::PairingBundleTitle)), &["heading"], 0.0);
        title.set_hexpand(true);
        header.append(&title);
        card.append(&header);
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        let rows = [
            (Key::PairingAddressLabel, bundle.listen.clone()),
            (Key::PairingFingerprintLabel, bundle.cert_sha256.clone()),
            (Key::PairingClientIdLabel, bundle.client_id.clone()),
            (Key::PairingTokenLabel, bundle.token.clone()),
        ];
        for (idx, (key, value)) in rows.into_iter().enumerate() {
            if idx > 0 {
                card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            }
            let row = ui::hbox(8, &["pairing-bundle-row"]);
            let label = ui::label(Some(text(key)), &["dim-label", "pairing-field-label"], 0.0);
            label.set_width_request(92);
            let value_lbl = ui::ellipsized_label(
                Some(&value),
                &["pairing-mono-value"],
                0.0,
                true,
                pango::EllipsizeMode::Middle,
            );
            value_lbl.set_selectable(true);
            let copy_btn = gtk4::Button::with_label(text(Key::PairingCopyBtn));
            copy_btn.add_css_class("flat");
            copy_btn.add_css_class("compact-btn");
            copy_btn.set_valign(gtk4::Align::Center);
            let copy_val = value.clone();
            copy_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.copy_pairing_value(&copy_val)
            ));
            row.append(&label);
            row.append(&value_lbl);
            row.append(&copy_btn);
            card.append(&row);
        }
        *self.pairing_bundle.borrow_mut() = Some(bundle);
        self.pairing_bundle_box.append(&card);
        self.pairing_bundle_box.set_visible(true);
    }

    fn rebuild_remote_peers_list(&self) {
        ui::clear_list_box(&self.remote_peers_list);
        let peers = self.remote_peers.borrow().clone();
        if peers.is_empty() {
            self.remote_peers_group.set_visible(false);
            return;
        }
        self.remote_peers_group.set_visible(true);
        for peer in peers {
            let transport = match peer.transport {
                PeerTransport::Ssh => "ssh",
                PeerTransport::Tls => "tls",
            };
            let subtitle = if peer.target.trim().is_empty() {
                transport.to_owned()
            } else {
                format!("{transport} · {}", peer.target)
            };
            let row = adw::ActionRow::builder()
                .title(&peer.peer_id)
                .subtitle(&subtitle)
                .build();
            let status_box = ui::hbox(6, &["peer-status-badge"]);
            status_box.set_valign(gtk4::Align::Center);
            let dot = ui::hbox(
                0,
                &[
                    "peer-status-dot",
                    if peer.online { "online" } else { "offline" },
                ],
            );
            dot.set_valign(gtk4::Align::Center);
            let status_text = if peer.online {
                text(Key::PeerStatusOnline)
            } else {
                text(Key::PeerStatusOffline)
            };
            let status_label = ui::label(Some(status_text), &["dim-label"], 0.0);
            status_box.append(&dot);
            status_box.append(&status_label);
            row.add_suffix(&status_box);
            if !peer.online
                && let Some(err) = peer.last_error.as_deref().filter(|s| !s.trim().is_empty())
            {
                row.set_tooltip_text(Some(err));
            }
            self.remote_peers_list.append(&row);
        }
    }

    fn rebuild_pairing_clients_list(self: &Rc<Self>) {
        ui::clear_list_box(&self.pairing_clients_list);
        let clients = self.pairing_clients.borrow().clone();
        if clients.is_empty() {
            let empty = adw::ActionRow::builder()
                .title(text(Key::PairingEmptyLabel))
                .build();
            empty.add_css_class("dim-label");
            self.pairing_clients_list.append(&empty);
            return;
        }
        for client in clients {
            let status_text = if client.revoked {
                text(Key::PairingStatusRevoked)
            } else {
                text(Key::PairingStatusActive)
            };
            let timestamp = client
                .created_at
                .split('T')
                .next()
                .unwrap_or(&client.created_at);
            let subtitle = format!("{status_text} · {timestamp}");
            let row = adw::ActionRow::builder()
                .title(&client.label)
                .subtitle(&subtitle)
                .build();
            if !client.revoked {
                let revoke_btn = gtk4::Button::with_label(text(Key::PairingRevokeBtn));
                revoke_btn.add_css_class("destructive-action");
                revoke_btn.add_css_class("compact-btn");
                revoke_btn.set_valign(gtk4::Align::Center);
                let client_id = client.client_id.clone();
                revoke_btn.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| this.revoke_paired_client(client_id.clone())
                ));
                row.add_suffix(&revoke_btn);
            }
            self.pairing_clients_list.append(&row);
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
        let last_stamp = *self.last_config_stamp.borrow();
        let path = self.config_path.clone();
        self.worker.call::<Option<(
            Option<crate::settings::model::FileMetaStamp>,
            ConfigFingerprint,
        )>>(
            move |_| {
                let stamp = crate::settings::model::read_file_meta_stamp(&path);
                if let Some(prev) = last_stamp
                    && stamp.is_some()
                    && stamp == prev
                {
                    return None;
                }
                let actual = read_config_fingerprint(&path);
                Some((stamp, actual))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |checked| {
                    this.checking_external.set(false);
                    let Some((stamp, actual)) = checked else {
                        return;
                    };
                    *this.last_config_stamp.borrow_mut() = Some(stamp);
                    if this.loaded_fingerprint.borrow().as_ref() == Some(&expected) {
                        this.external_banner.set_revealed(actual != expected);
                    }
                }
            ),
        );
    }

    pub(crate) fn reload_from_disk(self: &Rc<Self>) {
        if self.closed.get() || self.config_path.as_os_str().is_empty() || self.saving.get() {
            return;
        }
        let generation = self.reload_generation.get().wrapping_add(1);
        self.reload_generation.set(generation);
        let path = self.config_path.clone();
        self.worker.call::<Outcome<(SettingsSnapshot, Choices)>>(
            move |state| {
                // Invalidate in-flight catalog probes before acquiring the host state lock
                // inside `reload_config` so a waiting reload immediately cancels pending probes.
                if let Ok(host) = state.host() {
                    host.invalidate_engine_catalog_probes();
                }
                let choices = state.reload_config()?;
                let host = state.host()?;
                let fingerprint = state.config_fingerprint.clone();
                Ok((
                    SettingsSnapshot {
                        runtime: host.runtime_settings(),
                        workspaces: host.configured_workspaces(),
                        engines: host.configured_engines(),
                        profiles: host.configured_profiles(),
                        profile_descriptions: host.configured_profile_descriptions(),
                        engine_catalog: state.cached_engine_catalog(),
                        config_path: path,
                        fingerprint,
                        reloaded_choices: None,
                        reload_error: None,
                        federation_peers: state
                            .federation_overview()
                            .map(|overview| overview.peers)
                            .unwrap_or_default(),
                        paired_clients: state.list_paired_clients().unwrap_or_default(),
                    },
                    choices,
                ))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.closed.get()
                        || this.saving.get()
                        || this.reload_generation.get() != generation
                    {
                        return;
                    }
                    match result {
                        Ok((snapshot, choices)) => {
                            this.apply_reloaded_snapshot(snapshot);
                            if let Some(on_reloaded) = this.on_reloaded.as_ref() {
                                on_reloaded(choices);
                            }
                        }
                        Err(detail) => {
                            let localized = localize_host_error_with_filter(
                                &detail,
                                this.worker.output_filter().as_deref(),
                            );
                            this.show_footer_error_text(
                                localized.message,
                                &localized.technical_detail,
                            );
                        }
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
        *self.last_config_stamp.borrow_mut() = (!self.config_path.as_os_str().is_empty())
            .then(|| crate::settings::model::read_file_meta_stamp(&self.config_path));
        self.external_banner.set_revealed(false);

        self.syncing_form.set(true);
        self.confirm
            .set_active(snapshot.runtime.confirm_before_dispatch);
        self.skip_auto_verify
            .set_active(snapshot.runtime.skip_auto_verify);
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
        let catalog: BTreeMap<String, EngineCatalogEntry> = snapshot
            .engine_catalog
            .into_iter()
            .map(|entry| (entry.engine.clone(), entry))
            .collect();
        let profiles = RouteProfileDraft::from_profiles(
            &snapshot.profiles,
            &snapshot.profile_descriptions,
            &drafts,
            &mut seq,
        );
        self.next_key.set(seq);

        *self.workspaces.borrow_mut() = ws;
        *self.catalog_by_engine.borrow_mut() = catalog;
        self.catalog_expanded.borrow_mut().clear();
        self.probing_drafts.borrow_mut().clear();
        self.catalog_errors.borrow_mut().clear();
        self.catalog_probe_generations.borrow_mut().clear();
        self.resolved_programs.borrow_mut().clear();
        self.discover_generation
            .set(self.discover_generation.get().wrapping_add(1));
        self.invalidate_all_connection_probes(true);
        self.worker.call(
            |state| {
                if let Ok(host) = state.host() {
                    host.invalidate_engine_catalog_probes();
                }
            },
            |()| {},
        );
        self.selected_key.set(drafts.first().map(|d| d.key));
        *self.drafts.borrow_mut() = drafts;
        self.selected_profile_key
            .set(profiles.first().map(|p| p.key));
        *self.profiles.borrow_mut() = profiles;

        *self.remote_peers.borrow_mut() = snapshot.federation_peers;
        *self.pairing_clients.borrow_mut() = snapshot.paired_clients;
        self.rebuild_remote_peers_list();
        self.rebuild_pairing_clients_list();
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
            let parent = ws
                .available_level2_ids()
                .into_iter()
                .next()
                .unwrap_or_default();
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
        let parent_window = self.host_window();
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

    fn append_workspace_empty_row(list: &gtk4::ListBox) {
        let empty = ui::label(
            Some(text(Key::SettingsWorkspaceEmpty)),
            &["dim-label", "settings-ws-empty"],
            0.0,
        );
        list.append(
            &gtk4::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&empty)
                .build(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn append_workspace_editor_row(
        self: &Rc<Self>,
        list: &gtk4::ListBox,
        id: &str,
        path: &str,
        target: WorkspaceTarget,
        middle_widget: Option<gtk4::Widget>,
        on_id: impl Fn(&Rc<Self>, String) + 'static,
        on_path: impl Fn(&Rc<Self>, String) + 'static,
        on_remove: impl Fn(&Rc<Self>) + 'static,
    ) {
        let row_box = ui::hbox(8, &["settings-ws-row"]);
        let id_entry = gtk4::Entry::builder()
            .text(id)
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
                on_id(&this, entry.text().into());
                this.clear_footer_error();
            }
        ));
        let path_entry = gtk4::Entry::builder()
            .text(path)
            .placeholder_text(text(Key::SettingsWorkspacePathLabel))
            .hexpand(true)
            .build();
        path_entry.add_css_class("settings-mono-input");
        path_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| {
                on_path(&this, entry.text().into());
                this.clear_footer_error();
            }
        ));
        let browse_btn = ui::icon_button(
            "folder-open-symbolic",
            Key::SettingsWorkspaceBrowseTooltip,
            &[],
        );
        browse_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.browse_workspace_folder(target)
        ));
        let remove_btn = ui::icon_button(
            "user-trash-symbolic",
            Key::SettingsWorkspaceRemoveTooltip,
            &["settings-remove-btn"],
        );
        remove_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| on_remove(&this)
        ));
        row_box.append(&id_entry);
        if let Some(mid) = middle_widget {
            row_box.append(&mid);
        }
        row_box.append(&path_entry);
        row_box.append(&browse_btn);
        row_box.append(&remove_btn);
        list.append(
            &gtk4::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&row_box)
                .build(),
        );
    }

    fn rebuild_level2_list(self: &Rc<Self>) {
        ui::clear_list_box(&self.ws_l2_list);
        let items = self.workspaces.borrow().level2.clone();
        if items.is_empty() {
            Self::append_workspace_empty_row(&self.ws_l2_list);
            return;
        }
        for item in items {
            let key = item.key;
            self.append_workspace_editor_row(
                &self.ws_l2_list,
                &item.id,
                &item.path,
                WorkspaceTarget::Level2(key),
                None,
                move |this, next_id| {
                    if let Some(t) = this
                        .workspaces
                        .borrow_mut()
                        .level2
                        .iter_mut()
                        .find(|w| w.key == key)
                    {
                        t.id = next_id;
                    }
                    this.rebuild_level3_list();
                },
                move |this, next_path| {
                    if let Some(t) = this
                        .workspaces
                        .borrow_mut()
                        .level2
                        .iter_mut()
                        .find(|w| w.key == key)
                    {
                        t.path = next_path;
                    }
                },
                move |this| this.remove_level2_workspace(key),
            );
        }
    }

    fn rebuild_level3_list(self: &Rc<Self>) {
        ui::clear_list_box(&self.ws_l3_list);
        let (items, l2_choices) = {
            let ws = self.workspaces.borrow();
            (ws.level3.clone(), ws.available_level2_ids())
        };
        if items.is_empty() {
            Self::append_workspace_empty_row(&self.ws_l3_list);
            return;
        }
        for item in items {
            let key = item.key;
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
                    if let Some(chosen) = options.get(dropdown.selected() as usize) {
                        if let Some(t) = this
                            .workspaces
                            .borrow_mut()
                            .level3
                            .iter_mut()
                            .find(|w| w.key == key)
                        {
                            t.level2 = chosen.clone();
                        }
                        this.clear_footer_error();
                    }
                }
            ));
            self.append_workspace_editor_row(
                &self.ws_l3_list,
                &item.id,
                &item.path,
                WorkspaceTarget::Level3(key),
                Some(parent_dropdown.upcast()),
                move |this, next_id| {
                    if let Some(t) = this
                        .workspaces
                        .borrow_mut()
                        .level3
                        .iter_mut()
                        .find(|w| w.key == key)
                    {
                        t.id = next_id;
                    }
                },
                move |this, next_path| {
                    if let Some(t) = this
                        .workspaces
                        .borrow_mut()
                        .level3
                        .iter_mut()
                        .find(|w| w.key == key)
                    {
                        t.path = next_path;
                    }
                },
                move |this| this.remove_level3_workspace(key),
            );
        }
    }

    // ===== Tools tab methods =====

    pub(crate) fn add_protocol_preset(self: &Rc<Self>, preset: &ProtocolAgentPreset) {
        if let Some(prev_key) = self.selected_key.get() {
            self.invalidate_connection_probe(prev_key, false);
        }
        let key = self.alloc_key();
        let draft = {
            let drafts = self.drafts.borrow();
            let id = unique_engine_id(preset.id, &drafts);
            EngineDraft::from_protocol_preset(key, id, preset)
        };
        self.drafts.borrow_mut().push(draft);
        self.selected_key.set(Some(key));
        self.rebuild_configured_list();
        self.refresh_discovered_list();
        self.populate_detail_form();
        self.rebuild_routing_detail();
        self.clear_footer_error();
    }

    pub(crate) fn add_custom_engine(self: &Rc<Self>) {
        if let Some(prev_key) = self.selected_key.get() {
            self.invalidate_connection_probe(prev_key, false);
        }
        let key = self.alloc_key();
        let draft = {
            let drafts = self.drafts.borrow();
            let id = unique_engine_id("custom", &drafts);
            EngineDraft::from_custom(key, id)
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
        if let Some(prev_key) = self.selected_key.get() {
            self.invalidate_connection_probe(prev_key, false);
        }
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
        if let Some(prev_key) = self.selected_key.get() {
            self.invalidate_connection_probe(prev_key, false);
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
        self.catalog_probe_generations.borrow_mut().remove(&key);
        self.probing_drafts.borrow_mut().remove(&key);
        self.catalog_errors.borrow_mut().remove(&key);
        self.catalog_expanded.borrow_mut().remove(&key);
        self.invalidate_connection_probe(key, true);
        self.selected_key.set(next_selected);
        self.rebuild_configured_list();
        self.refresh_discovered_list();
        self.populate_detail_form();
        self.rebuild_routing_detail();
        self.clear_footer_error();
    }

    pub(crate) fn rescan_discovered(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let generation = self.discover_generation.get().wrapping_add(1);
        self.discover_generation.set(generation);
        let programs: Vec<String> = self
            .drafts
            .borrow()
            .iter()
            .map(|draft| draft.program.trim().to_owned())
            .filter(|program| !program.is_empty())
            .collect();
        self.worker
            .call::<(Vec<DiscoveredProtocolAgent>, BTreeMap<String, PathBuf>)>(
                move |state| {
                    let path_env = state.resolved_path_env();
                    let agents = anulus_core::discover_protocol_agents(path_env);
                    let mut resolved =
                        resolve_programs_in_path(programs.iter().map(String::as_str), path_env);
                    for agent in &agents {
                        resolved
                            .entry(agent.command.clone())
                            .or_insert_with(|| agent.resolved_path.clone());
                    }
                    (agents, resolved)
                },
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |(agents, resolved)| {
                        if this.closed.get() || this.discover_generation.get() != generation {
                            return;
                        }
                        this.resolved_programs.borrow_mut().extend(resolved);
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
        ui::clear_list_box(&self.configured_list);
        self.configured_rows.borrow_mut().clear();

        let drafts = self.drafts.borrow().clone();
        if drafts.is_empty() {
            let empty = adw::ActionRow::builder()
                .title(text(Key::SettingsEmptyConfigured))
                .activatable(false)
                .use_markup(false)
                .title_lines(1)
                .build();
            empty.add_css_class("dim-label");
            stabilize_single_line_action_row(&empty);
            self.configured_list.append(&empty);
            return;
        }

        let selected = self.selected_key.get();
        let mut map = BTreeMap::new();
        let mut group_leader: Option<gtk4::CheckButton> = None;
        for draft in drafts {
            let key = draft.key;
            let row = adw::ActionRow::builder()
                .title(draft.display_id())
                .subtitle(draft.subtitle())
                .activatable(true)
                .use_markup(false)
                .title_lines(1)
                .subtitle_lines(1)
                .build();
            row.add_css_class("settings-engine-row");

            let radio = gtk4::CheckButton::new();
            radio.set_valign(gtk4::Align::Center);
            radio.update_property(&[gtk4::accessible::Property::Label(draft.display_id())]);
            if let Some(leader) = group_leader.as_ref() {
                radio.set_group(Some(leader));
            } else {
                group_leader = Some(radio.clone());
            }
            if selected == Some(key) {
                row.add_css_class("settings-engine-selected");
                radio.set_active(true);
            }
            radio.connect_toggled(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |btn| {
                    if btn.is_active() {
                        this.select_engine(key);
                    }
                }
            ));
            row.add_prefix(&radio);

            let remove_btn = ui::icon_button(
                "user-trash-symbolic",
                Key::SettingsRemoveBtn,
                &["settings-remove-btn"],
            );
            remove_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.remove_engine(key);
                }
            ));
            row.add_suffix(&remove_btn);
            stabilize_single_line_action_row(&row);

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
        let rows: Vec<(u64, adw::ActionRow, gtk4::CheckButton)> = self
            .configured_rows
            .borrow()
            .iter()
            .map(|(&key, widgets)| (key, widgets.row.clone(), widgets.radio.clone()))
            .collect();
        for (key, row, radio) in rows {
            if selected == Some(key) {
                row.add_css_class("settings-engine-selected");
                if !radio.is_active() {
                    radio.set_active(true);
                }
            } else {
                row.remove_css_class("settings-engine-selected");
            }
        }
    }

    fn refresh_discovered_list(self: &Rc<Self>) {
        ui::clear_list_box(&self.discovered_list);
        let filtered = {
            let discovered = self.discovered.borrow();
            let drafts = self.drafts.borrow();
            let resolved_programs = self.resolved_programs.borrow();
            filter_unconfigured_discovered_cached(&discovered, &drafts, &resolved_programs)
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
                .title_lines(1)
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
            stabilize_single_line_action_row(&row);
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
            self.conn_group.set_visible(false);
            self.catalog_group.set_visible(false);
            return;
        };

        self.syncing_form.set(true);
        self.detail_group.set_visible(true);
        self.conn_group.set_visible(true);
        self.catalog_group.set_visible(true);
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
        self.sync_connection_card();
        self.sync_catalog_card();
        self.trigger_command_probe(draft.program);
    }

    fn next_conn_probe_generation(&self) -> u64 {
        let next = self.conn_probe_seq.get().saturating_add(1);
        self.conn_probe_seq.set(next);
        next
    }

    fn invalidate_connection_probe(&self, draft_key: u64, remove_state: bool) {
        let next_gen = self.next_conn_probe_generation();
        self.conn_probe_generations
            .borrow_mut()
            .insert(draft_key, next_gen);
        if let Some(flag) = self
            .conn_probe_cancellations
            .borrow_mut()
            .remove(&draft_key)
        {
            flag.store(true, Ordering::Release);
        }
        if remove_state {
            self.conn_probe_states.borrow_mut().remove(&draft_key);
        } else {
            self.conn_probe_states
                .borrow_mut()
                .insert(draft_key, ConnectionProbeState::Idle);
        }
        if self.selected_key.get() == Some(draft_key) {
            self.sync_connection_card();
        }
    }

    fn invalidate_all_connection_probes(&self, remove_state: bool) {
        let mut keys = BTreeSet::new();
        keys.extend(self.conn_probe_states.borrow().keys().copied());
        keys.extend(self.conn_probe_cancellations.borrow().keys().copied());
        keys.extend(self.conn_probe_generations.borrow().keys().copied());
        for key in keys {
            self.invalidate_connection_probe(key, remove_state);
        }
    }

    fn sync_connection_card(&self) {
        let Some(draft_key) = self.selected_key.get() else {
            self.conn_group.set_visible(false);
            return;
        };
        self.conn_group.set_visible(true);
        let state = self
            .conn_probe_states
            .borrow()
            .get(&draft_key)
            .cloned()
            .unwrap_or(ConnectionProbeState::Idle);

        crate::window::clear(&self.conn_result_box);
        self.conn_result_box.remove_css_class("conn-ok");
        self.conn_result_box.remove_css_class("conn-warn");

        match state {
            ConnectionProbeState::Idle => {
                self.conn_status_label
                    .set_text(text(Key::SettingsConnectionIdleHint));
                self.conn_cancel_btn.set_visible(false);
                self.conn_test_btn
                    .set_label(text(Key::SettingsConnectionTestBtn));
                self.conn_test_btn.set_sensitive(true);
                self.conn_result_sep.set_visible(false);
                self.conn_result_box.set_visible(false);
            }
            ConnectionProbeState::Probing => {
                self.conn_status_label
                    .set_text(text(Key::SettingsConnectionTestingLabel));
                self.conn_cancel_btn.set_visible(true);
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                row.set_valign(gtk4::Align::Center);
                let spinner = gtk4::Spinner::new();
                spinner.start();
                let lbl = gtk4::Label::new(Some(text(Key::SettingsConnectionTestingLabel)));
                row.append(&spinner);
                row.append(&lbl);
                self.conn_test_btn.set_child(Some(&row));
                self.conn_test_btn.set_sensitive(false);
                self.conn_result_sep.set_visible(false);
                self.conn_result_box.set_visible(false);
            }
            ConnectionProbeState::Succeeded(success) => {
                self.conn_status_label
                    .set_text(text(Key::SettingsConnectionIdleHint));
                self.conn_cancel_btn.set_visible(false);
                self.conn_test_btn
                    .set_label(text(Key::SettingsConnectionTestBtn));
                self.conn_test_btn.set_sensitive(true);
                self.conn_result_sep.set_visible(true);
                self.conn_result_box.set_visible(true);
                self.conn_result_box.add_css_class("conn-ok");

                let icon = gtk4::Image::from_icon_name("object-select-symbolic");
                icon.set_pixel_size(14);
                icon.set_valign(gtk4::Align::Center);
                self.conn_result_box.append(&icon);

                let server_lbl = ui::ellipsized_label(
                    Some(&success.server_label),
                    &["settings-conn-server"],
                    0.0,
                    true,
                    pango::EllipsizeMode::End,
                );
                self.conn_result_box.append(&server_lbl);

                if !success.capability_keys.is_empty() {
                    let caps_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                    caps_box.set_valign(gtk4::Align::Center);
                    for cap_key in success.capability_keys {
                        caps_box.append(&ui::label(
                            Some(text(cap_key)),
                            &["settings-thought-pill"],
                            0.5,
                        ));
                    }
                    self.conn_result_box.append(&caps_box);
                }
            }
            ConnectionProbeState::Failed(err_key, detail) => {
                self.conn_status_label
                    .set_text(text(Key::SettingsConnectionIdleHint));
                self.conn_cancel_btn.set_visible(false);
                self.conn_test_btn
                    .set_label(text(Key::SettingsConnectionTestBtn));
                self.conn_test_btn.set_sensitive(true);
                self.conn_result_sep.set_visible(true);
                self.conn_result_box.set_visible(true);
                self.conn_result_box.add_css_class("conn-warn");

                let icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
                icon.add_css_class("warning-icon");
                icon.set_pixel_size(14);
                icon.set_valign(gtk4::Align::Center);
                self.conn_result_box.append(&icon);

                let lbl = ui::wrapping_label_styled(
                    Some(text(err_key)),
                    &["settings-catalog-error-text"],
                );
                if !detail.is_empty() {
                    lbl.set_tooltip_text(Some(&detail));
                }
                self.conn_result_box.append(&lbl);
            }
        }
    }

    pub(crate) fn cancel_selected_connection_test(self: &Rc<Self>) {
        let Some(draft_key) = self.selected_key.get() else {
            return;
        };
        let was_probing = matches!(
            self.conn_probe_states.borrow().get(&draft_key),
            Some(ConnectionProbeState::Probing)
        );
        self.invalidate_connection_probe(draft_key, false);
        if was_probing {
            self.conn_probe_states.borrow_mut().insert(
                draft_key,
                ConnectionProbeState::Failed(Key::SettingsConnectionCancelled, String::new()),
            );
            self.sync_connection_card();
        }
    }

    pub(crate) fn test_selected_connection(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let Some(draft) = self.selected_draft() else {
            return;
        };
        let draft_key = draft.key;
        if matches!(
            self.conn_probe_states.borrow().get(&draft_key),
            Some(ConnectionProbeState::Probing)
        ) {
            return;
        }
        let proxy_toml = buffer_text(&self.proxy);
        let strict_direct = self.direct.is_active();
        let (engine_id, engine_cfg) = match validate_draft_for_connection_probe(&draft, &proxy_toml)
        {
            Ok(valid) => valid,
            Err((err_key, detail)) => {
                let extra_secrets = collect_draft_secrets(&draft, &proxy_toml);
                let safe =
                    sanitize_credentials_in_error(redact_literal_secrets(detail, &extra_secrets));
                self.conn_probe_states
                    .borrow_mut()
                    .insert(draft_key, ConnectionProbeState::Failed(err_key, safe));
                self.sync_connection_card();
                return;
            }
        };

        let extra_secrets = collect_draft_secrets(&draft, &proxy_toml);
        let generation = self.next_conn_probe_generation();
        let cancellation = Arc::new(AtomicBool::new(false));
        if let Some(prev) = self
            .conn_probe_cancellations
            .borrow_mut()
            .insert(draft_key, cancellation.clone())
        {
            prev.store(true, Ordering::Release);
        }
        self.conn_probe_generations
            .borrow_mut()
            .insert(draft_key, generation);
        self.conn_probe_states
            .borrow_mut()
            .insert(draft_key, ConnectionProbeState::Probing);
        self.sync_connection_card();

        let proxy_source = proxy_toml.clone();
        self.worker
            .probe_protocol_engine_detached::<Result<ConnectionProbeSuccess, (Key, String)>>(
                cancellation,
                move |host, filter, cancel_flag| match host.probe_protocol_engine(
                    &engine_id,
                    engine_cfg,
                    Some(&proxy_source),
                    Some(strict_direct),
                    CONNECTION_PROBE_TIMEOUT,
                    Some(cancel_flag),
                ) {
                    Ok(outcome) => {
                        let mut success = ConnectionProbeSuccess::from_outcome(&outcome);
                        success.server_label = redact_literal_secrets(
                            filter.text(success.server_label),
                            &extra_secrets,
                        );
                        Ok(success)
                    }
                    Err(error) => {
                        let raw = error.to_string();
                        let key = classify_connection_probe_error(&raw);
                        let safe_detail = sanitize_credentials_in_error(redact_literal_secrets(
                            filter.text(raw),
                            &extra_secrets,
                        ));
                        Err((key, safe_detail))
                    }
                },
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |outcome| {
                        if this.closed.get() {
                            return;
                        }
                        let current_gen = this
                            .conn_probe_generations
                            .borrow()
                            .get(&draft_key)
                            .copied();
                        if current_gen != Some(generation) {
                            return;
                        }
                        this.conn_probe_cancellations
                            .borrow_mut()
                            .remove(&draft_key);
                        this.conn_probe_generations.borrow_mut().remove(&draft_key);
                        let next_state = match outcome {
                            Ok(Ok(success)) => ConnectionProbeState::Succeeded(success),
                            Ok(Err((key, detail))) => ConnectionProbeState::Failed(key, detail),
                            Err(err_detail) => {
                                let key = classify_connection_probe_error(&err_detail);
                                let safe = sanitize_credentials_in_error(err_detail);
                                ConnectionProbeState::Failed(key, safe)
                            }
                        };
                        this.conn_probe_states
                            .borrow_mut()
                            .insert(draft_key, next_state);
                        if this.selected_key.get() == Some(draft_key) {
                            this.sync_connection_card();
                        }
                    }
                ),
            );
    }

    fn selected_draft(&self) -> Option<EngineDraft> {
        let key = self.selected_key.get()?;
        self.drafts
            .borrow()
            .iter()
            .find(|draft| draft.key == key)
            .cloned()
    }

    fn next_catalog_probe_generation(&self) -> u64 {
        let next = self.catalog_probe_seq.get().saturating_add(1);
        self.catalog_probe_seq.set(next);
        next
    }

    fn invalidate_catalog_probe(&self, draft_key: u64) {
        let next_gen = self.next_catalog_probe_generation();
        self.catalog_probe_generations
            .borrow_mut()
            .insert(draft_key, next_gen);
        let was_probing = self.probing_drafts.borrow_mut().remove(&draft_key);
        let had_error = self
            .catalog_errors
            .borrow_mut()
            .remove(&draft_key)
            .is_some();
        if (was_probing || had_error) && self.selected_key.get() == Some(draft_key) {
            self.sync_catalog_card();
        }
    }

    fn invalidate_all_catalog_probes(&self) {
        let mut keys = BTreeSet::new();
        keys.extend(self.probing_drafts.borrow().iter().copied());
        keys.extend(self.catalog_errors.borrow().keys().copied());
        keys.extend(self.catalog_probe_generations.borrow().keys().copied());
        for key in keys {
            self.invalidate_catalog_probe(key);
        }
    }

    fn sync_catalog_card(&self) {
        let Some(draft) = self.selected_draft() else {
            self.catalog_group.set_visible(false);
            return;
        };
        self.catalog_group.set_visible(true);

        let draft_key = draft.key;
        let engine_id = draft.id.trim().to_owned();
        let owned_persisted = draft.owned_persisted_id().map(str::to_owned);

        let entry = owned_persisted
            .as_deref()
            .and_then(|id| self.catalog_by_engine.borrow().get(id).cloned());
        let expanded = self.catalog_expanded.borrow().contains(&draft_key);
        let probing = self.probing_drafts.borrow().contains(&draft_key);
        let probe_error = self.catalog_errors.borrow().get(&draft_key).cloned();

        self.catalog_toggle_icon.set_icon_name(Some(if expanded {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        }));

        let summary = match entry.as_ref() {
            Some(entry) => {
                let count = entry.models.len();
                let count_part = format!("{count} {}", text(Key::SettingsCatalogModelsUnit));
                if entry.updated_at_ms > 0 {
                    let now_ms = glib::DateTime::now_utc()
                        .map(|dt| dt.to_unix() * 1_000)
                        .unwrap_or(0);
                    let relative = sidebar::format_history_time(entry.updated_at_ms, now_ms);
                    format!("{count_part} · {relative}")
                } else {
                    count_part
                }
            }
            None => text(Key::SettingsCatalogNotCached).to_owned(),
        };
        self.catalog_summary_label.set_text(&summary);

        if probing {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            row.set_valign(gtk4::Align::Center);
            let spinner = gtk4::Spinner::new();
            spinner.start();
            let lbl = gtk4::Label::new(Some(text(Key::SettingsCatalogProbingLabel)));
            row.append(&spinner);
            row.append(&lbl);
            self.catalog_probe_btn.set_child(Some(&row));
            self.catalog_probe_btn.set_sensitive(false);
        } else {
            self.catalog_probe_btn
                .set_label(text(Key::SettingsCatalogProbeBtn));
            self.catalog_probe_btn.set_sensitive(!engine_id.is_empty());
        }

        if let Some((err_key, detail)) = probe_error {
            self.catalog_error_sep.set_visible(true);
            self.catalog_error_box.set_visible(true);
            self.catalog_error_label.set_text(text(err_key));
            self.catalog_error_label
                .set_tooltip_text((!detail.is_empty()).then_some(detail.as_str()));
        } else {
            self.catalog_error_sep.set_visible(false);
            self.catalog_error_box.set_visible(false);
            self.catalog_error_label.set_text("");
            self.catalog_error_label.set_tooltip_text(None);
        }

        self.catalog_body_sep.set_visible(expanded);
        self.catalog_body_box.set_visible(expanded);
        crate::window::clear(&self.catalog_body_box);
        if expanded {
            if let Some(entry) = entry.as_ref().filter(|e| !e.models.is_empty()) {
                for (idx, model) in entry.models.iter().enumerate() {
                    if idx > 0 {
                        self.catalog_body_box
                            .append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
                    }
                    let levels: &[ThoughtLevelOption] = if model.thought_levels.is_empty() {
                        entry.thought_levels.as_slice()
                    } else {
                        model.thought_levels.as_slice()
                    };
                    self.catalog_body_box
                        .append(&catalog_model_row(model, levels));
                }
            } else {
                let empty = ui::wrapping_label_styled(
                    Some(text(Key::SettingsCatalogEmptyHint)),
                    &["dim-label", "settings-catalog-empty"],
                );
                self.catalog_body_box.append(&empty);
            }
        }
    }

    pub(crate) fn toggle_catalog_expanded(&self) {
        let Some(draft_key) = self.selected_key.get() else {
            return;
        };
        {
            let mut expanded = self.catalog_expanded.borrow_mut();
            if !expanded.remove(&draft_key) {
                expanded.insert(draft_key);
            }
        }
        self.sync_catalog_card();
    }

    pub(crate) fn dismiss_selected_catalog_error(&self) {
        let Some(draft_key) = self.selected_key.get() else {
            return;
        };
        self.catalog_errors.borrow_mut().remove(&draft_key);
        self.sync_catalog_card();
    }

    pub(crate) fn probe_selected_engine_catalog(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let Some(draft_key) = self.selected_key.get() else {
            return;
        };
        if self.probing_drafts.borrow().contains(&draft_key) {
            return;
        }
        let (has_nonempty_id, probeable_id) = {
            let drafts = self.drafts.borrow();
            let Some(draft) = drafts.iter().find(|d| d.key == draft_key) else {
                return;
            };
            (
                !draft.id.trim().is_empty(),
                draft.probeable_persisted_id(&drafts),
            )
        };
        if !has_nonempty_id {
            return;
        }
        let Some(engine_id) = probeable_id else {
            self.catalog_errors.borrow_mut().insert(
                draft_key,
                (Key::SettingsCatalogSaveFirstHint, String::new()),
            );
            self.sync_catalog_card();
            return;
        };

        self.catalog_errors.borrow_mut().remove(&draft_key);
        self.probing_drafts.borrow_mut().insert(draft_key);
        let generation = self.next_catalog_probe_generation();
        self.catalog_probe_generations
            .borrow_mut()
            .insert(draft_key, generation);
        self.sync_catalog_card();

        let probe_id = engine_id.clone();
        self.worker
            .probe_engine_catalog_detached::<Result<EngineCatalogEntry, (Key, String)>>(
                probe_id.clone(),
                move |host, filter, probe_epoch| match host
                    .probe_engine_catalog_with_epoch(&probe_id, probe_epoch)
                {
                    Ok(mut entry) => {
                        scrub_engine_catalog_entry(&mut entry, &filter);
                        Ok(entry)
                    }
                    Err(error) => {
                        let raw = error.to_string();
                        let key = classify_catalog_probe_error(&raw);
                        let safe_detail = sanitize_credentials_in_error(filter.text(raw));
                        Err((key, safe_detail))
                    }
                },
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |outcome| {
                        if this.closed.get() {
                            return;
                        }
                        let current_gen = this
                            .catalog_probe_generations
                            .borrow()
                            .get(&draft_key)
                            .copied();
                        if current_gen != Some(generation) {
                            return;
                        }
                        this.catalog_probe_generations
                            .borrow_mut()
                            .remove(&draft_key);
                        this.probing_drafts.borrow_mut().remove(&draft_key);
                        let still_owns_id = this
                            .drafts
                            .borrow()
                            .iter()
                            .find(|d| d.key == draft_key)
                            .and_then(EngineDraft::owned_persisted_id)
                            == Some(engine_id.as_str());
                        match outcome {
                            Ok(Ok(entry)) => {
                                let canonical = entry.engine.clone();
                                {
                                    let mut catalog = this.catalog_by_engine.borrow_mut();
                                    catalog.insert(canonical.clone(), entry.clone());
                                    if canonical != engine_id {
                                        catalog.insert(engine_id.clone(), entry);
                                    }
                                }
                                this.catalog_errors.borrow_mut().remove(&draft_key);
                                if still_owns_id {
                                    this.catalog_expanded.borrow_mut().insert(draft_key);
                                }
                                this.sync_catalog_card();
                                this.rebuild_routing_detail();
                            }
                            Ok(Err((key, detail))) => {
                                this.catalog_errors
                                    .borrow_mut()
                                    .insert(draft_key, (key, detail));
                                this.sync_catalog_card();
                            }
                            Err(err_detail) => {
                                let safe = sanitize_credentials_in_error(err_detail);
                                this.catalog_errors
                                    .borrow_mut()
                                    .insert(draft_key, (Key::SettingsCatalogProbeError, safe));
                                this.sync_catalog_card();
                            }
                        }
                    }
                ),
            );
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
        let row = self
            .configured_rows
            .borrow()
            .get(&key)
            .map(|widgets| widgets.row.clone());
        if let Some(row) = row {
            row.set_title(draft.display_id());
            row.set_subtitle(&draft.subtitle());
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

        let trimmed = command.trim().to_owned();
        if trimmed.is_empty() {
            self.apply_probe_result(CommandProbe::Empty);
            return;
        }
        self.probe_box.remove_css_class("probe-ok");
        self.probe_box.remove_css_class("probe-warn");
        self.probe_icon.set_icon_name(Some("view-refresh-symbolic"));
        self.probe_label.set_text(text(Key::SettingsProbeChecking));

        let probed_cmd = trimmed.clone();
        self.worker.call::<CommandProbe>(
            move |state| probe_command_in_path(&probed_cmd, state.resolved_path_env()),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |probe| {
                    if this.closed.get() {
                        return;
                    }
                    let changed_cache = match &probe {
                        CommandProbe::Found(resolved) => {
                            this.resolved_programs
                                .borrow_mut()
                                .insert(trimmed.clone(), resolved.clone())
                                .as_ref()
                                != Some(resolved)
                        }
                        CommandProbe::Empty | CommandProbe::NotFound => this
                            .resolved_programs
                            .borrow_mut()
                            .remove(&trimmed)
                            .is_some(),
                    };
                    if changed_cache {
                        this.refresh_discovered_list();
                    }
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
        let parent_window = self.host_window();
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
                is_required: false,
                candidates,
                custom_description: String::new(),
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
            if profiles[pos].is_required {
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

    pub(crate) fn remove_route_candidate(self: &Rc<Self>, profile_key: u64, candidate_key: u64) {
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
        ui::clear_list_box(&self.route_exec_list);
        ui::clear_list_box(&self.route_verify_list);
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
                .use_markup(false)
                .title_lines(1);
            if let Some(desc) = profile.display_description() {
                builder = builder.subtitle(&desc).subtitle_lines(1);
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
            stabilize_single_line_action_row(&row);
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

    fn engine_id_for_key(&self, engine_key: Option<u64>) -> Option<String> {
        let engine_key = engine_key?;
        self.drafts
            .borrow()
            .iter()
            .find(|draft| draft.key == engine_key)
            .and_then(|draft| draft.owned_persisted_id().map(str::to_owned))
    }

    fn cached_models_for_candidate(&self, profile_key: u64, cand_key: u64) -> Vec<ModelOption> {
        let engine_key = self
            .profiles
            .borrow()
            .iter()
            .find(|p| p.key == profile_key)
            .and_then(|p| p.candidates.iter().find(|c| c.key == cand_key))
            .and_then(|c| c.engine_key);
        let Some(engine_id) = self.engine_id_for_key(engine_key) else {
            return Vec::new();
        };
        let catalog = self.catalog_by_engine.borrow();
        cached_models_for_engine(&catalog, &engine_id).to_vec()
    }

    fn cached_thought_levels_for_candidate(
        &self,
        profile_key: u64,
        cand_key: u64,
    ) -> Vec<ThoughtLevelOption> {
        let (engine_key, model_id) = {
            let profiles = self.profiles.borrow();
            let Some(cand) = profiles
                .iter()
                .find(|p| p.key == profile_key)
                .and_then(|p| p.candidates.iter().find(|c| c.key == cand_key))
            else {
                return Vec::new();
            };
            (cand.engine_key, cand.model.clone())
        };
        let Some(engine_id) = self.engine_id_for_key(engine_key) else {
            return Vec::new();
        };
        let catalog = self.catalog_by_engine.borrow();
        cached_thought_levels_for_engine(&catalog, &engine_id, &model_id).to_vec()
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

        // Selection hint label created early so custom profile rename can update it live.
        let selection_hint = ui::wrapping_label_styled(
            Some(text(profile.section().selection_hint_key())),
            &["dim-label", "caption", "settings-route-selection-hint"],
        );
        let description_entry_ref = Rc::new(RefCell::new(None::<gtk4::Entry>));

        // Header bar
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        head.set_valign(gtk4::Align::Center);
        if profile.is_required {
            let name_lbl = gtk4::Label::new(Some(&profile.name));
            name_lbl.add_css_class("title-3");
            name_lbl.add_css_class("settings-route-title");
            name_lbl.set_xalign(0.0);
            name_lbl.set_hexpand(true);
            head.append(&name_lbl);
        } else {
            let id_entry = gtk4::Entry::builder()
                .text(&profile.name)
                .placeholder_text(text(Key::SettingsRouteProfileIdLabel))
                .hexpand(true)
                .build();
            id_entry.add_css_class("settings-mono-input");
            let hint_ref = selection_hint.downgrade();
            let description_entry_ref_for_name = description_entry_ref.clone();
            id_entry.connect_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |entry| {
                    let next_name: String = entry.text().into();
                    let next_section = RoutingSection::for_profile_name(&next_name);
                    {
                        let mut profiles = this.profiles.borrow_mut();
                        if let Some(target) = profiles.iter_mut().find(|p| p.key == profile_key) {
                            target.name = next_name;
                        }
                    }
                    if let Some(lbl) = hint_ref.upgrade() {
                        lbl.set_text(text(next_section.selection_hint_key()));
                    }
                    let desc_entry = description_entry_ref_for_name.borrow().clone();
                    if let Some(desc_entry) = desc_entry {
                        let placeholder = this
                            .profiles
                            .borrow()
                            .iter()
                            .find(|profile| profile.key == profile_key)
                            .and_then(RouteProfileDraft::default_description)
                            .unwrap_or_else(|| text(Key::SettingsRouteDescriptionPlaceholder));
                        desc_entry.set_placeholder_text(Some(placeholder));
                    }
                    this.rebuild_routing_lists();
                    this.clear_footer_error();
                }
            ));
            head.append(&id_entry);

            let del_btn = ui::icon_button(
                "user-trash-symbolic",
                Key::SettingsRouteRemoveProfileBtn,
                &["settings-remove-btn"],
            );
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

        if !profile.is_required {
            let hint = ui::wrapping_label_styled(
                Some(text(Key::SettingsRouteCustomHint)),
                &["dim-label", "caption"],
            );
            self.route_detail_box.append(&hint);
        }

        // Single-line purpose description field above candidates card
        let desc_section = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let desc_row = ui::hbox(8, &["settings-route-desc-row"]);
        let desc_label = gtk4::Label::new(Some(text(Key::SettingsRouteDescriptionLabel)));
        desc_label.add_css_class("dim-label");
        desc_label.add_css_class("settings-route-desc-label");
        desc_label.set_valign(gtk4::Align::Center);
        let desc_placeholder = profile
            .default_description()
            .unwrap_or_else(|| text(Key::SettingsRouteDescriptionPlaceholder));
        let desc_entry = gtk4::Entry::builder()
            .text(&profile.custom_description)
            .placeholder_text(desc_placeholder)
            .hexpand(true)
            .build();
        *description_entry_ref.borrow_mut() = Some(desc_entry.clone());
        desc_entry.add_css_class("settings-route-desc-entry");
        desc_entry.update_property(&[gtk4::accessible::Property::Label(text(
            Key::SettingsRouteDescriptionLabel,
        ))]);
        let desc_error_lbl = ui::wrapping_label_styled(None, &["error", "caption"]);
        let initial_desc_err = profile.validate_description().is_err();
        if initial_desc_err {
            desc_entry.add_css_class("error");
            desc_error_lbl.set_text(text(Key::SettingsRouteDescriptionError));
            desc_error_lbl.set_visible(true);
        } else {
            desc_error_lbl.set_visible(false);
        }
        let normalizing = Rc::new(Cell::new(false));
        let desc_err_ref = desc_error_lbl.downgrade();
        desc_entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            normalizing,
            move |entry| {
                if normalizing.get() {
                    return;
                }
                let raw: String = entry.text().into();
                let normalized = RouteProfileDraft::normalize_single_line_description(&raw);
                if normalized != raw {
                    normalizing.set(true);
                    entry.set_text(&normalized);
                    entry.set_position(-1);
                    normalizing.set(false);
                }
                let is_invalid = {
                    let mut profiles = this.profiles.borrow_mut();
                    if let Some(target) = profiles.iter_mut().find(|p| p.key == profile_key) {
                        target.custom_description = normalized;
                        target.validate_description().is_err()
                    } else {
                        false
                    }
                };
                if is_invalid {
                    entry.add_css_class("error");
                } else {
                    entry.remove_css_class("error");
                }
                if let Some(lbl) = desc_err_ref.upgrade() {
                    if is_invalid {
                        lbl.set_text(text(Key::SettingsRouteDescriptionError));
                        lbl.set_visible(true);
                    } else {
                        lbl.set_visible(false);
                    }
                }
                this.rebuild_routing_lists();
                this.clear_footer_error();
            }
        ));
        desc_row.append(&desc_label);
        desc_row.append(&desc_entry);
        desc_section.append(&desc_row);
        desc_section.append(&desc_error_lbl);
        self.route_detail_box.append(&desc_section);

        if profile.candidates.is_empty() {
            let empty_box = ui::vbox(0, &["card", "settings-ws-card"]);
            empty_box.append(&ui::label(
                Some(text(Key::SettingsRouteUnconfigured)),
                &["dim-label", "settings-ws-empty"],
                0.0,
            ));
            self.route_detail_box.append(&empty_box);
        } else {
            let card = ui::vbox(0, &["card", "settings-ws-card"]);

            let col_head = ui::hbox(6, &["settings-ws-header"]);
            let c_tool = ui::label(
                Some(text(Key::EngineLabel)),
                &["caption-heading", "dim-label"],
                0.0,
            );
            c_tool.set_width_request(96);
            let c_model = ui::label(
                Some(text(Key::ModelLabel)),
                &["caption-heading", "dim-label"],
                0.0,
            );
            c_model.set_hexpand(true);
            let c_thought = ui::label(
                Some(text(Key::SettingsRouteThoughtLabel)),
                &["caption-heading", "dim-label"],
                0.0,
            );
            c_thought.set_width_request(102);
            col_head.append(&c_tool);
            col_head.append(&c_model);
            col_head.append(&c_thought);
            let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            spacer.set_width_request(82);
            col_head.append(&spacer);
            card.append(&col_head);

            let total = profile.candidates.len();
            for (idx, candidate) in profile.candidates.iter().enumerate() {
                card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
                let cand_key = candidate.key;
                let row = ui::hbox(6, &["settings-ws-row"]);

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
                tool_dd.set_width_request(96);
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

                // Model & Thought quick-pick entry builders
                type PopoverPopulateFn = Box<dyn Fn(&gtk4::Box, &gtk4::Popover)>;
                let attach_quick_pick =
                    |btn: &gtk4::MenuButton, width: i32, on_show: PopoverPopulateFn| {
                        let popover = gtk4::Popover::new();
                        popover.add_css_class("chat-control-popover");
                        let body = ui::vbox(2, &["chat-pop-body"]);
                        body.set_width_request(width);
                        popover.set_child(Some(&body));
                        let body_weak = body.downgrade();
                        popover.connect_show(move |pop| {
                            if let Some(body) = body_weak.upgrade() {
                                on_show(&body, pop);
                            }
                        });
                        btn.set_popover(Some(&popover));
                    };

                let model_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
                model_group.set_hexpand(true);
                let model_entry = gtk4::Entry::builder()
                    .text(&candidate.model)
                    .placeholder_text(text(Key::SettingsRouteModelPlaceholder))
                    .width_chars(6)
                    .hexpand(true)
                    .build();
                model_entry.add_css_class("settings-mono-input");
                model_entry.connect_changed(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |entry| {
                        let val: String = entry.text().into();
                        if let Some(p) = this
                            .profiles
                            .borrow_mut()
                            .iter_mut()
                            .find(|p| p.key == profile_key)
                            && let Some(c) = p.candidates.iter_mut().find(|c| c.key == cand_key)
                        {
                            c.model = val;
                        }
                        this.clear_footer_error();
                    }
                ));
                let model_pick_btn = route_quick_pick_button(
                    Key::SettingsRoutePickModelTooltip,
                    "settings-route-model-picker",
                );
                let model_entry_weak = model_entry.downgrade();
                attach_quick_pick(
                    &model_pick_btn,
                    240,
                    Box::new(glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move |body, pop| {
                            let models = this.cached_models_for_candidate(profile_key, cand_key);
                            populate_model_quick_pick_popover(
                                body,
                                pop,
                                &model_entry_weak,
                                &models,
                            );
                        }
                    )),
                );
                model_group.append(&model_entry);
                model_group.append(&model_pick_btn);

                let thought_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
                thought_group.set_width_request(102);
                let thought_entry = gtk4::Entry::builder()
                    .text(&candidate.thought_level)
                    .placeholder_text(text(Key::SettingsRouteDefaultPlaceholder))
                    .width_chars(4)
                    .max_width_chars(8)
                    .hexpand(true)
                    .build();
                thought_entry.add_css_class("settings-mono-input");
                thought_entry.connect_changed(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |entry| {
                        let val: String = entry.text().into();
                        if let Some(p) = this
                            .profiles
                            .borrow_mut()
                            .iter_mut()
                            .find(|p| p.key == profile_key)
                            && let Some(c) = p.candidates.iter_mut().find(|c| c.key == cand_key)
                        {
                            c.thought_level = val;
                        }
                        this.clear_footer_error();
                    }
                ));
                let thought_pick_btn = route_quick_pick_button(
                    Key::SettingsRoutePickThoughtTooltip,
                    "settings-route-thought-picker",
                );
                let thought_entry_weak = thought_entry.downgrade();
                attach_quick_pick(
                    &thought_pick_btn,
                    188,
                    Box::new(glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move |body, pop| {
                            let levels =
                                this.cached_thought_levels_for_candidate(profile_key, cand_key);
                            populate_thought_quick_pick_popover(
                                body,
                                pop,
                                &thought_entry_weak,
                                &levels,
                            );
                        }
                    )),
                );
                thought_group.append(&thought_entry);
                thought_group.append(&thought_pick_btn);

                let up_btn = ui::icon_button(
                    "go-up-symbolic",
                    Key::SettingsRouteMoveUpBtn,
                    &["settings-route-icon-btn"],
                );
                up_btn.set_sensitive(idx > 0);
                up_btn.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        this.move_route_candidate(profile_key, cand_key, -1);
                    }
                ));

                let down_btn = ui::icon_button(
                    "go-down-symbolic",
                    Key::SettingsRouteMoveDownBtn,
                    &["settings-route-icon-btn"],
                );
                down_btn.set_sensitive(idx + 1 < total);
                down_btn.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        this.move_route_candidate(profile_key, cand_key, 1);
                    }
                ));

                let del_btn = ui::icon_button(
                    "user-trash-symbolic",
                    Key::SettingsRouteRemoveCandidateBtn,
                    &["settings-remove-btn", "settings-route-icon-btn"],
                );
                del_btn.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        this.remove_route_candidate(profile_key, cand_key);
                    }
                ));

                row.append(&tool_dd);
                row.append(&model_group);
                row.append(&thought_group);
                row.append(&up_btn);
                row.append(&down_btn);
                row.append(&del_btn);
                card.append(&row);
            }
            self.route_detail_box.append(&card);
        }

        self.route_detail_box.append(&selection_hint);
    }

    // ===== Footer & Save =====

    fn clear_footer_error(&self) {
        self.footer_status.remove_css_class("error");
        self.footer_status.add_css_class("dim-label");
        self.footer_status.set_text(text(Key::SettingsFooterHint));
        self.footer_status.set_tooltip_text(None);
    }

    fn show_footer_error(&self, message: Key, detail: &str) {
        self.show_footer_error_text(text(message), detail);
    }

    fn show_footer_error_text(&self, message: &str, detail: &str) {
        self.footer_status.remove_css_class("dim-label");
        self.footer_status.add_css_class("error");
        self.footer_status.set_text(message);
        self.footer_status.set_tooltip_text(Some(detail));
    }

    fn submission(&self) -> SettingsSubmission {
        SettingsSubmission {
            confirm: self.confirm.is_active(),
            skip_auto_verify: self.skip_auto_verify.is_active(),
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
        self.reload_generation
            .set(self.reload_generation.get().wrapping_add(1));
        self.save_btn.set_sensitive(false);
        self.clear_footer_error();
        let submission = self.submission();
        let submitted_engines: BTreeMap<u64, (String, EngineConfig, PersistedLaunchSnapshot)> =
            submission
                .drafts
                .iter()
                .filter_map(|draft| {
                    draft
                        .to_engine_config()
                        .ok()
                        .map(|(id, cfg)| (draft.key, (id, cfg, draft.launch_snapshot())))
                })
                .collect();
        let done = Box::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |result: Result<Choices, SettingsSaveError>| {
                this.saving.set(false);
                this.save_btn.set_sensitive(true);
                match result {
                    Ok(choices) => {
                        {
                            let mut drafts = this.drafts.borrow_mut();
                            for draft in drafts.iter_mut() {
                                if let Some((saved_id, saved_cfg, saved_snap)) =
                                    submitted_engines.get(&draft.key)
                                {
                                    draft.persisted_id = Some(saved_id.clone());
                                    draft.base = saved_cfg.clone();
                                    draft.initial_snapshot = Some(saved_snap.clone());
                                }
                            }
                        }
                        this.catalog_errors.borrow_mut().clear();
                        (this.on_saved)(choices);
                        if let Some(dialog) = this.dialog.upgrade() {
                            let _ = dialog.close();
                        }
                    }
                    Err(error) => {
                        if error.external_conflict {
                            this.external_banner.set_revealed(true);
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

fn catalog_model_row(model: &ModelOption, thought_levels: &[ThoughtLevelOption]) -> gtk4::Box {
    let row = ui::vbox(4, &["settings-catalog-model-row"]);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let trimmed_name = model.name.trim();
    if trimmed_name.is_empty() || trimmed_name == model.id {
        let id_lbl = ui::ellipsized_label(
            Some(&model.id),
            &[
                "settings-catalog-model-name",
                "settings-catalog-model-id",
                "monospace",
            ],
            0.0,
            true,
            pango::EllipsizeMode::Middle,
        );
        head.append(&id_lbl);
    } else {
        head.append(&ui::ellipsized_label(
            Some(trimmed_name),
            &["settings-catalog-model-name"],
            0.0,
            false,
            pango::EllipsizeMode::End,
        ));
        head.append(&ui::ellipsized_label(
            Some(&model.id),
            &["dim-label", "settings-catalog-model-id", "monospace"],
            0.0,
            true,
            pango::EllipsizeMode::Middle,
        ));
    }
    row.append(&head);

    if !thought_levels.is_empty() {
        let pills = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        pills.set_halign(gtk4::Align::Start);
        for level in thought_levels {
            let text_val = if level.name.trim().is_empty() {
                level.id.as_str()
            } else {
                level.name.as_str()
            };
            let pill = gtk4::Label::new(Some(text_val));
            pill.add_css_class("settings-thought-pill");
            if model.default_thought_level_id.as_deref() == Some(level.id.as_str()) {
                pill.add_css_class("is-default");
            }
            pill.set_tooltip_text(Some(&level.id));
            pills.append(&pill);
        }
        row.append(&pills);
    }

    row
}

fn route_quick_pick_button(tooltip_key: Key, css_class: &str) -> gtk4::MenuButton {
    let btn = gtk4::MenuButton::new();
    btn.add_css_class("flat");
    btn.add_css_class("settings-route-picker-btn");
    btn.add_css_class(css_class);
    btn.set_icon_name("pan-down-symbolic");
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(text(tooltip_key)));
    btn.update_property(&[gtk4::accessible::Property::Label(text(tooltip_key))]);
    btn
}

fn populate_quick_pick_popover(
    body: &gtk4::Box,
    popover: &gtk4::Popover,
    entry_weak: &glib::WeakRef<gtk4::Entry>,
    items: &[(String, String)],
    scrollable: bool,
) {
    crate::window::clear(body);
    let attach_pick = |btn: &gtk4::Button, value: String| {
        let pop_weak = popover.downgrade();
        let entry_ref = entry_weak.clone();
        btn.connect_clicked(move |_| {
            if let Some(entry) = entry_ref.upgrade() {
                entry.set_text(&value);
            }
            if let Some(pop) = pop_weak.upgrade() {
                pop.popdown();
            }
        });
    };

    let blank_btn = quick_pick_item_button(text(Key::SettingsRouteDefaultBlank), None, true);
    attach_pick(&blank_btn, String::new());
    body.append(&blank_btn);

    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.add_css_class("chat-pop-sep");
    body.append(&sep);

    if items.is_empty() {
        let empty = quick_pick_item_button(text(Key::SettingsRouteNoCachedCatalog), None, false);
        empty.add_css_class("dim-label");
        body.append(&empty);
        return;
    }

    let container = if scrollable {
        gtk4::Box::new(gtk4::Orientation::Vertical, 2)
    } else {
        body.clone()
    };
    for (id, label) in items {
        let item = quick_pick_item_button(label, Some(id), true);
        attach_pick(&item, id.clone());
        container.append(&item);
    }
    if scrollable {
        body.append(&ui::popover_scroll(&container, None, 240));
    }
}

fn populate_model_quick_pick_popover(
    body: &gtk4::Box,
    popover: &gtk4::Popover,
    entry_weak: &glib::WeakRef<gtk4::Entry>,
    models: &[ModelOption],
) {
    let items: Vec<(String, String)> = models
        .iter()
        .map(|o| {
            let label = if !o.name.trim().is_empty() && o.name != o.id {
                format!("{} · {}", o.name, o.id)
            } else {
                o.id.clone()
            };
            (o.id.clone(), label)
        })
        .collect();
    populate_quick_pick_popover(body, popover, entry_weak, &items, true);
}

fn populate_thought_quick_pick_popover(
    body: &gtk4::Box,
    popover: &gtk4::Popover,
    entry_weak: &glib::WeakRef<gtk4::Entry>,
    levels: &[ThoughtLevelOption],
) {
    let items: Vec<(String, String)> = levels
        .iter()
        .map(|l| {
            let label = if !l.name.trim().is_empty() && l.name != l.id {
                format!("{} ({})", l.name, l.id)
            } else {
                l.id.clone()
            };
            (l.id.clone(), label)
        })
        .collect();
    populate_quick_pick_popover(body, popover, entry_weak, &items, false);
}

fn quick_pick_item_button(
    label_text: &str,
    tooltip: Option<&str>,
    sensitive: bool,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("flat");
    btn.add_css_class("chat-pop-item");
    btn.set_sensitive(sensitive);
    btn.set_child(Some(&ui::ellipsized_label(
        Some(label_text),
        &[],
        0.0,
        true,
        pango::EllipsizeMode::End,
    )));
    if let Some(tip) = tooltip {
        btn.set_tooltip_text(Some(tip));
    }
    btn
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

fn collect_draft_secrets(draft: &EngineDraft, proxy_toml: &str) -> Vec<String> {
    let mut secrets = Vec::new();
    for line in draft.env_add_text.lines() {
        if let Some((_, value)) = line.split_once('=') {
            let trimmed = value.trim();
            if trimmed.chars().take(6).count() == 6 {
                secrets.push(trimmed.to_owned());
            }
        }
    }
    if let Ok(proxy) = toml::from_str::<anulus_core::config::ProxyConfig>(proxy_toml) {
        for profile in proxy.profiles.values() {
            for value in profile.env.values() {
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

fn save_and_record_fingerprint(
    state: &mut Backend,
    submission: SettingsSubmission,
) -> Result<Choices, SettingsSaveError> {
    let choices = save_settings_submission(state, submission)?;
    if !state.config_path.as_os_str().is_empty() {
        state.config_fingerprint = Some(read_config_fingerprint(&state.config_path));
    }
    Ok(choices)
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
            host.update_full_settings_with_descriptions(
                validated.runtime,
                validated.workspaces,
                validated.engines,
                validated.profiles,
                validated.profile_descriptions,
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
    dialog: glib::WeakRef<adw::PreferencesDialog>,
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
        Self::open_full_with_host_and_extras(
            parent,
            worker,
            home,
            config_path,
            settings,
            workspaces,
            engines,
            profiles,
            ProfileDescriptions::new(),
            Vec::new(),
            on_saved,
            auto_discover,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_full_with_host_and_extras(
        parent: &impl IsA<gtk4::Widget>,
        worker: Worker,
        home: PathBuf,
        config_path: PathBuf,
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        profiles: Profiles,
        profile_descriptions: ProfileDescriptions,
        engine_catalog: Vec<EngineCatalogEntry>,
        on_saved: impl Fn(Choices) + 'static,
        auto_discover: bool,
    ) -> Self {
        let save_worker = worker.clone();
        let on_save: SaveCallback = Box::new(move |submission, done| {
            save_worker.call::<Result<Choices, SettingsSaveError>>(
                move |state| save_and_record_fingerprint(state, submission),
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
            profile_descriptions,
            engine_catalog,
            config_path,
            fingerprint,
            reloaded_choices: None,
            reload_error: None,
            federation_peers: Vec::new(),
            paired_clients: Vec::new(),
        };
        let (controller, dialog) = present_dialog(
            parent,
            worker,
            home,
            snapshot,
            SettingsTab::General,
            on_save,
            Box::new(on_saved),
            None,
            None,
            auto_discover,
        )
        .expect("settings dialog should present");
        Self { controller, dialog }
    }

    pub(crate) fn controller(&self) -> Option<Rc<SettingsController>> {
        self.controller.upgrade()
    }

    pub(crate) fn window(&self) -> Option<adw::PreferencesDialog> {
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
        self.external_banner.is_revealed()
    }

    pub(crate) fn confirm_active(&self) -> bool {
        self.confirm.is_active()
    }

    pub(crate) fn skip_auto_verify_active(&self) -> bool {
        self.skip_auto_verify.is_active()
    }

    pub(crate) fn remote_peers_group_visible(&self) -> bool {
        self.remote_peers_group.is_visible()
    }

    pub(crate) fn remote_peers_list(&self) -> &gtk4::ListBox {
        &self.remote_peers_list
    }

    pub(crate) fn remote_peers_snapshot(&self) -> Vec<PeerConnectionStatus> {
        self.remote_peers.borrow().clone()
    }

    pub(crate) fn pairing_group_visible(&self) -> bool {
        self.pairing_group.is_visible()
    }

    pub(crate) fn pairing_error_visible(&self) -> bool {
        self.pairing_error_label.is_visible()
    }

    pub(crate) fn pairing_error_text(&self) -> String {
        self.pairing_error_label.text().into()
    }

    pub(crate) fn pairing_bundle_visible(&self) -> bool {
        self.pairing_bundle_box.is_visible()
    }

    pub(crate) fn pairing_bundle_token(&self) -> Option<String> {
        self.pairing_bundle
            .borrow()
            .as_ref()
            .map(|b| b.token.clone())
    }

    pub(crate) fn pairing_bundle_client_id(&self) -> Option<String> {
        self.pairing_bundle
            .borrow()
            .as_ref()
            .map(|b| b.client_id.clone())
    }

    pub(crate) fn set_pairing_label(&self, value: &str) {
        self.pairing_label_entry.set_text(value);
    }

    pub(crate) fn click_pairing_create(&self) {
        self.pairing_create_btn.emit_clicked();
    }

    pub(crate) fn pairing_clients_snapshot(&self) -> Vec<PairedClientInfo> {
        self.pairing_clients.borrow().clone()
    }

    pub(crate) fn pairing_clients_list(&self) -> &gtk4::ListBox {
        &self.pairing_clients_list
    }

    pub(crate) fn trigger_revoke_client(self: &Rc<Self>, client_id: String) {
        self.revoke_paired_client(client_id);
    }

    pub(crate) fn set_skip_auto_verify_active(&self, active: bool) {
        self.skip_auto_verify.set_active(active);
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

    pub(crate) fn catalog_group_visible(&self) -> bool {
        self.catalog_group.is_visible()
    }

    pub(crate) fn catalog_summary_text(&self) -> String {
        self.catalog_summary_label.text().into()
    }

    pub(crate) fn catalog_is_expanded(&self) -> bool {
        self.catalog_body_box.is_visible()
    }

    pub(crate) fn catalog_probe_sensitive(&self) -> bool {
        self.catalog_probe_btn.is_sensitive()
    }

    pub(crate) fn is_probing_selected_catalog(&self) -> bool {
        self.selected_key
            .get()
            .is_some_and(|key| self.probing_drafts.borrow().contains(&key))
    }

    pub(crate) fn catalog_error_visible(&self) -> bool {
        self.catalog_error_box.is_visible()
    }

    pub(crate) fn catalog_error_text(&self) -> String {
        self.catalog_error_label.text().into()
    }

    pub(crate) fn catalog_error_tooltip(&self) -> Option<String> {
        self.catalog_error_label.tooltip_text().map(Into::into)
    }

    pub(crate) fn catalog_body_widget(&self) -> &gtk4::Box {
        &self.catalog_body_box
    }

    pub(crate) fn catalog_entry_for(&self, engine_id: &str) -> Option<EngineCatalogEntry> {
        self.catalog_by_engine.borrow().get(engine_id).cloned()
    }

    pub(crate) fn route_detail_widget(&self) -> &gtk4::Box {
        &self.route_detail_box
    }

    pub(crate) fn route_exec_list_widget(&self) -> &gtk4::ListBox {
        &self.route_exec_list
    }

    pub(crate) fn route_verify_list_widget(&self) -> &gtk4::ListBox {
        &self.route_verify_list
    }

    pub(crate) fn conn_probe_state_for_selected(&self) -> ConnectionProbeState {
        self.selected_key
            .get()
            .and_then(|key| self.conn_probe_states.borrow().get(&key).cloned())
            .unwrap_or(ConnectionProbeState::Idle)
    }

    pub(crate) fn conn_result_visible(&self) -> bool {
        self.conn_result_box.is_visible()
    }

    pub(crate) fn conn_result_is_ok(&self) -> bool {
        self.conn_result_box.has_css_class("conn-ok")
    }

    pub(crate) fn conn_cancel_visible(&self) -> bool {
        self.conn_cancel_btn.is_visible()
    }
}
