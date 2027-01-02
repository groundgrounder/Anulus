use crate::{
    Options,
    chat::{ChatSessionCallbacks, ChatSessionInit, RetryTarget},
    editor::{Editor, EditorCallbacks, EditorContextTarget},
    i18n::{self, Key, text},
    location::Location,
    prefs::UiPrefsStore,
    sidebar,
    stage::SessionStage,
    tray::{GtkSleepInhibitor, SleepInhibitor, TrayCallbacks, TrayController},
    ui, views,
    worker::{
        Choices, InitConfigError, Outcome, OverviewPollUpdate, StartupOutcome, Worker,
        sanitize_credentials_in_error,
    },
};
use anulus_core::{
    AccessMode, AnulusHost, FederationOverview, HistorySessionStatus, HostOverview,
    ProtocolPermissionMode, ProtocolSessionOverview, Role, SessionHistoryEntry, SessionOverview,
    UndeliveredReceipt, WorkspaceOverview,
    agent::{PermissionMode, SessionControls, SessionState},
    config::ProxyOverride,
    orchestrator::{HostError, SessionRequest},
    parse_peer_session_id,
    routing::StackCandidate,
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

type RestartPollHooks = (Rc<dyn Fn() -> bool>, Rc<dyn Fn(Option<glib::SourceId>)>);

#[derive(Clone, Debug, Eq, PartialEq)]
struct MiddleHeaderState {
    title: String,
    subtitle: String,
    tooltip: Option<String>,
    parent_visible: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TreeFingerprint {
    hash: u64,
    workspace_count: usize,
    batch_count: usize,
    pending_count: usize,
    receipt_count: usize,
    session_count: usize,
}

fn compute_tree_fingerprint(
    overview: &HostOverview,
    federation: &FederationOverview,
    active: Option<&str>,
    collapsed: &BTreeSet<String>,
) -> TreeFingerprint {
    let mut hasher = DefaultHasher::new();
    active.hash(&mut hasher);
    collapsed.len().hash(&mut hasher);
    for id in collapsed {
        id.hash(&mut hasher);
    }
    federation.peers.len().hash(&mut hasher);
    for peer in &federation.peers {
        peer.peer_id.hash(&mut hasher);
        std::mem::discriminant(&peer.transport).hash(&mut hasher);
        peer.target.hash(&mut hasher);
        peer.online.hash(&mut hasher);
        peer.active_sessions.hash(&mut hasher);
    }
    federation.session_peers.len().hash(&mut hasher);
    for (session_id, peer_id) in &federation.session_peers {
        session_id.hash(&mut hasher);
        peer_id.hash(&mut hasher);
    }
    federation.remote_only_workspaces.len().hash(&mut hasher);
    for (ws_id, peer_id) in &federation.remote_only_workspaces {
        ws_id.hash(&mut hasher);
        peer_id.hash(&mut hasher);
    }
    federation.workspace_online_peers.len().hash(&mut hasher);
    for (ws_id, peers) in &federation.workspace_online_peers {
        ws_id.hash(&mut hasher);
        peers.hash(&mut hasher);
    }
    for ws in &overview.workspaces {
        ws.id.hash(&mut hasher);
        ws.path.hash(&mut hasher);
        std::mem::discriminant(&ws.role).hash(&mut hasher);
        ws.parent.hash(&mut hasher);
    }
    for batch in &overview.batches {
        batch.batch_id.hash(&mut hasher);
        batch.parent_session_id.hash(&mut hasher);
        batch.workspace.hash(&mut hasher);
        batch.task_id.hash(&mut hasher);
        batch.completed.hash(&mut hasher);
        batch.total.hash(&mut hasher);
    }
    for pending in &overview.pending_dispatches {
        pending.job_id.hash(&mut hasher);
        pending.task_id.hash(&mut hasher);
        pending.target.hash(&mut hasher);
        std::mem::discriminant(&pending.role).hash(&mut hasher);
        pending.parent_session_id.hash(&mut hasher);
    }
    for receipt in &overview.undelivered_receipts {
        receipt.receipt_id.hash(&mut hasher);
        receipt.workspace.hash(&mut hasher);
        receipt.caller_session_id.hash(&mut hasher);
        receipt.job_id.hash(&mut hasher);
        receipt.batch_id.hash(&mut hasher);
        std::mem::discriminant(&receipt.role).hash(&mut hasher);
        receipt.task_id.hash(&mut hasher);
        receipt.brief_version.is_some().hash(&mut hasher);
        if let Some(version) = receipt.brief_version {
            struct HashFmt<'a>(&'a mut DefaultHasher);
            impl std::fmt::Write for HashFmt<'_> {
                fn write_str(&mut self, s: &str) -> std::fmt::Result {
                    self.0.write(s.as_bytes());
                    Ok(())
                }
            }
            use std::fmt::Write;
            let _ = write!(HashFmt(&mut hasher), "{version}");
        }
        receipt.status.hash(&mut hasher);
        std::mem::discriminant(&receipt.reason_code).hash(&mut hasher);
        receipt.engine.hash(&mut hasher);
        receipt.model.hash(&mut hasher);
        receipt.report_path.hash(&mut hasher);
        receipt.artifact_version.hash(&mut hasher);
        receipt.execution_cwd.hash(&mut hasher);
        receipt.summary.hash(&mut hasher);
    }
    for session in &overview.sessions {
        session.session_id.hash(&mut hasher);
        session.label.hash(&mut hasher);
        session.title.hash(&mut hasher);
        session.brief_version.hash(&mut hasher);
        std::mem::discriminant(&session.role).hash(&mut hasher);
        session.workspace.hash(&mut hasher);
        session.engine.hash(&mut hasher);
        session.handoff_origin.hash(&mut hasher);
        session.batch_id.hash(&mut hasher);
        session.parent_session_id.hash(&mut hasher);
        std::mem::discriminant(&session.protocol.access_mode).hash(&mut hasher);
        let state = sidebar::session_state(session);
        std::mem::discriminant(&state.0).hash(&mut hasher);
        state.1.hash(&mut hasher);
        session.protocol.pending_inbox_count.hash(&mut hasher);
    }
    TreeFingerprint {
        hash: hasher.finish(),
        workspace_count: overview.workspaces.len(),
        batch_count: overview.batches.len(),
        pending_count: overview.pending_dispatches.len(),
        receipt_count: overview.undelivered_receipts.len(),
        session_count: overview.sessions.len(),
    }
}

const RESTART_POLL_INTERVAL: Duration = Duration::from_millis(40);
const RESTART_TIMEOUT: Duration = Duration::from_secs(8);
const REFRESH_INTERVAL_ACTIVE: Duration = Duration::from_millis(325);
const REFRESH_INTERVAL_UNFOCUSED: Duration = Duration::from_millis(1500);
const REFRESH_INTERVAL_HIDDEN: Duration = Duration::from_millis(2500);

pub(crate) fn refresh_interval_for_state(
    visible: bool,
    hidden_to_tray: bool,
    active: bool,
) -> Duration {
    if hidden_to_tray || !visible {
        REFRESH_INTERVAL_HIDDEN
    } else if active {
        REFRESH_INTERVAL_ACTIVE
    } else {
        REFRESH_INTERVAL_UNFOCUSED
    }
}

pub(crate) fn should_hide_on_close(isolated_test: bool, tray_host_available: bool) -> bool {
    !isolated_test && tray_host_available
}

pub(crate) fn active_running_session_count(overview: &HostOverview) -> usize {
    let busy = overview
        .sessions
        .iter()
        .filter(|session| {
            let proto = &session.protocol;
            if proto.exit.is_some() || proto.state == SessionState::Exited {
                return false;
            }
            match proto.state {
                SessionState::Starting
                | SessionState::Handshaking
                | SessionState::Opening
                | SessionState::Running
                | SessionState::AwaitingApproval
                | SessionState::Cancelling => true,
                SessionState::Ready | SessionState::Closing | SessionState::Exited => {
                    !proto.queued_user_turns.is_empty() || proto.pending_inbox_count > 0
                }
            }
        })
        .count();
    if busy > 0 {
        return busy;
    }
    if !overview.pending_dispatches.is_empty() || !overview.locks.is_empty() {
        return 1;
    }
    0
}

#[derive(Clone)]
struct SessionLaunchMeta {
    profile: String,
    proxy_override: ProxyOverride,
    permission_mode: Option<ProtocolPermissionMode>,
}

enum RestartPrep {
    Resume(Box<SessionHistoryEntry>),
    Reopen,
    Rejected(Key),
}

#[derive(Clone)]
struct RestartRequestSpec {
    role: Role,
    workspace: String,
    profile: String,
    engine: String,
    model: Option<String>,
    thought_level: Option<String>,
    proxy_override: ProxyOverride,
    label: Option<String>,
    permission_mode: Option<ProtocolPermissionMode>,
}

impl RestartRequestSpec {
    fn build_request(&self) -> SessionRequest {
        let model = nonblank_owned(self.model.as_deref());
        let thought_level = nonblank_owned(self.thought_level.as_deref());
        let mut request =
            SessionRequest::new(self.role, self.workspace.clone(), self.profile.clone());
        request.label = self.label.clone();
        request.model_override = model.clone();
        request.proxy_override = self.proxy_override.clone();
        request.permission_mode = self.permission_mode;
        request.stack_override.push(StackCandidate {
            engine: self.engine.clone(),
            model,
            model_family: None,
            thought_level,
        });
        request
    }
}

fn nonblank_owned(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn initiate_close_for_resume(host: &AnulusHost, session_id: &str) -> Result<bool, HostError> {
    let Some(protocol) = host.session_protocol(session_id) else {
        return Ok(true);
    };
    if protocol.state == SessionState::Exited || protocol.exit.is_some() {
        return Ok(true);
    }
    match host.kill_session(session_id) {
        Ok(()) => Ok(false),
        Err(HostError::Invalid(ref msg)) if msg == "unknown live session" => Ok(true),
        Err(error) => Err(error),
    }
}

fn is_session_exited_for_resume(host: &AnulusHost, session_id: &str) -> bool {
    match host.session_protocol(session_id) {
        None => true,
        Some(current) => current.state == SessionState::Exited || current.exit.is_some(),
    }
}

type SharedOnceCallback<T> = Rc<RefCell<Option<Box<dyn FnOnce(T)>>>>;

fn invoke_once<T>(slot: &SharedOnceCallback<T>, value: T) {
    if let Some(cb) = slot.borrow_mut().take() {
        cb(value);
    }
}

pub(crate) fn close_for_resume_async(
    worker: &Worker,
    session_id: String,
    timeout: Duration,
    should_continue: Rc<dyn Fn() -> bool>,
    register_timer: Rc<dyn Fn(Option<glib::SourceId>)>,
    on_done: impl FnOnce(Outcome<()>) + 'static,
) {
    let deadline = Instant::now() + timeout;
    let on_done: SharedOnceCallback<Outcome<()>> = Rc::new(RefCell::new(Some(Box::new(on_done))));
    let next_worker = worker.clone();
    let init_id = session_id.clone();
    worker.call::<Outcome<bool>>(
        move |state| {
            let host = state.host()?;
            initiate_close_for_resume(host, &init_id).map_err(|error| state.error(error))
        },
        move |result| {
            if !should_continue() {
                return;
            }
            match result {
                Ok(true) => invoke_once(&on_done, Ok(())),
                Err(error) => invoke_once(&on_done, Err(error)),
                Ok(false) => schedule_close_poll(
                    next_worker,
                    session_id,
                    deadline,
                    should_continue,
                    register_timer,
                    on_done,
                ),
            }
        },
    );
}

fn schedule_close_poll(
    worker: Worker,
    session_id: String,
    deadline: Instant,
    should_continue: Rc<dyn Fn() -> bool>,
    register_timer: Rc<dyn Fn(Option<glib::SourceId>)>,
    on_done: SharedOnceCallback<Outcome<()>>,
) {
    let register_for_cb = register_timer.clone();
    let source = glib::timeout_add_local_once(RESTART_POLL_INTERVAL, move || {
        register_for_cb(None);
        if !should_continue() {
            return;
        }
        let poll_id = session_id.clone();
        let next_worker = worker.clone();
        worker.call::<Outcome<bool>>(
            move |state| {
                let host = state.host()?;
                if is_session_exited_for_resume(host, &poll_id) {
                    Ok(true)
                } else if Instant::now() >= deadline {
                    Err(state.error(HostError::Operation("Timeout".to_owned())))
                } else {
                    Ok(false)
                }
            },
            move |result| {
                if !should_continue() {
                    return;
                }
                match result {
                    Ok(true) => invoke_once(&on_done, Ok(())),
                    Err(error) => invoke_once(&on_done, Err(error)),
                    Ok(false) => schedule_close_poll(
                        next_worker,
                        session_id,
                        deadline,
                        should_continue,
                        register_for_cb,
                        on_done,
                    ),
                }
            },
        );
    });
    register_timer(Some(source));
}

enum ResumeAttempt {
    Resumed(String),
    StillRunning(String),
    Failed(String),
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resume_after_exit_async(
    worker: &Worker,
    session_id: String,
    build_request: std::sync::Arc<dyn Fn() -> SessionRequest + Send + Sync>,
    timeout: Duration,
    refresh_proxy: bool,
    should_continue: Rc<dyn Fn() -> bool>,
    register_timer: Rc<dyn Fn(Option<glib::SourceId>)>,
    on_done: impl FnOnce(Outcome<String>) + 'static,
) {
    let deadline = Instant::now() + timeout;
    let on_done: SharedOnceCallback<Outcome<String>> =
        Rc::new(RefCell::new(Some(Box::new(on_done))));
    attempt_resume_once(
        worker.clone(),
        session_id,
        build_request,
        deadline,
        refresh_proxy,
        should_continue,
        register_timer,
        on_done,
    );
}

#[allow(clippy::too_many_arguments)]
fn attempt_resume_once(
    worker: Worker,
    session_id: String,
    build_request: std::sync::Arc<dyn Fn() -> SessionRequest + Send + Sync>,
    deadline: Instant,
    refresh_proxy: bool,
    should_continue: Rc<dyn Fn() -> bool>,
    register_timer: Rc<dyn Fn(Option<glib::SourceId>)>,
    on_done: SharedOnceCallback<Outcome<String>>,
) {
    let next_worker = worker.clone();
    let req_builder = build_request.clone();
    let sid = session_id.clone();
    worker.call::<ResumeAttempt>(
        move |state| {
            if refresh_proxy && let Err(error) = state.refresh_inherited_proxy_env() {
                return ResumeAttempt::Failed(error);
            }
            let host = match state.host() {
                Ok(host) => host,
                Err(error) => return ResumeAttempt::Failed(error),
            };
            match host.resume_history_session(&sid, req_builder()) {
                Ok(id) => ResumeAttempt::Resumed(id),
                Err(HostError::Invalid(ref msg)) if msg == "history session is already running" => {
                    ResumeAttempt::StillRunning(state.error(HostError::Invalid(msg.clone())))
                }
                Err(error) => ResumeAttempt::Failed(state.error(error)),
            }
        },
        move |attempt| {
            if !should_continue() {
                return;
            }
            match attempt {
                ResumeAttempt::Resumed(id) => invoke_once(&on_done, Ok(id)),
                ResumeAttempt::Failed(error) => invoke_once(&on_done, Err(error)),
                ResumeAttempt::StillRunning(error) => {
                    if Instant::now() >= deadline {
                        invoke_once(&on_done, Err(error));
                        return;
                    }
                    let register_for_cb = register_timer.clone();
                    let source = glib::timeout_add_local_once(RESTART_POLL_INTERVAL, move || {
                        register_for_cb(None);
                        if !should_continue() {
                            return;
                        }
                        attempt_resume_once(
                            next_worker,
                            session_id,
                            build_request,
                            deadline,
                            false,
                            should_continue,
                            register_for_cb,
                            on_done,
                        );
                    });
                    register_timer(Some(source));
                }
            }
        },
    );
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WindowShortcut {
    OpenSettings,
    SaveFile,
    ToggleLeftSidebar,
    ToggleRightSidebar,
    ReloadConfig,
}

/// Maps main-window keyboard shortcuts (without interfering with `Ctrl+Q` or `Ctrl+Alt+1..5`).
pub(crate) fn window_shortcut(key: gdk::Key, state: gdk::ModifierType) -> Option<WindowShortcut> {
    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = state.contains(gdk::ModifierType::ALT_MASK);
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    let super_key = state.contains(gdk::ModifierType::SUPER_MASK);
    if super_key || shift || !ctrl {
        return None;
    }
    if !alt {
        return match key {
            gdk::Key::comma => Some(WindowShortcut::OpenSettings),
            gdk::Key::s | gdk::Key::S => Some(WindowShortcut::SaveFile),
            gdk::Key::r | gdk::Key::R => Some(WindowShortcut::ReloadConfig),
            _ => None,
        };
    }
    match key {
        gdk::Key::s | gdk::Key::S => Some(WindowShortcut::ToggleLeftSidebar),
        gdk::Key::i | gdk::Key::I => Some(WindowShortcut::ToggleRightSidebar),
        _ => None,
    }
}

pub struct Window {
    pub widget: adw::ApplicationWindow,
    pub worker: Worker,
    pub tree: gtk4::Box,
    pub active: RefCell<Option<String>>,
    pub expanded: RefCell<BTreeSet<(String, String)>>,
    pub collapsed_workspaces: RefCell<BTreeSet<String>>,
    pub ui_prefs: Rc<UiPrefsStore>,
    federation: RefCell<FederationOverview>,
    peer_offline_strip: gtk4::Box,
    peer_offline_label: gtk4::Label,
    left: adw::OverlaySplitView,
    right: adw::OverlaySplitView,
    start_controls: gtk4::WindowControls,
    end_controls: gtk4::WindowControls,
    left_start_controls_slot: gtk4::Box,
    middle_start_controls_slot: gtk4::Box,
    middle_end_controls_slot: gtk4::Box,
    user_left_visible: Cell<bool>,
    user_right_visible: Cell<bool>,
    breakpoint_left_narrow: Cell<bool>,
    breakpoint_right_narrow: Cell<bool>,
    applying_layout: Cell<bool>,
    stage: SessionStage,
    editor: Rc<Editor>,
    middle_title: adw::WindowTitle,
    parent: gtk4::Button,
    diagnostics: gtk4::Button,
    toast: adw::ToastOverlay,
    overview: RefCell<Option<HostOverview>>,
    transient_preview: RefCell<Option<SessionOverview>>,
    last_overview_revision: Cell<Option<u64>>,
    choices: RefCell<Option<Choices>>,
    launch_meta: RefCell<BTreeMap<String, SessionLaunchMeta>>,
    restarting_sessions: RefCell<BTreeSet<String>>,
    restart_gen_seq: Cell<u64>,
    restart_generations: RefCell<BTreeMap<String, u64>>,
    restart_timers: RefCell<BTreeMap<String, glib::SourceId>>,
    resumed_sessions: RefCell<BTreeSet<String>>,
    active_history_popover: RefCell<Option<gtk4::Popover>>,
    active_history_workspace: RefCell<Option<String>>,
    active_session_context_popover: RefCell<Option<gtk4::PopoverMenu>>,
    active_session_context_session: RefCell<Option<String>>,
    active_workspace_context_popover: RefCell<Option<gtk4::PopoverMenu>>,
    active_workspace_context_workspace: RefCell<Option<String>>,
    middle_header_cache: RefCell<Option<MiddleHeaderState>>,
    settings_dialog: RefCell<Option<glib::WeakRef<adw::PreferencesDialog>>>,
    settings_controller: RefCell<Option<std::rc::Weak<crate::settings::SettingsController>>>,
    settings_opening: Cell<bool>,
    stats_window: RefCell<Option<crate::stats::StatsWindowRef>>,
    history_request_gen: Cell<u64>,
    history_request_in_flight: Cell<bool>,
    deferred_tree_render: Cell<bool>,
    active_toast: RefCell<Option<adw::Toast>>,
    tree_state: RefCell<Option<TreeFingerprint>>,
    selecting: RefCell<Option<String>>,
    refreshing: Cell<bool>,
    refresh_pending: Cell<bool>,
    refresh_generation: Cell<u64>,
    config_reload_gen: Cell<u64>,
    refresh_source: RefCell<Option<glib::SourceId>>,
    refresh_enabled: Cell<bool>,
    refresh_interval: Cell<Option<Duration>>,
    closing: Cell<bool>,
    single_instance: bool,
    #[cfg(any(test, feature = "automation"))]
    isolated_test: bool,
    #[cfg(any(test, feature = "automation"))]
    allow_hide_in_test: Cell<bool>,
    tray_host_available: Cell<bool>,
    hidden_to_tray: Cell<bool>,
    hold_guard: RefCell<Option<gio::ApplicationHoldGuard>>,
    tray: RefCell<Option<Rc<TrayController>>>,
    sleep_inhibitor: RefCell<Box<dyn SleepInhibitor>>,
    sleep_inhibit_active: Cell<bool>,
    active_running_count: Cell<usize>,
    config_path: RefCell<PathBuf>,
    home: PathBuf,
}

impl Window {
    pub fn new(app: &adw::Application, options: Options) -> Rc<Self> {
        let theme = adw::StyleManager::default();
        theme.set_color_scheme(options.color);
        let css = gtk4::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        crate::palette::sync_high_contrast_css(theme.is_high_contrast());

        let widget = adw::ApplicationWindow::builder()
            .application(app)
            .title(text(Key::AppTitle))
            .default_width(1280)
            .default_height(800)
            .build();
        let worker = Worker::new();
        let toast = adw::ToastOverlay::new();
        widget.set_content(Some(&toast));

        let ui_prefs = Rc::new(UiPrefsStore::open_for_home(&options.home));
        let layout_prefs = ui_prefs.layout_prefs();
        let user_left_visible = layout_prefs.left_visible.unwrap_or(true);
        let user_right_visible = layout_prefs.right_visible.unwrap_or(true);
        let initial_left_width = layout_prefs
            .left_width
            .map(f64::from)
            .unwrap_or(crate::prefs::DEFAULT_LEFT_SIDEBAR_WIDTH);
        let initial_right_width = layout_prefs
            .right_width
            .map(f64::from)
            .unwrap_or(crate::prefs::DEFAULT_RIGHT_SIDEBAR_WIDTH);

        let left = adw::OverlaySplitView::new();
        let right = adw::OverlaySplitView::new();
        right.set_sidebar_position(gtk4::PackType::End);
        left.set_content(Some(&right));
        toast.set_child(Some(&left));

        // Left pane: per-column WindowHandle header with icon actions and workspace tree.
        let left_pane = adw::ToolbarView::new();
        left_pane.add_css_class("workspaces-pane");
        let left_header = ui::PaneHeader::new(false, None);
        let settings = icon_button("preferences-system-symbolic", Key::SettingsTitle);
        let stats = icon_button("view-grid-symbolic", Key::StatsTitle);
        let diagnostics = icon_button("dialog-warning-symbolic", Key::DiagnosticsTitle);
        diagnostics.add_css_class("warning-icon");
        diagnostics.set_visible(false);
        left_header.append_start(&settings);
        left_header.append_start(&stats);
        left_header.append_start(&diagnostics);
        let left_collapse = toggle(&left, "sidebar-show-symbolic", Key::WorkspaceTitle);
        left_header.append_end(&left_collapse);
        let left_start_controls_slot = left_header.start_controls_slot.clone();
        left_pane.add_top_bar(&left_header.widget);

        let peer_offline_strip = ui::hbox(6, &["peer-offline-strip"]);
        peer_offline_strip.set_visible(false);
        let peer_offline_dot = ui::hbox(0, &["peer-offline-dot"]);
        peer_offline_dot.set_valign(gtk4::Align::Center);
        let peer_offline_label = ui::ellipsized_label(
            None,
            &["peer-offline-label", "dim-label"],
            0.0,
            true,
            pango::EllipsizeMode::End,
        );
        let peer_offline_settings = icon_button("preferences-system-symbolic", Key::SettingsTitle);
        if let Some(icon) = peer_offline_settings.child().and_downcast::<gtk4::Image>() {
            icon.set_pixel_size(13);
        }
        peer_offline_settings.add_css_class("peer-offline-settings-btn");
        peer_offline_settings.set_valign(gtk4::Align::Center);
        peer_offline_strip.append(&peer_offline_dot);
        peer_offline_strip.append(&peer_offline_label);
        peer_offline_strip.append(&peer_offline_settings);

        let tree = ui::vbox(6, &["workspace-tree"]);
        let left_body = ui::vbox(0, &[]);
        left_body.append(&scroll(&tree));
        left_body.append(&peer_offline_strip);
        left_pane.set_content(Some(&left_body));

        // Right pane: Editor with integrated WindowHandle header and collapse button.
        let right_collapse = toggle(&right, "sidebar-show-right-symbolic", Key::FilesTitle);
        let editor = Editor::new(&worker, &widget, &right_collapse);
        editor.set_home(options.home.clone());

        {
            let prefs = ui_prefs.clone();
            split_pane(
                &left,
                &left_pane,
                gtk4::Align::End,
                initial_left_width,
                user_left_visible,
                1.0,
                move |w| prefs.set_left_sidebar_width(w),
            );
        }
        {
            let prefs = ui_prefs.clone();
            split_pane(
                &right,
                &editor.widget,
                gtk4::Align::Start,
                initial_right_width,
                user_right_visible,
                -1.0,
                move |w| prefs.set_right_sidebar_width(w),
            );
        }

        // Middle pane: WindowHandle header + SessionStage container.
        let middle_pane = adw::ToolbarView::new();
        middle_pane.add_css_class("chat-pane");
        let middle_title = adw::WindowTitle::new(text(Key::AppTitle), "");
        let middle_header = ui::PaneHeader::new(false, Some(middle_title.upcast_ref()));

        let middle_left_expand = toggle(&left, "sidebar-show-symbolic", Key::WorkspaceTitle);
        left.bind_property("show-sidebar", &middle_left_expand, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        middle_header.append_start(&middle_left_expand);

        let middle_right_expand = toggle(&right, "sidebar-show-right-symbolic", Key::FilesTitle);
        right
            .bind_property("show-sidebar", &middle_right_expand, "visible")
            .invert_boolean()
            .sync_create()
            .build();

        let parent = icon_text_button("go-previous-symbolic", Key::ReturnBtn);
        parent.add_css_class("header-action");
        parent.set_visible(false);

        // Visual order on end side: [返回上级] [展开右栏(折叠时)] [窗口控制(折叠时)]
        middle_header.append_end(&parent);
        middle_header.append_end(&middle_right_expand);
        let middle_start_controls_slot = middle_header.start_controls_slot.clone();
        let middle_end_controls_slot = middle_header.end_controls_slot.clone();
        middle_pane.add_top_bar(&middle_header.widget);

        // Single window-level pair of WindowControls dynamically relocated across visible panes.
        let start_controls = gtk4::WindowControls::new(gtk4::PackType::Start);
        let end_controls = gtk4::WindowControls::new(gtk4::PackType::End);

        let stage = SessionStage::new();
        middle_pane.set_content(Some(&stage.widget));
        right.set_content(Some(&middle_pane));

        let single_instance = !app.flags().contains(gio::ApplicationFlags::NON_UNIQUE);
        #[cfg(any(test, feature = "automation"))]
        let isolated_test = crate::is_isolated_test_env();
        #[cfg(any(test, feature = "automation"))]
        let allow_hide_in_test =
            std::env::var("ANULUS_GTK_TEST_ALLOW_HIDE_ON_CLOSE").as_deref() == Ok("1");
        let sleep_inhibitor: Box<dyn SleepInhibitor> =
            Box::new(GtkSleepInhibitor::new(app, &widget));

        let window = Rc::new(Self {
            widget,
            worker,
            tree,
            active: RefCell::new(None),
            expanded: RefCell::new(BTreeSet::new()),
            collapsed_workspaces: RefCell::new(BTreeSet::new()),
            ui_prefs,
            federation: RefCell::new(FederationOverview::default()),
            peer_offline_strip,
            peer_offline_label,
            left,
            right,
            start_controls,
            end_controls,
            left_start_controls_slot,
            middle_start_controls_slot,
            middle_end_controls_slot,
            user_left_visible: Cell::new(user_left_visible),
            user_right_visible: Cell::new(user_right_visible),
            breakpoint_left_narrow: Cell::new(false),
            breakpoint_right_narrow: Cell::new(false),
            applying_layout: Cell::new(false),
            stage,
            editor,
            middle_title,
            parent,
            diagnostics,
            toast,
            overview: RefCell::new(None),
            transient_preview: RefCell::new(None),
            last_overview_revision: Cell::new(None),
            choices: RefCell::new(None),
            launch_meta: RefCell::new(BTreeMap::new()),
            restarting_sessions: RefCell::new(BTreeSet::new()),
            restart_gen_seq: Cell::new(0),
            restart_generations: RefCell::new(BTreeMap::new()),
            restart_timers: RefCell::new(BTreeMap::new()),
            resumed_sessions: RefCell::new(BTreeSet::new()),
            active_history_popover: RefCell::new(None),
            active_history_workspace: RefCell::new(None),
            active_session_context_popover: RefCell::new(None),
            active_session_context_session: RefCell::new(None),
            active_workspace_context_popover: RefCell::new(None),
            active_workspace_context_workspace: RefCell::new(None),
            middle_header_cache: RefCell::new(None),
            settings_dialog: RefCell::new(None),
            settings_controller: RefCell::new(None),
            settings_opening: Cell::new(false),
            stats_window: RefCell::new(None),
            history_request_gen: Cell::new(0),
            history_request_in_flight: Cell::new(false),
            deferred_tree_render: Cell::new(false),
            active_toast: RefCell::new(None),
            tree_state: RefCell::new(None),
            selecting: RefCell::new(None),
            refreshing: Cell::new(false),
            refresh_pending: Cell::new(false),
            refresh_generation: Cell::new(0),
            config_reload_gen: Cell::new(0),
            refresh_source: RefCell::new(None),
            refresh_enabled: Cell::new(false),
            refresh_interval: Cell::new(None),
            closing: Cell::new(false),
            single_instance,
            #[cfg(any(test, feature = "automation"))]
            isolated_test,
            #[cfg(any(test, feature = "automation"))]
            allow_hide_in_test: Cell::new(allow_hide_in_test),
            tray_host_available: Cell::new(false),
            hidden_to_tray: Cell::new(false),
            hold_guard: RefCell::new(None),
            tray: RefCell::new(None),
            sleep_inhibitor: RefCell::new(sleep_inhibitor),
            sleep_inhibit_active: Cell::new(false),
            active_running_count: Cell::new(0),
            config_path: RefCell::new(options.config.clone()),
            home: options.home.clone(),
        });
        window.editor.set_callbacks(EditorCallbacks {
            can_insert_path: Rc::new(glib::clone!(
                #[weak]
                window,
                #[upgrade_or]
                false,
                move || window.can_insert_path_into_active_session()
            )),
            on_insert_path: Rc::new(glib::clone!(
                #[weak]
                window,
                #[upgrade_or]
                false,
                move |path| window.insert_path_into_active_session(&path)
            )),
            on_toast: Rc::new(glib::clone!(
                #[weak]
                window,
                move |key| window.notice(key)
            )),
        });
        settings.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| views::settings(&window)
        ));
        peer_offline_settings.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| views::settings(&window)
        ));
        stats.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| views::stats(&window)
        ));
        window.sync_window_controls();
        window.install_layout_and_breakpoints();
        window.attach(app);
        theme.connect_dark_notify(glib::clone!(
            #[weak]
            window,
            move |_| {
                window.apply_theme_all();
            }
        ));
        theme.connect_accent_color_rgba_notify(glib::clone!(
            #[weak]
            window,
            move |_| {
                window.apply_theme_all();
            }
        ));
        theme.connect_high_contrast_notify(glib::clone!(
            #[weak]
            window,
            move |mgr| {
                crate::palette::sync_high_contrast_css(mgr.is_high_contrast());
                window.apply_theme_all();
            }
        ));
        window.widget.connect_is_active_notify(glib::clone!(
            #[weak]
            window,
            move |widget| {
                if window.closing.get() {
                    return;
                }
                window.sync_refresh_timer();
                if widget.is_visible()
                    && !window.hidden_to_tray.get()
                    && widget.is_active()
                    && window.refresh_enabled.get()
                {
                    window.refresh();
                }
            }
        ));
        window.widget.connect_visible_notify(glib::clone!(
            #[weak]
            window,
            move |_| {
                if window.closing.get() {
                    return;
                }
                window.sync_refresh_timer();
            }
        ));
        window.widget.connect_destroy(glib::clone!(
            #[weak]
            window,
            move |_| {
                window.release_sleep_inhibit();
                let tray = window.tray.borrow_mut().take();
                if let Some(tray) = tray {
                    tray.teardown();
                }
                window.hold_guard.borrow_mut().take();
                window.close_settings_dialog();
                window.close_stats_window();
                window.dismiss_session_context_popover();
                window.dismiss_workspace_context_popover();
                window.refresh_enabled.set(false);
                window.refresh_interval.set(None);
                let source = window.refresh_source.borrow_mut().take();
                if let Some(source) = source {
                    source.remove();
                }
                window.cancel_all_restart_waits();
            }
        ));
        window.start_host();
        window
    }

    fn mount_window_controls(
        controls: &gtk4::WindowControls,
        target: &gtk4::Box,
        slots: &[&gtk4::Box],
    ) {
        let target_widget = target.upcast_ref::<gtk4::Widget>();
        let already_in_target = controls
            .parent()
            .is_some_and(|parent| parent == *target_widget);
        if !already_in_target {
            if let Some(old_parent) = controls
                .parent()
                .and_then(|p| p.downcast::<gtk4::Box>().ok())
            {
                old_parent.remove(controls);
            }
            target.append(controls);
        }
        let non_empty = !controls.is_empty();
        for slot in slots {
            let is_target = slot.upcast_ref::<gtk4::Widget>() == target_widget;
            slot.set_visible(is_target && non_empty);
        }
    }

    pub(crate) fn sync_window_controls(&self) {
        let left_docked = self.left.shows_sidebar() && !self.left.is_collapsed();
        let start_target = if left_docked {
            &self.left_start_controls_slot
        } else {
            &self.middle_start_controls_slot
        };
        Self::mount_window_controls(
            &self.start_controls,
            start_target,
            &[
                &self.left_start_controls_slot,
                &self.middle_start_controls_slot,
            ],
        );

        let right_docked = self.right.shows_sidebar() && !self.right.is_collapsed();
        let right_end_slot = self.editor.header_end_controls_slot();
        let end_target = if right_docked {
            right_end_slot
        } else {
            &self.middle_end_controls_slot
        };
        Self::mount_window_controls(
            &self.end_controls,
            end_target,
            &[right_end_slot, &self.middle_end_controls_slot],
        );
    }

    pub(crate) fn apply_breakpoint_layout(&self, right_narrow: bool, left_narrow: bool) {
        self.breakpoint_right_narrow.set(right_narrow);
        self.breakpoint_left_narrow.set(left_narrow);
        self.applying_layout.set(true);

        if right_narrow {
            self.right.set_collapsed(true);
            self.right.set_show_sidebar(false);
        } else {
            self.right.set_collapsed(false);
            self.right.set_show_sidebar(self.user_right_visible.get());
        }

        if left_narrow {
            self.left.set_collapsed(true);
            self.left.set_show_sidebar(false);
        } else {
            self.left.set_collapsed(false);
            self.left.set_show_sidebar(self.user_left_visible.get());
        }

        self.applying_layout.set(false);
        self.sync_window_controls();
    }

    fn install_layout_and_breakpoints(self: &Rc<Self>) {
        self.left.connect_show_sidebar_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |split| {
                if !window.applying_layout.get() && !window.breakpoint_left_narrow.get() {
                    let visible = split.shows_sidebar();
                    window.user_left_visible.set(visible);
                    window.ui_prefs.set_left_sidebar_visible(visible);
                }
                window.sync_window_controls();
            }
        ));
        self.right.connect_show_sidebar_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |split| {
                if !window.applying_layout.get() && !window.breakpoint_right_narrow.get() {
                    let visible = split.shows_sidebar();
                    window.user_right_visible.set(visible);
                    window.ui_prefs.set_right_sidebar_visible(visible);
                }
                window.sync_window_controls();
            }
        ));
        self.left.connect_collapsed_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.sync_window_controls()
        ));
        self.right.connect_collapsed_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.sync_window_controls()
        ));
        self.start_controls.connect_empty_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.sync_window_controls()
        ));
        self.end_controls.connect_empty_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.sync_window_controls()
        ));

        // Breakpoint 1 (medium <= 960sp): auto-collapse right files pane.
        let bp_medium = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            960.0,
            adw::LengthUnit::Sp,
        ));
        bp_medium.connect_apply(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.apply_breakpoint_layout(true, false)
        ));
        bp_medium.connect_unapply(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.apply_breakpoint_layout(false, false)
        ));
        self.widget.add_breakpoint(bp_medium);

        // Breakpoint 2 (narrow <= 720sp): auto-collapse both right and left panes into overlay drawers.
        let bp_narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            720.0,
            adw::LengthUnit::Sp,
        ));
        bp_narrow.connect_apply(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.apply_breakpoint_layout(true, true)
        ));
        bp_narrow.connect_unapply(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.apply_breakpoint_layout(false, false)
        ));
        self.widget.add_breakpoint(bp_narrow);
    }

    pub(crate) fn start_host(self: &Rc<Self>) {
        self.config_reload_gen
            .set(self.config_reload_gen.get().wrapping_add(1));
        let config_path = self.config_path.borrow().clone();
        let home = self.home.clone();
        self.worker.call::<StartupOutcome>(
            move |state| state.start_or_detect_missing(config_path, &home),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |outcome| {
                    if window.closing.get() {
                        return;
                    }
                    window.apply_startup_outcome(outcome);
                }
            ),
        );
    }

    fn apply_startup_outcome(self: &Rc<Self>, outcome: StartupOutcome) {
        match outcome {
            StartupOutcome::Ready(choices) => {
                self.finish_host_start(choices);
            }
            StartupOutcome::MissingConfig(config_path) => {
                *self.config_path.borrow_mut() = config_path.clone();
                self.show_first_launch_setup(config_path);
                self.render_context();
            }
            StartupOutcome::Error {
                config_path,
                detail,
            } => {
                *self.config_path.borrow_mut() = config_path.clone();
                self.show_config_error_page(config_path, text(Key::ConfigMissing), &detail);
                self.render_context();
            }
        }
    }

    pub(crate) fn finish_host_start(self: &Rc<Self>, choices: Choices) {
        self.config_reload_gen
            .set(self.config_reload_gen.get().wrapping_add(1));
        self.last_overview_revision.set(None);
        *self.choices.borrow_mut() = Some(choices);
        self.stage.show_ready();
        self.render_context();
        self.refresh();
        if !self.closing.get() {
            self.refresh_enabled.set(true);
            self.sync_refresh_timer();
        }
    }

    pub fn session_peer_id(&self, session_id: &str) -> Option<String> {
        if let Some(peer_id) = self.federation.borrow().session_peers.get(session_id) {
            return Some(peer_id.clone());
        }
        parse_peer_session_id(session_id).map(|(peer_id, _)| peer_id.to_owned())
    }

    pub fn remote_only_workspace_peer(&self, role: Role, workspace_id: &str) -> Option<String> {
        self.federation
            .borrow()
            .remote_only_peer(role, workspace_id)
            .map(str::to_owned)
    }

    pub fn workspace_online_peers(&self, role: Role, workspace_id: &str) -> Vec<String> {
        self.federation
            .borrow()
            .online_peers_for(role, workspace_id)
            .to_vec()
    }

    fn apply_federation_overview(&self, federation: FederationOverview) -> bool {
        let changed = *self.federation.borrow() != federation;
        if changed {
            *self.federation.borrow_mut() = federation;
            self.sync_peer_offline_strip();
        }
        changed
    }

    fn sync_peer_offline_strip(&self) {
        let offline: Vec<String> = self
            .federation
            .borrow()
            .peers
            .iter()
            .filter(|peer| !peer.online)
            .map(|peer| peer.peer_id.clone())
            .collect();
        if offline.is_empty() {
            self.peer_offline_strip.set_visible(false);
            self.peer_offline_label.set_text("");
            self.peer_offline_label.set_tooltip_text(None);
            return;
        }
        let joined = offline.join(", ");
        let message = text(Key::PeerOfflineStripLabel).replace("{}", &joined);
        self.peer_offline_label.set_text(&message);
        self.peer_offline_label.set_tooltip_text(Some(&message));
        self.peer_offline_strip.set_visible(true);
    }

    fn schedule_refresh_timer(self: &Rc<Self>, interval: Duration) {
        if self.closing.get() || !self.refresh_enabled.get() {
            return;
        }
        if self.refresh_source.borrow().is_some() && self.refresh_interval.get() == Some(interval) {
            return;
        }
        if let Some(old) = self.refresh_source.borrow_mut().take() {
            old.remove();
        }
        self.refresh_interval.set(Some(interval));
        let source = glib::timeout_add_local(
            interval,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    if window.closing.get() || !window.refresh_enabled.get() {
                        window.refresh_source.borrow_mut().take();
                        window.refresh_interval.set(None);
                        return glib::ControlFlow::Break;
                    }
                    window.refresh();
                    glib::ControlFlow::Continue
                }
            ),
        );
        *self.refresh_source.borrow_mut() = Some(source);
    }

    fn sync_refresh_timer(self: &Rc<Self>) {
        if self.closing.get() || !self.refresh_enabled.get() {
            return;
        }
        let interval = refresh_interval_for_state(
            self.widget.is_visible(),
            self.hidden_to_tray.get(),
            self.widget.is_active(),
        );
        self.schedule_refresh_timer(interval);
    }

    fn show_first_launch_setup(self: &Rc<Self>, config_path: PathBuf) {
        let on_submit = glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |level1_path: String, controls: Rc<crate::stage::FirstLaunchControls>| {
                window.worker.call::<Result<Choices, InitConfigError>>(
                    move |state| state.initialize_minimal_and_start(&level1_path),
                    glib::clone!(
                        #[weak]
                        window,
                        move |result| {
                            if window.closing.get() {
                                return;
                            }
                            match result {
                                Ok(choices) => {
                                    window.finish_host_start(choices);
                                    crate::settings::open_tab(
                                        &window,
                                        crate::settings::model::SettingsTab::Tools,
                                    );
                                }
                                Err(InitConfigError::AlreadyExists) => {
                                    let path = window.config_path.borrow().clone();
                                    window.show_config_error_page(
                                        path,
                                        text(Key::SetupErrorAlreadyExists),
                                        text(Key::SetupErrorAlreadyExists),
                                    );
                                    window.render_context();
                                }
                                Err(InitConfigError::Failed(detail)) => {
                                    controls
                                        .show_error(text(Key::SetupErrorGeneric), Some(&detail));
                                }
                            }
                        }
                    ),
                );
            }
        );
        let on_choose_folder = glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |controls: Rc<crate::stage::FirstLaunchControls>| {
                let chooser = gtk4::FileDialog::builder()
                    .title(text(Key::SettingsWorkspaceBrowseTitle))
                    .build();
                let parent = window.widget.clone();
                let home = window.home.clone();
                chooser.select_folder(Some(&parent), gio::Cancellable::NONE, move |result| {
                    if let Ok(file) = result
                        && let Some(dir) = file.path()
                    {
                        let abbreviated = crate::settings::model::abbreviate_home_path(&dir, &home);
                        controls.set_folder_path(&abbreviated);
                    }
                });
            }
        );
        self.stage
            .show_first_launch_setup(&config_path, &self.home, on_submit, on_choose_folder);
    }

    fn show_config_error_page(
        self: &Rc<Self>,
        config_path: PathBuf,
        description: &str,
        detail: &str,
    ) {
        let on_reload = glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || {
                if !window.closing.get() {
                    window.start_host();
                }
            }
        );
        self.stage
            .show_config_error(&config_path, &self.home, description, detail, on_reload);
    }

    pub fn present(&self) {
        self.widget.present();
    }

    pub fn restore_from_background(self: &Rc<Self>) {
        self.hidden_to_tray.set(false);
        self.widget.set_visible(true);
        self.widget.present();
        self.hold_guard.borrow_mut().take();
        if self.refresh_enabled.get() && !self.closing.get() {
            self.schedule_refresh_timer(REFRESH_INTERVAL_ACTIVE);
            self.refresh();
        }
    }

    pub fn hide_to_tray(self: &Rc<Self>, app: &adw::Application) {
        if self.closing.get() {
            return;
        }
        if self.hold_guard.borrow().is_none() {
            *self.hold_guard.borrow_mut() = Some(app.hold());
        }
        self.hidden_to_tray.set(true);
        self.widget.set_visible(false);
        self.sync_refresh_timer();
    }

    fn handle_tray_host_availability(self: &Rc<Self>, available: bool) {
        self.tray_host_available.set(available);
        if !available && self.hidden_to_tray.get() && !self.single_instance && !self.closing.get() {
            self.restore_from_background();
        }
    }

    fn update_running_activity(&self, count: usize) {
        let prev = self.active_running_count.replace(count);
        if !self.closing.get() {
            if count > 0 && !self.sleep_inhibit_active.get() {
                self.sleep_inhibit_active.set(true);
                self.sleep_inhibitor
                    .borrow_mut()
                    .acquire(text(Key::TraySleepInhibitReason));
            } else if count == 0 && self.sleep_inhibit_active.get() {
                self.sleep_inhibit_active.set(false);
                self.sleep_inhibitor.borrow_mut().release();
            }
        }
        let tray = (prev != count)
            .then(|| self.tray.borrow().clone())
            .flatten();
        if let Some(tray) = tray {
            tray.update_running_count(count);
        }
    }

    fn release_sleep_inhibit(&self) {
        if self.sleep_inhibit_active.replace(false) {
            self.sleep_inhibitor.borrow_mut().release();
        }
    }

    fn build_tray_callbacks(self: &Rc<Self>, app: &adw::Application) -> TrayCallbacks {
        let app_weak = app.downgrade();
        TrayCallbacks {
            on_show_window: Rc::new(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.restore_from_background();
                }
            )),
            on_open_stats: Rc::new(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.open_stats_section(crate::stats::StatsSection::Overview);
                }
            )),
            on_request_quit: Rc::new(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    if let Some(app) = app_weak.upgrade() {
                        this.request_quit(&app);
                    }
                }
            )),
            on_host_availability_changed: Rc::new(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |available| {
                    this.handle_tray_host_availability(available);
                }
            )),
        }
    }

    pub fn existing_settings_dialog(&self) -> Option<adw::PreferencesDialog> {
        let existing = self
            .settings_dialog
            .borrow()
            .as_ref()
            .and_then(glib::WeakRef::upgrade);
        if existing.is_none() {
            *self.settings_dialog.borrow_mut() = None;
        }
        existing
    }

    pub(crate) fn existing_settings_controller(
        &self,
    ) -> Option<Rc<crate::settings::SettingsController>> {
        self.settings_controller
            .borrow()
            .as_ref()
            .and_then(std::rc::Weak::upgrade)
    }

    pub fn begin_settings_open(&self) -> bool {
        !self.closing.get() && !self.settings_opening.replace(true)
    }

    pub fn finish_settings_open(
        &self,
        dialog: Option<glib::WeakRef<adw::PreferencesDialog>>,
        ctrl: Option<std::rc::Weak<crate::settings::SettingsController>>,
    ) {
        self.settings_opening.set(false);
        if let Some(weak) = dialog {
            *self.settings_dialog.borrow_mut() = Some(weak);
        }
        if let Some(weak_ctrl) = ctrl {
            *self.settings_controller.borrow_mut() = Some(weak_ctrl);
        }
    }

    pub fn clear_settings_dialog(&self) {
        self.settings_opening.set(false);
        *self.settings_dialog.borrow_mut() = None;
        *self.settings_controller.borrow_mut() = None;
    }

    pub fn close_settings_dialog(&self) {
        self.settings_opening.set(false);
        *self.settings_controller.borrow_mut() = None;
        let dialog = self
            .settings_dialog
            .borrow_mut()
            .take()
            .and_then(|weak| weak.upgrade());
        if let Some(dialog) = dialog {
            dialog.force_close();
        }
    }

    pub fn reload_config_in_place(self: &Rc<Self>) {
        if self.closing.get() {
            return;
        }
        let generation = self.config_reload_gen.get().wrapping_add(1);
        self.config_reload_gen.set(generation);
        self.worker.call::<Outcome<Choices>>(
            |state| state.reload_config(),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.closing.get() || this.config_reload_gen.get() != generation {
                        return;
                    }
                    match result {
                        Ok(choices) => {
                            this.last_overview_revision.set(None);
                            this.refresh_choices(choices);
                            this.notice(Key::ConfigReloadedToast);
                            if let Some(ctrl) = this
                                .settings_controller
                                .borrow()
                                .as_ref()
                                .and_then(std::rc::Weak::upgrade)
                            {
                                ctrl.check_external_change();
                            }
                        }
                        Err(error) => {
                            let localized = crate::chat::errors::localize_host_error_with_filter(
                                &error,
                                this.worker.output_filter().as_deref(),
                            );
                            alert_text(
                                &this.widget,
                                localized.message,
                                Some(&localized.technical_detail),
                            );
                        }
                    }
                }
            ),
        );
    }

    pub fn open_stats_section(self: &Rc<Self>, section: crate::stats::StatsSection) {
        crate::stats::open_section(self, section);
    }

    pub(crate) fn perform_window_shortcut(self: &Rc<Self>, action: WindowShortcut) {
        match action {
            WindowShortcut::OpenSettings => views::settings(self),
            WindowShortcut::SaveFile => self.editor.save(),
            WindowShortcut::ToggleLeftSidebar => {
                self.left.set_show_sidebar(!self.left.shows_sidebar());
            }
            WindowShortcut::ToggleRightSidebar => {
                self.right.set_show_sidebar(!self.right.shows_sidebar());
            }
            WindowShortcut::ReloadConfig => self.reload_config_in_place(),
        }
    }

    #[cfg(test)]
    pub(crate) fn test_left_sidebar_visible(&self) -> bool {
        self.left.shows_sidebar()
    }

    #[cfg(test)]
    pub(crate) fn test_right_sidebar_visible(&self) -> bool {
        self.right.shows_sidebar()
    }

    #[cfg(test)]
    pub(crate) fn test_left_sidebar_collapsed(&self) -> bool {
        self.left.is_collapsed()
    }

    #[cfg(test)]
    pub(crate) fn test_right_sidebar_collapsed(&self) -> bool {
        self.right.is_collapsed()
    }

    #[cfg(test)]
    pub(crate) fn test_user_layout_intent(&self) -> (bool, bool) {
        (self.user_left_visible.get(), self.user_right_visible.get())
    }

    #[cfg(test)]
    pub(crate) fn test_window_controls(&self) -> (&gtk4::WindowControls, &gtk4::WindowControls) {
        (&self.start_controls, &self.end_controls)
    }

    #[cfg(test)]
    pub(crate) fn test_control_slots(&self) -> (&gtk4::Box, &gtk4::Box, &gtk4::Box, &gtk4::Box) {
        (
            &self.left_start_controls_slot,
            &self.middle_start_controls_slot,
            &self.middle_end_controls_slot,
            self.editor.header_end_controls_slot(),
        )
    }

    #[cfg(test)]
    pub(crate) fn test_sidebar_widths(&self) -> (f64, f64) {
        (
            self.left.max_sidebar_width(),
            self.right.max_sidebar_width(),
        )
    }

    #[cfg(test)]
    pub(crate) fn test_settings_window_visible(&self) -> bool {
        self.existing_settings_dialog().is_some_and(|dlg| {
            dlg.is_visible()
                && (dlg.is_mapped()
                    || self
                        .widget
                        .visible_dialog()
                        .is_some_and(|v| v == *dlg.upcast_ref::<adw::Dialog>()))
        })
    }

    #[cfg(test)]
    pub(crate) fn test_dispatch_shortcut(
        self: &Rc<Self>,
        key: gdk::Key,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        if self.widget.visible_dialog().is_some() {
            return glib::Propagation::Proceed;
        }
        if let Some(section) = crate::stats::shortcut_section(key, state) {
            self.open_stats_section(section);
            return glib::Propagation::Stop;
        }
        if let Some(action) = window_shortcut(key, state) {
            self.perform_window_shortcut(action);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }

    pub fn existing_stats_window(
        &self,
    ) -> Option<(adw::Window, Rc<crate::stats::StatsController>)> {
        let existing = self
            .stats_window
            .borrow()
            .as_ref()
            .and_then(crate::stats::StatsWindowRef::upgrade);
        if existing.is_none() {
            *self.stats_window.borrow_mut() = None;
        }
        existing
    }

    pub fn set_stats_window(&self, handle: crate::stats::StatsWindowRef) {
        *self.stats_window.borrow_mut() = Some(handle);
    }

    pub fn clear_stats_window(&self) {
        *self.stats_window.borrow_mut() = None;
    }

    pub fn close_stats_window(&self) {
        let win = self
            .stats_window
            .borrow_mut()
            .take()
            .and_then(|handle| handle.upgrade())
            .map(|(win, _)| win);
        if let Some(win) = win {
            win.close();
        }
    }

    pub fn apply_theme_all(&self) {
        self.stage.apply_theme();
        self.editor.apply_theme();
        self.apply_stats_theme();
    }

    pub fn apply_stats_theme(&self) {
        if let Some((_, ctrl)) = self.existing_stats_window() {
            ctrl.apply_theme();
        }
    }

    pub fn is_closing(&self) -> bool {
        self.closing.get()
    }

    pub fn home_dir(&self) -> &std::path::Path {
        &self.home
    }

    pub fn known_workspace_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .overview
            .borrow()
            .as_ref()
            .map(|overview| overview.workspaces.iter().map(|ws| ws.id.clone()).collect())
            .unwrap_or_default();
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn refresh_choices(self: &Rc<Self>, next: Choices) {
        self.config_reload_gen
            .set(self.config_reload_gen.get().wrapping_add(1));
        *self.choices.borrow_mut() = Some(next);
        self.stage.refresh_controls_display();
        self.refresh();
    }

    pub fn can_insert_path_into_active_session(&self) -> bool {
        let active = self.active.borrow();
        let Some(id) = active.as_deref() else {
            return false;
        };
        self.stage.can_insert_path(id)
    }

    pub fn insert_path_into_active_session(&self, path: &std::path::Path) -> bool {
        let active = self.active.borrow();
        let Some(id) = active.as_deref() else {
            return false;
        };
        let inserted = self.stage.insert_path(id, path);
        if inserted {
            self.notice(Key::FilePathInsertedToast);
        }
        inserted
    }

    #[cfg(test)]
    pub fn test_stage(&self) -> &SessionStage {
        &self.stage
    }

    #[cfg(test)]
    pub fn test_editor(&self) -> &Rc<Editor> {
        &self.editor
    }

    #[cfg(test)]
    pub fn test_peer_offline_strip_visible(&self) -> bool {
        self.peer_offline_strip.is_visible()
    }

    #[cfg(test)]
    pub fn test_peer_offline_strip_text(&self) -> String {
        self.peer_offline_label.text().into()
    }

    #[cfg(test)]
    pub fn test_federation_overview(&self) -> FederationOverview {
        self.federation.borrow().clone()
    }

    #[cfg(test)]
    pub fn test_show_workspace_context_menu(
        self: &Rc<Self>,
        anchor: &gtk4::Widget,
        workspace: WorkspaceOverview,
    ) {
        self.show_workspace_context_menu(anchor, workspace, 12.0, 12.0);
    }

    #[cfg(test)]
    pub fn test_workspace_context_popover(&self) -> Option<gtk4::PopoverMenu> {
        self.active_workspace_context_popover.borrow().clone()
    }

    #[cfg(test)]
    pub fn test_middle_subtitle(&self) -> String {
        self.middle_title.subtitle().into()
    }

    #[cfg(test)]
    pub fn test_show_history_popover(
        self: &Rc<Self>,
        anchor: &gtk4::Button,
        workspace_id: &str,
        entries: Vec<SessionHistoryEntry>,
    ) {
        self.show_history_popover(anchor, workspace_id, entries);
    }

    #[cfg(test)]
    pub fn test_has_history_popover(&self) -> bool {
        self.active_history_popover.borrow().is_some()
    }

    #[cfg(test)]
    pub fn test_deferred_tree_render(&self) -> bool {
        self.deferred_tree_render.get()
    }

    #[cfg(test)]
    pub fn test_pause_auto_refresh(&self) {
        self.refresh_enabled.set(false);
        self.refresh_interval.set(None);
        if let Some(source) = self.refresh_source.borrow_mut().take() {
            source.remove();
        }
        self.refresh_generation
            .set(self.refresh_generation.get().wrapping_add(1));
        self.refresh_pending.set(false);
    }

    #[cfg(test)]
    pub fn test_refresh_interval_ms(&self) -> Option<u64> {
        self.refresh_interval
            .get()
            .map(|duration| duration.as_millis() as u64)
    }

    #[cfg(test)]
    pub fn test_render_overview(self: &Rc<Self>, overview: HostOverview) {
        self.test_pause_auto_refresh();
        self.last_overview_revision.set(None);
        self.render(overview);
    }

    #[cfg(test)]
    pub fn test_last_overview_revision(&self) -> Option<u64> {
        self.last_overview_revision.get()
    }

    #[cfg(test)]
    pub fn test_transient_preview_id(&self) -> Option<String> {
        self.transient_preview
            .borrow()
            .as_ref()
            .map(|preview| preview.session_id.clone())
    }

    #[cfg(test)]
    pub fn test_trigger_refresh(self: &Rc<Self>) {
        self.refresh();
    }

    #[cfg(test)]
    pub fn test_is_refreshing(&self) -> bool {
        self.refreshing.get()
    }

    #[cfg(test)]
    pub fn test_refresh_pending(&self) -> bool {
        self.refresh_pending.get()
    }

    #[cfg(test)]
    pub fn test_is_closing(&self) -> bool {
        self.closing.get()
    }

    #[cfg(test)]
    pub fn test_overview(&self) -> Option<HostOverview> {
        self.overview.borrow().clone()
    }

    #[cfg(test)]
    pub fn test_activate_history_entry(self: &Rc<Self>, entry: SessionHistoryEntry) {
        self.activate_history_entry(entry);
    }

    #[cfg(test)]
    pub fn test_retry_session(
        self: &Rc<Self>,
        session: &anulus_core::SessionOverview,
        target: RetryTarget,
    ) {
        self.retry_session(session, target);
    }

    #[cfg(test)]
    pub fn test_is_restarting(&self, session_id: &str) -> bool {
        self.restarting_sessions.borrow().contains(session_id)
    }

    #[cfg(test)]
    pub fn test_build_new_session_dialog(
        self: &Rc<Self>,
        workspace: WorkspaceOverview,
    ) -> Option<adw::Dialog> {
        self.build_new_session_dialog(workspace)
    }

    #[cfg(test)]
    pub fn test_settings_window(&self) -> Option<adw::PreferencesDialog> {
        self.existing_settings_dialog()
    }

    #[cfg(test)]
    pub(crate) fn test_settings_controller(
        &self,
    ) -> Option<Rc<crate::settings::SettingsController>> {
        self.existing_settings_controller()
    }

    #[cfg(test)]
    pub fn test_stats_window(&self) -> Option<adw::Window> {
        self.existing_stats_window().map(|(win, _)| win)
    }

    #[cfg(test)]
    pub fn test_stats_controller(&self) -> Option<Rc<crate::stats::StatsController>> {
        self.existing_stats_window().map(|(_, ctrl)| ctrl)
    }

    #[cfg(test)]
    pub fn test_parent_button(&self) -> &gtk4::Button {
        &self.parent
    }

    #[cfg(test)]
    pub fn test_has_session_context_popover(&self) -> bool {
        self.active_session_context_popover.borrow().is_some()
    }

    #[cfg(test)]
    pub fn test_session_context_popover(&self) -> Option<gtk4::PopoverMenu> {
        self.active_session_context_popover.borrow().clone()
    }

    #[cfg(test)]
    pub fn test_show_session_context_menu(
        self: &Rc<Self>,
        anchor: &gtk4::Widget,
        session_id: String,
    ) {
        self.show_session_context_menu(anchor, session_id, 12.0, 12.0);
    }

    #[cfg(test)]
    pub fn test_set_allow_hide_on_close(&self, allow: bool) {
        self.allow_hide_in_test.set(allow);
    }

    #[cfg(test)]
    pub fn test_set_tray_host_available(self: &Rc<Self>, available: bool) {
        self.handle_tray_host_availability(available);
    }

    #[cfg(test)]
    pub fn test_tray_host_available(&self) -> bool {
        self.tray_host_available.get()
    }

    #[cfg(test)]
    pub fn test_is_hidden_to_tray(&self) -> bool {
        self.hidden_to_tray.get()
    }

    #[cfg(test)]
    pub fn test_has_hold_guard(&self) -> bool {
        self.hold_guard.borrow().is_some()
    }

    #[cfg(test)]
    pub fn test_replace_tray(&self, tray: Rc<TrayController>) {
        let old = self.tray.borrow_mut().take();
        if let Some(old) = old {
            old.teardown();
        }
        tray.update_running_count(self.active_running_count.get());
        *self.tray.borrow_mut() = Some(tray);
    }

    #[cfg(test)]
    pub fn test_tray_callbacks(self: &Rc<Self>, app: &adw::Application) -> TrayCallbacks {
        self.build_tray_callbacks(app)
    }

    #[cfg(test)]
    pub fn test_set_sleep_inhibitor(&self, inhibitor: Box<dyn SleepInhibitor>) {
        self.release_sleep_inhibit();
        *self.sleep_inhibitor.borrow_mut() = inhibitor;
    }

    #[cfg(test)]
    pub fn test_sleep_inhibit_active(&self) -> bool {
        self.sleep_inhibit_active.get()
    }

    #[cfg(test)]
    pub fn test_shutdown(self: &Rc<Self>, app: &adw::Application) {
        self.closing.set(true);
        self.finish_shutdown(app);
    }

    pub fn toggle_workspace_collapsed(self: &Rc<Self>, workspace_id: &str) {
        let mut collapsed = self.collapsed_workspaces.borrow_mut();
        if !collapsed.remove(workspace_id) {
            collapsed.insert(workspace_id.to_owned());
        }
        drop(collapsed);
        self.render_tree();
    }

    pub fn dismiss_receipt(self: &Rc<Self>, receipt_id: String) {
        self.worker.call::<Outcome<()>>(
            move |state| {
                state
                    .host()?
                    .dismiss_undelivered_receipt(&receipt_id)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(()) => this.refresh(),
                    Err(error) => {
                        alert(&this.widget, Key::GenericError, Some(&error));
                    }
                }
            ),
        );
    }

    pub fn open_receipt_report(self: &Rc<Self>, receipt: &UndeliveredReceipt) {
        let Some(report_path) = receipt
            .report_path
            .as_ref()
            .filter(|path| !path.as_os_str().is_empty())
        else {
            return;
        };
        let local_workspace_root = self.overview.borrow().as_ref().and_then(|overview| {
            overview
                .workspaces
                .iter()
                .find(|ws| {
                    ws.id == receipt.workspace
                        && self.remote_only_workspace_peer(ws.role, &ws.id).is_none()
                })
                .map(|ws| ws.path.clone())
        });
        let resolved = if report_path.is_absolute() {
            report_path.clone()
        } else {
            local_workspace_root
                .as_ref()
                .map(|root| root.join(report_path))
                .unwrap_or_else(|| receipt.execution_cwd.join(report_path))
        };
        let switch_root = if self.editor.is_remote_mode() || !self.editor.has_root() {
            local_workspace_root
                .or_else(|| {
                    (!receipt.execution_cwd.as_os_str().is_empty())
                        .then(|| receipt.execution_cwd.clone())
                })
                .or_else(|| resolved.parent().map(std::path::Path::to_path_buf))
        } else {
            None
        };
        self.editor.switch_context(
            EditorContextTarget::LocalFile {
                root: switch_root,
                location: Location {
                    path: resolved,
                    line: None,
                    col: None,
                },
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.right.set_show_sidebar(true);
                }
            ),
        );
    }

    fn session_by_id(&self, id: &str) -> Option<anulus_core::SessionOverview> {
        self.overview
            .borrow()
            .as_ref()?
            .sessions
            .iter()
            .find(|session| session.session_id == id)
            .cloned()
    }

    fn current(&self) -> Option<anulus_core::SessionOverview> {
        let id = self.active.borrow().clone()?;
        self.session_by_id(&id).or_else(|| {
            self.transient_preview
                .borrow()
                .as_ref()
                .filter(|preview| preview.session_id == id)
                .cloned()
        })
    }

    fn evict_transient_preview_except(&self, keep_id: Option<&str>) -> bool {
        let old_id = {
            let mut slot = self.transient_preview.borrow_mut();
            match slot.as_ref() {
                Some(preview) if keep_id != Some(preview.session_id.as_str()) => {
                    slot.take().map(|preview| preview.session_id)
                }
                _ => None,
            }
        };
        if let Some(id) = old_id {
            let was_active = self.active.borrow().as_deref() == Some(id.as_str());
            self.stage.remove_session_view(&id);
            if was_active && keep_id.is_none() {
                *self.active.borrow_mut() = None;
                self.stage.show_welcome();
                return true;
            }
        }
        false
    }

    fn attach(self: &Rc<Self>, app: &adw::Application) {
        let quit_action = gio::SimpleAction::new("quit", None);
        quit_action.connect_activate(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            app,
            move |_, _| {
                this.request_quit(&app);
            }
        ));
        app.add_action(&quit_action);
        app.set_accels_for_action("app.quit", &["<Primary>q"]);

        let tray = TrayController::start_on_session_bus(self.build_tray_callbacks(app));
        *self.tray.borrow_mut() = Some(tray);

        let stats_keys = gtk4::EventControllerKey::new();
        stats_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        stats_keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| {
                if this.widget.visible_dialog().is_some() {
                    return glib::Propagation::Proceed;
                }
                if let Some(section) = crate::stats::shortcut_section(key, state) {
                    this.open_stats_section(section);
                    return glib::Propagation::Stop;
                }
                if let Some(action) = window_shortcut(key, state) {
                    this.perform_window_shortcut(action);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        self.widget.add_controller(stats_keys);

        self.parent.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(parent) = this.current().and_then(|current| current.parent_session_id) {
                    this.select(&parent);
                }
            }
        ));
        self.diagnostics.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                let details = this
                    .overview
                    .borrow()
                    .as_ref()
                    .map(|overview| {
                        overview
                            .diagnostics
                            .iter()
                            .map(|(key, value)| format!("{key}: {value}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                alert(&this.widget, Key::DiagnosticsMessage, Some(&details));
            }
        ));
        self.widget.connect_close_request(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            app,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                #[cfg(any(test, feature = "automation"))]
                let effective_isolated = this.isolated_test && !this.allow_hide_in_test.get();
                #[cfg(not(any(test, feature = "automation")))]
                let effective_isolated = false;
                if !this.closing.get()
                    && should_hide_on_close(effective_isolated, this.tray_host_available.get())
                {
                    this.hide_to_tray(&app);
                    return glib::Propagation::Stop;
                }
                this.request_quit(&app);
                glib::Propagation::Stop
            }
        ));
    }

    pub fn request_quit(self: &Rc<Self>, app: &adw::Application) {
        if self.closing.replace(true) {
            return;
        }
        self.worker.call::<bool>(
            |state| {
                state
                    .host
                    .as_ref()
                    .is_some_and(|host| host.has_running_work())
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                app,
                move |active: bool| {
                    let dirty = this.editor.is_dirty();
                    if dirty {
                        if !this.widget.is_visible() || this.hidden_to_tray.get() {
                            this.restore_from_background();
                        }
                        let body = if active {
                            Key::CloseRunningUnsavedMessage
                        } else {
                            Key::CloseUnsavedMessage
                        };
                        let dialog =
                            adw::AlertDialog::new(Some(text(Key::CloseTitle)), Some(text(body)));
                        dialog.add_response("cancel", text(Key::CancelBtn));
                        dialog.add_response("discard", text(Key::CloseDiscardQuitBtn));
                        dialog.add_response("save", text(Key::CloseSaveQuitBtn));
                        dialog.set_response_appearance(
                            "discard",
                            adw::ResponseAppearance::Destructive,
                        );
                        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
                        dialog.set_default_response(Some("cancel"));
                        dialog.set_close_response("cancel");
                        dialog.connect_response(
                            None,
                            glib::clone!(
                                #[weak]
                                this,
                                #[weak]
                                app,
                                move |_, response| match response {
                                    "discard" => this.shutdown(&app),
                                    "save" => {
                                        this.editor.save_with_callback(glib::clone!(
                                            #[weak]
                                            this,
                                            #[weak]
                                            app,
                                            move |saved| {
                                                if saved {
                                                    this.shutdown(&app);
                                                } else {
                                                    this.closing.set(false);
                                                    this.last_overview_revision.set(None);
                                                }
                                            }
                                        ));
                                    }
                                    _ => {
                                        this.closing.set(false);
                                        this.last_overview_revision.set(None);
                                    }
                                }
                            ),
                        );
                        dialog.present(Some(&this.widget));
                    } else if active {
                        if !this.widget.is_visible() || this.hidden_to_tray.get() {
                            this.restore_from_background();
                        }
                        let dialog = question(
                            &this.widget,
                            Key::CloseTitle,
                            Key::CloseMessage,
                            Key::QuitBtn,
                        );
                        dialog.connect_response(
                            None,
                            glib::clone!(
                                #[weak]
                                this,
                                #[weak]
                                app,
                                move |_, response| {
                                    if response == "accept" {
                                        this.shutdown(&app);
                                    } else {
                                        this.closing.set(false);
                                        this.last_overview_revision.set(None);
                                    }
                                }
                            ),
                        );
                    } else {
                        this.shutdown(&app);
                    }
                }
            ),
        );
    }

    fn shutdown(self: &Rc<Self>, app: &adw::Application) {
        self.stage.flush_dirty_transcripts(
            &self.worker,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                app,
                move |failures| {
                    if failures.is_empty() {
                        this.finish_shutdown(&app);
                        return;
                    }
                    if !this.widget.is_visible() || this.hidden_to_tray.get() {
                        this.restore_from_background();
                    }
                    if let Some((failed_id, _)) = failures.first() {
                        this.stage.select_session(failed_id);
                    }
                    let dialog = adw::AlertDialog::new(
                        Some(text(Key::CloseTitle)),
                        Some(text(Key::CloseTranscriptSaveFailedMessage)),
                    );
                    dialog.add_response("cancel", text(Key::CancelBtn));
                    dialog.add_response("quit", text(Key::QuitBtn));
                    dialog.set_response_appearance("quit", adw::ResponseAppearance::Destructive);
                    dialog.set_default_response(Some("cancel"));
                    dialog.set_close_response("cancel");
                    dialog.connect_response(
                        None,
                        glib::clone!(
                            #[weak]
                            this,
                            #[weak]
                            app,
                            move |_, response| {
                                if response == "quit" {
                                    this.finish_shutdown(&app);
                                } else {
                                    this.closing.set(false);
                                    this.last_overview_revision.set(None);
                                }
                            }
                        ),
                    );
                    dialog.present(Some(&this.widget));
                }
            ),
        );
    }

    fn finish_shutdown(self: &Rc<Self>, app: &adw::Application) {
        self.refresh_enabled.set(false);
        self.refresh_interval.set(None);
        if let Some(source) = self.refresh_source.borrow_mut().take() {
            source.remove();
        }
        self.release_sleep_inhibit();
        if let Some(tray) = self.tray.borrow_mut().take() {
            tray.teardown();
        }
        self.tray_host_available.set(false);
        self.hidden_to_tray.set(false);
        self.history_request_gen
            .set(self.history_request_gen.get().wrapping_add(1));
        self.history_request_in_flight.set(false);
        self.deferred_tree_render.set(false);
        self.refresh_pending.set(false);
        self.dismiss_history_popover();
        self.dismiss_session_context_popover();
        self.dismiss_workspace_context_popover();
        self.close_settings_dialog();
        self.close_stats_window();
        self.editor.dismiss_context_popover();
        self.cancel_all_restart_waits();
        self.ui_prefs.flush();
        self.last_overview_revision.set(None);
        self.evict_transient_preview_except(None);
        self.stage.teardown_after_flush();
        self.worker.call::<()>(
            |state| state.clear_host(),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                app,
                move |()| {
                    this.hold_guard.borrow_mut().take();
                    app.quit();
                }
            ),
        );
    }

    pub fn notice(&self, key: Key) {
        self.toast.add_toast(adw::Toast::new(text(key)));
    }

    pub fn show_toast(&self, message: &str) {
        let previous = self.active_toast.borrow_mut().take();
        if let Some(previous) = previous {
            previous.dismiss();
        }
        let toast = adw::Toast::new(message);
        toast.set_timeout(2);
        *self.active_toast.borrow_mut() = Some(toast.clone());
        self.toast.add_toast(toast);
    }

    pub fn dismiss_history_popover(&self) {
        let popover = self.active_history_popover.borrow_mut().take();
        self.active_history_workspace.borrow_mut().take();
        if let Some(popover) = popover {
            popover.popdown();
            if popover.parent().is_some() {
                popover.unparent();
            }
        }
    }

    pub(crate) fn has_open_session_context_popover(&self) -> bool {
        self.active_session_context_popover.borrow().is_some()
    }

    pub fn dismiss_session_context_popover(&self) {
        let popover = self.active_session_context_popover.borrow_mut().take();
        self.active_session_context_session.borrow_mut().take();
        if let Some(popover) = popover {
            popover.popdown();
            if popover.parent().is_some() {
                popover.unparent();
            }
        }
    }

    pub fn show_session_context_menu(
        self: &Rc<Self>,
        anchor: &gtk4::Widget,
        session_id: String,
        x: f64,
        y: f64,
    ) {
        self.dismiss_session_context_popover();
        let target_session_id = session_id.clone();
        let is_exited = self.session_by_id(&session_id).is_some_and(|session| {
            session.protocol.exit.is_some() || session.protocol.state == SessionState::Exited
        });
        let action = if is_exited {
            ui::MenuAction::new(
                "remove",
                text(Key::RemoveFromListBtn),
                true,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || {
                        this.dismiss_exited_session(session_id.clone());
                    }
                ),
            )
        } else {
            ui::MenuAction::new(
                "stop",
                text(Key::StopBtn),
                true,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || {
                        this.kill_session(session_id.clone());
                    }
                ),
            )
        };
        let popover = ui::context_popover_menu(anchor, x, y, "session-ctx", vec![vec![action]]);
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |pop| {
                // Defer unparent until after GtkModelButton's RUN_LAST clicked handler activates
                // the menu's GAction through the live widget hierarchy.
                let pop = pop.clone();
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    this,
                    move || {
                        if !pop.is_visible() {
                            let cleared = if let Ok(mut slot) =
                                this.active_session_context_popover.try_borrow_mut()
                                && slot.as_ref().is_some_and(|current| current == &pop)
                            {
                                slot.take();
                                if let Ok(mut sid_slot) =
                                    this.active_session_context_session.try_borrow_mut()
                                {
                                    sid_slot.take();
                                }
                                true
                            } else {
                                false
                            };
                            if pop.parent().is_some() {
                                pop.unparent();
                            }
                            let should_flush = cleared
                                || this
                                    .active_session_context_popover
                                    .try_borrow()
                                    .is_ok_and(|slot| slot.is_none());
                            if should_flush {
                                this.schedule_deferred_tree_render();
                            }
                        }
                    }
                ));
            }
        ));
        *self.active_session_context_session.borrow_mut() = Some(target_session_id);
        *self.active_session_context_popover.borrow_mut() = Some(popover.clone());
        if anchor
            .native()
            .and_then(|native| native.surface())
            .is_some()
        {
            popover.popup();
        }
    }

    pub fn dismiss_workspace_context_popover(&self) {
        let popover = self.active_workspace_context_popover.borrow_mut().take();
        self.active_workspace_context_workspace.borrow_mut().take();
        if let Some(popover) = popover {
            popover.popdown();
            if popover.parent().is_some() {
                popover.unparent();
            }
        }
    }

    pub fn show_workspace_context_menu(
        self: &Rc<Self>,
        anchor: &gtk4::Widget,
        workspace: WorkspaceOverview,
        x: f64,
        y: f64,
    ) {
        self.dismiss_workspace_context_popover();
        let is_remote_only = self
            .remote_only_workspace_peer(workspace.role, &workspace.id)
            .is_some();
        let online_peers = self.workspace_online_peers(workspace.role, &workspace.id);
        let mut actions = Vec::new();
        if !is_remote_only {
            let ws_local = workspace.clone();
            actions.push(ui::MenuAction::new(
                "new-local",
                text(Key::NewSessionBtn),
                true,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || {
                        this.new_session_local(ws_local.clone());
                    }
                ),
            ));
        }
        for (idx, peer_id) in online_peers.into_iter().enumerate() {
            let label = text(Key::WorkspaceNewSessionOnPeerMenu).replace("{}", &peer_id);
            let ws_remote = workspace.clone();
            actions.push(ui::MenuAction::new(
                format!("new-peer-{idx}"),
                label,
                true,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || {
                        this.new_session_on_peer(ws_remote.clone(), peer_id.clone());
                    }
                ),
            ));
        }
        if actions.is_empty() {
            return;
        }
        let target_workspace_id = workspace.id.clone();
        let popover = ui::context_popover_menu(anchor, x, y, "ws-ctx", vec![actions]);
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |pop| {
                let pop = pop.clone();
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    this,
                    move || {
                        if !pop.is_visible() {
                            let cleared = if let Ok(mut slot) =
                                this.active_workspace_context_popover.try_borrow_mut()
                                && slot.as_ref().is_some_and(|current| current == &pop)
                            {
                                slot.take();
                                if let Ok(mut ws_slot) =
                                    this.active_workspace_context_workspace.try_borrow_mut()
                                {
                                    ws_slot.take();
                                }
                                true
                            } else {
                                false
                            };
                            if pop.parent().is_some() {
                                pop.unparent();
                            }
                            let should_flush = cleared
                                || this
                                    .active_workspace_context_popover
                                    .try_borrow()
                                    .is_ok_and(|slot| slot.is_none());
                            if should_flush {
                                this.schedule_deferred_tree_render();
                            }
                        }
                    }
                ));
            }
        ));
        *self.active_workspace_context_workspace.borrow_mut() = Some(target_workspace_id);
        *self.active_workspace_context_popover.borrow_mut() = Some(popover.clone());
        if anchor
            .native()
            .and_then(|native| native.surface())
            .is_some()
        {
            popover.popup();
        }
    }

    fn has_live_workspace_context_popover_for(&self, overview: &HostOverview) -> bool {
        let has_popover = self
            .active_workspace_context_popover
            .borrow()
            .as_ref()
            .is_some_and(|pop| pop.parent().is_some());
        if !has_popover {
            return false;
        }
        self.active_workspace_context_workspace
            .borrow()
            .as_deref()
            .is_some_and(|ws_id| overview.workspaces.iter().any(|ws| ws.id == ws_id))
    }

    fn has_live_session_context_popover_for(&self, overview: &HostOverview) -> bool {
        let has_popover = self
            .active_session_context_popover
            .borrow()
            .as_ref()
            .is_some_and(|pop| pop.parent().is_some());
        if !has_popover {
            return false;
        }
        self.active_session_context_session
            .borrow()
            .as_deref()
            .is_some_and(|sid| overview.sessions.iter().any(|s| s.session_id == sid))
    }

    fn has_live_history_popover_for(&self, overview: &HostOverview) -> bool {
        let has_popover = self
            .active_history_popover
            .borrow()
            .as_ref()
            .is_some_and(|pop| pop.parent().is_some());
        if !has_popover {
            return false;
        }
        self.active_history_workspace
            .borrow()
            .as_deref()
            .is_some_and(|ws_id| overview.workspaces.iter().any(|ws| ws.id == ws_id))
    }

    fn schedule_deferred_tree_render(self: &Rc<Self>) {
        if !self.deferred_tree_render.get() || self.closing.get() {
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                if !this.closing.get()
                    && !this.history_request_in_flight.get()
                    && this.active_history_popover.borrow().is_none()
                    && this.active_session_context_popover.borrow().is_none()
                    && this.active_workspace_context_popover.borrow().is_none()
                    && this.deferred_tree_render.replace(false)
                {
                    this.render_tree();
                }
            }
        ));
    }

    pub fn open_workspace_history(
        self: &Rc<Self>,
        workspace: &WorkspaceOverview,
        anchor: &gtk4::Button,
    ) {
        let request_gen = self.history_request_gen.get().wrapping_add(1);
        self.history_request_gen.set(request_gen);
        self.history_request_in_flight.set(true);
        self.dismiss_history_popover();
        let workspace_id = workspace.id.clone();
        let workspace_for_fetch = workspace_id.clone();
        let anchor_weak = anchor.downgrade();
        self.worker.call::<Outcome<Vec<SessionHistoryEntry>>>(
            move |state| {
                state
                    .host()?
                    .list_session_history(Some(&workspace_for_fetch))
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.history_request_gen.get() != request_gen {
                        return;
                    }
                    this.history_request_in_flight.set(false);
                    let Some(anchor) = anchor_weak.upgrade() else {
                        this.schedule_deferred_tree_render();
                        return;
                    };
                    if anchor.root().is_none() {
                        this.schedule_deferred_tree_render();
                        return;
                    }
                    let entries = match result {
                        Ok(entries) => entries,
                        Err(error) => {
                            alert(&this.widget, Key::GenericError, Some(&error));
                            this.schedule_deferred_tree_render();
                            return;
                        }
                    };
                    this.show_history_popover(&anchor, &workspace_id, entries);
                }
            ),
        );
    }

    fn show_history_popover(
        self: &Rc<Self>,
        anchor: &gtk4::Button,
        workspace_id: &str,
        entries: Vec<SessionHistoryEntry>,
    ) {
        self.dismiss_history_popover();
        let popover = gtk4::Popover::new();
        popover.add_css_class("history-popover");
        popover.set_autohide(true);
        popover.set_has_arrow(true);
        popover.set_position(gtk4::PositionType::Bottom);
        popover.set_parent(anchor);

        let body = ui::vbox(2, &["history-pop-body"]);
        body.set_width_request(280);

        let heading = gtk4::Label::new(Some(text(Key::HistoryBtn)));
        heading.add_css_class("chat-pop-section");
        heading.set_xalign(0.0);
        body.append(&heading);

        if entries.is_empty() {
            let empty = gtk4::Label::new(Some(text(Key::HistoryEmpty)));
            empty.add_css_class("history-pop-empty");
            empty.set_halign(gtk4::Align::Center);
            body.append(&empty);
        } else {
            let now_ms = glib::DateTime::now_utc()
                .map(|dt| dt.to_unix() * 1_000)
                .unwrap_or(0);
            let list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            for entry in entries {
                let item = gtk4::Button::new();
                item.add_css_class("flat");
                item.add_css_class("history-pop-item");
                item.set_hexpand(true);

                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let title_text = if !entry.title.trim().is_empty() {
                    entry.title.trim().to_owned()
                } else if let Some(lbl) = entry
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    lbl.to_owned()
                } else {
                    entry.session_id.clone()
                };
                col.append(&ui::ellipsized_label(
                    Some(&title_text),
                    &["history-pop-title"],
                    0.0,
                    true,
                    pango::EllipsizeMode::End,
                ));

                let time_str = sidebar::format_history_time(entry.updated_at_ms, now_ms);
                let status_str = sidebar::history_status_text(entry.status);
                col.append(&ui::ellipsized_label(
                    Some(&format!("{time_str} · {status_str}")),
                    &["history-pop-sub"],
                    0.0,
                    false,
                    pango::EllipsizeMode::End,
                ));

                row.append(&col);

                let badge = ui::label(Some(&entry.engine), &["history-pop-tag"], 0.5);
                badge.set_valign(gtk4::Align::Center);
                row.append(&badge);

                item.set_child(Some(&row));

                let pop_weak = popover.downgrade();
                item.connect_clicked(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_| {
                        if let Some(p) = pop_weak.upgrade() {
                            p.popdown();
                        }
                        this.activate_history_entry(entry.clone());
                    }
                ));
                list.append(&item);
            }
            let scroller = ui::popover_scroll(&list, None, 340);
            body.append(&scroller);
        }

        popover.set_child(Some(&body));
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |pop| {
                let should_flush = {
                    let mut slot = this.active_history_popover.borrow_mut();
                    if slot.as_ref().is_some_and(|current| current == pop) {
                        slot.take();
                        this.active_history_workspace.borrow_mut().take();
                        true
                    } else {
                        slot.is_none()
                    }
                };
                if pop.parent().is_some() {
                    pop.unparent();
                }
                if should_flush {
                    this.schedule_deferred_tree_render();
                }
            }
        ));
        *self.active_history_workspace.borrow_mut() = Some(workspace_id.to_owned());
        *self.active_history_popover.borrow_mut() = Some(popover.clone());
        if anchor
            .native()
            .and_then(|native| native.surface())
            .is_some()
        {
            popover.popup();
        }
    }

    fn activate_history_entry(self: &Rc<Self>, entry: SessionHistoryEntry) {
        let live = entry.status == HistorySessionStatus::Running
            && self.overview.borrow().as_ref().is_some_and(|overview| {
                overview.sessions.iter().any(|s| {
                    s.session_id == entry.session_id
                        && s.protocol.exit.is_none()
                        && s.protocol.state != SessionState::Exited
                })
            });
        let retained_exited_in_overview = self.overview.borrow().as_ref().is_some_and(|overview| {
            overview.sessions.iter().any(|s| {
                s.session_id == entry.session_id
                    && (s.protocol.exit.is_some() || s.protocol.state == SessionState::Exited)
            })
        });
        if live || (is_dispatched_history_entry(&entry) && retained_exited_in_overview) {
            self.select(&entry.session_id);
            return;
        }
        if is_dispatched_history_entry(&entry) {
            self.open_history_preview(entry);
            return;
        }
        self.evict_transient_preview_except(None);
        let external_id = nonblank_owned(entry.external_session_id.as_deref());
        if external_id.is_none() {
            alert(&self.widget, Key::ChatHistoryResumeNoExternalError, None);
            return;
        }
        let saved_meta = self.launch_meta.borrow().get(&entry.session_id).cloned();
        let (engine_exists, profile) = {
            let choices = self.choices.borrow();
            let Some(choices) = choices.as_ref() else {
                return;
            };
            let exists = choices.engines.iter().any(|e| e == &entry.engine);
            let profile = resolve_session_profile(
                saved_meta.as_ref().map(|m| m.profile.as_str()),
                Some(choices.profiles.as_slice()),
            );
            (exists, profile)
        };
        if !engine_exists {
            alert(
                &self.widget,
                Key::ChatHistoryResumeMissingEngineError,
                Some(&entry.engine),
            );
            return;
        }

        let saved_session_pref = self.ui_prefs.session_controls(&entry.session_id);
        let live_overview = self.session_by_id(&entry.session_id);
        let model = saved_session_pref
            .as_ref()
            .and_then(|pref| nonblank_owned(pref.model_id.as_deref()))
            .or_else(|| nonblank_owned(entry.model.as_deref()));
        let thought_level = saved_session_pref
            .as_ref()
            .and_then(|pref| nonblank_owned(pref.thought_level_id.as_deref()))
            .or_else(|| {
                live_overview.as_ref().and_then(|s| {
                    nonblank_owned(s.protocol.controls.current_thought_level_id.as_deref())
                })
            });
        let proxy_override = saved_meta
            .as_ref()
            .map(|m| m.proxy_override.clone())
            .unwrap_or(ProxyOverride::FollowRules);
        let permission_mode = live_overview
            .as_ref()
            .and_then(resolve_latest_permission_mode)
            .or_else(|| saved_meta.as_ref().and_then(|m| m.permission_mode));
        let label = entry
            .label
            .clone()
            .or_else(|| nonblank_owned(Some(entry.title.as_str())));

        let spec = RestartRequestSpec {
            role: entry.role,
            workspace: entry.workspace.clone(),
            profile,
            engine: entry.engine.clone(),
            model,
            thought_level: thought_level.clone(),
            proxy_override,
            label,
            permission_mode,
        };
        let engine_forbids_resume = live_overview
            .as_ref()
            .and_then(|s| s.protocol.capabilities.as_ref())
            .is_some_and(|cap| !cap.load_session && !cap.resume_session);
        let session_id = entry.session_id.clone();
        self.restart_session(
            session_id,
            spec,
            external_id,
            engine_forbids_resume,
            thought_level,
        );
    }

    fn open_history_preview(self: &Rc<Self>, entry: SessionHistoryEntry) {
        self.evict_transient_preview_except(Some(&entry.session_id));
        let cwd = self
            .overview
            .borrow()
            .as_ref()
            .and_then(|overview| {
                overview
                    .workspaces
                    .iter()
                    .find(|ws| ws.id == entry.workspace)
                    .map(|ws| ws.path.clone())
            })
            .unwrap_or_else(|| self.home.clone());
        let job_id = Some(
            entry
                .job_id
                .clone()
                .unwrap_or_else(|| entry.session_id.clone()),
        );
        let preview = SessionOverview {
            session_id: entry.session_id.clone(),
            label: entry.label.clone(),
            title: nonblank_owned(Some(entry.title.as_str())),
            brief_version: entry.brief_version.clone(),
            role: entry.role,
            workspace: entry.workspace.clone(),
            cwd: cwd.clone(),
            engine: entry.engine.clone(),
            model: entry.model.clone(),
            requested_model: entry.model.clone(),
            job_id: job_id.clone(),
            task_id: entry.task_id.clone(),
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: entry.adapter,
                state: SessionState::Exited,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::Interactive,
                access_mode: if entry.role == Role::Verify {
                    AccessMode::ReadOnly
                } else {
                    AccessMode::Write
                },
                permission_locked: true,
                can_switch_permission_live: false,
                controls: SessionControls::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: entry.external_session_id.clone(),
                exit: None,
            },
        };
        let on_open = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |location| {
                this.right.set_show_sidebar(true);
                this.editor.open(location);
            }
        ));
        let on_toast = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |message: String| {
                this.show_toast(&message);
            }
        ));
        let on_open_session = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |session_id: String| {
                this.open_or_select_session(session_id);
            }
        ));
        let is_remote = self.session_peer_id(&entry.session_id).is_some();
        *self.transient_preview.borrow_mut() = Some(preview.clone());
        self.stage.open_session_view(
            &self.worker,
            ChatSessionInit {
                session_id: entry.session_id.clone(),
                engine: entry.engine,
                cwd,
                home: self.home.clone(),
                job_id,
                requested_model: preview.requested_model,
                is_remote,
                is_resumed: false,
                history_preview: true,
                ui_prefs: self.ui_prefs.clone(),
            },
            ChatSessionCallbacks {
                on_open,
                on_open_session,
                on_resume: Rc::new(|_| {}),
                on_retry: Rc::new(|_| {}),
                on_toast,
            },
        );
        *self.active.borrow_mut() = Some(entry.session_id.clone());
        if self.editor.is_remote_mode() {
            self.editor
                .switch_context(EditorContextTarget::ClearLocal, || {});
        }
        self.stage.select_session(&entry.session_id);
        self.render_tree();
        self.render_context();
    }

    fn refresh(self: &Rc<Self>) {
        if self.closing.get() {
            return;
        }
        if self.refreshing.replace(true) {
            self.refresh_pending.set(true);
            return;
        }
        let generation = self.refresh_generation.get();
        let since_revision = self.last_overview_revision.get();
        self.worker.call::<Outcome<OverviewPollUpdate>>(
            move |state| state.overview_status_if_changed(since_revision),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result: Outcome<OverviewPollUpdate>| {
                    this.refreshing.set(false);
                    if this.refresh_generation.get() != generation || this.closing.get() {
                        this.refresh_pending.set(false);
                        this.last_overview_revision.set(None);
                        return;
                    }
                    if let Ok(update) = result {
                        this.last_overview_revision.set(Some(update.revision));
                        let fed_changed = this.apply_federation_overview(update.federation);
                        if let Some(overview) = update.overview {
                            this.render(overview);
                        } else if fed_changed {
                            this.render_tree();
                            this.render_context_inner(false);
                        }
                    }
                    if this.refresh_pending.replace(false) && !this.closing.get() {
                        this.refresh();
                    }
                }
            ),
        );
    }

    fn render(self: &Rc<Self>, overview: HostOverview) {
        let surviving_ids: BTreeSet<String> = overview
            .sessions
            .iter()
            .map(|session| session.session_id.clone())
            .collect();
        let restarting = self.restarting_sessions.borrow().clone();
        let active_id = self.active.borrow().clone();
        let previous_active = active_id.as_deref().and_then(|id| self.session_by_id(id));

        let revived_preview_id = self
            .transient_preview
            .borrow()
            .as_ref()
            .filter(|preview| {
                overview.sessions.iter().any(|session| {
                    session.session_id == preview.session_id
                        && session.protocol.exit.is_none()
                        && session.protocol.state != SessionState::Exited
                }) || restarting.contains(&preview.session_id)
            })
            .map(|preview| preview.session_id.clone());
        let active_is_transient = if revived_preview_id.is_some() {
            self.evict_transient_preview_except(None);
            false
        } else {
            active_id.as_deref().is_some_and(|id| {
                self.transient_preview
                    .borrow()
                    .as_ref()
                    .is_some_and(|preview| preview.session_id == id)
            })
        };
        let transient_preview_id = self
            .transient_preview
            .borrow()
            .as_ref()
            .map(|preview| preview.session_id.clone());

        for session in &overview.sessions {
            if !restarting.contains(&session.session_id) {
                self.stage.sync_overview(session);
            }
        }

        for mounted_id in self.stage.session_ids() {
            if surviving_ids.contains(&mounted_id)
                || restarting.contains(&mounted_id)
                || transient_preview_id.as_deref() == Some(mounted_id.as_str())
            {
                continue;
            }
            self.stage.evict_missing_session(&self.worker, &mounted_id);
        }

        self.launch_meta
            .borrow_mut()
            .retain(|id, _| surviving_ids.contains(id) || restarting.contains(id));
        self.resumed_sessions
            .borrow_mut()
            .retain(|id| surviving_ids.contains(id) || restarting.contains(id));

        let running_count = active_running_session_count(&overview);
        *self.overview.borrow_mut() = Some(overview);
        self.update_running_activity(running_count);

        let active_exited_and_removed = active_id.as_deref().is_some_and(|id| {
            !active_is_transient && !surviving_ids.contains(id) && !restarting.contains(id)
        });
        let fallback_target = if active_exited_and_removed {
            self.overview.borrow().as_ref().and_then(|latest| {
                select_exit_fallback_target(previous_active.as_ref(), latest, &surviving_ids)
            })
        } else {
            None
        };

        let request = self.selecting.borrow().clone();
        if let Some(id) = request
            && self.overview.borrow().as_ref().is_some_and(|overview| {
                overview
                    .sessions
                    .iter()
                    .any(|session| session.session_id == id)
            })
        {
            self.selecting.borrow_mut().take();
            self.select(&id);
        } else if let Some(revived_id) = revived_preview_id
            && active_id.as_deref() == Some(revived_id.as_str())
            && surviving_ids.contains(&revived_id)
            && !restarting.contains(&revived_id)
        {
            self.select(&revived_id);
        } else if active_exited_and_removed {
            if let Some(target_id) = fallback_target {
                self.select(&target_id);
            } else {
                *self.active.borrow_mut() = None;
                self.stage.show_welcome();
                if self.editor.is_remote_mode() {
                    self.editor
                        .switch_context(EditorContextTarget::ClearLocal, || {});
                }
            }
        }
        if self.editor.widget.is_visible()
            && self.active.borrow().is_none()
            && !self.editor.is_remote_mode()
        {
            let root = self.overview.borrow().as_ref().and_then(|overview| {
                overview
                    .workspaces
                    .iter()
                    .find(|ws| self.remote_only_workspace_peer(ws.role, &ws.id).is_none())
                    .cloned()
            });
            if let Some(root) = root {
                self.editor.initialize_root(root.path);
            }
        }
        self.render_tree();
        self.render_context_inner(false);
    }

    fn render_tree(self: &Rc<Self>) {
        let Some(overview) = self.overview.borrow().clone() else {
            return;
        };
        let active = self.active.borrow();
        let collapsed = self.collapsed_workspaces.borrow();
        let federation = self.federation.borrow();
        let mark = compute_tree_fingerprint(&overview, &federation, active.as_deref(), &collapsed);
        drop(federation);
        drop(collapsed);
        drop(active);
        if *self.tree_state.borrow() != Some(mark) {
            if self.history_request_in_flight.get()
                || self.has_live_history_popover_for(&overview)
                || self.has_live_session_context_popover_for(&overview)
                || self.has_live_workspace_context_popover_for(&overview)
            {
                self.deferred_tree_render.set(true);
            } else {
                self.deferred_tree_render.set(false);
                sidebar::render(self, &overview);
                *self.tree_state.borrow_mut() = Some(mark);
            }
        }
        self.diagnostics
            .set_visible(!overview.diagnostics.is_empty());
    }

    fn render_context(&self) {
        self.render_context_inner(true);
    }

    fn render_context_inner(&self, sync_stage: bool) {
        let Some(current) = self.current() else {
            let (title, subtitle) = empty_header_title();
            let next = MiddleHeaderState {
                title: title.to_owned(),
                subtitle: subtitle.to_owned(),
                tooltip: None,
                parent_visible: false,
            };
            if self.middle_header_cache.borrow().as_ref() != Some(&next) {
                self.middle_title.set_title(&next.title);
                self.middle_title.set_subtitle(&next.subtitle);
                self.middle_title.set_tooltip_text(None);
                self.parent.set_visible(false);
                *self.middle_header_cache.borrow_mut() = Some(next);
            }
            return;
        };
        let session_peer = self.session_peer_id(&current.session_id);
        let (title, base_subtitle) = header_title(&current);
        let subtitle = match session_peer.as_deref() {
            Some(peer_id) => format!("@{peer_id} · {base_subtitle}"),
            None => base_subtitle,
        };
        let tip = format!("{title} · {subtitle}");
        let next = MiddleHeaderState {
            title,
            subtitle,
            tooltip: Some(tip),
            parent_visible: current.parent_session_id.is_some(),
        };
        if self.middle_header_cache.borrow().as_ref() != Some(&next) {
            self.middle_title.set_title(&next.title);
            self.middle_title.set_subtitle(&next.subtitle);
            self.middle_title.set_tooltip_text(next.tooltip.as_deref());
            self.parent.set_visible(next.parent_visible);
            *self.middle_header_cache.borrow_mut() = Some(next);
        }
        if sync_stage {
            self.stage.sync_overview(&current);
        }
    }

    pub fn select(self: &Rc<Self>, id: &str) {
        let session = self
            .overview
            .borrow()
            .as_ref()
            .and_then(|overview| {
                overview
                    .sessions
                    .iter()
                    .find(|session| session.session_id == id)
            })
            .cloned();
        let Some(session) = session else {
            return;
        };
        let target = if let Some(peer_id) = self.session_peer_id(&session.session_id) {
            EditorContextTarget::RemoteSession {
                peer_id,
                session_id: session.session_id.clone(),
                cwd: session.cwd.clone(),
            }
        } else {
            EditorContextTarget::LocalRoot(session.cwd.clone())
        };
        self.editor.switch_context(
            target,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    let id = session.session_id.clone();
                    let previous_active = this.active.borrow().clone();
                    this.evict_transient_preview_except(Some(&id));
                    this.ensure_session(&session);
                    this.stage.select_session(&id);
                    *this.active.borrow_mut() = Some(id.clone());
                    if let Some(prev) = previous_active
                        && prev != id
                        && !this.restarting_sessions.borrow().contains(&prev)
                        && this.session_by_id(&prev).is_none()
                    {
                        this.stage.evict_missing_session(&this.worker, &prev);
                    }
                    this.render_tree();
                    this.render_context();
                }
            ),
        );
    }

    pub fn open_or_select_session(self: &Rc<Self>, session_id: String) {
        if session_id.trim().is_empty() {
            return;
        }
        if self.session_by_id(&session_id).is_some() {
            self.select(&session_id);
        } else {
            *self.selecting.borrow_mut() = Some(session_id);
            self.refresh();
        }
    }

    fn ensure_session(self: &Rc<Self>, session: &anulus_core::SessionOverview) {
        let on_open = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |location| {
                this.right.set_show_sidebar(true);
                this.editor.open(location);
            }
        ));
        let on_open_session = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |session_id: String| {
                this.open_or_select_session(session_id);
            }
        ));
        let template_resume = session.clone();
        let on_resume = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |external_id| {
                let latest = this
                    .session_by_id(&template_resume.session_id)
                    .unwrap_or_else(|| template_resume.clone());
                this.resume_session(&latest, external_id);
            }
        ));
        let template_retry = session.clone();
        let on_retry = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |target: RetryTarget| {
                let latest = this
                    .session_by_id(&target.session_id)
                    .unwrap_or_else(|| template_retry.clone());
                this.retry_session(&latest, target);
            }
        ));
        let on_toast = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |message: String| {
                this.show_toast(&message);
            }
        ));
        let is_resumed = self.resumed_sessions.borrow().contains(&session.session_id);
        let is_remote = self.session_peer_id(&session.session_id).is_some();
        self.stage.open_session_view(
            &self.worker,
            ChatSessionInit {
                session_id: session.session_id.clone(),
                engine: session.engine.clone(),
                cwd: session.cwd.clone(),
                home: self.home.clone(),
                job_id: session.job_id.clone(),
                requested_model: session.requested_model.clone(),
                is_remote,
                is_resumed,
                history_preview: false,
                ui_prefs: self.ui_prefs.clone(),
            },
            ChatSessionCallbacks {
                on_open,
                on_open_session,
                on_resume,
                on_retry,
                on_toast,
            },
        );
    }

    fn retry_session(self: &Rc<Self>, session: &anulus_core::SessionOverview, target: RetryTarget) {
        let saved_meta = self.launch_meta.borrow().get(&target.session_id).cloned();
        let saved_session_pref = self.ui_prefs.session_controls(&target.session_id);
        let profile = {
            let choices = self.choices.borrow();
            resolve_session_profile(
                saved_meta.as_ref().map(|m| m.profile.as_str()),
                choices.as_ref().map(|c| c.profiles.as_slice()),
            )
        };
        let proxy_override = saved_meta
            .as_ref()
            .map(|m| m.proxy_override.clone())
            .unwrap_or(ProxyOverride::FollowRules);
        let permission_mode = resolve_latest_permission_mode(session)
            .or_else(|| saved_meta.as_ref().and_then(|m| m.permission_mode));
        let model = saved_session_pref
            .as_ref()
            .and_then(|pref| nonblank_owned(pref.model_id.as_deref()))
            .or_else(|| resolve_session_model_override(session));
        let live_thought = nonblank_owned(
            session
                .protocol
                .controls
                .current_thought_level_id
                .as_deref(),
        );
        let thought_level = saved_session_pref
            .as_ref()
            .and_then(|pref| nonblank_owned(pref.thought_level_id.as_deref()))
            .or_else(|| live_thought.clone());
        let memory_external_id = target
            .external_id
            .as_ref()
            .and_then(|ext| nonblank_owned(Some(ext.0.as_str())))
            .or_else(|| nonblank_owned(session.protocol.engine_session_id.as_deref()));
        let engine_forbids_resume = session
            .protocol
            .capabilities
            .as_ref()
            .is_some_and(|cap| !cap.load_session && !cap.resume_session);

        let spec = RestartRequestSpec {
            role: session.role,
            workspace: session.workspace.clone(),
            profile,
            engine: session.engine.clone(),
            model,
            thought_level,
            proxy_override,
            label: session.label.clone(),
            permission_mode,
        };
        self.restart_session(
            target.session_id,
            spec,
            memory_external_id,
            engine_forbids_resume,
            live_thought,
        );
    }

    fn resume_session(
        self: &Rc<Self>,
        session: &anulus_core::SessionOverview,
        external_id: anulus_core::agent::EngineSessionId,
    ) {
        self.retry_session(
            session,
            RetryTarget {
                session_id: session.session_id.clone(),
                external_id: Some(external_id),
                can_resume: true,
            },
        );
    }

    fn begin_restart_generation(&self, session_id: &str) -> u64 {
        let next = self.restart_gen_seq.get().wrapping_add(1);
        self.restart_gen_seq.set(next);
        self.restart_generations
            .borrow_mut()
            .insert(session_id.to_owned(), next);
        let old_timer = self.restart_timers.borrow_mut().remove(session_id);
        if let Some(timer) = old_timer {
            timer.remove();
        }
        next
    }

    fn finish_restart_session(&self, session_id: &str) {
        self.restarting_sessions.borrow_mut().remove(session_id);
        self.restart_generations.borrow_mut().remove(session_id);
        let old_timer = self.restart_timers.borrow_mut().remove(session_id);
        if let Some(timer) = old_timer {
            timer.remove();
        }
    }

    fn cancel_all_restart_waits(&self) {
        self.restart_generations.borrow_mut().clear();
        let timers = std::mem::take(&mut *self.restart_timers.borrow_mut());
        for (_, timer) in timers {
            timer.remove();
        }
    }

    fn restart_poll_hooks(self: &Rc<Self>, session_id: &str, restart_gen: u64) -> RestartPollHooks {
        let weak = Rc::downgrade(self);
        let sid = session_id.to_owned();
        let should_continue: Rc<dyn Fn() -> bool> = Rc::new(move || {
            weak.upgrade().is_some_and(|this| {
                !this.closing.get()
                    && this.restart_generations.borrow().get(&sid).copied() == Some(restart_gen)
            })
        });
        let weak = Rc::downgrade(self);
        let sid = session_id.to_owned();
        let register_timer: Rc<dyn Fn(Option<glib::SourceId>)> = Rc::new(move |source| {
            if let Some(this) = weak.upgrade() {
                let old = if let Some(source) = source {
                    this.restart_timers.borrow_mut().insert(sid.clone(), source)
                } else {
                    this.restart_timers.borrow_mut().remove(&sid)
                };
                if let Some(old) = old {
                    old.remove();
                }
            } else if let Some(source) = source {
                source.remove();
            }
        });
        (should_continue, register_timer)
    }

    fn restart_session(
        self: &Rc<Self>,
        session_id: String,
        base_spec: RestartRequestSpec,
        memory_external_id: Option<String>,
        engine_forbids_resume: bool,
        live_thought: Option<String>,
    ) {
        if self.closing.get()
            || !self
                .restarting_sessions
                .borrow_mut()
                .insert(session_id.clone())
        {
            return;
        }
        let restart_gen = self.begin_restart_generation(&session_id);
        let inherited_session_pref = self.ui_prefs.session_controls(&session_id);
        let inherited_engine_pref = self.ui_prefs.engine_controls(&base_spec.engine);
        let workspace_for_lookup = base_spec.workspace.clone();
        let lookup_id = session_id.clone();

        self.worker.call::<Outcome<RestartPrep>>(
            move |state| {
                let host = state.host()?;
                let protocol = host.session_protocol(&lookup_id);
                let protocol_external_id = protocol
                    .as_ref()
                    .and_then(|proto| nonblank_owned(proto.engine_session_id.as_deref()));
                let protocol_forbids_resume = protocol
                    .as_ref()
                    .and_then(|proto| proto.capabilities.as_ref())
                    .is_some_and(|cap| !cap.load_session && !cap.resume_session);
                let effective_forbids_resume = engine_forbids_resume || protocol_forbids_resume;

                let saved = host
                    .list_session_history(Some(&workspace_for_lookup))
                    .map_err(|error| state.error(error))?
                    .into_iter()
                    .find(|entry| entry.session_id == lookup_id);
                let history_external_id = saved
                    .as_ref()
                    .and_then(|entry| nonblank_owned(entry.external_session_id.as_deref()));
                let known_external_id = memory_external_id
                    .or(protocol_external_id)
                    .or_else(|| history_external_id.clone());

                if known_external_id.is_none() {
                    return Ok(RestartPrep::Reopen);
                }
                if effective_forbids_resume {
                    return Ok(RestartPrep::Rejected(Key::ChatErrResumeUnavailable));
                }
                match (saved, history_external_id) {
                    (Some(entry), Some(_)) => Ok(RestartPrep::Resume(Box::new(entry))),
                    (Some(_), None) => {
                        Ok(RestartPrep::Rejected(Key::ChatHistoryResumeNoExternalError))
                    }
                    (None, _) => Ok(RestartPrep::Rejected(Key::ChatErrResumeUnavailable)),
                }
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |prep_result| {
                    if this.closing.get() {
                        this.restarting_sessions.borrow_mut().remove(&session_id);
                        return;
                    }
                    let prep = match prep_result {
                        Ok(prepared) => prepared,
                        Err(error) => {
                            this.restarting_sessions.borrow_mut().remove(&session_id);
                            alert(&this.widget, Key::StartError, Some(&error));
                            this.refresh();
                            return;
                        }
                    };

                    let (recoverable, next_spec, next_meta) = match prep {
                        RestartPrep::Rejected(error_key) => {
                            this.restarting_sessions.borrow_mut().remove(&session_id);
                            alert(&this.widget, error_key, None);
                            this.refresh();
                            return;
                        }
                        RestartPrep::Resume(entry) => {
                            let entry = *entry;
                            let is_remote_peer = parse_peer_session_id(&session_id).is_some();
                            let missing_engine = !is_remote_peer
                                && this.choices.borrow().as_ref().is_some_and(|choices| {
                                    !choices.engines.iter().any(|e| e == &entry.engine)
                                });
                            if missing_engine {
                                this.restarting_sessions.borrow_mut().remove(&session_id);
                                alert(
                                    &this.widget,
                                    Key::ChatHistoryResumeMissingEngineError,
                                    Some(&entry.engine),
                                );
                                this.refresh();
                                return;
                            }
                            let model = inherited_session_pref
                                .as_ref()
                                .and_then(|pref| nonblank_owned(pref.model_id.as_deref()))
                                .or_else(|| nonblank_owned(entry.model.as_deref()))
                                .or_else(|| nonblank_owned(base_spec.model.as_deref()));
                            let thought_level = inherited_session_pref
                                .as_ref()
                                .and_then(|pref| nonblank_owned(pref.thought_level_id.as_deref()))
                                .or_else(|| live_thought.clone())
                                .or_else(|| nonblank_owned(base_spec.thought_level.as_deref()));
                            let label = entry
                                .label
                                .clone()
                                .or_else(|| nonblank_owned(Some(entry.title.as_str())))
                                .or_else(|| base_spec.label.clone());
                            let spec = RestartRequestSpec {
                                role: entry.role,
                                workspace: entry.workspace,
                                profile: base_spec.profile.clone(),
                                engine: entry.engine,
                                model,
                                thought_level,
                                proxy_override: base_spec.proxy_override.clone(),
                                label,
                                permission_mode: base_spec.permission_mode,
                            };
                            let meta = SessionLaunchMeta {
                                profile: spec.profile.clone(),
                                proxy_override: spec.proxy_override.clone(),
                                permission_mode: spec.permission_mode,
                            };
                            (true, spec, meta)
                        }
                        RestartPrep::Reopen => {
                            let meta = SessionLaunchMeta {
                                profile: base_spec.profile.clone(),
                                proxy_override: base_spec.proxy_override.clone(),
                                permission_mode: base_spec.permission_mode,
                            };
                            (false, base_spec, meta)
                        }
                    };

                    // Flush dirty/pending transcript via worker.call and verify it succeeds
                    // BEFORE closing the session, removing the old view, or launching a new engine.
                    let pre_flush_id = session_id.clone();
                    this.stage.flush_session_view(
                        &this.worker,
                        &pre_flush_id,
                        false,
                        glib::clone!(
                            #[weak]
                            this,
                            move |flush_result| {
                                if this.closing.get() {
                                    this.restarting_sessions.borrow_mut().remove(&session_id);
                                    return;
                                }
                                if let Err(error) = flush_result {
                                    this.restarting_sessions.borrow_mut().remove(&session_id);
                                    alert(&this.widget, Key::ChatTranscriptSaveError, Some(&error));
                                    this.refresh();
                                    return;
                                }

                                let close_id = session_id.clone();
                                let (should_continue, register_timer) =
                                    this.restart_poll_hooks(&session_id, restart_gen);
                                close_for_resume_async(
                                    &this.worker,
                                    close_id,
                                    RESTART_TIMEOUT,
                                    should_continue,
                                    register_timer,
                                    glib::clone!(
                                        #[weak]
                                        this,
                                        move |close_result| {
                                            if this.closing.get()
                                                || this
                                                    .restart_generations
                                                    .borrow()
                                                    .get(&session_id)
                                                    .copied()
                                                    != Some(restart_gen)
                                            {
                                                this.finish_restart_session(&session_id);
                                                return;
                                            }
                                            if let Err(error) = close_result {
                                                this.finish_restart_session(&session_id);
                                                alert(&this.widget, Key::StartError, Some(&error));
                                                this.refresh();
                                                return;
                                            }

                                            // Flush any final dirty delta emitted while the old session closed.
                                            let post_flush_id = session_id.clone();
                                            this.stage.flush_session_view(
                                                &this.worker,
                                                &post_flush_id,
                                                true,
                                                glib::clone!(
                                                    #[weak]
                                                    this,
                                                    move |final_flush_result| {
                                                        if this.closing.get()
                                                            || this
                                                                .restart_generations
                                                                .borrow()
                                                                .get(&session_id)
                                                                .copied()
                                                                != Some(restart_gen)
                                                        {
                                                            this.finish_restart_session(
                                                                &session_id,
                                                            );
                                                            return;
                                                        }
                                                        if let Err(error) = final_flush_result {
                                                            this.finish_restart_session(
                                                                &session_id,
                                                            );
                                                            alert(
                                                                &this.widget,
                                                                Key::ChatTranscriptSaveError,
                                                                Some(&error),
                                                            );
                                                            this.refresh();
                                                            return;
                                                        }

                                                        this.stage.remove_session_view(&session_id);
                                                        this.launch_restarted_session(
                                                            session_id,
                                                            restart_gen,
                                                            recoverable,
                                                            next_spec,
                                                            next_meta,
                                                            inherited_session_pref,
                                                            inherited_engine_pref,
                                                            live_thought,
                                                        );
                                                    }
                                                ),
                                            );
                                        }
                                    ),
                                );
                            }
                        ),
                    );
                }
            ),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_restarted_session(
        self: &Rc<Self>,
        session_id: String,
        restart_gen: u64,
        recoverable: bool,
        next_spec: RestartRequestSpec,
        next_meta: SessionLaunchMeta,
        inherited_session_pref: Option<crate::prefs::EngineControlPref>,
        inherited_engine_pref: Option<crate::prefs::EngineControlPref>,
        live_thought: Option<String>,
    ) {
        let worker_spec = next_spec.clone();
        let restart_id = session_id.clone();
        let on_launch_result = glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |result: Outcome<String>| {
                let stale = this.closing.get()
                    || this.restart_generations.borrow().get(&session_id).copied()
                        != Some(restart_gen);
                this.finish_restart_session(&session_id);
                if stale {
                    return;
                }
                match result {
                    Ok(next_id) => {
                        if let Some(pref) = inherited_session_pref.as_ref() {
                            if next_id != session_id
                                || this.ui_prefs.session_controls(&next_id).is_none()
                            {
                                this.ui_prefs.save_session_controls(
                                    &next_id,
                                    pref.model_id.as_deref(),
                                    pref.thought_level_id.as_deref(),
                                );
                            }
                        } else if let Some(thought) = live_thought.as_deref().or_else(|| {
                            inherited_engine_pref
                                .as_ref()
                                .and_then(|pref| pref.thought_level_id.as_deref())
                        }) {
                            if this.ui_prefs.session_controls(&next_id).is_none() {
                                let carry_model = next_spec.model.as_deref().or_else(|| {
                                    (!recoverable)
                                        .then(|| {
                                            inherited_engine_pref
                                                .as_ref()
                                                .and_then(|pref| pref.model_id.as_deref())
                                        })
                                        .flatten()
                                });
                                this.ui_prefs.save_session_controls(
                                    &next_id,
                                    carry_model,
                                    Some(thought),
                                );
                            }
                        } else if next_id != session_id
                            && let Some(model) = next_spec.model.as_deref()
                            && this.ui_prefs.session_controls(&next_id).is_none()
                        {
                            this.ui_prefs
                                .save_session_controls(&next_id, Some(model), None);
                        }

                        if next_id != session_id {
                            this.launch_meta.borrow_mut().remove(&session_id);
                            this.resumed_sessions.borrow_mut().remove(&session_id);
                        }
                        this.launch_meta
                            .borrow_mut()
                            .insert(next_id.clone(), next_meta);
                        if recoverable {
                            this.resumed_sessions.borrow_mut().insert(next_id.clone());
                        }
                        *this.selecting.borrow_mut() = Some(next_id);
                        this.refresh();
                    }
                    Err(error) => {
                        alert(&this.widget, Key::StartError, Some(&error));
                        this.refresh();
                    }
                }
            }
        );

        if recoverable {
            let (should_continue, register_timer) =
                self.restart_poll_hooks(&restart_id, restart_gen);
            resume_after_exit_async(
                &self.worker,
                restart_id,
                std::sync::Arc::new(move || worker_spec.build_request()),
                RESTART_TIMEOUT,
                true,
                should_continue,
                register_timer,
                on_launch_result,
            );
        } else if let Some((peer_id, _)) = parse_peer_session_id(&restart_id) {
            let peer_id = peer_id.to_owned();
            self.worker.call::<Outcome<String>>(
                move |state| state.open_session_on_peer(&peer_id, worker_spec.build_request()),
                on_launch_result,
            );
        } else {
            self.worker.call::<Outcome<String>>(
                move |state| {
                    state.refresh_inherited_proxy_env()?;
                    let host = state.host()?;
                    host.open_session(worker_spec.build_request())
                        .map_err(|error| state.error(error))
                },
                on_launch_result,
            );
        }
    }

    pub fn browse_workspace(self: &Rc<Self>, workspace: &WorkspaceOverview) {
        if let Some(remote_peer) = self.remote_only_workspace_peer(workspace.role, &workspace.id) {
            let remote_session = self
                .current()
                .filter(|s| {
                    s.workspace == workspace.id && self.session_peer_id(&s.session_id).is_some()
                })
                .or_else(|| {
                    self.overview.borrow().as_ref().and_then(|ov| {
                        ov.sessions
                            .iter()
                            .find(|s| {
                                s.workspace == workspace.id
                                    && s.protocol.exit.is_none()
                                    && s.protocol.state != SessionState::Exited
                                    && self.session_peer_id(&s.session_id).is_some()
                            })
                            .or_else(|| {
                                ov.sessions.iter().find(|s| {
                                    s.workspace == workspace.id
                                        && self.session_peer_id(&s.session_id).is_some()
                                })
                            })
                            .cloned()
                    })
                });
            let target = if let Some(session) = remote_session {
                let peer_id = self
                    .session_peer_id(&session.session_id)
                    .unwrap_or(remote_peer);
                EditorContextTarget::RemoteSession {
                    peer_id,
                    session_id: session.session_id,
                    cwd: session.cwd,
                }
            } else {
                EditorContextTarget::RemoteNoSession {
                    peer_id: Some(remote_peer),
                }
            };
            self.editor.switch_context(
                target,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || {
                        this.right.set_show_sidebar(true);
                    }
                ),
            );
            return;
        }
        self.editor.switch_context(
            EditorContextTarget::LocalRoot(workspace.path.clone()),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.right.set_show_sidebar(true);
                    if this.evict_transient_preview_except(None) {
                        this.render_tree();
                        this.render_context();
                    }
                }
            ),
        );
    }

    pub fn kill_session(self: &Rc<Self>, id: String) {
        let kill_id = id.clone();
        self.stage.flush_session_view(
            &self.worker,
            &id,
            true,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |flush_result| {
                    if let Err(error) = flush_result {
                        eprintln!(
                            "anulus-gtk: failed to flush transcript before terminating {kill_id}: {error}"
                        );
                    }
                    if this.closing.get() {
                        return;
                    }
                    let worker_id = kill_id.clone();
                    this.worker.call::<Outcome<()>>(
                        move |state| {
                            state
                                .host()?
                                .kill_session(&worker_id)
                                .map_err(|error| state.error(error))
                        },
                        glib::clone!(
                            #[weak]
                            this,
                            move |result| match result {
                                Ok(()) => this.refresh(),
                                Err(error) => {
                                    alert(&this.widget, Key::GenericError, Some(&error));
                                }
                            }
                        ),
                    );
                }
            ),
        );
    }

    pub fn dismiss_exited_session(self: &Rc<Self>, id: String) {
        self.worker.call::<Outcome<()>>(
            move |state| state.dismiss_exited_session(&id),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(()) => this.refresh(),
                    Err(error) => {
                        alert(&this.widget, Key::GenericError, Some(&error));
                    }
                }
            ),
        );
    }

    pub fn confirm_dispatch(self: &Rc<Self>, job: String, allow: bool) {
        self.worker.call::<Outcome<serde_json::Value>>(
            move |state| {
                state
                    .host()?
                    .confirm_dispatch(&job, allow)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(value) => {
                        if allow
                            && let Some(session_id) = value
                                .get("session_id")
                                .and_then(serde_json::Value::as_str)
                                .map(str::trim)
                                .filter(|id| !id.is_empty())
                        {
                            *this.selecting.borrow_mut() = Some(session_id.to_owned());
                        }
                        this.refresh();
                    }
                    Err(error) => {
                        alert(&this.widget, Key::GenericError, Some(&error));
                    }
                }
            ),
        );
    }

    pub fn new_session(self: &Rc<Self>, workspace: WorkspaceOverview) {
        if let Some(peer_id) = self.remote_only_workspace_peer(workspace.role, &workspace.id) {
            self.new_session_on_peer(workspace, peer_id);
        } else {
            self.new_session_local(workspace);
        }
    }

    fn new_session_local(self: &Rc<Self>, workspace: WorkspaceOverview) {
        if self.evict_transient_preview_except(None) {
            self.render_tree();
            self.render_context();
        }
        if let Some(dialog) = self.build_new_session_dialog(workspace) {
            dialog.present(Some(&self.widget));
        }
    }

    pub fn new_session_on_peer(self: &Rc<Self>, workspace: WorkspaceOverview, peer_id: String) {
        if self.evict_transient_preview_except(None) {
            self.render_tree();
            self.render_context();
        }
        let chosen_profile = self
            .choices
            .borrow()
            .as_ref()
            .map(|choices| default_profile(&choices.profiles))
            .unwrap_or_else(|| "general".to_owned());
        let request = SessionRequest::new(workspace.role, workspace.id, chosen_profile);
        self.worker.call::<Outcome<String>>(
            move |state| state.open_session_on_peer(&peer_id, request),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(id) => {
                        *this.selecting.borrow_mut() = Some(id);
                        this.refresh();
                    }
                    Err(error) => {
                        alert(&this.widget, Key::StartError, Some(&error));
                    }
                }
            ),
        );
    }

    fn build_new_session_dialog(
        self: &Rc<Self>,
        workspace: WorkspaceOverview,
    ) -> Option<adw::Dialog> {
        let (profiles, engines) = {
            let choices = self.choices.borrow();
            let choices = choices.as_ref()?;
            (choices.profiles.clone(), choices.engines.clone())
        };

        let dialog = adw::Dialog::builder()
            .title(text(Key::NewSessionBtn))
            .content_width(460)
            .build();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        header.set_show_start_title_buttons(false);
        header.set_show_end_title_buttons(false);
        header.set_title_widget(Some(&adw::WindowTitle::new(
            text(Key::NewSessionBtn),
            &workspace.id,
        )));
        let cancel = gtk4::Button::with_label(text(Key::CancelBtn));
        let create = gtk4::Button::with_label(text(Key::CreateBtn));
        create.add_css_class("suggested-action");
        create.set_sensitive(!engines.is_empty());
        header.pack_start(&cancel);
        header.pack_end(&create);
        toolbar.add_top_bar(&header);

        let page = ui::vbox(14, &["dialog-page"]);
        let content = adw::PreferencesGroup::new();
        let session_name = adw::EntryRow::builder()
            .title(text(Key::SessionNameLabel))
            .build();
        content.add(&session_name);
        let engine_labels = engines.iter().map(String::as_str).collect::<Vec<_>>();
        let engine = combo(&content, Key::EngineLabel, &engine_labels);
        if let Some(last_engine) = self.ui_prefs.last_manual_engine()
            && let Some(index) = engines.iter().position(|value| value == &last_engine)
        {
            engine.set_selected(index as u32);
        }
        let model = adw::EntryRow::builder()
            .title(text(Key::ModelLabel))
            .build();
        content.add(&model);
        content.set_description(Some(text(Key::DefaultModel)));
        let proxy = combo(
            &content,
            Key::ProxyLabel,
            &[
                text(Key::FollowRules),
                text(Key::ForceEnable),
                text(Key::ForceDisable),
            ],
        );
        let permission = combo(
            &content,
            Key::ChatPermissionLabel,
            &[
                text(Key::ChatPermissionDefaultOption),
                text(Key::ChatPermissionAsk),
                text(Key::ChatPermissionAuto),
            ],
        );
        page.append(&content);
        toolbar.set_content(Some(&page));
        dialog.set_child(Some(&toolbar));
        dialog.set_default_widget(Some(&create));

        cancel.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));

        let submitted = Rc::new(Cell::new(false));
        let submit = Rc::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            #[strong]
            submitted,
            #[weak]
            session_name,
            #[weak]
            engine,
            #[weak]
            model,
            #[weak]
            proxy,
            #[weak]
            permission,
            move || {
                let Some(chosen_engine) = engines
                    .get(engine.selected() as usize)
                    .or_else(|| engines.first())
                    .cloned()
                else {
                    return;
                };
                if submitted.replace(true) {
                    return;
                }
                this.ui_prefs.set_last_manual_engine(&chosen_engine);
                let chosen_profile = default_profile(&profiles);
                let mut request = SessionRequest::new(
                    workspace.role,
                    workspace.id.clone(),
                    chosen_profile.clone(),
                );
                let custom_name = session_name.text();
                if !custom_name.trim().is_empty() {
                    request.label = Some(custom_name.trim().to_owned());
                }
                let input = model.text();
                if !input.trim().is_empty() {
                    request.model_override = Some(input.trim().to_owned());
                }
                request.stack_override.push(StackCandidate {
                    engine: chosen_engine,
                    model: None,
                    model_family: None,
                    thought_level: None,
                });
                request.proxy_override = match proxy.selected() {
                    1 => ProxyOverride::ForceEnable(None),
                    2 => ProxyOverride::ForceDisable,
                    _ => ProxyOverride::FollowRules,
                };
                request.permission_mode = match permission.selected() {
                    1 => Some(ProtocolPermissionMode::Interactive),
                    2 => Some(ProtocolPermissionMode::AutoApprove),
                    _ => None,
                };
                let meta = SessionLaunchMeta {
                    profile: chosen_profile,
                    proxy_override: request.proxy_override.clone(),
                    permission_mode: request.permission_mode,
                };
                dialog.close();
                this.worker.call::<Outcome<String>>(
                    move |state| {
                        state.refresh_inherited_proxy_env()?;
                        state
                            .host()?
                            .open_session(request)
                            .map_err(|error| state.error(error))
                    },
                    glib::clone!(
                        #[weak]
                        this,
                        move |result| match result {
                            Ok(id) => {
                                this.launch_meta.borrow_mut().insert(id.clone(), meta);
                                *this.selecting.borrow_mut() = Some(id);
                                this.refresh();
                            }
                            Err(error) => {
                                alert(&this.widget, Key::StartError, Some(&error));
                            }
                        }
                    ),
                );
            }
        ));

        create.connect_clicked({
            let submit = submit.clone();
            move |_| submit()
        });
        session_name.connect_entry_activated({
            let submit = submit.clone();
            move |_| submit()
        });
        model.connect_entry_activated(move |_| submit());
        Some(dialog)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.cancel_all_restart_waits();
        self.release_sleep_inhibit();
        let tray = self.tray.borrow_mut().take();
        if let Some(tray) = tray {
            tray.teardown();
        }
        self.hold_guard.borrow_mut().take();
        self.close_settings_dialog();
        self.close_stats_window();
    }
}

pub fn empty_header_title() -> (&'static str, &'static str) {
    (text(Key::AppTitle), "")
}

pub fn header_title(current: &anulus_core::SessionOverview) -> (String, String) {
    let title = sidebar::session_display_name(current, false);
    let model = current.model.as_ref().or(current.requested_model.as_ref());
    let mut subtitle = format!(
        "{} · {} · {}",
        current.workspace,
        i18n::role(current.role),
        current.engine
    );
    if let Some(model) = model {
        subtitle.push_str(&format!(" · {model}"));
    }
    (title, subtitle)
}

fn default_profile(profiles: &[String]) -> String {
    if profiles.iter().any(|p| p == "general") {
        "general".to_owned()
    } else {
        profiles
            .first()
            .cloned()
            .unwrap_or_else(|| "general".to_owned())
    }
}

pub(crate) fn resolve_session_profile(
    saved_profile: Option<&str>,
    choices_profiles: Option<&[String]>,
) -> String {
    if let Some(profile) = saved_profile
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return profile.to_owned();
    }
    choices_profiles
        .map(default_profile)
        .unwrap_or_else(|| "general".to_owned())
}

pub(crate) fn resolve_session_model_override(
    session: &anulus_core::SessionOverview,
) -> Option<String> {
    session
        .protocol
        .controls
        .current_model_id
        .as_deref()
        .or(session.model.as_deref())
        .or(session.requested_model.as_deref())
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
}

pub(crate) fn resolve_latest_permission_mode(
    session: &anulus_core::SessionOverview,
) -> Option<ProtocolPermissionMode> {
    if session.protocol.permission_locked {
        return None;
    }
    match session.protocol.permission_mode {
        PermissionMode::Interactive => Some(ProtocolPermissionMode::Interactive),
        PermissionMode::AutoApprove => Some(ProtocolPermissionMode::AutoApprove),
    }
}

fn combo(group: &adw::PreferencesGroup, name: Key, items: &[&str]) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(text(name))
        .model(&gtk4::StringList::new(items))
        .build();
    group.add(&row);
    row
}

fn toggle(split: &adw::OverlaySplitView, icon: &str, label: Key) -> gtk4::ToggleButton {
    let button = gtk4::ToggleButton::new();
    button.add_css_class("flat");
    button.set_icon_name(icon);
    button.set_tooltip_text(Some(text(label)));
    button.update_property(&[gtk4::accessible::Property::Label(text(label))]);
    split
        .bind_property("show-sidebar", &button, "active")
        .bidirectional()
        .sync_create()
        .build();
    button
}

fn icon_text_button(icon: &str, name: Key) -> gtk4::Button {
    let button = gtk4::Button::new();
    button.add_css_class("flat");
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.set_valign(gtk4::Align::Center);
    let image = gtk4::Image::from_icon_name(icon);
    let label = gtk4::Label::new(Some(text(name)));
    row.append(&image);
    row.append(&label);
    button.set_child(Some(&row));
    button
}

fn split_pane(
    split: &adw::OverlaySplitView,
    body: &impl IsA<gtk4::Widget>,
    edge: gtk4::Align,
    initial: f64,
    initial_visible: bool,
    direction: f64,
    on_width_committed: impl Fn(f64) + 'static,
) {
    split.set_sidebar_width_unit(adw::LengthUnit::Px);
    let overlay = gtk4::Overlay::new();
    overlay.set_child(Some(body));
    let handle = ui::hbox(0, &["resize-handle"]);
    handle.set_width_request(6);
    handle.set_halign(edge);
    handle.set_valign(gtk4::Align::Fill);
    handle.set_cursor_from_name(Some("col-resize"));
    let line = ui::vbox(0, &["resize-line"]);
    line.set_vexpand(true);
    line.set_halign(edge);
    handle.append(&line);
    overlay.add_overlay(&handle);
    split.set_sidebar(Some(&overlay));
    split.set_show_sidebar(initial_visible);
    let width = Rc::new(Cell::new(initial));
    let start = Rc::new(Cell::new(initial));
    set_width(split, initial);
    let drag = gtk4::GestureDrag::new();
    drag.connect_drag_begin(glib::clone!(
        #[strong]
        width,
        #[strong]
        start,
        #[weak]
        handle,
        move |_, _, _| {
            start.set(width.get());
            handle.add_css_class("dragging");
        }
    ));
    drag.connect_drag_update(glib::clone!(
        #[strong]
        width,
        #[strong]
        start,
        #[weak]
        split,
        move |_, dx, _| {
            let available = split.width() as f64;
            let upper = (available - 320.0).clamp(
                crate::prefs::MIN_SIDEBAR_WIDTH,
                crate::prefs::MAX_SIDEBAR_WIDTH,
            );
            let next = (start.get() + direction * dx).clamp(crate::prefs::MIN_SIDEBAR_WIDTH, upper);
            width.set(next);
            set_width(&split, next);
        }
    ));
    drag.connect_drag_end(glib::clone!(
        #[strong]
        width,
        #[weak]
        handle,
        #[weak]
        split,
        move |_, _, _| {
            handle.remove_css_class("dragging");
            if !split.is_collapsed() {
                on_width_committed(width.get());
            }
        }
    ));
    handle.add_controller(drag);
}

fn set_width(split: &adw::OverlaySplitView, width: f64) {
    split.set_max_sidebar_width(width);
    split.set_min_sidebar_width(width);
}

pub fn question(
    parent: &impl IsA<gtk4::Widget>,
    key: Key,
    body: Key,
    accept: Key,
) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(text(key)), Some(text(body)));
    dialog.add_response("cancel", text(Key::CancelBtn));
    dialog.add_response("accept", text(accept));
    dialog.set_response_appearance("accept", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.present(Some(parent));
    dialog
}

pub fn alert(
    parent: &impl IsA<gtk4::Widget>,
    title: Key,
    detail: Option<&str>,
) -> adw::AlertDialog {
    if title == Key::DiagnosticsMessage {
        present_alert_dialog(
            parent,
            text(Key::DiagnosticsTitle),
            Some(text(title)),
            detail,
        )
    } else {
        alert_text(parent, text(title), detail)
    }
}

pub(crate) fn build_alert_detail_label(detail: &str) -> gtk4::Label {
    let safe_detail = sanitize_credentials_in_error(detail.to_owned());
    let label = gtk4::Label::new(Some(&safe_detail));
    crate::selection::enable_exclusive_selection(&label);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_width_chars(1);
    label.set_max_width_chars(40);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label
}

fn present_alert_dialog(
    parent: &impl IsA<gtk4::Widget>,
    heading: &str,
    body: Option<&str>,
    detail: Option<&str>,
) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(heading), body);
    if let Some(detail) = detail {
        let list = gtk4::Expander::new(Some(text(Key::DiagDetails)));
        let label = build_alert_detail_label(detail);
        list.set_child(Some(&label));
        dialog.set_extra_child(Some(&list));
    }
    dialog.add_response("close", text(Key::CloseBtn));
    dialog.set_close_response("close");
    dialog.present(Some(parent));
    dialog
}

pub fn alert_text(
    parent: &impl IsA<gtk4::Widget>,
    title: &str,
    detail: Option<&str>,
) -> adw::AlertDialog {
    let heading = text(Key::GenericError);
    let body = (title != heading).then_some(title);
    present_alert_dialog(parent, heading, body, detail)
}

pub fn icon_button(icon: &str, name: Key) -> gtk4::Button {
    ui::icon_button(icon, name, &[])
}

pub fn scroll(child: &impl IsA<gtk4::Widget>) -> gtk4::ScrolledWindow {
    gtk4::ScrolledWindow::builder()
        .child(child)
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build()
}

pub fn clear(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn message(key: Key) -> gtk4::Label {
    ui::wrapping_label_styled(Some(text(key)), &["empty-message"])
}

pub(crate) fn is_dispatched_history_entry(entry: &SessionHistoryEntry) -> bool {
    entry.job_id.is_some() || matches!(entry.role, Role::L3 | Role::Verify | Role::L2Handoff)
}

fn select_exit_fallback_target(
    previous_active: Option<&SessionOverview>,
    overview: &HostOverview,
    surviving_ids: &BTreeSet<String>,
) -> Option<String> {
    let prev = previous_active?;
    if let Some(parent_id) = prev
        .parent_session_id
        .as_deref()
        .filter(|pid| surviving_ids.contains(*pid))
    {
        return Some(parent_id.to_owned());
    }
    overview
        .sessions
        .iter()
        .find(|session| {
            session.workspace == prev.workspace
                && session.protocol.exit.is_none()
                && session.protocol.state != SessionState::Exited
        })
        .or_else(|| {
            overview
                .sessions
                .iter()
                .find(|session| session.workspace == prev.workspace)
        })
        .map(|session| session.session_id.clone())
}
