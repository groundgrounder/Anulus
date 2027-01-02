use super::{
    cards::{
        ApprovalDecisionCallback, AssistantTurnCard, GovernanceCard, OpenLocationCallback,
        OpenSessionCallback, PlanChecklistBar, UserBubble,
    },
    composer::{ChatComposer, ComposerCallbacks, SubmittedDraft, is_unmodified_escape},
    errors::{LocalizedError, localize_host_error_with_filter, localize_runtime_error_with_filter},
    transcript::{self, TranscriptAssistant, TranscriptEntry},
    user_input::{UserInputDeclineCallback, UserInputSubmitCallback},
};
use crate::{
    i18n::{Key, text},
    prefs::UiPrefsStore,
    ui,
    window::clear,
    worker::{
        Outcome, Worker, redact_runtime_text, sanitize_credentials_in_error,
        scrub_replayed_entries, scrub_subagent_info, scrub_user_input_request,
    },
};
use anulus_core::{
    HostSessionEvent, ProtocolPermissionMode, QueuedUserTurn, SessionOverview, TurnOrigin,
    agent::{
        AgentEvent, ApprovalDecision, ApprovalDisposition, ApprovalId, ApprovalOptionKind,
        ApprovalRequest, Capabilities, EngineSessionId, ExitOutcome, PermissionMode, PlanEntry,
        ReplayedEntry, RuntimeError, SessionControls, SessionState, ToolUpdate, TurnId, TurnStatus,
        TurnUsage, UsageScope, UserInputAnswer, UserInputDisposition, UserInputId,
        UserInputRequest, UserInputResponse,
    },
    orchestrator::RuntimeOutputFilter,
};
use gtk4::{gdk, glib, pango, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::AdwApplicationWindowExt;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    time::Duration,
};

const INITIAL_RESTORED_ENTRIES: usize = 32;
const RESTORED_LOAD_BATCH: usize = 24;
const HISTORY_AUTOLOAD_TOP_MARGIN_PX: f64 = 200.0;
const EVENT_PUMP_MAX_BATCH: usize = 64;
const RESUBSCRIBE_BASE_BACKOFF_MS: u64 = 100;
const RESUBSCRIBE_MAX_BACKOFF_MS: u64 = 5_000;

static NEXT_EVENT_PUMP_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static SESSION_WAKE_REGISTRY: RefCell<BTreeMap<u64, std::rc::Weak<ChatSessionView>>> =
        const { RefCell::new(BTreeMap::new()) };
}

struct EventPumpState {
    queue: VecDeque<HostSessionEvent>,
    wake_pending: bool,
    disconnected: bool,
    stop: bool,
    notified: bool,
}

struct EventPumpShared {
    state: Mutex<EventPumpState>,
    condvar: Condvar,
}

struct EventPumpHandle {
    id: u64,
    shared: Arc<EventPumpShared>,
}

pub type ResumeSessionCallback = Rc<dyn Fn(EngineSessionId)>;
pub type RetrySessionCallback = Rc<dyn Fn(RetryTarget)>;
pub type ToastCallback = Rc<dyn Fn(String)>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetryTarget {
    pub session_id: String,
    pub external_id: Option<EngineSessionId>,
    pub can_resume: bool,
}

#[derive(Clone)]
pub struct ChatSessionInit {
    pub session_id: String,
    pub engine: String,
    pub cwd: PathBuf,
    pub home: PathBuf,
    pub job_id: Option<String>,
    pub requested_model: Option<String>,
    pub is_remote: bool,
    pub is_resumed: bool,
    pub history_preview: bool,
    pub ui_prefs: Rc<UiPrefsStore>,
}

#[derive(Clone)]
pub struct ChatSessionCallbacks {
    pub on_open: OpenLocationCallback,
    pub on_open_session: OpenSessionCallback,
    pub on_resume: ResumeSessionCallback,
    pub on_retry: RetrySessionCallback,
    pub on_toast: ToastCallback,
}

#[cfg(test)]
impl ChatSessionCallbacks {
    pub fn noop() -> Self {
        Self {
            on_open: Rc::new(|_| {}),
            on_open_session: Rc::new(|_| {}),
            on_resume: Rc::new(|_| {}),
            on_retry: Rc::new(|_| {}),
            on_toast: Rc::new(|_| {}),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TimelineBottomTracking {
    stick_to_bottom: bool,
    anchor_value: f64,
    last_upper: f64,
}

impl Default for TimelineBottomTracking {
    fn default() -> Self {
        Self {
            stick_to_bottom: true,
            anchor_value: 0.0,
            last_upper: 0.0,
        }
    }
}

impl TimelineBottomTracking {
    pub fn is_sticky(&self) -> bool {
        self.stick_to_bottom
    }

    pub fn is_at_bottom(val: f64, page: f64, upper: f64) -> bool {
        upper <= page + 4.0 || val + page >= upper - 32.0
    }

    pub fn on_programmatic_scroll(&mut self, val: f64, upper: f64) {
        self.anchor_value = val;
        self.last_upper = upper;
    }

    pub fn on_anchor_top(&mut self, val: f64, upper: f64) {
        self.stick_to_bottom = false;
        self.anchor_value = val;
        self.last_upper = upper;
    }

    pub fn on_force_bottom(&mut self) {
        self.stick_to_bottom = true;
    }

    pub fn on_value_changed(&mut self, val: f64, page: f64, upper: f64) {
        if upper < self.last_upper {
            let shrink = self.last_upper - upper;
            self.anchor_value = (self.anchor_value - shrink).max(0.0);
        }
        if Self::is_at_bottom(val, page, upper) {
            self.stick_to_bottom = true;
            self.anchor_value = val;
        } else if !self.stick_to_bottom || val > self.anchor_value {
            self.anchor_value = val;
        } else if val < self.anchor_value - 1.0 {
            // Only disengage sticky-bottom when cumulative upward scrolling away from
            // the bottom/downward anchor exceeds 1 px beyond the bottom threshold.
            // Content growth (upper increases while val is unchanged) and collapsing
            // cards (upper shrinks, lowering anchor alongside GTK clamping) will not
            // falsely disengage sticky-bottom.
            self.stick_to_bottom = false;
            self.anchor_value = val;
        }
        self.last_upper = upper;
    }
}

enum ScrollIntent {
    Bottom,
    AnchorTop(f64),
    WaitForLayout,
}

type BootstrapData = (
    Option<transcript::ParsedTranscript>,
    (
        Vec<HostSessionEvent>,
        Receiver<HostSessionEvent>,
        Arc<EventPumpShared>,
    ),
    Vec<UserInputRequest>,
    Option<String>,
);

enum TimelineItem {
    User(String),
    Governance(TurnOrigin, String),
    RestoredAssistant(Box<TranscriptAssistant>),
    LiveAssistant(TurnId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LiveStreamState {
    None,
    Ready,
    Exited,
}

pub struct ChatSessionView {
    pub widget: gtk4::Box,
    session_id: String,
    engine: RefCell<String>,
    cwd: PathBuf,
    home: PathBuf,
    worker: Worker,
    ui_prefs: Rc<UiPrefsStore>,
    is_remote: bool,
    is_dispatched_job: Cell<bool>,
    is_resumed: Cell<bool>,
    history_preview: Cell<bool>,
    initial_draft_applied: Cell<bool>,
    initial_subscribed: Cell<bool>,
    sub_generation: Cell<u64>,
    resubscribe_attempt: Cell<u32>,
    resubscribe_timer: RefCell<Option<glib::SourceId>>,
    explicit_requested_model: RefCell<Option<String>>,
    error_banner: gtk4::Box,
    error_label: gtk4::Label,
    retry_banner_btn: gtk4::Button,
    error_banner_retryable: Cell<bool>,
    waiting_strip: adw::Banner,
    scroll: gtk4::ScrolledWindow,
    messages_box: gtk4::Box,
    truncated_strip: gtk4::Box,
    welcome_box: adw::StatusPage,
    plan_bar: Rc<PlanChecklistBar>,
    queued_panel: gtk4::Box,
    queued_list: gtk4::Box,
    system_queued_bar: gtk4::Box,
    system_queued_label: gtk4::Label,
    exited_bar: gtk4::Box,
    exited_label: gtk4::Label,
    retry_exited_btn: gtk4::Button,
    resume_btn: gtk4::Button,
    composer: Rc<ChatComposer>,
    turns: RefCell<BTreeMap<TurnId, Rc<AssistantTurnCard>>>,
    restored_cards: RefCell<Vec<Rc<AssistantTurnCard>>>,
    pending_older_entries: RefCell<Vec<TranscriptEntry>>,
    loading_older_history: Cell<bool>,
    width_relayout_pending: Cell<bool>,
    turn_usage: RefCell<BTreeMap<TurnId, TurnUsage>>,
    timeline: RefCell<Vec<TimelineItem>>,
    applied_submitted_turns: RefCell<BTreeSet<TurnId>>,
    completed_turns: RefCell<BTreeSet<TurnId>>,
    latest_plan_turn: Cell<Option<TurnId>>,
    active_turn: Cell<Option<TurnId>>,
    pending_approvals: RefCell<BTreeSet<ApprovalId>>,
    hidden_auto_approvals: RefCell<BTreeMap<ApprovalId, ApprovalRequest>>,
    pending_user_inputs: RefCell<BTreeMap<UserInputId, UserInputRequest>>,
    resolved_user_inputs: RefCell<BTreeSet<UserInputId>>,
    pending_user_input_summaries: RefCell<BTreeMap<UserInputId, String>>,
    user_bubbles: RefCell<Vec<UserBubble>>,
    gov_cards: RefCell<Vec<GovernanceCard>>,
    capabilities: RefCell<Option<Capabilities>>,
    engine_session_id: RefCell<Option<EngineSessionId>>,
    controls: RefCell<SessionControls>,
    fallback_model: RefCell<Option<String>>,
    permission_mode: Cell<PermissionMode>,
    confirmed_permission_mode: Cell<PermissionMode>,
    permission_locked: Cell<bool>,
    can_switch_permission_live: Cell<bool>,
    permission_in_flight: Cell<bool>,
    pending_permission_modes: RefCell<VecDeque<ProtocolPermissionMode>>,
    queued_user_turns: RefCell<Vec<QueuedUserTurn>>,
    pending_inbox_count: Cell<usize>,
    session_state: Cell<SessionState>,
    live_stream_state: Cell<LiveStreamState>,
    exited: Cell<bool>,
    torn_down: Cell<bool>,
    abnormal_exit: Cell<bool>,
    had_retryable_error: Cell<bool>,
    restored_history: Cell<bool>,
    acp_replay_checked: Cell<bool>,
    user_selected_controls: Cell<bool>,
    applied_engine_prefs: Cell<bool>,
    restoring_prefs_in_flight: Cell<bool>,
    control_selection_in_flight: Cell<bool>,
    pending_pref_restore: Cell<bool>,
    pending_submits: RefCell<VecDeque<SubmittedDraft>>,
    transcript_dirty: Cell<bool>,
    transcript_version: Cell<u64>,
    dark: Cell<bool>,
    content_width: Cell<f64>,
    bottom_tracking: RefCell<TimelineBottomTracking>,
    pending_user_input_anchor: RefCell<Option<glib::WeakRef<gtk4::Widget>>>,
    suppressing_scroll: Cell<bool>,
    scroll_pending: Cell<bool>,
    event_pump: RefCell<Option<EventPumpHandle>>,
    event_sub_active: Cell<bool>,
    resize_source: RefCell<Option<glib::SourceId>>,
    scroll_confirm_source: RefCell<Option<glib::SourceId>>,
    transcript_save_source: RefCell<Option<glib::SourceId>>,
    callbacks: ChatSessionCallbacks,
    on_decide: ApprovalDecisionCallback,
    on_user_input_submit: UserInputSubmitCallback,
    on_user_input_decline: UserInputDeclineCallback,
    on_card_rendered: Rc<dyn Fn()>,
    #[cfg(test)]
    cancel_count: Cell<usize>,
    #[cfg(test)]
    wake_count: Cell<usize>,
}

impl ChatSessionView {
    #[cfg(test)]
    pub fn new(
        worker: &Worker,
        session_id: String,
        cwd: PathBuf,
        home: PathBuf,
        callbacks: ChatSessionCallbacks,
    ) -> Rc<Self> {
        Self::new_with_init(
            worker,
            ChatSessionInit {
                session_id,
                engine: String::new(),
                cwd,
                home,
                job_id: None,
                requested_model: None,
                is_remote: false,
                is_resumed: false,
                history_preview: false,
                ui_prefs: Rc::new(UiPrefsStore::in_memory()),
            },
            callbacks,
        )
    }

    pub fn new_with_init(
        worker: &Worker,
        init: ChatSessionInit,
        callbacks: ChatSessionCallbacks,
    ) -> Rc<Self> {
        let dark = adw::StyleManager::default().is_dark();

        let widget = ui::vbox(0, &["chat-session-view"]);
        widget.set_hexpand(true);
        widget.set_vexpand(true);

        // Dismissible inline error banner with humanized copy, compact detail summary, and conditional Retry button.
        let inline_error = ui::InlineBanner::horizontal(
            "chat-error-banner",
            "dialog-error-symbolic",
            "error",
            None,
            "chat-error-text",
            true,
        );
        let retry_banner_btn = gtk4::Button::with_label(text(Key::ChatRetryConnectBtn));
        retry_banner_btn.add_css_class("chat-retry-btn");
        retry_banner_btn.set_valign(gtk4::Align::Center);
        retry_banner_btn.set_visible(false);
        inline_error.append_action(&retry_banner_btn);
        inline_error.finalize_dismiss();
        let error_banner = inline_error.widget;
        let error_label = inline_error.label;
        let dismiss_btn = inline_error.dismiss_btn.expect("dismissible banner");
        widget.append(&error_banner);

        // Native adw::Banner waiting_reply notice strip (e.g. L3 gap_blocked).
        let waiting_strip = ui::adw_banner(
            text(Key::ChatWaitingReplyMessage),
            None,
            Some("chat-waiting-banner"),
        );
        widget.append(&waiting_strip);

        // Scrollable message stream inside centered Clamp.
        let messages_box = ui::vbox(14, &["chat-messages"]);
        messages_box.set_hexpand(true);
        messages_box.set_vexpand(true);

        let truncated_strip = ui::hbox(6, &["chat-truncated-strip"]);
        truncated_strip.set_hexpand(true);
        let truncated_icon = gtk4::Image::from_icon_name("document-open-recent-symbolic");
        truncated_icon.set_pixel_size(14);
        truncated_icon.add_css_class("chat-truncated-icon");
        truncated_icon.set_valign(gtk4::Align::Center);
        let truncated_label = ui::wrapping_label_styled(
            Some(text(Key::ChatTranscriptTruncatedNotice)),
            &["chat-truncated-text"],
        );
        truncated_strip.append(&truncated_icon);
        truncated_strip.append(&truncated_label);
        truncated_strip.set_visible(false);
        messages_box.append(&truncated_strip);

        let welcome_box = ui::empty_state(
            "system-run-symbolic",
            text(Key::ChatSessionStartingLabel),
            None,
        );
        welcome_box.add_css_class("chat-welcome");
        messages_box.append(&welcome_box);

        fn chat_clamp(child: &impl IsA<gtk4::Widget>, vexpand: bool) -> adw::Clamp {
            adw::Clamp::builder()
                .maximum_size(820)
                .tightening_threshold(600)
                .hexpand(true)
                .vexpand(vexpand)
                .child(child)
                .build()
        }

        let messages_clamp = chat_clamp(&messages_box, true);
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&messages_clamp)
            .build();
        scroll.add_css_class("chat-scroll");
        widget.append(&scroll);

        // Collapsible real-time plan checklist bar directly above queued turns / composer.
        let plan_bar = PlanChecklistBar::new();
        widget.append(&chat_clamp(&plan_bar.widget, false));

        // Clamped queued user turns strip directly above the composer card.
        let queued_panel = ui::vbox(4, &["chat-queued-panel"]);
        queued_panel.set_hexpand(true);
        queued_panel.set_visible(false);

        let queued_list = ui::vbox(2, &["chat-queued-list"]);
        queued_list.set_hexpand(true);
        queued_list.set_visible(false);
        queued_panel.append(&queued_list);

        let system_queued_bar = ui::hbox(6, &["chat-queued-bar"]);
        system_queued_bar.set_halign(gtk4::Align::Center);
        let system_queued_label = ui::label(None, &["chat-queued-label", "numeric"], 0.5);
        system_queued_bar.append(&system_queued_label);
        system_queued_bar.set_visible(false);
        queued_panel.append(&system_queued_bar);
        widget.append(&chat_clamp(&queued_panel, false));

        // Exited session bar with optional cold-resume or retry-connection button.
        let exited_bar = ui::hbox(10, &["chat-exited-bar"]);
        let exited_label = ui::ellipsized_label(
            Some(text(Key::ChatSessionExitedLabel)),
            &["chat-exited-text"],
            0.0,
            true,
            pango::EllipsizeMode::End,
        );
        let exited_action_btn = |label_key: Key| {
            let btn = gtk4::Button::new();
            btn.add_css_class("compact-btn");
            btn.add_css_class("suggested-action");
            let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            inner.append(&gtk4::Image::from_icon_name("view-refresh-symbolic"));
            inner.append(&gtk4::Label::new(Some(text(label_key))));
            btn.set_child(Some(&inner));
            btn.set_visible(false);
            btn
        };
        let retry_exited_btn = exited_action_btn(Key::ChatRetryConnectBtn);
        let resume_btn = exited_action_btn(Key::ChatResumeBtn);

        exited_bar.append(&exited_label);
        exited_bar.append(&retry_exited_btn);
        exited_bar.append(&resume_btn);
        exited_bar.set_visible(false);
        widget.append(&chat_clamp(&exited_bar, false));

        // Wire callbacks using late-bound weak self holder to prevent reference cycles.
        let self_holder: Rc<RefCell<Option<std::rc::Weak<Self>>>> = Rc::new(RefCell::new(None));
        macro_rules! view_cb {
            (|$v:ident $(, $arg:ident)*| $body:expr) => {{
                let holder = self_holder.clone();
                Rc::new(move |$($arg),*| {
                    if let Some($v) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        $body;
                    }
                })
            }};
        }
        let on_submit: Rc<dyn Fn(SubmittedDraft)> = view_cb!(|v, draft| v.submit_turn(draft));
        let on_cancel: Rc<dyn Fn()> = view_cb!(|v| v.cancel_turn());
        let on_escape: Rc<dyn Fn(gdk::Key, gdk::ModifierType) -> glib::Propagation> = {
            let holder = self_holder.clone();
            Rc::new(move |key, mods| {
                holder
                    .borrow()
                    .as_ref()
                    .and_then(std::rc::Weak::upgrade)
                    .map_or(glib::Propagation::Proceed, |v| {
                        v.handle_escape_key(key, mods)
                    })
            })
        };
        let on_select_model: Rc<dyn Fn(String)> = view_cb!(|v, id| v.select_model(id));
        let on_select_thought: Rc<dyn Fn(String)> = view_cb!(|v, id| v.select_thought_level(id));
        let on_select_permission: Rc<dyn Fn(ProtocolPermissionMode)> =
            view_cb!(|v, mode| v.select_permission_mode(mode));
        let on_decide: ApprovalDecisionCallback =
            view_cb!(|v, id, decision| v.decide_approval(id, decision));
        let on_user_input_submit: UserInputSubmitCallback =
            view_cb!(|v, req_id, answers, summary| v.submit_user_input(req_id, answers, summary));
        let on_user_input_decline: UserInputDeclineCallback =
            view_cb!(|v, req_id| v.decline_user_input(req_id));
        let on_card_rendered: Rc<dyn Fn()> = view_cb!(|v| v.scroll_to_bottom_if_sticky());

        let composer = ChatComposer::new(ComposerCallbacks {
            on_submit,
            on_cancel,
            on_escape,
            on_select_model,
            on_select_thought,
            on_select_permission,
            on_toast: callbacks.on_toast.clone(),
        });
        composer.set_remote(init.is_remote);
        composer.set_output_filter(worker.output_filter());
        widget.append(&composer.widget);

        let requested_model = init
            .requested_model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);

        let view = Rc::new(Self {
            widget,
            session_id: init.session_id,
            engine: RefCell::new(init.engine),
            cwd: init.cwd,
            home: init.home,
            worker: worker.clone(),
            ui_prefs: init.ui_prefs,
            is_remote: init.is_remote,
            is_dispatched_job: Cell::new(init.job_id.is_some() || init.history_preview),
            is_resumed: Cell::new(init.is_resumed),
            history_preview: Cell::new(init.history_preview),
            initial_draft_applied: Cell::new(false),
            initial_subscribed: Cell::new(false),
            sub_generation: Cell::new(0),
            resubscribe_attempt: Cell::new(0),
            resubscribe_timer: RefCell::new(None),
            explicit_requested_model: RefCell::new(requested_model),
            error_banner,
            error_label,
            retry_banner_btn,
            error_banner_retryable: Cell::new(false),
            waiting_strip,
            scroll,
            messages_box,
            truncated_strip,
            welcome_box,
            plan_bar,
            queued_panel,
            queued_list,
            system_queued_bar,
            system_queued_label,
            exited_bar,
            exited_label,
            retry_exited_btn,
            resume_btn,
            composer,
            turns: RefCell::new(BTreeMap::new()),
            restored_cards: RefCell::new(Vec::new()),
            pending_older_entries: RefCell::new(Vec::new()),
            loading_older_history: Cell::new(false),
            width_relayout_pending: Cell::new(false),
            turn_usage: RefCell::new(BTreeMap::new()),
            timeline: RefCell::new(Vec::new()),
            applied_submitted_turns: RefCell::new(BTreeSet::new()),
            completed_turns: RefCell::new(BTreeSet::new()),
            latest_plan_turn: Cell::new(None),
            active_turn: Cell::new(None),
            pending_approvals: RefCell::new(BTreeSet::new()),
            hidden_auto_approvals: RefCell::new(BTreeMap::new()),
            pending_user_inputs: RefCell::new(BTreeMap::new()),
            resolved_user_inputs: RefCell::new(BTreeSet::new()),
            pending_user_input_summaries: RefCell::new(BTreeMap::new()),
            user_bubbles: RefCell::new(Vec::new()),
            gov_cards: RefCell::new(Vec::new()),
            capabilities: RefCell::new(None),
            engine_session_id: RefCell::new(None),
            controls: RefCell::new(SessionControls::default()),
            fallback_model: RefCell::new(None),
            permission_mode: Cell::new(PermissionMode::Interactive),
            confirmed_permission_mode: Cell::new(PermissionMode::Interactive),
            permission_locked: Cell::new(init.history_preview),
            can_switch_permission_live: Cell::new(!init.history_preview),
            permission_in_flight: Cell::new(false),
            pending_permission_modes: RefCell::new(VecDeque::new()),
            queued_user_turns: RefCell::new(Vec::new()),
            pending_inbox_count: Cell::new(0),
            session_state: Cell::new(if init.history_preview {
                SessionState::Exited
            } else {
                SessionState::Starting
            }),
            live_stream_state: Cell::new(if init.history_preview {
                LiveStreamState::Exited
            } else {
                LiveStreamState::None
            }),
            exited: Cell::new(init.history_preview),
            torn_down: Cell::new(false),
            abnormal_exit: Cell::new(false),
            had_retryable_error: Cell::new(false),
            restored_history: Cell::new(false),
            acp_replay_checked: Cell::new(false),
            user_selected_controls: Cell::new(false),
            applied_engine_prefs: Cell::new(false),
            restoring_prefs_in_flight: Cell::new(false),
            control_selection_in_flight: Cell::new(false),
            pending_pref_restore: Cell::new(false),
            pending_submits: RefCell::new(VecDeque::new()),
            transcript_dirty: Cell::new(false),
            transcript_version: Cell::new(0),
            dark: Cell::new(dark),
            content_width: Cell::new(640.0),
            bottom_tracking: RefCell::new(TimelineBottomTracking::default()),
            pending_user_input_anchor: RefCell::new(None),
            suppressing_scroll: Cell::new(false),
            scroll_pending: Cell::new(false),
            event_pump: RefCell::new(None),
            event_sub_active: Cell::new(false),
            resize_source: RefCell::new(None),
            scroll_confirm_source: RefCell::new(None),
            transcript_save_source: RefCell::new(None),
            callbacks,
            on_decide,
            on_user_input_submit,
            on_user_input_decline,
            on_card_rendered,
            #[cfg(test)]
            cancel_count: Cell::new(0),
            #[cfg(test)]
            wake_count: Cell::new(0),
        });
        *self_holder.borrow_mut() = Some(Rc::downgrade(&view));

        dismiss_btn.connect_clicked(glib::clone!(
            #[weak]
            view,
            move |_| view.error_banner.set_visible(false)
        ));

        view.retry_banner_btn.connect_clicked(glib::clone!(
            #[weak]
            view,
            move |_| view.trigger_retry()
        ));

        view.retry_exited_btn.connect_clicked(glib::clone!(
            #[weak]
            view,
            move |_| view.trigger_retry()
        ));

        view.resume_btn.connect_clicked(glib::clone!(
            #[weak]
            view,
            move |_| {
                if view.torn_down.get() {
                    return;
                }
                if let Some(external_id) = view.engine_session_id.borrow().clone() {
                    (view.callbacks.on_resume)(external_id);
                }
            }
        ));

        let view_keys = gtk4::EventControllerKey::new();
        view_keys.set_propagation_phase(gtk4::PropagationPhase::Bubble);
        view_keys.connect_key_pressed(glib::clone!(
            #[weak]
            view,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| view.handle_escape_key(key, mods)
        ));
        view.widget.add_controller(view_keys);

        view.bind_scroll_and_resize();
        if init.history_preview {
            view.composer.set_busy(false);
            view.composer.set_ready(false);
            view.composer.set_enabled(false);
            view.composer
                .set_permission_state(PermissionMode::Interactive, true, false);
            view.exited_label
                .set_text(text(Key::ChatSessionExitedLabel));
            view.refresh_exited_bar();
            view.welcome_box.set_title(text(Key::Loading));
            view.load_history_preview_transcript();
        } else {
            view.subscribe_events();
        }
        view
    }

    pub fn can_cancel_with_escape(&self) -> bool {
        !self.exited.get()
            && (matches!(
                self.session_state.get(),
                SessionState::Running | SessionState::AwaitingApproval
            ) || !self.pending_submits.borrow().is_empty())
    }

    pub fn has_visible_popover(&self) -> bool {
        self.composer.has_visible_popover()
            || has_visible_popover_descendant(self.widget.upcast_ref())
    }

    fn has_visible_window_dialog(&self) -> bool {
        self.widget
            .root()
            .and_then(|r| r.downcast::<adw::ApplicationWindow>().ok())
            .is_some_and(|w| w.visible_dialog().is_some())
    }

    pub fn has_focused_user_input_entry(&self) -> bool {
        self.turns
            .borrow()
            .values()
            .any(|card| card.has_focused_user_input_entry())
    }

    pub fn handle_escape_key(
        self: &Rc<Self>,
        key: gdk::Key,
        mods: gdk::ModifierType,
    ) -> glib::Propagation {
        if !is_unmodified_escape(key, mods)
            || !self.widget.is_visible()
            || self.composer.is_ime_preediting()
            || self.has_focused_user_input_entry()
            || self.has_visible_popover()
            || self.has_visible_window_dialog()
            || !self.can_cancel_with_escape()
        {
            return glib::Propagation::Proceed;
        }
        self.cancel_turn();
        glib::Propagation::Stop
    }

    fn bind_scroll_and_resize(self: &Rc<Self>) {
        let vadj = self.scroll.vadjustment();
        vadj.connect_value_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |adj| {
                let val = adj.value();
                let page = adj.page_size();
                let upper = adj.upper();
                if this.suppressing_scroll.get() {
                    this.bottom_tracking
                        .borrow_mut()
                        .on_programmatic_scroll(val, upper);
                    return;
                }
                let had_anchor = this.pending_user_input_anchor.borrow_mut().take().is_some();
                let mut tracking = this.bottom_tracking.borrow_mut();
                if had_anchor && !TimelineBottomTracking::is_at_bottom(val, page, upper) {
                    tracking.on_anchor_top(val, upper);
                } else {
                    tracking.on_value_changed(val, page, upper);
                }
                drop(tracking);
                if val <= HISTORY_AUTOLOAD_TOP_MARGIN_PX
                    && !this.pending_older_entries.borrow().is_empty()
                {
                    this.load_older_history_batch();
                }
                if this.width_relayout_pending.get() {
                    this.relayout_visible_diagram_cards(this.content_width.get());
                }
            }
        ));
        vadj.connect_upper_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.scroll_to_bottom_if_sticky()
        ));
        vadj.connect_page_size_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.scroll_to_bottom_if_sticky()
        ));
        self.messages_box.connect_map(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.scroll_to_bottom_if_sticky()
        ));

        let hadj = self.scroll.hadjustment();
        hadj.connect_page_size_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |adj| {
                if this.torn_down.get() {
                    return;
                }
                let width = (adj.page_size().min(820.0) - 40.0).max(240.0);
                if adj.page_size() <= 160.0 {
                    return;
                }
                if (this.content_width.get() - width).abs() < 4.0 {
                    return;
                }
                this.content_width.set(width);
                if let Some(old) = this.resize_source.borrow_mut().take() {
                    old.remove();
                }
                let source = glib::timeout_add_local_once(
                    Duration::from_millis(45),
                    glib::clone!(
                        #[weak]
                        this,
                        move || {
                            this.resize_source.borrow_mut().take();
                            if this.torn_down.get() {
                                return;
                            }
                            let latest = this.content_width.get();
                            this.width_relayout_pending.set(true);
                            this.relayout_visible_diagram_cards(latest);
                        }
                    ),
                );
                *this.resize_source.borrow_mut() = Some(source);
            }
        ));
    }

    fn card_intersects_viewport(&self, widget: &gtk4::Widget) -> bool {
        let adj = self.scroll.vadjustment();
        let page = adj.page_size();
        if page <= 0.0 || !self.messages_box.is_mapped() {
            return false;
        }
        let Some(bounds) = widget.compute_bounds(&self.messages_box) else {
            return false;
        };
        let top = f64::from(bounds.y());
        let bottom = top + f64::from(bounds.height());
        let view_top = adj.value() - 160.0;
        let view_bottom = adj.value() + page + 160.0;
        bottom >= view_top && top <= view_bottom
    }

    fn relayout_visible_diagram_cards(&self, width: f64) {
        let restored = self.restored_cards.borrow().clone();
        let turns: Vec<Rc<AssistantTurnCard>> = self.turns.borrow().values().cloned().collect();
        for card in restored.into_iter().chain(turns) {
            if card.has_diagrams() && self.card_intersects_viewport(card.widget.upcast_ref()) {
                card.relayout_to_width(width);
            } else {
                card.update_content_width(width);
            }
        }
    }

    fn load_history_preview_transcript(self: &Rc<Self>) {
        let id = self.session_id.clone();
        self.worker.call(
            move |state| {
                state
                    .host
                    .as_ref()?
                    .load_session_transcript(&id)
                    .ok()
                    .flatten()
                    .map(|raw| transcript::parse_transcript(&raw))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |parsed_transcript: Option<transcript::ParsedTranscript>| {
                    if this.torn_down.get() {
                        return;
                    }
                    let restored = parsed_transcript
                        .is_some_and(|parsed| this.restore_parsed_transcript(parsed));
                    if !restored && this.timeline.borrow().is_empty() {
                        this.welcome_box
                            .set_title(text(Key::ChatSessionExitedLabel));
                    }
                }
            ),
        );
    }

    fn cancel_resubscribe(&self) {
        self.sub_generation
            .set(self.sub_generation.get().wrapping_add(1));
        if let Some(source) = self.resubscribe_timer.borrow_mut().take() {
            source.remove();
        }
    }

    fn schedule_resubscribe(self: &Rc<Self>) {
        if self.torn_down.get() || self.exited.get() || self.history_preview.get() {
            return;
        }
        if let Some(old) = self.resubscribe_timer.borrow_mut().take() {
            old.remove();
        }
        let attempt = self.resubscribe_attempt.get();
        let shift = attempt.min(6);
        let delay_ms = RESUBSCRIBE_BASE_BACKOFF_MS
            .saturating_mul(1u64 << shift)
            .min(RESUBSCRIBE_MAX_BACKOFF_MS);
        self.resubscribe_attempt.set(attempt.saturating_add(1));
        let expected_gen = self.sub_generation.get();
        let source = glib::timeout_add_local_once(
            Duration::from_millis(delay_ms),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.resubscribe_timer.borrow_mut().take();
                    if this.torn_down.get()
                        || this.exited.get()
                        || this.history_preview.get()
                        || this.sub_generation.get() != expected_gen
                    {
                        return;
                    }
                    this.subscribe_events();
                }
            ),
        );
        *self.resubscribe_timer.borrow_mut() = Some(source);
    }

    fn reconcile_live_turns_for_resubscribe(&self) {
        let incomplete_turns: Vec<TurnId> = {
            let completed = self.completed_turns.borrow();
            self.turns
                .borrow()
                .keys()
                .copied()
                .filter(|turn| !completed.contains(turn))
                .collect()
        };
        for turn in &incomplete_turns {
            if let Some(card) = self.turns.borrow_mut().remove(turn) {
                card.teardown();
                self.messages_box.remove(&card.widget);
            }
            self.turn_usage.borrow_mut().remove(turn);
        }
        if !incomplete_turns.is_empty() {
            let incomplete_set: BTreeSet<TurnId> = incomplete_turns.into_iter().collect();
            self.timeline.borrow_mut().retain(|item| match item {
                TimelineItem::LiveAssistant(turn) => !incomplete_set.contains(turn),
                _ => true,
            });
        }
        self.active_turn.set(None);
        self.pending_approvals.borrow_mut().clear();
        self.hidden_auto_approvals.borrow_mut().clear();
        self.pending_user_inputs.borrow_mut().clear();
        self.pending_user_input_summaries.borrow_mut().clear();
        self.resolved_user_inputs.borrow_mut().clear();
    }

    fn subscribe_events(self: &Rc<Self>) {
        if self.torn_down.get() || self.exited.get() || self.history_preview.get() {
            return;
        }
        if let Some(old) = self.resubscribe_timer.borrow_mut().take() {
            old.remove();
        }
        let expected_gen = self.sub_generation.get().wrapping_add(1);
        self.sub_generation.set(expected_gen);
        let id = self.session_id.clone();
        let is_resubscribe = self.initial_subscribed.get();
        self.worker.call(
            move |state| {
                let host = state.host.as_ref()?;
                let transcript = if is_resubscribe {
                    None
                } else {
                    host.load_session_transcript(&id)
                        .ok()
                        .flatten()
                        .map(|raw| transcript::parse_transcript(&raw))
                };
                let initial_draft = if is_resubscribe {
                    None
                } else {
                    host.session_initial_draft(&id)
                };
                let shared = Arc::new(EventPumpShared {
                    state: Mutex::new(EventPumpState {
                        queue: VecDeque::new(),
                        wake_pending: false,
                        disconnected: false,
                        stop: false,
                        notified: false,
                    }),
                    condvar: Condvar::new(),
                });
                let wake_cb = {
                    let shared = shared.clone();
                    Arc::new(move || {
                        if let Ok(mut guard) = shared.state.lock() {
                            guard.notified = true;
                            shared.condvar.notify_all();
                        }
                    }) as Arc<dyn Fn() + Send + Sync>
                };
                let (history, receiver) =
                    host.subscribe_session_events_with_wake(&id, Some(wake_cb))?;
                let pending_inputs = state.pending_user_inputs(&id);
                Some((
                    transcript,
                    (history, receiver, shared),
                    pending_inputs,
                    initial_draft,
                ))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |loaded: Option<BootstrapData>| {
                    if this.torn_down.get()
                        || this.exited.get()
                        || this.sub_generation.get() != expected_gen
                    {
                        return;
                    }
                    if let Some((
                        parsed_transcript,
                        (history, receiver, shared),
                        pending_inputs,
                        initial_draft,
                    )) = loaded
                    {
                        this.resubscribe_attempt.set(0);
                        if this.initial_subscribed.get() {
                            this.reconcile_live_turns_for_resubscribe();
                        } else {
                            if let Some(parsed) = parsed_transcript {
                                this.restore_parsed_transcript(parsed);
                            }
                            this.initial_subscribed.set(true);
                        }
                        this.apply_initial_events(history);
                        this.apply_pending_user_inputs(pending_inputs);
                        if !this.initial_draft_applied.get()
                            && this.timeline.borrow().is_empty()
                            && let Some(draft) = initial_draft
                            && this.composer.set_draft_if_empty(&draft)
                        {
                            this.initial_draft_applied.set(true);
                        }
                        this.start_polling(receiver, shared);
                    } else {
                        this.schedule_resubscribe();
                    }
                }
            ),
        );
    }

    pub fn apply_initial_events(self: &Rc<Self>, events: Vec<HostSessionEvent>) {
        let mut duplicate_approvals = BTreeSet::new();
        let mut duplicate_user_inputs = BTreeSet::new();
        if self.restored_history.get() && !self.is_resumed.get() {
            let stored: Vec<((TurnOrigin, String), bool)> = {
                let timeline = self.timeline.borrow();
                let mut rows = Vec::new();
                for (index, item) in timeline.iter().enumerate() {
                    let submission = match item {
                        TimelineItem::User(text) => (TurnOrigin::User, text.clone()),
                        TimelineItem::Governance(origin, text) => (*origin, text.clone()),
                        TimelineItem::RestoredAssistant(_) | TimelineItem::LiveAssistant(_) => {
                            continue;
                        }
                    };
                    let has_reply = matches!(
                        timeline.get(index + 1),
                        Some(TimelineItem::RestoredAssistant(_))
                    );
                    rows.push((submission, has_reply));
                }
                rows
            };
            let backlog: Vec<(TurnId, (TurnOrigin, String))> = events
                .iter()
                .filter_map(|event| match event {
                    HostSessionEvent::TurnSubmitted { turn, text, origin } => {
                        Some((*turn, (*origin, text.clone())))
                    }
                    _ => None,
                })
                .collect();
            if let Some((stored_start, offset, matched)) =
                align_transcript_with_backlog(&stored, &backlog)
            {
                let mut applied = self.applied_submitted_turns.borrow_mut();
                let mut completed = self.completed_turns.borrow_mut();
                for (turn_id, _) in &backlog[..offset] {
                    applied.insert(*turn_id);
                    completed.insert(*turn_id);
                }
                for ((_, has_reply), (turn_id, _)) in stored[stored_start..stored_start + matched]
                    .iter()
                    .zip(backlog[offset..offset + matched].iter())
                {
                    applied.insert(*turn_id);
                    if *has_reply {
                        completed.insert(*turn_id);
                    }
                }
            }
        }

        for event in events {
            match &event {
                HostSessionEvent::Agent(AgentEvent::ApprovalRequested(request))
                    if self.completed_turns.borrow().contains(&request.turn) =>
                {
                    duplicate_approvals.insert(request.id);
                    continue;
                }
                HostSessionEvent::Agent(AgentEvent::ApprovalResolved { id, .. })
                    if duplicate_approvals.contains(id) =>
                {
                    continue;
                }
                HostSessionEvent::Agent(AgentEvent::UserInputRequested(request))
                    if self.completed_turns.borrow().contains(&request.turn) =>
                {
                    duplicate_user_inputs.insert(request.id);
                    continue;
                }
                HostSessionEvent::Agent(AgentEvent::UserInputResolved { id, .. })
                    if duplicate_user_inputs.contains(id) =>
                {
                    continue;
                }
                _ => {}
            }
            self.apply_event(event);
        }
    }

    pub fn apply_pending_user_inputs(self: &Rc<Self>, requests: Vec<UserInputRequest>) {
        for request in requests {
            if self.completed_turns.borrow().contains(&request.turn)
                || self.resolved_user_inputs.borrow().contains(&request.id)
                || self.pending_user_inputs.borrow().contains_key(&request.id)
            {
                continue;
            }
            self.apply_event(HostSessionEvent::Agent(AgentEvent::UserInputRequested(
                request,
            )));
        }
    }

    fn start_polling(
        self: &Rc<Self>,
        receiver: Receiver<HostSessionEvent>,
        shared: Arc<EventPumpShared>,
    ) {
        self.stop_event_pump();
        if self.torn_down.get() || self.exited.get() {
            return;
        }
        let pump_id = NEXT_EVENT_PUMP_ID.fetch_add(1, Ordering::Relaxed);
        SESSION_WAKE_REGISTRY.with(|registry| {
            registry.borrow_mut().insert(pump_id, Rc::downgrade(self));
        });
        *self.event_pump.borrow_mut() = Some(EventPumpHandle {
            id: pump_id,
            shared: shared.clone(),
        });
        self.event_sub_active.set(true);

        let main_context = glib::MainContext::default();
        let _ = std::thread::Builder::new()
            .name("anulus-session-events".to_owned())
            .spawn(move || {
                loop {
                    let mut disconnected = false;
                    let mut drained = false;
                    let mut should_wake = false;
                    let mut batch = Vec::new();
                    for _ in 0..EVENT_PUMP_MAX_BATCH {
                        match receiver.try_recv() {
                            Ok(event) => batch.push(event),
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                disconnected = true;
                                break;
                            }
                        }
                    }
                    if !batch.is_empty() || disconnected {
                        drained = true;
                        let Ok(mut guard) = shared.state.lock() else {
                            break;
                        };
                        if guard.stop {
                            break;
                        }
                        guard.queue.extend(batch);
                        if disconnected {
                            guard.disconnected = true;
                        }
                        if !guard.wake_pending {
                            guard.wake_pending = true;
                            should_wake = true;
                        }
                    }
                    if should_wake {
                        main_context.invoke(move || {
                            ChatSessionView::drain_event_pump(pump_id);
                        });
                    }
                    if disconnected {
                        break;
                    }
                    if drained {
                        continue;
                    }
                    let Ok(mut guard) = shared.state.lock() else {
                        break;
                    };
                    while !guard.stop && !guard.notified {
                        guard = match shared.condvar.wait(guard) {
                            Ok(next) => next,
                            Err(_) => return,
                        };
                    }
                    if guard.stop {
                        break;
                    }
                    guard.notified = false;
                }
            });
    }

    fn drain_event_pump(pump_id: u64) {
        let view = SESSION_WAKE_REGISTRY.with(|registry| {
            registry
                .borrow()
                .get(&pump_id)
                .and_then(std::rc::Weak::upgrade)
        });
        let Some(this) = view else {
            SESSION_WAKE_REGISTRY.with(|registry| {
                registry.borrow_mut().remove(&pump_id);
            });
            return;
        };
        let shared = match this.event_pump.borrow().as_ref() {
            Some(handle) if handle.id == pump_id => handle.shared.clone(),
            _ => return,
        };
        let (batch, has_more, disconnected, stopped) = {
            let Ok(mut guard) = shared.state.lock() else {
                this.stop_event_pump();
                return;
            };
            guard.wake_pending = false;
            if guard.stop {
                (Vec::new(), false, false, true)
            } else {
                let mut batch = Vec::with_capacity(guard.queue.len().min(EVENT_PUMP_MAX_BATCH));
                for _ in 0..EVENT_PUMP_MAX_BATCH {
                    match guard.queue.pop_front() {
                        Some(event) => batch.push(event),
                        None => break,
                    }
                }
                let has_more = !guard.queue.is_empty();
                if has_more {
                    guard.wake_pending = true;
                }
                (batch, has_more, guard.disconnected, false)
            }
        };
        if stopped || this.torn_down.get() {
            this.stop_event_pump();
            return;
        }
        #[cfg(test)]
        this.wake_count.set(this.wake_count.get().saturating_add(1));
        for event in batch {
            if this.torn_down.get() {
                this.stop_event_pump();
                return;
            }
            this.apply_event(event);
        }
        if has_more {
            glib::idle_add_local_once(move || {
                ChatSessionView::drain_event_pump(pump_id);
            });
        } else if disconnected {
            this.stop_event_pump();
            if !this.torn_down.get() && !this.exited.get() && !this.history_preview.get() {
                this.schedule_resubscribe();
            }
        }
    }

    fn stop_event_pump(&self) {
        self.event_sub_active.set(false);
        if let Some(handle) = self.event_pump.borrow_mut().take() {
            SESSION_WAKE_REGISTRY.with(|registry| {
                registry.borrow_mut().remove(&handle.id);
            });
            if let Ok(mut guard) = handle.shared.state.lock() {
                guard.stop = true;
                guard.queue.clear();
                handle.shared.condvar.notify_all();
            }
        }
    }

    pub fn restore_parsed_transcript(
        self: &Rc<Self>,
        parsed: transcript::ParsedTranscript,
    ) -> bool {
        if parsed.truncated {
            self.truncated_strip.set_visible(true);
        }
        if parsed.entries.is_empty() {
            return false;
        }
        self.render_restored_entries(&parsed.entries, false);
        self.restored_history.set(true);
        self.force_scroll_to_bottom();
        true
    }

    #[cfg(test)]
    pub fn restore_from_transcript_json(self: &Rc<Self>, raw: &str) -> bool {
        self.restore_parsed_transcript(transcript::parse_transcript(raw))
    }

    pub fn apply_acp_replay(self: &Rc<Self>, replayed: &[ReplayedEntry]) -> bool {
        if self.history_preview.get() || self.restored_history.get() {
            return false;
        }
        let mut scrubbed = replayed.to_vec();
        let filter = self.worker.output_filter();
        scrub_replayed_entries(&mut scrubbed, filter.as_deref());
        let entries = transcript::from_replayed_entries(&scrubbed);
        if entries.is_empty() {
            return false;
        }
        self.render_restored_entries(&entries, true);
        self.restored_history.set(true);
        self.mark_transcript_dirty();
        self.persist_transcript();
        self.force_scroll_to_bottom();
        true
    }

    fn render_restored_entries(self: &Rc<Self>, entries: &[TranscriptEntry], prepend: bool) {
        if !prepend && entries.len() > INITIAL_RESTORED_ENTRIES {
            let split_idx = entries.len() - INITIAL_RESTORED_ENTRIES;
            *self.pending_older_entries.borrow_mut() = entries[..split_idx].to_vec();
            self.mount_restored_slice(&entries[split_idx..], false);
            return;
        }
        self.mount_restored_slice(entries, prepend);
    }

    fn load_older_history_batch(self: &Rc<Self>) -> usize {
        if self.torn_down.get() || self.loading_older_history.replace(true) {
            return 0;
        }
        let batch: Vec<TranscriptEntry> = {
            let mut pending = self.pending_older_entries.borrow_mut();
            if pending.is_empty() {
                self.loading_older_history.set(false);
                return 0;
            }
            let take = pending.len().min(RESTORED_LOAD_BATCH);
            let start = pending.len() - take;
            pending.split_off(start)
        };
        let count = batch.len();
        let adj = self.scroll.vadjustment();
        let old_upper = adj.upper();
        let old_value = adj.value();
        self.mount_restored_slice(&batch, true);
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                this.loading_older_history.set(false);
                if this.torn_down.get() {
                    return;
                }
                let adj = this.scroll.vadjustment();
                let delta = adj.upper() - old_upper;
                if delta > 0.0 {
                    this.suppressing_scroll.set(true);
                    adj.set_value((old_value + delta).max(adj.lower()));
                    this.bottom_tracking
                        .borrow_mut()
                        .on_programmatic_scroll(adj.value(), adj.upper());
                    this.suppressing_scroll.set(false);
                }
            }
        ));
        count
    }

    fn mount_restored_slice(self: &Rc<Self>, entries: &[TranscriptEntry], prepend: bool) {
        self.welcome_box.set_visible(false);
        let width = self.current_measure_width();
        let dark = self.dark.get();
        let mut widgets: Vec<gtk4::Widget> = Vec::with_capacity(entries.len());
        let mut new_timeline: Vec<TimelineItem> = Vec::with_capacity(entries.len());
        let mut new_bubbles = Vec::new();
        let mut new_gov_cards = Vec::new();
        let mut new_restored_cards = Vec::new();

        for entry in entries {
            match entry {
                TranscriptEntry::User { text } => {
                    let bubble = UserBubble::new_with_remote(
                        text,
                        self.cwd.clone(),
                        self.home.clone(),
                        dark,
                        self.is_remote,
                        self.callbacks.on_open.clone(),
                    );
                    widgets.push(bubble.widget.clone().upcast());
                    new_bubbles.push(bubble);
                    new_timeline.push(TimelineItem::User(text.clone()));
                }
                TranscriptEntry::Governance { origin, text } => {
                    let card = GovernanceCard::new_with_options(
                        *origin,
                        text,
                        self.cwd.clone(),
                        self.home.clone(),
                        dark,
                        self.is_remote,
                        self.callbacks.on_open.clone(),
                        Some(self.callbacks.on_open_session.clone()),
                    );
                    widgets.push(card.widget.clone().upcast());
                    new_gov_cards.push(card);
                    new_timeline.push(TimelineItem::Governance(*origin, text.clone()));
                }
                TranscriptEntry::Assistant(assistant) => {
                    let card = AssistantTurnCard::new_with_remote(
                        self.cwd.clone(),
                        self.home.clone(),
                        dark,
                        width,
                        self.is_remote,
                        self.callbacks.on_open.clone(),
                        self.on_decide.clone(),
                    );
                    card.set_user_input_callbacks(
                        self.on_user_input_submit.clone(),
                        self.on_user_input_decline.clone(),
                    );
                    card.set_on_rendered(self.on_card_rendered.clone());
                    card.populate_from_transcript(assistant);
                    widgets.push(card.widget.clone().upcast());
                    new_restored_cards.push(card);
                    new_timeline.push(TimelineItem::RestoredAssistant(assistant.clone()));
                }
            }
        }

        if prepend {
            let mut anchor: Option<gtk4::Widget> = Some(self.welcome_box.clone().upcast());
            for child in widgets {
                self.messages_box
                    .insert_child_after(&child, anchor.as_ref());
                anchor = Some(child);
            }
            let mut bubbles = self.user_bubbles.borrow_mut();
            new_bubbles.append(&mut *bubbles);
            *bubbles = new_bubbles;
            let mut govs = self.gov_cards.borrow_mut();
            new_gov_cards.append(&mut *govs);
            *govs = new_gov_cards;
            let mut restored = self.restored_cards.borrow_mut();
            new_restored_cards.append(&mut *restored);
            *restored = new_restored_cards;
            let mut timeline = self.timeline.borrow_mut();
            new_timeline.append(&mut *timeline);
            *timeline = new_timeline;
        } else {
            for child in widgets {
                self.messages_box.append(&child);
            }
            self.user_bubbles.borrow_mut().extend(new_bubbles);
            self.gov_cards.borrow_mut().extend(new_gov_cards);
            self.restored_cards.borrow_mut().extend(new_restored_cards);
            self.timeline.borrow_mut().extend(new_timeline);
        }
    }

    fn maybe_load_acp_replay(self: &Rc<Self>) {
        if self.torn_down.get()
            || self.history_preview.get()
            || self.restored_history.get()
            || self.acp_replay_checked.replace(true)
        {
            return;
        }
        let id = self.session_id.clone();
        self.worker.call(
            move |state| state.session_replayed_entries(&id),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |replayed: Vec<ReplayedEntry>| {
                    if this.torn_down.get() {
                        return;
                    }
                    if !replayed.is_empty() {
                        this.apply_acp_replay(&replayed);
                    }
                }
            ),
        );
    }

    fn refresh_controls_from_host(self: &Rc<Self>, trigger_restore: bool) {
        if self.torn_down.get() {
            return;
        }
        let id = self.session_id.clone();
        self.worker.call(
            move |state| state.session_controls(&id),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |controls| {
                    if this.torn_down.get() {
                        return;
                    }
                    if let Some(controls) = controls {
                        this.apply_controls(controls, trigger_restore);
                    } else if trigger_restore {
                        this.maybe_restore_preferred_controls();
                    }
                }
            ),
        );
    }

    fn apply_controls(self: &Rc<Self>, mut controls: SessionControls, trigger_restore: bool) {
        let filter = self.worker.output_filter();
        if let Some(filter) = filter.as_deref() {
            crate::worker::scrub_controls(&mut controls, filter);
        }
        self.composer.set_output_filter(filter);
        if *self.controls.borrow() != controls {
            *self.controls.borrow_mut() = controls.clone();
        }
        let fallback = self.fallback_model.borrow().clone();
        self.composer.set_controls(&controls, fallback.as_deref());
        if trigger_restore {
            self.maybe_restore_preferred_controls();
        }
    }

    fn is_ready(&self) -> bool {
        !self.exited.get()
            && !matches!(
                self.session_state.get(),
                SessionState::Starting
                    | SessionState::Handshaking
                    | SessionState::Opening
                    | SessionState::Closing
                    | SessionState::Exited
            )
    }

    fn is_busy(&self) -> bool {
        !self.exited.get()
            && matches!(
                self.session_state.get(),
                SessionState::Running | SessionState::AwaitingApproval | SessionState::Cancelling
            )
    }

    fn sync_composer_busy(&self) {
        let turn_busy = self.is_busy();
        let has_pending_submits = !self.exited.get() && !self.pending_submits.borrow().is_empty();
        self.composer.set_busy(turn_busy || has_pending_submits);
    }

    pub fn maybe_restore_preferred_controls(self: &Rc<Self>) {
        if self.torn_down.get()
            || self.exited.get()
            || self.is_dispatched_job.get()
            || self.user_selected_controls.get()
            || self.applied_engine_prefs.get()
            || self.restoring_prefs_in_flight.get()
            || self.control_selection_in_flight.get()
        {
            return;
        }
        let engine = self.engine.borrow().trim().to_owned();
        if engine.is_empty() {
            return;
        }
        let controls = self.controls.borrow().clone();
        if controls.models.is_empty() && controls.thought_levels.is_empty() {
            return;
        }
        let engine_pref = self.ui_prefs.engine_controls(&engine);
        let session_pref = self.ui_prefs.session_controls(&self.session_id);
        if engine_pref.is_none() && session_pref.is_none() {
            self.applied_engine_prefs.set(true);
            self.pending_pref_restore.set(false);
            return;
        }

        let explicit_model = self.explicit_requested_model.borrow().clone();
        let resumed = self.is_resumed.get() || self.restored_history.get();
        let allow_engine_model = explicit_model.is_none() && !resumed;
        let saved_model = session_pref
            .as_ref()
            .and_then(|pref| pref.model_id.as_deref())
            .or_else(|| {
                allow_engine_model
                    .then(|| {
                        engine_pref
                            .as_ref()
                            .and_then(|pref| pref.model_id.as_deref())
                    })
                    .flatten()
            });
        let use_engine_thought = resumed
            || allow_engine_model
            || (explicit_model.is_some()
                && explicit_model.as_deref()
                    == engine_pref
                        .as_ref()
                        .and_then(|pref| pref.model_id.as_deref()));
        let saved_thought = session_pref
            .as_ref()
            .and_then(|pref| pref.thought_level_id.as_deref())
            .or_else(|| {
                use_engine_thought
                    .then(|| {
                        engine_pref
                            .as_ref()
                            .and_then(|pref| pref.thought_level_id.as_deref())
                    })
                    .flatten()
            });

        let target_model = saved_model
            .filter(|id| {
                controls.models.iter().any(|opt| opt.id == *id)
                    && controls.current_model_id.as_deref() != Some(*id)
            })
            .map(str::to_owned);
        let target_thought = saved_thought
            .filter(|id| {
                controls.thought_levels.iter().any(|opt| opt.id == *id)
                    && controls.current_thought_level_id.as_deref() != Some(*id)
            })
            .map(str::to_owned);

        let waiting_for_catalog = (saved_model.is_some() && controls.models.is_empty())
            || (saved_thought.is_some() && controls.thought_levels.is_empty());

        if target_model.is_none() && target_thought.is_none() {
            if waiting_for_catalog {
                self.pending_pref_restore.set(true);
            } else {
                self.applied_engine_prefs.set(true);
                self.pending_pref_restore.set(false);
            }
            return;
        }

        if !self.is_ready() || self.is_busy() {
            self.pending_pref_restore.set(true);
            return;
        }

        self.pending_pref_restore.set(false);
        self.restoring_prefs_in_flight.set(true);

        let sid = self.session_id.clone();
        if let Some(model_id) = target_model {
            let target_model_clone = model_id.clone();
            self.worker.call::<Outcome<Option<SessionControls>>>(
                move |state| {
                    let host = state.host()?;
                    host.set_session_model(&sid, target_model_clone)
                        .map_err(|error| state.error(error))?;
                    Ok(state.session_controls(&sid))
                },
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |result| {
                        this.restoring_prefs_in_flight.set(false);
                        if this.torn_down.get() || this.exited.get() {
                            return;
                        }
                        match result {
                            Ok(fetched) => {
                                if let Some(next_controls) = fetched {
                                    this.apply_controls(next_controls, false);
                                } else {
                                    this.controls.borrow_mut().current_model_id =
                                        Some(model_id.clone());
                                    let controls = this.controls.borrow().clone();
                                    let fallback = this.fallback_model.borrow().clone();
                                    this.composer.set_controls(&controls, fallback.as_deref());
                                }
                                // Re-run so saved thought_level applies against updated model catalog.
                                this.maybe_restore_preferred_controls();
                            }
                            Err(error) => {
                                if is_transient_restore_error(&error) {
                                    this.pending_pref_restore.set(true);
                                } else {
                                    this.applied_engine_prefs.set(true);
                                }
                            }
                        }
                        this.drain_pending_submits();
                    }
                ),
            );
        } else if let Some(level_id) = target_thought {
            let level_clone = level_id.clone();
            self.worker.call::<Outcome<Option<SessionControls>>>(
                move |state| {
                    let host = state.host()?;
                    host.set_session_thought_level(&sid, level_clone)
                        .map_err(|error| state.error(error))?;
                    Ok(state.session_controls(&sid))
                },
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |result| {
                        this.restoring_prefs_in_flight.set(false);
                        if this.torn_down.get() || this.exited.get() {
                            return;
                        }
                        match result {
                            Ok(fetched) => {
                                if let Some(next_controls) = fetched {
                                    this.apply_controls(next_controls, false);
                                } else {
                                    this.controls.borrow_mut().current_thought_level_id =
                                        Some(level_id.clone());
                                    let controls = this.controls.borrow().clone();
                                    let fallback = this.fallback_model.borrow().clone();
                                    this.composer.set_controls(&controls, fallback.as_deref());
                                }
                                this.applied_engine_prefs.set(true);
                                this.pending_pref_restore.set(false);
                            }
                            Err(error) => {
                                if is_transient_restore_error(&error) {
                                    this.pending_pref_restore.set(true);
                                } else {
                                    this.applied_engine_prefs.set(true);
                                }
                            }
                        }
                        this.drain_pending_submits();
                    }
                ),
            );
        } else {
            self.restoring_prefs_in_flight.set(false);
            self.drain_pending_submits();
        }
    }

    fn begin_plan_turn(&self, turn: TurnId) {
        if self.latest_plan_turn.get().is_none_or(|last| turn > last) {
            self.latest_plan_turn.set(Some(turn));
            self.plan_bar.clear();
        }
    }

    pub fn apply_event(self: &Rc<Self>, event: HostSessionEvent) {
        match event {
            HostSessionEvent::TurnSubmitted {
                turn,
                text: content,
                origin,
            } => {
                if !self.applied_submitted_turns.borrow_mut().insert(turn) {
                    return;
                }
                self.begin_plan_turn(turn);
                self.welcome_box.set_visible(false);
                if origin == TurnOrigin::User {
                    let bubble = UserBubble::new_with_remote(
                        &content,
                        self.cwd.clone(),
                        self.home.clone(),
                        self.dark.get(),
                        self.is_remote,
                        self.callbacks.on_open.clone(),
                    );
                    self.messages_box.append(&bubble.widget);
                    self.user_bubbles.borrow_mut().push(bubble);
                    self.timeline.borrow_mut().push(TimelineItem::User(content));
                    self.bottom_tracking.borrow_mut().on_force_bottom();
                } else {
                    let card = GovernanceCard::new_with_options(
                        origin,
                        &content,
                        self.cwd.clone(),
                        self.home.clone(),
                        self.dark.get(),
                        self.is_remote,
                        self.callbacks.on_open.clone(),
                        Some(self.callbacks.on_open_session.clone()),
                    );
                    self.messages_box.append(&card.widget);
                    self.gov_cards.borrow_mut().push(card);
                    self.timeline
                        .borrow_mut()
                        .push(TimelineItem::Governance(origin, content));
                }
                self.ensure_turn_card(turn);
                self.active_turn.set(Some(turn));
                if self.pending_approvals.borrow().is_empty()
                    && self.pending_user_inputs.borrow().is_empty()
                {
                    self.session_state.set(SessionState::Running);
                }
                self.composer.set_ready(true);
                self.sync_composer_busy();
                self.mark_transcript_dirty();
                self.persist_transcript();
                self.force_scroll_to_bottom();
            }
            HostSessionEvent::QueueUpdated(items) => {
                self.set_queued_user_turns(items);
            }
            HostSessionEvent::Agent(agent_event) => self.apply_agent_event(agent_event),
        }
    }

    fn apply_agent_event(self: &Rc<Self>, event: AgentEvent) {
        match event {
            AgentEvent::Ready {
                identity,
                capabilities,
            } => {
                self.live_stream_state.set(LiveStreamState::Ready);
                *self.engine_session_id.borrow_mut() = Some(identity.engine_session_id);
                *self.capabilities.borrow_mut() = Some(capabilities);
                self.composer.set_output_filter(self.worker.output_filter());
                if let Some(model) = identity.model.session_confirmed {
                    *self.fallback_model.borrow_mut() = Some(self.worker.redact_text(model.0));
                    let controls = self.controls.borrow().clone();
                    let fallback = self.fallback_model.borrow().clone();
                    self.composer.set_controls(&controls, fallback.as_deref());
                }
                if self.exited.replace(false) {
                    self.abnormal_exit.set(false);
                    self.session_state.set(SessionState::Ready);
                } else if matches!(
                    self.session_state.get(),
                    SessionState::Starting
                        | SessionState::Handshaking
                        | SessionState::Opening
                        | SessionState::Closing
                        | SessionState::Exited
                ) {
                    self.session_state.set(SessionState::Ready);
                }
                self.composer.set_enabled(true);
                self.composer.set_ready(true);
                self.sync_composer_busy();
                self.welcome_box.set_title(text(Key::ChatWelcomeHint));
                self.refresh_exited_bar();
                self.refresh_queued_visibility();
                self.refresh_controls_from_host(true);
                self.maybe_load_acp_replay();
                self.maybe_restore_preferred_controls();
            }
            AgentEvent::ControlsUpdated(controls) => {
                self.apply_controls(controls, true);
            }
            AgentEvent::TurnStarted { turn } => {
                if self.completed_turns.borrow().contains(&turn) {
                    return;
                }
                self.begin_plan_turn(turn);
                self.welcome_box.set_visible(false);
                self.ensure_turn_card(turn);
                self.active_turn.set(Some(turn));
                if self.pending_approvals.borrow().is_empty()
                    && self.pending_user_inputs.borrow().is_empty()
                {
                    self.session_state.set(SessionState::Running);
                }
                self.composer.set_ready(true);
                self.sync_composer_busy();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::TextDelta { turn, item, text } => {
                if self.completed_turns.borrow().contains(&turn) {
                    return;
                }
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(turn);
                card.append_text_item(item, &text);
                self.mark_transcript_dirty();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ThoughtDelta { turn, item, text } => {
                if self.completed_turns.borrow().contains(&turn) {
                    return;
                }
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(turn);
                card.append_thought(item, &text);
                self.mark_transcript_dirty();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ToolUpdated(mut update) => {
                if self.completed_turns.borrow().contains(&update.turn) {
                    return;
                }
                let filter = self.worker.output_filter();
                scrub_tool_update(&mut update, filter.as_deref());
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(update.turn);
                card.upsert_tool(&update);
                self.mark_transcript_dirty();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::PlanUpdated {
                turn,
                explanation,
                entries,
            } => {
                if self.exited.get()
                    || self.completed_turns.borrow().contains(&turn)
                    || self.latest_plan_turn.get().is_some_and(|last| turn < last)
                {
                    return;
                }
                self.begin_plan_turn(turn);
                let filter = self.worker.output_filter();
                let safe_explanation =
                    explanation.map(|raw| redact_runtime_text(&raw, filter.as_deref()));
                let safe_entries: Vec<PlanEntry> = entries
                    .into_iter()
                    .map(|entry| PlanEntry {
                        content: redact_runtime_text(&entry.content, filter.as_deref()),
                        status: entry.status,
                    })
                    .collect();
                self.plan_bar
                    .update(safe_explanation.as_deref(), &safe_entries);
            }
            AgentEvent::ApprovalRequested(request) => {
                if self.completed_turns.borrow().contains(&request.turn) {
                    return;
                }
                let offers_allow_once = request
                    .options
                    .iter()
                    .any(|option| option.kind == ApprovalOptionKind::AllowOnce);
                if self.permission_mode.get() == PermissionMode::AutoApprove && offers_allow_once {
                    self.hidden_auto_approvals
                        .borrow_mut()
                        .insert(request.id, request);
                    if self.session_state.get() == SessionState::AwaitingApproval
                        && self.pending_approvals.borrow().is_empty()
                        && self.pending_user_inputs.borrow().is_empty()
                    {
                        self.session_state.set(if self.active_turn.get().is_some() {
                            SessionState::Running
                        } else {
                            SessionState::Ready
                        });
                        self.sync_composer_busy();
                    }
                    return;
                }
                self.welcome_box.set_visible(false);
                self.pending_approvals.borrow_mut().insert(request.id);
                self.session_state.set(SessionState::AwaitingApproval);
                self.sync_composer_busy();
                let card = self.ensure_turn_card(request.turn);
                card.add_approval(&request);
                self.mark_transcript_dirty();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::UserInputRequested(mut request) => {
                if self.completed_turns.borrow().contains(&request.turn)
                    || self.resolved_user_inputs.borrow().contains(&request.id)
                    || self.pending_user_inputs.borrow().contains_key(&request.id)
                {
                    return;
                }
                let filter = self.worker.output_filter();
                scrub_user_input_request(&mut request, filter.as_deref());
                // Strictly immune to AutoApprove: always render the inline card and await input.
                self.welcome_box.set_visible(false);
                self.pending_user_inputs
                    .borrow_mut()
                    .insert(request.id, request.clone());
                self.session_state.set(SessionState::AwaitingApproval);
                self.sync_composer_busy();
                let card = self.ensure_turn_card(request.turn);
                if card.add_user_input(&request) {
                    if let Some(widget) = card.user_input_widget(request.id) {
                        self.scroll_to_user_input_if_sticky(&widget);
                    } else {
                        self.scroll_to_bottom_if_sticky();
                    }
                }
            }
            AgentEvent::UserInputResolved { id, disposition } => {
                self.resolved_user_inputs.borrow_mut().insert(id);
                self.pending_user_inputs.borrow_mut().remove(&id);
                let cleared_anchor = self
                    .pending_user_input_anchor
                    .borrow()
                    .as_ref()
                    .is_some_and(|anchor| {
                        self.pending_user_inputs.borrow().is_empty()
                            || anchor.upgrade().is_some_and(|anchored| {
                                self.turns.borrow().values().any(|card| {
                                    card.user_input_widget(id)
                                        .is_some_and(|widget| anchored == widget)
                                })
                            })
                    });
                if cleared_anchor {
                    self.pending_user_input_anchor.borrow_mut().take();
                }
                let submitted_summary = self
                    .pending_user_input_summaries
                    .borrow_mut()
                    .remove(&id)
                    .filter(|_| disposition == UserInputDisposition::Submitted);
                if self.pending_approvals.borrow().is_empty()
                    && self.pending_user_inputs.borrow().is_empty()
                    && self.session_state.get() == SessionState::AwaitingApproval
                {
                    self.session_state.set(if self.active_turn.get().is_some() {
                        SessionState::Running
                    } else {
                        SessionState::Ready
                    });
                    self.sync_composer_busy();
                }
                let turns: Vec<Rc<AssistantTurnCard>> =
                    self.turns.borrow().values().cloned().collect();
                for card in turns {
                    if card.resolve_user_input(id, disposition, submitted_summary.as_deref()) {
                        break;
                    }
                }
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ApprovalResolved { id, disposition } => {
                let hidden = self.hidden_auto_approvals.borrow_mut().remove(&id);
                if let Some(hidden) = hidden {
                    if disposition != ApprovalDisposition::Allowed {
                        self.welcome_box.set_visible(false);
                        let card = self.ensure_turn_card(hidden.turn);
                        card.add_approval(&hidden);
                        card.resolve_approval(id, disposition);
                        self.mark_transcript_dirty();
                        self.schedule_persist_transcript();
                        self.scroll_to_bottom_if_sticky();
                    }
                    if self.session_state.get() == SessionState::AwaitingApproval
                        && self.pending_approvals.borrow().is_empty()
                        && self.pending_user_inputs.borrow().is_empty()
                    {
                        self.session_state.set(if self.active_turn.get().is_some() {
                            SessionState::Running
                        } else {
                            SessionState::Ready
                        });
                        self.sync_composer_busy();
                    }
                    return;
                }
                self.pending_approvals.borrow_mut().remove(&id);
                if self.pending_approvals.borrow().is_empty()
                    && self.pending_user_inputs.borrow().is_empty()
                    && self.session_state.get() == SessionState::AwaitingApproval
                {
                    self.session_state.set(if self.active_turn.get().is_some() {
                        SessionState::Running
                    } else {
                        SessionState::Ready
                    });
                    self.sync_composer_busy();
                }
                let turns: Vec<Rc<AssistantTurnCard>> =
                    self.turns.borrow().values().cloned().collect();
                for card in turns {
                    if card.resolve_approval(id, disposition) {
                        self.mark_transcript_dirty();
                        self.schedule_persist_transcript();
                        break;
                    }
                }
            }
            AgentEvent::UsageUpdated { turn, usage } => match usage.scope {
                UsageScope::Session => {}
                UsageScope::Turn => {
                    if let Some(turn) = turn
                        && !self.completed_turns.borrow().contains(&turn)
                    {
                        self.turn_usage.borrow_mut().insert(turn, usage);
                    }
                }
                UsageScope::Unspecified => {
                    if let Some(turn) = turn
                        && !self.completed_turns.borrow().contains(&turn)
                    {
                        let mut map = self.turn_usage.borrow_mut();
                        if map
                            .get(&turn)
                            .is_none_or(|existing| existing.scope != UsageScope::Turn)
                        {
                            map.insert(turn, usage);
                        }
                    }
                }
            },
            AgentEvent::TurnFinished {
                turn,
                status,
                usage,
                resolved_model,
            } => {
                if !self.completed_turns.borrow_mut().insert(turn) {
                    return;
                }
                self.pending_user_input_anchor.borrow_mut().take();
                let recorded = self.turn_usage.borrow_mut().remove(&turn);
                let effective_usage = match usage {
                    Some(u) => match u.scope {
                        UsageScope::Session => recorded,
                        UsageScope::Turn => Some(u),
                        UsageScope::Unspecified => {
                            if recorded
                                .as_ref()
                                .is_some_and(|existing| existing.scope == UsageScope::Turn)
                            {
                                recorded
                            } else {
                                Some(u)
                            }
                        }
                    },
                    None => recorded,
                };
                self.hidden_auto_approvals
                    .borrow_mut()
                    .retain(|_, request| request.turn != turn);
                let card = self.ensure_turn_card(turn);
                card.cancel_pending_user_inputs();
                let cancelled_ids: Vec<UserInputId> = self
                    .pending_user_inputs
                    .borrow()
                    .iter()
                    .filter(|(_, req)| req.turn == turn)
                    .map(|(id, _)| *id)
                    .collect();
                for id in cancelled_ids {
                    self.pending_user_inputs.borrow_mut().remove(&id);
                    self.resolved_user_inputs.borrow_mut().insert(id);
                    self.pending_user_input_summaries.borrow_mut().remove(&id);
                }
                card.finalize(
                    status,
                    resolved_model.as_ref().map(|m| m.0.as_str()),
                    effective_usage.as_ref(),
                );
                if let Some(model) = resolved_model {
                    *self.fallback_model.borrow_mut() = Some(self.worker.redact_text(model.0));
                    self.composer.set_output_filter(self.worker.output_filter());
                    let controls = self.controls.borrow().clone();
                    let fallback = self.fallback_model.borrow().clone();
                    self.composer.set_controls(&controls, fallback.as_deref());
                }
                if self.active_turn.get() == Some(turn) {
                    self.active_turn.set(None);
                }
                self.pending_approvals.borrow_mut().clear();
                if !self.exited.get() {
                    self.session_state
                        .set(if self.pending_user_inputs.borrow().is_empty() {
                            SessionState::Ready
                        } else {
                            SessionState::AwaitingApproval
                        });
                }
                self.sync_composer_busy();
                if self.pending_pref_restore.get() {
                    self.maybe_restore_preferred_controls();
                }
                self.mark_transcript_dirty();
                self.persist_transcript();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::Error(error) => {
                self.show_runtime_error(&error);
            }
            AgentEvent::Exited(exit) => {
                self.live_stream_state.set(LiveStreamState::Exited);
                self.mark_exited(exit);
            }
        }
    }

    fn ensure_turn_card(&self, turn: TurnId) -> Rc<AssistantTurnCard> {
        if let Some(existing) = self.turns.borrow().get(&turn).cloned() {
            return existing;
        }
        let width = self.current_measure_width();
        let card = AssistantTurnCard::new_with_remote(
            self.cwd.clone(),
            self.home.clone(),
            self.dark.get(),
            width,
            self.is_remote,
            self.callbacks.on_open.clone(),
            self.on_decide.clone(),
        );
        card.set_user_input_callbacks(
            self.on_user_input_submit.clone(),
            self.on_user_input_decline.clone(),
        );
        card.set_on_rendered(self.on_card_rendered.clone());
        let widget = card.widget.clone();
        self.turns.borrow_mut().insert(turn, card.clone());
        self.timeline
            .borrow_mut()
            .push(TimelineItem::LiveAssistant(turn));
        self.messages_box.append(&widget);
        card
    }

    fn current_measure_width(&self) -> f64 {
        let live = f64::from(self.scroll.width()).min(820.0);
        if live > 160.0 {
            (live - 40.0).max(240.0)
        } else {
            self.content_width.get().max(240.0)
        }
    }

    fn set_queued_user_turns(self: &Rc<Self>, items: Vec<QueuedUserTurn>) {
        if *self.queued_user_turns.borrow() == items {
            self.refresh_queued_visibility();
            return;
        }
        *self.queued_user_turns.borrow_mut() = items;
        self.rebuild_queued_rows();
    }

    fn rebuild_queued_rows(self: &Rc<Self>) {
        clear(&self.queued_list);
        let items = self.queued_user_turns.borrow().clone();
        for item in items {
            let row = ui::hbox(8, &["chat-queued-row"]);
            row.set_hexpand(true);

            let pill = gtk4::Label::new(Some(text(Key::ChatQueuedBadgeLabel)));
            pill.add_css_class("chat-queued-pill");
            pill.set_valign(gtk4::Align::Center);
            row.append(&pill);

            let compact = item.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let preview = gtk4::Label::new(Some(&compact));
            preview.add_css_class("chat-queued-preview");
            preview.set_xalign(0.0);
            preview.set_hexpand(true);
            preview.set_single_line_mode(true);
            preview.set_ellipsize(pango::EllipsizeMode::End);
            preview.set_tooltip_text(Some(&item.text));
            preview.set_valign(gtk4::Align::Center);
            row.append(&preview);

            let withdraw_btn = gtk4::Button::with_label(text(Key::ChatQueueWithdrawBtn));
            withdraw_btn.add_css_class("flat");
            withdraw_btn.add_css_class("chat-queued-withdraw-btn");
            withdraw_btn.set_valign(gtk4::Align::Center);
            let queued_id = item.id;
            withdraw_btn.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |btn| {
                    btn.set_sensitive(false);
                    this.withdraw_queued_turn(queued_id);
                }
            ));
            row.append(&withdraw_btn);
            self.queued_list.append(&row);
        }
        self.refresh_queued_visibility();
    }

    fn refresh_queued_visibility(&self) {
        if self.exited.get() {
            self.queued_panel.set_visible(false);
            self.queued_list.set_visible(false);
            self.system_queued_bar.set_visible(false);
            return;
        }
        let has_user_items = !self.queued_user_turns.borrow().is_empty();
        let pending_total = self.pending_inbox_count.get();
        let show_system_only = !has_user_items && pending_total > 0;
        self.queued_list.set_visible(has_user_items);
        if show_system_only {
            self.system_queued_label
                .set_text(&format!("{} {pending_total}", text(Key::ChatQueuedLabel)));
        }
        self.system_queued_bar.set_visible(show_system_only);
        self.queued_panel
            .set_visible(has_user_items || show_system_only);
    }

    fn withdraw_queued_turn(self: &Rc<Self>, queued_id: u64) {
        if self.torn_down.get() || self.exited.get() {
            return;
        }
        let id = self.session_id.clone();
        self.worker.call::<Outcome<Option<String>>>(
            move |state| state.cancel_queued_turn(&id, queued_id),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() || this.exited.get() {
                        return;
                    }
                    match result {
                        Ok(outcome) => this.handle_withdraw_result(queued_id, outcome),
                        Err(error) => this.show_host_error(&error),
                    }
                }
            ),
        );
    }

    pub fn handle_withdraw_result(self: &Rc<Self>, queued_id: u64, outcome: Option<String>) {
        {
            let mut items = self.queued_user_turns.borrow_mut();
            items.retain(|item| item.id != queued_id);
        }
        self.rebuild_queued_rows();
        if let Some(withdrawn_text) = outcome {
            if self.composer.text().trim().is_empty() {
                self.composer.set_text_and_focus_end(&withdrawn_text);
            } else {
                (self.callbacks.on_toast)(text(Key::ChatQueueWithdrawnToast).to_owned());
            }
        }
    }

    fn mark_exited(self: &Rc<Self>, exit: ExitOutcome) {
        if let Some(active) = self.active_turn.take()
            && let Some(card) = self.turns.borrow().get(&active).cloned()
        {
            card.finalize(TurnStatus::Failed, None, None);
            self.mark_transcript_dirty();
        }
        self.pending_approvals.borrow_mut().clear();
        self.hidden_auto_approvals.borrow_mut().clear();
        let pending_ids: Vec<UserInputId> =
            self.pending_user_inputs.borrow().keys().copied().collect();
        self.resolved_user_inputs.borrow_mut().extend(pending_ids);
        self.pending_user_inputs.borrow_mut().clear();
        self.pending_user_input_summaries.borrow_mut().clear();
        let turns: Vec<Rc<AssistantTurnCard>> = self.turns.borrow().values().cloned().collect();
        for card in turns {
            card.cancel_pending_user_inputs();
        }
        self.pending_permission_modes.borrow_mut().clear();
        self.plan_bar.clear();
        self.exited.set(true);
        self.cancel_resubscribe();
        self.session_state.set(SessionState::Exited);
        self.abnormal_exit
            .set(!exit.requested && exit.code != Some(0));
        self.composer.set_busy(false);
        self.composer.set_ready(false);
        self.composer.set_enabled(false);
        self.queued_user_turns.borrow_mut().clear();
        self.pending_inbox_count.set(0);
        self.refresh_queued_visibility();
        self.abort_pending_submits(Some("session is no longer active"));

        let detail = if let Some(signal) = exit.signal {
            format!(
                "{} · {} {signal}",
                text(Key::ChatSessionExitedLabel),
                text(Key::ChatExitSignalLabel)
            )
        } else if let Some(code) = exit.code {
            format!(
                "{} · {} {code}",
                text(Key::ChatSessionExitedLabel),
                text(Key::ChatExitCodeLabel)
            )
        } else {
            text(Key::ChatSessionExitedLabel).to_owned()
        };
        self.exited_label.set_text(&detail);
        if self.timeline.borrow().is_empty() {
            self.welcome_box
                .set_title(text(Key::ChatSessionExitedLabel));
        }
        self.refresh_exited_bar();
        if self.transcript_dirty.get() {
            self.persist_transcript();
        }
    }

    fn can_resume_external(&self) -> bool {
        self.engine_session_id.borrow().is_some()
            && self
                .capabilities
                .borrow()
                .as_ref()
                .is_some_and(|cap| cap.load_session || cap.resume_session)
    }

    fn refresh_exited_bar(&self) {
        if !self.exited.get() {
            self.exited_bar.set_visible(false);
            return;
        }
        self.exited_bar.set_visible(true);
        let dispatched = self.is_dispatched_job.get();
        let show_retry =
            !dispatched && (self.abnormal_exit.get() || self.had_retryable_error.get());
        let can_resume = !dispatched && self.can_resume_external();
        self.retry_exited_btn.set_visible(show_retry);
        self.resume_btn.set_visible(!show_retry && can_resume);
    }

    fn trigger_retry(&self) {
        if self.torn_down.get() || self.is_dispatched_job.get() {
            return;
        }
        let target = RetryTarget {
            session_id: self.session_id.clone(),
            external_id: self.engine_session_id.borrow().clone(),
            can_resume: self.can_resume_external(),
        };
        (self.callbacks.on_retry)(target);
    }

    pub fn sync_overview(self: &Rc<Self>, session: &SessionOverview) {
        if self.torn_down.get() || self.history_preview.get() {
            return;
        }
        if !session.engine.trim().is_empty() && *self.engine.borrow() != session.engine {
            *self.engine.borrow_mut() = session.engine.clone();
        }
        let dispatched = session.job_id.is_some();
        if self.is_dispatched_job.replace(dispatched) != dispatched {
            if dispatched {
                self.retry_banner_btn.set_visible(false);
            } else if self.error_banner.is_visible() {
                self.retry_banner_btn
                    .set_visible(self.error_banner_retryable.get());
            }
            self.refresh_exited_bar();
        }
        let overview_exited = session.protocol.exit.is_some()
            || matches!(
                session.protocol.state,
                SessionState::Exited | SessionState::Closing
            );
        let live_state = self.live_stream_state.get();
        if live_state == LiveStreamState::Ready && overview_exited {
            self.refresh_exited_bar();
            return;
        }

        self.waiting_strip.set_revealed(session.waiting_reply);

        if let Some(cap) = &session.protocol.capabilities
            && self.capabilities.borrow().is_none()
        {
            *self.capabilities.borrow_mut() = Some(cap.clone());
        }
        if let Some(ext) = &session.protocol.engine_session_id
            && self.engine_session_id.borrow().is_none()
        {
            *self.engine_session_id.borrow_mut() = Some(EngineSessionId(ext.clone()));
        }

        if self.explicit_requested_model.borrow().is_none()
            && let Some(req_model) = session
                .requested_model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
        {
            *self.explicit_requested_model.borrow_mut() = Some(req_model.to_owned());
        }

        let fallback = session
            .model
            .clone()
            .or_else(|| session.requested_model.clone());
        if *self.fallback_model.borrow() != fallback {
            *self.fallback_model.borrow_mut() = fallback;
        }

        let filter = self.worker.output_filter();
        self.composer.set_output_filter(filter.clone());
        let mut next_controls = session.protocol.controls.clone();
        if let Some(filter) = filter.as_deref() {
            crate::worker::scrub_controls(&mut next_controls, filter);
        }
        if *self.controls.borrow() != next_controls {
            *self.controls.borrow_mut() = next_controls;
        }
        let controls_snapshot = self.controls.borrow().clone();
        let fallback_snapshot = self.fallback_model.borrow().clone();
        self.composer
            .set_controls(&controls_snapshot, fallback_snapshot.as_deref());

        if !self.permission_in_flight.get() && self.pending_permission_modes.borrow().is_empty() {
            self.confirmed_permission_mode
                .set(session.protocol.permission_mode);
            if self
                .permission_mode
                .replace(session.protocol.permission_mode)
                != session.protocol.permission_mode
                && session.protocol.permission_mode != PermissionMode::AutoApprove
            {
                self.reveal_hidden_auto_approvals();
            }
        }
        self.permission_locked
            .set(session.protocol.permission_locked);
        self.can_switch_permission_live
            .set(session.protocol.can_switch_permission_live);
        self.composer.set_permission_state(
            self.permission_mode.get(),
            session.protocol.permission_locked,
            session.protocol.can_switch_permission_live,
        );

        if self.exited.get() && !overview_exited && live_state != LiveStreamState::Exited {
            self.exited.set(false);
            self.abnormal_exit.set(false);
            self.composer.set_enabled(true);
        }

        let starting = matches!(
            session.protocol.state,
            SessionState::Starting | SessionState::Handshaking | SessionState::Opening
        );
        if self.exited.get() || session.protocol.exit.is_some() {
            self.welcome_box
                .set_title(text(Key::ChatSessionExitedLabel));
        } else if starting {
            self.welcome_box
                .set_title(text(Key::ChatSessionStartingLabel));
        } else {
            self.welcome_box.set_title(text(Key::ChatWelcomeHint));
        }

        if !self.exited.get() {
            let mut next_state = session.protocol.state;
            if next_state == SessionState::AwaitingApproval
                && self.pending_approvals.borrow().is_empty()
                && self.pending_user_inputs.borrow().is_empty()
            {
                let hidden = self.hidden_auto_approvals.borrow();
                let only_hidden_approvals = !hidden.is_empty()
                    && session
                        .protocol
                        .pending_approvals
                        .iter()
                        .all(|id| hidden.contains_key(&ApprovalId(*id)));
                if only_hidden_approvals {
                    next_state = if self.active_turn.get().is_some() {
                        SessionState::Running
                    } else {
                        SessionState::Ready
                    };
                }
            }
            if !(self.session_state.get() == SessionState::Cancelling
                && matches!(
                    next_state,
                    SessionState::Running | SessionState::AwaitingApproval
                ))
            {
                self.session_state.set(next_state);
            }
            let ready = !matches!(
                next_state,
                SessionState::Starting
                    | SessionState::Handshaking
                    | SessionState::Opening
                    | SessionState::Closing
                    | SessionState::Exited
            );
            self.composer.set_ready(ready);
            self.sync_composer_busy();
        }

        self.pending_inbox_count
            .set(session.protocol.pending_inbox_count);
        self.set_queued_user_turns(session.protocol.queued_user_turns.clone());

        if let Some(exit) = &session.protocol.exit
            && !self.exited.get()
        {
            self.mark_exited(ExitOutcome {
                code: exit.exit_code,
                signal: exit.signal,
                requested: false,
                group_reaped: true,
            });
        } else {
            self.refresh_exited_bar();
        }
        self.maybe_restore_preferred_controls();
    }

    fn reveal_hidden_auto_approvals(self: &Rc<Self>) {
        let hidden: Vec<ApprovalRequest> = {
            let mut map = self.hidden_auto_approvals.borrow_mut();
            if map.is_empty() {
                return;
            }
            std::mem::take(&mut *map).into_values().collect()
        };
        let mut revealed_any = false;
        for request in hidden {
            if self.completed_turns.borrow().contains(&request.turn) {
                continue;
            }
            self.welcome_box.set_visible(false);
            self.pending_approvals.borrow_mut().insert(request.id);
            let card = self.ensure_turn_card(request.turn);
            card.add_approval(&request);
            revealed_any = true;
        }
        if revealed_any {
            if !self.exited.get() && self.session_state.get() != SessionState::Cancelling {
                self.session_state.set(SessionState::AwaitingApproval);
                self.sync_composer_busy();
            }
            self.mark_transcript_dirty();
            self.scroll_to_bottom_if_sticky();
        }
    }

    fn has_blocking_control_rpc(&self) -> bool {
        self.restoring_prefs_in_flight.get()
            || self.control_selection_in_flight.get()
            || self.permission_in_flight.get()
            || !self.pending_permission_modes.borrow().is_empty()
    }

    pub fn select_model(self: &Rc<Self>, model_id: String) {
        if self.torn_down.get()
            || self.exited.get()
            || self.is_busy()
            || self.control_selection_in_flight.get()
            || self.restoring_prefs_in_flight.get()
        {
            return;
        }
        self.user_selected_controls.set(true);
        self.pending_pref_restore.set(false);
        self.control_selection_in_flight.set(true);
        let id = self.session_id.clone();
        let chosen = model_id.clone();
        self.worker.call::<Outcome<Option<SessionControls>>>(
            move |state| {
                let host = state.host()?;
                host.set_session_model(&id, chosen)
                    .map_err(|error| state.error(error))?;
                Ok(state.session_controls(&id))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    this.control_selection_in_flight.set(false);
                    if this.torn_down.get() || this.exited.get() {
                        return;
                    }
                    match result {
                        Ok(fetched) => {
                            if let Some(controls) = fetched {
                                this.apply_controls(controls, false);
                            } else {
                                this.controls.borrow_mut().current_model_id =
                                    Some(model_id.clone());
                                let controls = this.controls.borrow().clone();
                                let fallback = this.fallback_model.borrow().clone();
                                this.composer.set_controls(&controls, fallback.as_deref());
                            }
                            if !this.is_dispatched_job.get() {
                                let engine = this.engine.borrow().clone();
                                let (saved_model, saved_thought, no_thoughts) = {
                                    let controls = this.controls.borrow();
                                    (
                                        controls
                                            .current_model_id
                                            .clone()
                                            .unwrap_or_else(|| model_id.clone()),
                                        controls.current_thought_level_id.clone(),
                                        controls.thought_levels.is_empty(),
                                    )
                                };
                                this.ui_prefs.save_engine_model(
                                    &engine,
                                    &saved_model,
                                    saved_thought.as_deref(),
                                    no_thoughts,
                                );
                                this.ui_prefs.save_session_controls(
                                    &this.session_id,
                                    Some(&saved_model),
                                    saved_thought.as_deref(),
                                );
                            }
                            (this.callbacks.on_toast)(text(Key::ChatSwitchedModelToast).to_owned());
                        }
                        Err(error) => this.show_host_error(&error),
                    }
                    this.drain_pending_submits();
                }
            ),
        );
    }

    pub fn select_thought_level(self: &Rc<Self>, level_id: String) {
        if self.torn_down.get()
            || self.exited.get()
            || self.is_busy()
            || self.control_selection_in_flight.get()
            || self.restoring_prefs_in_flight.get()
        {
            return;
        }
        self.user_selected_controls.set(true);
        self.pending_pref_restore.set(false);
        self.control_selection_in_flight.set(true);
        let id = self.session_id.clone();
        let chosen = level_id.clone();
        self.worker.call::<Outcome<Option<SessionControls>>>(
            move |state| {
                let host = state.host()?;
                host.set_session_thought_level(&id, chosen)
                    .map_err(|error| state.error(error))?;
                Ok(state.session_controls(&id))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    this.control_selection_in_flight.set(false);
                    if this.torn_down.get() || this.exited.get() {
                        return;
                    }
                    match result {
                        Ok(fetched) => {
                            if let Some(controls) = fetched {
                                this.apply_controls(controls, false);
                            } else {
                                this.controls.borrow_mut().current_thought_level_id =
                                    Some(level_id.clone());
                                let controls = this.controls.borrow().clone();
                                let fallback = this.fallback_model.borrow().clone();
                                this.composer.set_controls(&controls, fallback.as_deref());
                            }
                            if !this.is_dispatched_job.get() {
                                let engine = this.engine.borrow().clone();
                                let (saved_level, saved_model) = {
                                    let controls = this.controls.borrow();
                                    (
                                        controls
                                            .current_thought_level_id
                                            .clone()
                                            .unwrap_or_else(|| level_id.clone()),
                                        controls.current_model_id.clone(),
                                    )
                                };
                                this.ui_prefs.save_engine_thought(
                                    &engine,
                                    &saved_level,
                                    saved_model.as_deref(),
                                );
                                this.ui_prefs.save_session_controls(
                                    &this.session_id,
                                    saved_model.as_deref(),
                                    Some(&saved_level),
                                );
                            }
                            (this.callbacks.on_toast)(
                                text(Key::ChatSwitchedThoughtToast).to_owned(),
                            );
                        }
                        Err(error) => this.show_host_error(&error),
                    }
                    this.drain_pending_submits();
                }
            ),
        );
    }

    pub fn select_permission_mode(self: &Rc<Self>, mode: ProtocolPermissionMode) {
        if self.torn_down.get() || self.exited.get() || self.permission_locked.get() {
            return;
        }
        if mode == ProtocolPermissionMode::Interactive && !self.can_switch_permission_live.get() {
            return;
        }
        let target: PermissionMode = mode.into();
        let effective_last = self
            .pending_permission_modes
            .borrow()
            .back()
            .copied()
            .map(PermissionMode::from)
            .unwrap_or_else(|| self.permission_mode.get());
        if effective_last == target {
            return;
        }
        self.permission_mode.set(target);
        self.composer.set_permission_state(
            target,
            self.permission_locked.get(),
            self.can_switch_permission_live.get(),
        );
        self.pending_permission_modes.borrow_mut().push_back(mode);
        self.pump_permission_queue();
    }

    fn pump_permission_queue(self: &Rc<Self>) {
        if self.torn_down.get() || self.exited.get() || self.permission_in_flight.get() {
            return;
        }
        let Some(next_mode) = self.pending_permission_modes.borrow_mut().pop_front() else {
            let confirmed = self.confirmed_permission_mode.get();
            self.permission_mode.set(confirmed);
            self.composer.set_permission_state(
                confirmed,
                self.permission_locked.get(),
                self.can_switch_permission_live.get(),
            );
            if confirmed != PermissionMode::AutoApprove {
                self.reveal_hidden_auto_approvals();
            }
            self.drain_pending_submits();
            return;
        };
        self.permission_in_flight.set(true);
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| {
                state
                    .host()?
                    .set_session_permission_mode(&id, next_mode)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    this.permission_in_flight.set(false);
                    if this.torn_down.get() || this.exited.get() {
                        this.pending_permission_modes.borrow_mut().clear();
                        return;
                    }
                    let queue_empty = this.pending_permission_modes.borrow().is_empty();
                    match result {
                        Ok(()) => {
                            let applied: PermissionMode = next_mode.into();
                            this.confirmed_permission_mode.set(applied);
                            if queue_empty {
                                this.permission_mode.set(applied);
                                this.composer.set_permission_state(
                                    applied,
                                    this.permission_locked.get(),
                                    this.can_switch_permission_live.get(),
                                );
                                if applied != PermissionMode::AutoApprove {
                                    this.reveal_hidden_auto_approvals();
                                }
                                (this.callbacks.on_toast)(
                                    text(Key::ChatSwitchedPermissionToast).to_owned(),
                                );
                            }
                        }
                        Err(error) => {
                            this.show_host_error(&error);
                            if queue_empty {
                                let rollback = this.confirmed_permission_mode.get();
                                this.permission_mode.set(rollback);
                                this.composer.set_permission_state(
                                    rollback,
                                    this.permission_locked.get(),
                                    this.can_switch_permission_live.get(),
                                );
                                if rollback != PermissionMode::AutoApprove {
                                    this.reveal_hidden_auto_approvals();
                                }
                            }
                        }
                    }
                    this.pump_permission_queue();
                }
            ),
        );
    }

    fn submit_turn(self: &Rc<Self>, draft: SubmittedDraft) {
        if self.torn_down.get() {
            return;
        }
        if self.exited.get() {
            self.handle_submit_rejected_at(
                &draft.raw,
                Some(draft.edit_generation),
                "session is no longer active",
            );
            return;
        }
        self.bottom_tracking.borrow_mut().on_force_bottom();
        if !self.has_blocking_control_rpc()
            && self.pending_pref_restore.get()
            && self.is_ready()
            && !self.is_busy()
        {
            self.maybe_restore_preferred_controls();
        }
        if self.has_blocking_control_rpc() || !self.pending_submits.borrow().is_empty() {
            self.pending_submits.borrow_mut().push_back(draft);
            self.sync_composer_busy();
            return;
        }
        self.dispatch_submit_draft(draft);
    }

    fn dispatch_submit_draft(self: &Rc<Self>, draft: SubmittedDraft) {
        let id = self.session_id.clone();
        let SubmittedDraft {
            payload,
            raw,
            edit_generation,
        } = draft;
        self.worker.call::<Outcome<()>>(
            move |state| {
                state
                    .host()?
                    .submit_turn(&id, payload)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() {
                        return;
                    }
                    if let Err(error) = result {
                        this.handle_submit_rejected_at(&raw, Some(edit_generation), &error);
                    }
                }
            ),
        );
    }

    fn drain_pending_submits(self: &Rc<Self>) {
        if self.torn_down.get() || self.exited.get() || self.has_blocking_control_rpc() {
            return;
        }
        loop {
            let next = self.pending_submits.borrow_mut().pop_front();
            let Some(draft) = next else {
                break;
            };
            self.dispatch_submit_draft(draft);
        }
        self.sync_composer_busy();
    }

    fn abort_pending_submits(&self, error: Option<&str>) {
        let pending: Vec<SubmittedDraft> = self.pending_submits.borrow_mut().drain(..).collect();
        self.sync_composer_busy();
        if pending.is_empty() {
            return;
        }
        let last_generation = pending.last().map(|draft| draft.edit_generation);
        let combined_raw = pending
            .into_iter()
            .map(|draft| draft.raw)
            .collect::<Vec<_>>()
            .join("\n\n");
        if let Some(error) = error {
            self.handle_submit_rejected_at(&combined_raw, last_generation, error);
        } else if !self
            .composer
            .restore_draft_if_unedited(&combined_raw, last_generation)
        {
            (self.callbacks.on_toast)(text(Key::ChatDraftPreservedToast).to_owned());
        }
    }

    #[cfg(test)]
    pub fn handle_submit_rejected(&self, draft: &str, error: &str) {
        self.handle_submit_rejected_at(draft, None, error);
    }

    fn handle_submit_rejected_at(
        &self,
        draft: &str,
        expected_generation: Option<u64>,
        error: &str,
    ) {
        self.show_host_error(error);
        if !self
            .composer
            .restore_draft_if_unedited(draft, expected_generation)
        {
            (self.callbacks.on_toast)(text(Key::ChatDraftPreservedToast).to_owned());
        }
    }

    fn cancel_turn(self: &Rc<Self>) {
        if self.torn_down.get() || self.exited.get() {
            return;
        }
        let backend_active = matches!(
            self.session_state.get(),
            SessionState::Running | SessionState::AwaitingApproval
        );
        let had_pending_submits = !self.pending_submits.borrow().is_empty();
        if had_pending_submits {
            self.abort_pending_submits(None);
        }
        #[cfg(test)]
        if backend_active || had_pending_submits {
            self.cancel_count.set(self.cancel_count.get() + 1);
        }
        if !backend_active {
            self.sync_composer_busy();
            return;
        }
        self.session_state.set(SessionState::Cancelling);
        self.sync_composer_busy();
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| {
                state
                    .host()?
                    .cancel_turn(&id)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() {
                        return;
                    }
                    if let Err(error) = result {
                        this.show_host_error(&error);
                    }
                }
            ),
        );
    }

    fn decide_approval(self: &Rc<Self>, approval_id: ApprovalId, decision: ApprovalDecision) {
        if self.torn_down.get() || self.exited.get() {
            return;
        }
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| {
                state
                    .host()?
                    .decide_approval(&id, approval_id, decision)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() {
                        return;
                    }
                    if let Err(error) = result {
                        this.show_host_error(&error);
                    }
                }
            ),
        );
    }

    fn submit_user_input(
        self: &Rc<Self>,
        req_id: UserInputId,
        answers: Vec<UserInputAnswer>,
        redacted_summary: String,
    ) {
        if self.torn_down.get()
            || self.exited.get()
            || !self.pending_user_inputs.borrow().contains_key(&req_id)
        {
            return;
        }
        self.pending_user_input_summaries
            .borrow_mut()
            .insert(req_id, redacted_summary);
        let turns: Vec<Rc<AssistantTurnCard>> = self.turns.borrow().values().cloned().collect();
        for card in turns {
            if card.set_user_input_submitting(req_id, true) {
                break;
            }
        }
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| state.respond_user_input(&id, req_id, UserInputResponse::Submit(answers)),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() || this.exited.get() {
                        return;
                    }
                    if let Err(error) = result {
                        this.pending_user_input_summaries
                            .borrow_mut()
                            .remove(&req_id);
                        if this.pending_user_inputs.borrow().contains_key(&req_id) {
                            let filter = this.worker.output_filter();
                            let localized =
                                localize_host_error_with_filter(&error, filter.as_deref());
                            let message = localized.display_text();
                            let turns: Vec<Rc<AssistantTurnCard>> =
                                this.turns.borrow().values().cloned().collect();
                            for card in turns {
                                if card.set_user_input_error(req_id, &message) {
                                    break;
                                }
                            }
                        }
                    }
                }
            ),
        );
    }

    fn decline_user_input(self: &Rc<Self>, req_id: UserInputId) {
        if self.torn_down.get()
            || self.exited.get()
            || !self.pending_user_inputs.borrow().contains_key(&req_id)
        {
            return;
        }
        self.pending_user_input_summaries
            .borrow_mut()
            .remove(&req_id);
        let turns: Vec<Rc<AssistantTurnCard>> = self.turns.borrow().values().cloned().collect();
        for card in turns {
            if card.set_user_input_submitting(req_id, true) {
                break;
            }
        }
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| state.respond_user_input(&id, req_id, UserInputResponse::Decline),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() || this.exited.get() {
                        return;
                    }
                    if let Err(error) = result
                        && this.pending_user_inputs.borrow().contains_key(&req_id)
                    {
                        let filter = this.worker.output_filter();
                        let localized = localize_host_error_with_filter(&error, filter.as_deref());
                        let message = localized.display_text();
                        let turns: Vec<Rc<AssistantTurnCard>> =
                            this.turns.borrow().values().cloned().collect();
                        for card in turns {
                            if card.set_user_input_error(req_id, &message) {
                                break;
                            }
                        }
                    }
                }
            ),
        );
    }

    pub fn show_runtime_error(&self, error: &RuntimeError) {
        let filter = self.worker.output_filter();
        self.show_localized_error(localize_runtime_error_with_filter(error, filter.as_deref()));
    }

    pub fn show_host_error(&self, raw: &str) {
        let filter = self.worker.output_filter();
        self.show_localized_error(localize_host_error_with_filter(raw, filter.as_deref()));
    }

    fn show_localized_error(&self, localized: LocalizedError) {
        self.error_label.set_text(&localized.display_text());
        self.error_label
            .set_tooltip_text(Some(&localized.technical_detail));
        self.error_banner_retryable.set(localized.retryable);
        self.retry_banner_btn
            .set_visible(localized.retryable && !self.is_dispatched_job.get());
        if localized.retryable {
            self.had_retryable_error.set(true);
            self.refresh_exited_bar();
        }
        self.error_banner.set_visible(true);
    }

    fn snapshot_transcript_entries(&self) -> Vec<TranscriptEntry> {
        let older = self.pending_older_entries.borrow();
        let turns = self.turns.borrow();
        let timeline = self.timeline.borrow();
        let mut entries = Vec::with_capacity(older.len() + timeline.len());
        entries.extend(older.iter().cloned());
        for item in timeline.iter() {
            match item {
                TimelineItem::User(text) => {
                    entries.push(TranscriptEntry::User { text: text.clone() })
                }
                TimelineItem::Governance(origin, text) => {
                    entries.push(TranscriptEntry::Governance {
                        origin: *origin,
                        text: text.clone(),
                    })
                }
                TimelineItem::RestoredAssistant(saved) => {
                    entries.push(TranscriptEntry::Assistant(saved.clone()))
                }
                TimelineItem::LiveAssistant(turn) => {
                    if let Some(card) = turns.get(turn) {
                        let snap = card.snapshot();
                        if snap.has_content() {
                            entries.push(TranscriptEntry::Assistant(Box::new(snap)));
                        }
                    }
                }
            }
        }
        entries
    }

    fn mark_transcript_dirty(&self) {
        self.transcript_dirty.set(true);
        self.transcript_version
            .set(self.transcript_version.get().wrapping_add(1));
    }

    fn show_transcript_save_error(&self, detail: &str) {
        let safe_detail = sanitize_credentials_in_error(detail.to_owned());
        self.error_label
            .set_text(text(Key::ChatTranscriptSaveError));
        self.error_label.set_tooltip_text(Some(&safe_detail));
        self.error_banner_retryable.set(false);
        self.retry_banner_btn.set_visible(false);
        self.error_banner.set_visible(true);
    }

    pub fn has_dirty_transcript(&self) -> bool {
        self.transcript_dirty.get()
    }

    pub fn transcript_save_payload(&self) -> Option<(String, u64, String)> {
        if self.history_preview.get() {
            return None;
        }
        let entries = self.snapshot_transcript_entries();
        if entries.is_empty() {
            return None;
        }
        Some((
            self.session_id.clone(),
            self.transcript_version.get(),
            transcript::serialize_transcript(&entries),
        ))
    }

    pub fn mark_transcript_saved(&self, save_version: u64) {
        if self.transcript_version.get() == save_version {
            self.transcript_dirty.set(false);
        }
    }

    pub fn handle_transcript_save_error(&self, detail: &str) {
        self.transcript_dirty.set(true);
        self.show_transcript_save_error(detail);
    }

    fn schedule_persist_transcript(self: &Rc<Self>) {
        if self.torn_down.get() || self.history_preview.get() {
            return;
        }
        if self.transcript_save_source.borrow().is_some() {
            return;
        }
        let source = glib::timeout_add_local_once(
            Duration::from_millis(220),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.transcript_save_source.borrow_mut().take();
                    this.persist_transcript();
                }
            ),
        );
        *self.transcript_save_source.borrow_mut() = Some(source);
    }

    fn persist_transcript(self: &Rc<Self>) {
        if let Some(source) = self.transcript_save_source.borrow_mut().take() {
            source.remove();
        }
        if self.torn_down.get() || self.history_preview.get() {
            return;
        }
        let entries = self.snapshot_transcript_entries();
        if entries.is_empty() {
            return;
        }
        let id = self.session_id.clone();
        let save_version = self.transcript_version.get();
        self.worker.call::<Outcome<Option<bool>>>(
            move |state| {
                let json = transcript::serialize_transcript(&entries);
                state.save_session_transcript_bounded(&id, &json)
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() {
                        return;
                    }
                    match result {
                        Ok(Some(truncated)) => {
                            this.mark_transcript_saved(save_version);
                            if truncated {
                                this.truncated_strip.set_visible(true);
                            }
                        }
                        Ok(None) => {}
                        Err(error) => this.handle_transcript_save_error(&error),
                    }
                }
            ),
        );
    }

    #[cfg(test)]
    fn persist_transcript_on_teardown(self: &Rc<Self>) {
        if self.history_preview.get() {
            return;
        }
        let Some((id, save_version, json)) = self.transcript_save_payload() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let on_toast = self.callbacks.on_toast.clone();
        self.worker.call::<Outcome<Option<bool>>>(
            move |state| state.save_session_transcript_bounded(&id, &json),
            move |result| match result {
                Ok(Some(truncated)) => {
                    if let Some(this) = weak.upgrade() {
                        this.mark_transcript_saved(save_version);
                        if truncated {
                            this.truncated_strip.set_visible(true);
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    if let Some(this) = weak.upgrade() {
                        this.handle_transcript_save_error(&error);
                    } else {
                        on_toast(text(Key::ChatTranscriptSaveError).to_owned());
                    }
                }
            },
        );
    }

    fn force_scroll_to_bottom(self: &Rc<Self>) {
        if self.torn_down.get() {
            return;
        }
        self.pending_user_input_anchor.borrow_mut().take();
        self.bottom_tracking.borrow_mut().on_force_bottom();
        self.scroll_to_bottom_if_sticky();
        if let Some(old) = self.scroll_confirm_source.borrow_mut().take() {
            old.remove();
        }
        let source = glib::timeout_add_local_once(
            Duration::from_millis(60),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.scroll_confirm_source.borrow_mut().take();
                    if this.torn_down.get() {
                        return;
                    }
                    this.scroll_to_bottom_if_sticky();
                }
            ),
        );
        *self.scroll_confirm_source.borrow_mut() = Some(source);
    }

    fn scroll_to_bottom_if_sticky(self: &Rc<Self>) {
        if self.torn_down.get()
            || !self.bottom_tracking.borrow().is_sticky()
            || self.scroll_pending.replace(true)
        {
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                this.scroll_pending.set(false);
                if this.torn_down.get() || !this.bottom_tracking.borrow().is_sticky() {
                    return;
                }
                let adj = this.scroll.vadjustment();
                let target = match this.resolve_scroll_intent() {
                    ScrollIntent::WaitForLayout => return,
                    ScrollIntent::AnchorTop(target) => target,
                    ScrollIntent::Bottom => (adj.upper() - adj.page_size()).max(adj.lower()),
                };
                this.suppressing_scroll.set(true);
                adj.set_value(target);
                this.bottom_tracking
                    .borrow_mut()
                    .on_programmatic_scroll(adj.value(), adj.upper());
                this.suppressing_scroll.set(false);
            }
        ));
    }

    fn resolve_scroll_intent(&self) -> ScrollIntent {
        let Some(anchor) = self.pending_user_input_anchor.borrow().clone() else {
            return ScrollIntent::Bottom;
        };
        let Some(card) = anchor.upgrade() else {
            self.pending_user_input_anchor.borrow_mut().take();
            return ScrollIntent::Bottom;
        };
        if !self.messages_box.is_mapped() {
            return ScrollIntent::WaitForLayout;
        }
        let adj = self.scroll.vadjustment();
        let lower = adj.lower();
        let page = adj.page_size();
        let upper = adj.upper();
        if page <= 0.0 || upper <= page {
            return ScrollIntent::WaitForLayout;
        }
        let Some(bounds) = card.compute_bounds(&self.messages_box) else {
            return ScrollIntent::WaitForLayout;
        };
        if bounds.height() <= 0.0 {
            return ScrollIntent::WaitForLayout;
        }
        let max_scroll = (upper - page).max(lower);
        let card_y = f64::from(bounds.y());
        if card_y < max_scroll {
            ScrollIntent::AnchorTop((card_y - 12.0).clamp(lower, max_scroll))
        } else {
            ScrollIntent::Bottom
        }
    }

    fn scroll_to_user_input_if_sticky(self: &Rc<Self>, card_widget: &gtk4::Widget) {
        if !self.bottom_tracking.borrow().is_sticky() {
            return;
        }
        *self.pending_user_input_anchor.borrow_mut() = Some(card_widget.downgrade());
        self.scroll_to_bottom_if_sticky();
    }

    pub fn apply_theme(&self, dark: bool) {
        self.dark.set(dark);
        for bubble in self.user_bubbles.borrow().iter() {
            bubble.apply_theme(dark);
        }
        for card in self.gov_cards.borrow().iter() {
            card.apply_theme(dark);
        }
        let restored = self.restored_cards.borrow().clone();
        for card in restored {
            card.apply_theme(dark);
        }
        let turns: Vec<Rc<AssistantTurnCard>> = self.turns.borrow().values().cloned().collect();
        for turn in turns {
            turn.apply_theme(dark);
        }
    }

    pub fn refresh_controls_display(&self) {
        self.composer.set_output_filter(self.worker.output_filter());
        self.composer.refresh_controls_display();
    }

    pub fn focus_input(&self) {
        self.composer.focus();
    }

    pub fn take_teardown_transcript_payload(&self) -> Option<(String, u64, String)> {
        if self.history_preview.get() {
            return None;
        }
        if self.transcript_dirty.get() || !self.timeline.borrow().is_empty() {
            self.transcript_save_payload()
        } else {
            None
        }
    }

    pub fn mark_missing_from_overview(self: &Rc<Self>) {
        if self.history_preview.get() {
            return;
        }
        self.cancel_resubscribe();
        self.stop_event_pump();
        if let Some(source) = self.resize_source.borrow_mut().take() {
            source.remove();
        }
        if let Some(source) = self.scroll_confirm_source.borrow_mut().take() {
            source.remove();
        }
        if let Some(source) = self.transcript_save_source.borrow_mut().take() {
            source.remove();
        }
        if !self.exited.get() {
            self.live_stream_state.set(LiveStreamState::Exited);
            self.mark_exited(ExitOutcome {
                code: None,
                signal: None,
                requested: true,
                group_reaped: false,
            });
        }
    }

    #[cfg(test)]
    pub fn teardown(self: &Rc<Self>) {
        if self.transcript_dirty.get() || !self.timeline.borrow().is_empty() {
            self.persist_transcript_on_teardown();
        }
        self.teardown_resources();
    }

    pub fn teardown_resources(&self) {
        self.torn_down.set(true);
        self.composer.popdown_all();
        self.cancel_resubscribe();
        self.stop_event_pump();
        if let Some(source) = self.resize_source.borrow_mut().take() {
            source.remove();
        }
        if let Some(source) = self.scroll_confirm_source.borrow_mut().take() {
            source.remove();
        }
        if let Some(source) = self.transcript_save_source.borrow_mut().take() {
            source.remove();
        }
        self.pending_older_entries.borrow_mut().clear();
        let restored = std::mem::take(&mut *self.restored_cards.borrow_mut());
        let turns: Vec<Rc<AssistantTurnCard>> = std::mem::take(&mut *self.turns.borrow_mut())
            .into_values()
            .collect();
        for card in restored {
            card.teardown();
        }
        for card in turns {
            card.teardown();
        }
        self.turn_usage.borrow_mut().clear();
        self.hidden_auto_approvals.borrow_mut().clear();
        self.pending_user_inputs.borrow_mut().clear();
        self.pending_user_input_anchor.borrow_mut().take();
        self.resolved_user_inputs.borrow_mut().clear();
        self.pending_user_input_summaries.borrow_mut().clear();
        self.pending_permission_modes.borrow_mut().clear();
        self.pending_submits.borrow_mut().clear();
        self.restoring_prefs_in_flight.set(false);
        self.control_selection_in_flight.set(false);
        self.permission_in_flight.set(false);
        self.user_bubbles.borrow_mut().clear();
        self.gov_cards.borrow_mut().clear();
        self.timeline.borrow_mut().clear();
    }

    pub fn can_insert_path(&self) -> bool {
        !self.exited.get() && !self.abnormal_exit.get() && self.composer.is_enabled()
    }

    pub fn insert_path(&self, path: &std::path::Path) -> bool {
        if !self.can_insert_path() {
            return false;
        }
        self.composer.insert_paths(&[path.to_path_buf()])
    }

    #[cfg(test)]
    pub fn composer(&self) -> &Rc<ChatComposer> {
        &self.composer
    }

    #[cfg(test)]
    pub fn plan_bar(&self) -> &Rc<PlanChecklistBar> {
        &self.plan_bar
    }

    #[cfg(test)]
    pub fn truncated_strip_visible(&self) -> bool {
        self.truncated_strip.is_visible()
    }

    #[cfg(test)]
    pub fn scroll_window(&self) -> &gtk4::ScrolledWindow {
        &self.scroll
    }

    #[cfg(test)]
    pub fn resume_button_visible(&self) -> bool {
        self.resume_btn.is_visible()
    }

    #[cfg(test)]
    pub fn retry_banner_button(&self) -> &gtk4::Button {
        &self.retry_banner_btn
    }

    #[cfg(test)]
    pub fn retry_exited_button(&self) -> &gtk4::Button {
        &self.retry_exited_btn
    }

    #[cfg(test)]
    pub fn error_banner_text(&self) -> String {
        self.error_label.text().to_string()
    }

    #[cfg(test)]
    pub fn error_banner_tooltip(&self) -> Option<String> {
        self.error_label.tooltip_text().map(|s| s.to_string())
    }

    #[cfg(test)]
    pub fn error_banner_visible(&self) -> bool {
        self.error_banner.is_visible()
    }

    #[cfg(test)]
    pub fn exited_bar_visible(&self) -> bool {
        self.exited_bar.is_visible()
    }

    #[cfg(test)]
    pub fn queued_panel_visible(&self) -> bool {
        self.queued_panel.is_visible()
    }

    #[cfg(test)]
    pub fn queued_user_row_count(&self) -> usize {
        let mut count = 0;
        let mut child = self.queued_list.first_child();
        while let Some(widget) = child {
            count += 1;
            child = widget.next_sibling();
        }
        count
    }

    #[cfg(test)]
    pub fn system_queued_bar_visible(&self) -> bool {
        self.system_queued_bar.is_visible()
    }

    #[cfg(test)]
    pub fn user_bubble_count(&self) -> usize {
        self.user_bubbles.borrow().len()
    }

    #[cfg(test)]
    pub fn restored_card_count(&self) -> usize {
        self.restored_cards.borrow().len()
    }

    #[cfg(test)]
    pub fn restored_cards(&self) -> Vec<Rc<AssistantTurnCard>> {
        self.restored_cards.borrow().clone()
    }

    #[cfg(test)]
    pub fn sticky_bottom_enabled(&self) -> bool {
        self.bottom_tracking.borrow().is_sticky()
    }

    #[cfg(test)]
    pub fn cancel_count(&self) -> usize {
        self.cancel_count.get()
    }

    #[cfg(test)]
    pub fn set_session_state_for_test(&self, state: SessionState) {
        self.session_state.set(state);
    }

    #[cfg(test)]
    pub fn turn_card(&self, turn: TurnId) -> Option<Rc<AssistantTurnCard>> {
        self.turns.borrow().get(&turn).cloned()
    }

    #[cfg(test)]
    pub fn transcript_json_snapshot(&self) -> String {
        transcript::serialize_transcript(&self.snapshot_transcript_entries())
    }

    #[cfg(test)]
    pub fn test_transcript_dirty(&self) -> bool {
        self.transcript_dirty.get()
    }

    #[cfg(test)]
    pub fn test_persist_transcript(self: &Rc<Self>) {
        self.persist_transcript();
    }

    #[cfg(test)]
    pub fn test_has_pending_transcript_save(&self) -> bool {
        self.transcript_save_source.borrow().is_some()
    }

    #[cfg(test)]
    pub fn test_mark_transcript_dirty(&self) {
        self.mark_transcript_dirty();
    }

    #[cfg(test)]
    pub fn test_is_exited(&self) -> bool {
        self.exited.get() || self.abnormal_exit.get()
    }

    #[cfg(test)]
    pub fn test_is_history_preview(&self) -> bool {
        self.history_preview.get()
    }

    #[cfg(test)]
    pub fn test_session_state(&self) -> SessionState {
        self.session_state.get()
    }

    #[cfg(test)]
    pub fn test_has_poll_source(&self) -> bool {
        self.event_sub_active.get()
    }

    #[cfg(test)]
    pub fn test_sub_generation(&self) -> u64 {
        self.sub_generation.get()
    }

    #[cfg(test)]
    pub fn test_composer_text(&self) -> String {
        let buf = self.composer.input_view.buffer();
        let (start, end) = buf.bounds();
        buf.text(&start, &end, false).to_string()
    }

    #[cfg(test)]
    pub fn test_simulate_stream_disconnect(&self) {
        if let Some(handle) = self.event_pump.borrow().as_ref() {
            let pump_id = handle.id;
            if let Ok(mut guard) = handle.shared.state.lock() {
                guard.disconnected = true;
                guard.wake_pending = true;
                handle.shared.condvar.notify_all();
            }
            glib::idle_add_local_once(move || {
                ChatSessionView::drain_event_pump(pump_id);
            });
        }
    }

    #[cfg(test)]
    pub fn test_wake_count(&self) -> usize {
        self.wake_count.get()
    }

    #[cfg(test)]
    pub fn test_mounted_entry_count(&self) -> usize {
        self.timeline.borrow().len()
    }

    #[cfg(test)]
    pub fn test_pending_older_count(&self) -> usize {
        self.pending_older_entries.borrow().len()
    }

    #[cfg(test)]
    pub fn test_load_older_history_batch(self: &Rc<Self>) -> usize {
        self.load_older_history_batch()
    }

    #[cfg(test)]
    pub fn test_restoring_prefs_in_flight(&self) -> bool {
        self.restoring_prefs_in_flight.get()
    }

    #[cfg(test)]
    pub fn test_pending_submit_count(&self) -> usize {
        self.pending_submits.borrow().len()
    }

    #[cfg(test)]
    pub fn test_permission_mode(&self) -> PermissionMode {
        self.permission_mode.get()
    }

    #[cfg(test)]
    pub fn test_permission_in_flight(&self) -> bool {
        self.permission_in_flight.get()
    }

    #[cfg(test)]
    pub fn test_pending_user_input_count(&self) -> usize {
        self.pending_user_inputs.borrow().len()
    }

    #[cfg(test)]
    pub fn test_has_pending_user_input_anchor(&self) -> bool {
        self.pending_user_input_anchor.borrow().is_some()
    }

    #[cfg(test)]
    pub fn test_submit_user_input_error(self: &Rc<Self>, req_id: UserInputId, message: &str) {
        self.pending_user_input_summaries
            .borrow_mut()
            .remove(&req_id);
        for card in self.turns.borrow().values() {
            if card.set_user_input_error(req_id, message) {
                break;
            }
        }
    }

    #[cfg(test)]
    pub fn test_scroll(&self) -> &gtk4::ScrolledWindow {
        &self.scroll
    }

    #[cfg(test)]
    pub fn test_feed(&self) -> &gtk4::Box {
        &self.messages_box
    }
}

fn align_transcript_with_backlog(
    stored: &[((TurnOrigin, String), bool)],
    backlog: &[(TurnId, (TurnOrigin, String))],
) -> Option<(usize, usize, usize)> {
    if stored.is_empty() || backlog.is_empty() {
        return None;
    }

    // Prefer aligning the full stored sequence at the latest (rightmost) offset
    // in backlog. This covers exact overlap, trailing new turns, and front-trimmed
    // transcripts (`truncated: true`) while avoiding early false alignment when
    // earlier turns repeat the same prompt text.
    if stored.len() <= backlog.len() {
        for offset in (0..=backlog.len() - stored.len()).rev() {
            if stored
                .iter()
                .zip(backlog[offset..offset + stored.len()].iter())
                .all(|((s_sub, _), (_, b_sub))| s_sub == b_sub)
            {
                return Some((0, offset, stored.len()));
            }
        }
    }

    // Fall back to matching the longest suffix of `stored` against a prefix of `backlog`
    // when the host event buffer has already evicted earlier turns still in the transcript.
    let mut overlap = stored.len().min(backlog.len());
    while overlap > 0 {
        let stored_start = stored.len() - overlap;
        if stored[stored_start..]
            .iter()
            .zip(backlog[..overlap].iter())
            .all(|((s_sub, _), (_, b_sub))| s_sub == b_sub)
        {
            return Some((stored_start, 0, overlap));
        }
        overlap -= 1;
    }

    None
}

fn redact_opt(value: &mut Option<String>, filter: Option<&RuntimeOutputFilter>) {
    if let Some(text) = value.as_mut() {
        *text = redact_runtime_text(text, filter);
    }
}

fn scrub_tool_update(update: &mut ToolUpdate, filter: Option<&RuntimeOutputFilter>) {
    redact_opt(&mut update.kind, filter);
    redact_opt(&mut update.title, filter);
    redact_opt(&mut update.status, filter);
    for item in &mut update.content {
        *item = redact_runtime_text(item, filter);
    }
    for item in &mut update.structured_content {
        item.0 = redact_runtime_text(&item.0, filter);
    }
    if let Some(subagent) = update.subagent.as_mut() {
        scrub_subagent_info(subagent, filter);
    }
}

fn is_transient_restore_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("not ready")
        || lower.contains("turnbusy")
        || lower.contains("turn_busy")
        || lower.contains("turn is active")
}

impl Drop for ChatSessionView {
    fn drop(&mut self) {
        self.cancel_resubscribe();
        self.stop_event_pump();
    }
}

fn has_visible_popover_descendant(widget: &gtk4::Widget) -> bool {
    let mut child = widget.first_child();
    while let Some(c) = child {
        if c.is_visible() {
            if c.downcast_ref::<gtk4::Popover>().is_some() {
                return true;
            }
            if has_visible_popover_descendant(&c) {
                return true;
            }
        }
        child = c.next_sibling();
    }
    false
}
