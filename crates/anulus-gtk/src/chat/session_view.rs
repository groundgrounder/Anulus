use super::{
    cards::{
        ApprovalDecisionCallback, AssistantTurnCard, GovernanceCard, OpenLocationCallback,
        UserBubble,
    },
    composer::{ChatComposer, ComposerCallbacks, SubmittedDraft, is_unmodified_escape},
    errors::{LocalizedError, localize_host_error, localize_runtime_error},
    transcript::{self, TranscriptAssistant, TranscriptEntry},
};
use crate::{
    i18n::{Key, text},
    window::clear,
    worker::{Outcome, Worker},
};
use anulus_core::{
    HostSessionEvent, ProtocolPermissionMode, QueuedUserTurn, SessionOverview, TurnOrigin,
    agent::{
        AgentEvent, ApprovalDecision, ApprovalId, Capabilities, EngineSessionId, ExitOutcome,
        PermissionMode, ReplayedEntry, RuntimeError, SessionControls, SessionState, TurnId,
        TurnStatus, TurnUsage,
    },
};
use gtk4::{gdk, glib, pango, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::AdwApplicationWindowExt;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};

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
pub struct ChatSessionCallbacks {
    pub on_open: OpenLocationCallback,
    pub on_resume: ResumeSessionCallback,
    pub on_retry: RetrySessionCallback,
    pub on_toast: ToastCallback,
}

#[cfg(test)]
impl ChatSessionCallbacks {
    pub fn noop() -> Self {
        Self {
            on_open: Rc::new(|_| {}),
            on_resume: Rc::new(|_| {}),
            on_retry: Rc::new(|_| {}),
            on_toast: Rc::new(|_| {}),
        }
    }
}

type BootstrapData = (
    Option<String>,
    (Vec<HostSessionEvent>, Receiver<HostSessionEvent>),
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
    cwd: PathBuf,
    home: PathBuf,
    worker: Worker,
    error_banner: gtk4::Box,
    error_label: gtk4::Label,
    retry_banner_btn: gtk4::Button,
    waiting_strip: gtk4::Box,
    scroll: gtk4::ScrolledWindow,
    messages_box: gtk4::Box,
    welcome_box: gtk4::Box,
    welcome_label: gtk4::Label,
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
    turn_usage: RefCell<BTreeMap<TurnId, TurnUsage>>,
    timeline: RefCell<Vec<TimelineItem>>,
    active_turn: Cell<Option<TurnId>>,
    pending_approvals: RefCell<BTreeSet<ApprovalId>>,
    user_bubbles: RefCell<Vec<UserBubble>>,
    gov_cards: RefCell<Vec<GovernanceCard>>,
    capabilities: RefCell<Option<Capabilities>>,
    engine_session_id: RefCell<Option<EngineSessionId>>,
    controls: RefCell<SessionControls>,
    fallback_model: RefCell<Option<String>>,
    permission_mode: Cell<PermissionMode>,
    permission_locked: Cell<bool>,
    can_switch_permission_live: Cell<bool>,
    queued_user_turns: RefCell<Vec<QueuedUserTurn>>,
    pending_inbox_count: Cell<usize>,
    session_state: Cell<SessionState>,
    live_stream_state: Cell<LiveStreamState>,
    exited: Cell<bool>,
    abnormal_exit: Cell<bool>,
    had_retryable_error: Cell<bool>,
    restored_history: Cell<bool>,
    acp_replay_checked: Cell<bool>,
    transcript_dirty: Cell<bool>,
    transcript_version: Cell<u64>,
    dark: Cell<bool>,
    content_width: Cell<f64>,
    sticky_bottom: Cell<bool>,
    suppressing_scroll: Cell<bool>,
    scroll_pending: Cell<bool>,
    last_scroll_value: Cell<f64>,
    last_scroll_upper: Cell<f64>,
    poll_source: RefCell<Option<glib::SourceId>>,
    resize_source: RefCell<Option<glib::SourceId>>,
    scroll_confirm_source: RefCell<Option<glib::SourceId>>,
    callbacks: ChatSessionCallbacks,
    on_decide: ApprovalDecisionCallback,
    on_card_rendered: Rc<dyn Fn()>,
    #[cfg(test)]
    cancel_count: Cell<usize>,
}

impl ChatSessionView {
    pub fn new(
        worker: &Worker,
        session_id: String,
        cwd: PathBuf,
        home: PathBuf,
        callbacks: ChatSessionCallbacks,
    ) -> Rc<Self> {
        let dark = adw::StyleManager::default().is_dark();

        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("chat-session-view");
        widget.set_hexpand(true);
        widget.set_vexpand(true);

        // Dismissible inline error banner with humanized copy and conditional Retry button.
        let error_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        error_banner.add_css_class("chat-error-banner");
        let error_icon = gtk4::Image::from_icon_name("dialog-error-symbolic");
        error_icon.add_css_class("error");
        error_icon.set_valign(gtk4::Align::Center);
        let error_label = gtk4::Label::new(None);
        error_label.add_css_class("chat-error-text");
        error_label.set_xalign(0.0);
        error_label.set_hexpand(true);
        error_label.set_wrap(true);
        error_label.set_wrap_mode(pango::WrapMode::WordChar);
        let retry_banner_btn = gtk4::Button::with_label(text(Key::ChatRetryConnectBtn));
        retry_banner_btn.add_css_class("chat-retry-btn");
        retry_banner_btn.set_valign(gtk4::Align::Center);
        retry_banner_btn.set_visible(false);
        let dismiss_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        dismiss_btn.add_css_class("flat");
        dismiss_btn.add_css_class("chat-dismiss-btn");
        dismiss_btn.set_valign(gtk4::Align::Center);
        dismiss_btn.set_tooltip_text(Some(text(Key::ChatDismissBtn)));
        dismiss_btn
            .update_property(&[gtk4::accessible::Property::Label(text(Key::ChatDismissBtn))]);
        error_banner.append(&error_icon);
        error_banner.append(&error_label);
        error_banner.append(&retry_banner_btn);
        error_banner.append(&dismiss_btn);
        error_banner.set_visible(false);
        widget.append(&error_banner);

        // Inline waiting_reply notice strip (e.g. L3 gap_blocked).
        let waiting_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        waiting_strip.add_css_class("chat-waiting-strip");
        let waiting_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
        waiting_icon.add_css_class("warning-icon");
        waiting_icon.set_valign(gtk4::Align::Center);
        let waiting_label = gtk4::Label::new(Some(text(Key::ChatWaitingReplyMessage)));
        waiting_label.add_css_class("chat-waiting-text");
        waiting_label.set_xalign(0.0);
        waiting_label.set_hexpand(true);
        waiting_label.set_wrap(true);
        waiting_label.set_wrap_mode(pango::WrapMode::WordChar);
        waiting_strip.append(&waiting_icon);
        waiting_strip.append(&waiting_label);
        waiting_strip.set_visible(false);
        widget.append(&waiting_strip);

        // Scrollable message stream inside centered Clamp.
        let messages_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        messages_box.add_css_class("chat-messages");
        messages_box.set_hexpand(true);
        messages_box.set_vexpand(true);

        let welcome_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        welcome_box.add_css_class("chat-welcome");
        welcome_box.set_vexpand(true);
        welcome_box.set_valign(gtk4::Align::Center);
        welcome_box.set_halign(gtk4::Align::Center);
        let welcome_icon = gtk4::Image::from_icon_name("system-run-symbolic");
        welcome_icon.set_pixel_size(28);
        welcome_icon.set_opacity(0.36);
        let welcome_label = gtk4::Label::new(Some(text(Key::ChatSessionStartingLabel)));
        welcome_label.add_css_class("dim-label");
        welcome_label.set_wrap(true);
        welcome_label.set_justify(gtk4::Justification::Center);
        welcome_box.append(&welcome_icon);
        welcome_box.append(&welcome_label);
        messages_box.append(&welcome_box);

        let messages_clamp = adw::Clamp::builder()
            .maximum_size(820)
            .tightening_threshold(600)
            .hexpand(true)
            .vexpand(true)
            .child(&messages_box)
            .build();

        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&messages_clamp)
            .build();
        scroll.add_css_class("chat-scroll");
        widget.append(&scroll);

        // Clamped queued user turns strip directly above the composer card.
        let queued_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        queued_panel.add_css_class("chat-queued-panel");
        queued_panel.set_hexpand(true);
        queued_panel.set_visible(false);

        let queued_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        queued_list.add_css_class("chat-queued-list");
        queued_list.set_hexpand(true);
        queued_list.set_visible(false);
        queued_panel.append(&queued_list);

        let system_queued_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        system_queued_bar.add_css_class("chat-queued-bar");
        system_queued_bar.set_halign(gtk4::Align::Center);
        let system_queued_label = gtk4::Label::new(None);
        system_queued_label.add_css_class("chat-queued-label");
        system_queued_label.add_css_class("numeric");
        system_queued_bar.append(&system_queued_label);
        system_queued_bar.set_visible(false);
        queued_panel.append(&system_queued_bar);

        let queued_clamp = adw::Clamp::builder()
            .maximum_size(820)
            .tightening_threshold(600)
            .hexpand(true)
            .child(&queued_panel)
            .build();
        widget.append(&queued_clamp);

        // Exited session bar with optional cold-resume or retry-connection button.
        let exited_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        exited_bar.add_css_class("chat-exited-bar");
        let exited_label = gtk4::Label::new(Some(text(Key::ChatSessionExitedLabel)));
        exited_label.add_css_class("chat-exited-text");
        exited_label.set_xalign(0.0);
        exited_label.set_hexpand(true);
        exited_label.set_ellipsize(pango::EllipsizeMode::End);

        let retry_exited_btn = gtk4::Button::new();
        retry_exited_btn.add_css_class("compact-btn");
        retry_exited_btn.add_css_class("suggested-action");
        let retry_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        retry_box.append(&gtk4::Image::from_icon_name("view-refresh-symbolic"));
        retry_box.append(&gtk4::Label::new(Some(text(Key::ChatRetryConnectBtn))));
        retry_exited_btn.set_child(Some(&retry_box));
        retry_exited_btn.set_visible(false);

        let resume_btn = gtk4::Button::new();
        resume_btn.add_css_class("compact-btn");
        resume_btn.add_css_class("suggested-action");
        let resume_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        resume_box.append(&gtk4::Image::from_icon_name("view-refresh-symbolic"));
        resume_box.append(&gtk4::Label::new(Some(text(Key::ChatResumeBtn))));
        resume_btn.set_child(Some(&resume_box));
        resume_btn.set_visible(false);

        exited_bar.append(&exited_label);
        exited_bar.append(&retry_exited_btn);
        exited_bar.append(&resume_btn);
        exited_bar.set_visible(false);

        let exited_clamp = adw::Clamp::builder()
            .maximum_size(820)
            .tightening_threshold(600)
            .hexpand(true)
            .child(&exited_bar)
            .build();
        widget.append(&exited_clamp);

        // Wire callbacks using late-bound weak self holder to prevent reference cycles.
        let self_holder: Rc<RefCell<Option<std::rc::Weak<Self>>>> = Rc::new(RefCell::new(None));

        let on_submit: Rc<dyn Fn(SubmittedDraft)> = {
            let holder = self_holder.clone();
            Rc::new(move |draft| {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.submit_turn(draft);
                }
            })
        };
        let on_cancel: Rc<dyn Fn()> = {
            let holder = self_holder.clone();
            Rc::new(move || {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.cancel_turn();
                }
            })
        };
        let on_escape: Rc<dyn Fn(gdk::Key, gdk::ModifierType) -> glib::Propagation> = {
            let holder = self_holder.clone();
            Rc::new(move |key, mods| {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.handle_escape_key(key, mods)
                } else {
                    glib::Propagation::Proceed
                }
            })
        };
        let on_select_model: Rc<dyn Fn(String)> = {
            let holder = self_holder.clone();
            Rc::new(move |model_id| {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.select_model(model_id);
                }
            })
        };
        let on_select_thought: Rc<dyn Fn(String)> = {
            let holder = self_holder.clone();
            Rc::new(move |level_id| {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.select_thought_level(level_id);
                }
            })
        };
        let on_select_permission: Rc<dyn Fn(ProtocolPermissionMode)> = {
            let holder = self_holder.clone();
            Rc::new(move |mode| {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.select_permission_mode(mode);
                }
            })
        };
        let on_decide: ApprovalDecisionCallback = {
            let holder = self_holder.clone();
            Rc::new(move |approval_id, decision| {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.decide_approval(approval_id, decision);
                }
            })
        };
        let on_card_rendered: Rc<dyn Fn()> = {
            let holder = self_holder.clone();
            Rc::new(move || {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.scroll_to_bottom_if_sticky();
                }
            })
        };

        let composer = ChatComposer::new(ComposerCallbacks {
            on_submit,
            on_cancel,
            on_escape,
            on_select_model,
            on_select_thought,
            on_select_permission,
        });
        composer.set_output_filter(worker.output_filter());
        widget.append(&composer.widget);

        let view = Rc::new(Self {
            widget,
            session_id,
            cwd,
            home,
            worker: worker.clone(),
            error_banner,
            error_label,
            retry_banner_btn,
            waiting_strip,
            scroll,
            messages_box,
            welcome_box,
            welcome_label,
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
            turn_usage: RefCell::new(BTreeMap::new()),
            timeline: RefCell::new(Vec::new()),
            active_turn: Cell::new(None),
            pending_approvals: RefCell::new(BTreeSet::new()),
            user_bubbles: RefCell::new(Vec::new()),
            gov_cards: RefCell::new(Vec::new()),
            capabilities: RefCell::new(None),
            engine_session_id: RefCell::new(None),
            controls: RefCell::new(SessionControls::default()),
            fallback_model: RefCell::new(None),
            permission_mode: Cell::new(PermissionMode::Interactive),
            permission_locked: Cell::new(false),
            can_switch_permission_live: Cell::new(true),
            queued_user_turns: RefCell::new(Vec::new()),
            pending_inbox_count: Cell::new(0),
            session_state: Cell::new(SessionState::Starting),
            live_stream_state: Cell::new(LiveStreamState::None),
            exited: Cell::new(false),
            abnormal_exit: Cell::new(false),
            had_retryable_error: Cell::new(false),
            restored_history: Cell::new(false),
            acp_replay_checked: Cell::new(false),
            transcript_dirty: Cell::new(false),
            transcript_version: Cell::new(0),
            dark: Cell::new(dark),
            content_width: Cell::new(640.0),
            sticky_bottom: Cell::new(true),
            suppressing_scroll: Cell::new(false),
            scroll_pending: Cell::new(false),
            last_scroll_value: Cell::new(0.0),
            last_scroll_upper: Cell::new(0.0),
            poll_source: RefCell::new(None),
            resize_source: RefCell::new(None),
            scroll_confirm_source: RefCell::new(None),
            callbacks,
            on_decide,
            on_card_rendered,
            #[cfg(test)]
            cancel_count: Cell::new(0),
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
                if let Some(external_id) = view.engine_session_id.borrow().clone() {
                    (view.callbacks.on_resume)(external_id);
                }
            }
        ));

        // Scoped Bubble-phase Esc controller on this ChatSessionView subtree only:
        // handles Esc when focus is on messages, approvals, copy button, or send/stop button,
        // and never intercepts right-pane editor, header bar, popovers, or dialogs.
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
        view.subscribe_events();
        view
    }

    pub fn can_cancel_with_escape(&self) -> bool {
        matches!(
            self.session_state.get(),
            SessionState::Running | SessionState::AwaitingApproval
        )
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

    pub fn handle_escape_key(
        self: &Rc<Self>,
        key: gdk::Key,
        mods: gdk::ModifierType,
    ) -> glib::Propagation {
        if !is_unmodified_escape(key, mods)
            || !self.widget.is_visible()
            || self.composer.is_ime_preediting()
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
                    this.last_scroll_value.set(val);
                    this.last_scroll_upper.set(upper);
                    return;
                }
                let prev_val = this.last_scroll_value.get();
                let prev_upper = this.last_scroll_upper.get();
                let at_bottom = upper <= page + 1.0 || val + page >= upper - 32.0;
                if at_bottom {
                    this.sticky_bottom.set(true);
                } else if val < prev_val - 0.5 || (upper - prev_upper).abs() < 1.0 {
                    this.sticky_bottom.set(false);
                }
                this.last_scroll_value.set(val);
                this.last_scroll_upper.set(upper);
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

        let hadj = self.scroll.hadjustment();
        hadj.connect_page_size_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |adj| {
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
                            let latest = this.content_width.get();
                            for card in this.restored_cards.borrow().iter() {
                                card.relayout_to_width(latest);
                            }
                            for card in this.turns.borrow().values() {
                                card.relayout_to_width(latest);
                            }
                        }
                    ),
                );
                *this.resize_source.borrow_mut() = Some(source);
            }
        ));
    }

    fn subscribe_events(self: &Rc<Self>) {
        let id = self.session_id.clone();
        self.worker.call(
            move |state| {
                let host = state.host.as_ref()?;
                let transcript = host.load_session_transcript(&id).ok().flatten();
                let subscription = host.subscribe_session_events(&id)?;
                Some((transcript, subscription))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |loaded: Option<BootstrapData>| {
                    if let Some((transcript_json, (history, receiver))) = loaded {
                        if let Some(raw) = transcript_json {
                            this.restore_from_transcript_json(&raw);
                        }
                        for event in history {
                            this.apply_event(event);
                        }
                        this.start_polling(receiver);
                    }
                }
            ),
        );
    }

    fn start_polling(self: &Rc<Self>, receiver: Receiver<HostSessionEvent>) {
        if let Some(old) = self.poll_source.borrow_mut().take() {
            old.remove();
        }
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local(Duration::from_millis(20), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            for _ in 0..64 {
                match receiver.try_recv() {
                    Ok(event) => this.apply_event(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        this.poll_source.borrow_mut().take();
                        return glib::ControlFlow::Break;
                    }
                }
            }
            glib::ControlFlow::Continue
        });
        *self.poll_source.borrow_mut() = Some(source);
    }

    pub fn restore_from_transcript_json(self: &Rc<Self>, raw: &str) -> bool {
        let entries = transcript::deserialize_transcript(raw);
        if entries.is_empty() {
            return false;
        }
        self.render_restored_entries(&entries, false);
        self.restored_history.set(true);
        self.force_scroll_to_bottom();
        true
    }

    pub fn apply_acp_replay(self: &Rc<Self>, replayed: &[ReplayedEntry]) -> bool {
        if self.restored_history.get() {
            return false;
        }
        let entries = transcript::from_replayed_entries(replayed);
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
        self.welcome_box.set_visible(false);
        let width = self.current_measure_width();
        let dark = self.dark.get();
        let mut widgets: Vec<gtk4::Widget> = Vec::with_capacity(entries.len());
        let mut new_timeline: Vec<TimelineItem> = Vec::with_capacity(entries.len());

        for entry in entries {
            match entry {
                TranscriptEntry::User { text } => {
                    let bubble = UserBubble::new(
                        text,
                        self.cwd.clone(),
                        self.home.clone(),
                        dark,
                        self.callbacks.on_open.clone(),
                    );
                    widgets.push(bubble.widget.clone().upcast());
                    self.user_bubbles.borrow_mut().push(bubble);
                    new_timeline.push(TimelineItem::User(text.clone()));
                }
                TranscriptEntry::Governance { origin, text } => {
                    let card = GovernanceCard::new(
                        *origin,
                        text,
                        self.cwd.clone(),
                        self.home.clone(),
                        dark,
                        self.callbacks.on_open.clone(),
                    );
                    widgets.push(card.widget.clone().upcast());
                    self.gov_cards.borrow_mut().push(card);
                    new_timeline.push(TimelineItem::Governance(*origin, text.clone()));
                }
                TranscriptEntry::Assistant(assistant) => {
                    let card = AssistantTurnCard::new(
                        self.cwd.clone(),
                        self.home.clone(),
                        dark,
                        width,
                        self.callbacks.on_open.clone(),
                        self.on_decide.clone(),
                    );
                    card.set_on_rendered(self.on_card_rendered.clone());
                    card.populate_from_transcript(assistant);
                    widgets.push(card.widget.clone().upcast());
                    self.restored_cards.borrow_mut().push(card);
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
            let mut timeline = self.timeline.borrow_mut();
            new_timeline.append(&mut *timeline);
            *timeline = new_timeline;
        } else {
            for child in widgets {
                self.messages_box.append(&child);
            }
            self.timeline.borrow_mut().extend(new_timeline);
        }
    }

    fn maybe_load_acp_replay(self: &Rc<Self>) {
        if self.restored_history.get() || self.acp_replay_checked.replace(true) {
            return;
        }
        let id = self.session_id.clone();
        self.worker.call(
            move |state| state.session_replayed_entries(&id),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |replayed: Vec<ReplayedEntry>| {
                    if !replayed.is_empty() {
                        this.apply_acp_replay(&replayed);
                    }
                }
            ),
        );
    }

    fn refresh_controls_from_host(self: &Rc<Self>) {
        let id = self.session_id.clone();
        self.worker.call(
            move |state| state.session_controls(&id),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |controls| {
                    if let Some(controls) = controls {
                        this.apply_controls(controls);
                    }
                }
            ),
        );
    }

    fn apply_controls(&self, mut controls: SessionControls) {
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
    }

    pub fn apply_event(self: &Rc<Self>, event: HostSessionEvent) {
        match event {
            HostSessionEvent::TurnSubmitted {
                turn,
                text: content,
                origin,
            } => {
                self.welcome_box.set_visible(false);
                if origin == TurnOrigin::User {
                    let bubble = UserBubble::new(
                        &content,
                        self.cwd.clone(),
                        self.home.clone(),
                        self.dark.get(),
                        self.callbacks.on_open.clone(),
                    );
                    self.messages_box.append(&bubble.widget);
                    self.user_bubbles.borrow_mut().push(bubble);
                    self.timeline.borrow_mut().push(TimelineItem::User(content));
                    self.sticky_bottom.set(true);
                } else {
                    let card = GovernanceCard::new(
                        origin,
                        &content,
                        self.cwd.clone(),
                        self.home.clone(),
                        self.dark.get(),
                        self.callbacks.on_open.clone(),
                    );
                    self.messages_box.append(&card.widget);
                    self.gov_cards.borrow_mut().push(card);
                    self.timeline
                        .borrow_mut()
                        .push(TimelineItem::Governance(origin, content));
                }
                self.ensure_turn_card(turn);
                self.active_turn.set(Some(turn));
                self.session_state.set(SessionState::Running);
                self.composer.set_ready(true);
                self.composer.set_busy(true);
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
                self.welcome_label.set_text(text(Key::ChatWelcomeHint));
                self.refresh_exited_bar();
                self.refresh_queued_visibility();
                self.refresh_controls_from_host();
                self.maybe_load_acp_replay();
            }
            AgentEvent::ControlsUpdated(controls) => {
                self.apply_controls(controls);
            }
            AgentEvent::TurnStarted { turn } => {
                self.welcome_box.set_visible(false);
                self.ensure_turn_card(turn);
                self.active_turn.set(Some(turn));
                self.session_state.set(SessionState::Running);
                self.composer.set_ready(true);
                self.composer.set_busy(true);
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::TextDelta { turn, text, .. } => {
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(turn);
                card.append_text(&text);
                self.mark_transcript_dirty();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ThoughtDelta { turn, item, text } => {
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(turn);
                card.append_thought(item, &text);
                self.mark_transcript_dirty();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ToolUpdated(update) => {
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(update.turn);
                card.upsert_tool(&update);
                self.mark_transcript_dirty();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::PlanUpdated { .. } => {}
            AgentEvent::ApprovalRequested(request) => {
                self.welcome_box.set_visible(false);
                self.pending_approvals.borrow_mut().insert(request.id);
                self.session_state.set(SessionState::AwaitingApproval);
                let card = self.ensure_turn_card(request.turn);
                card.add_approval(&request);
                self.mark_transcript_dirty();
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ApprovalResolved { id, disposition } => {
                self.pending_approvals.borrow_mut().remove(&id);
                if self.pending_approvals.borrow().is_empty()
                    && self.session_state.get() == SessionState::AwaitingApproval
                {
                    self.session_state.set(if self.active_turn.get().is_some() {
                        SessionState::Running
                    } else {
                        SessionState::Ready
                    });
                }
                for card in self.turns.borrow().values() {
                    if card.resolve_approval(id, disposition) {
                        self.mark_transcript_dirty();
                        self.persist_transcript();
                        break;
                    }
                }
            }
            AgentEvent::UsageUpdated {
                turn: Some(turn),
                usage,
            } => {
                self.turn_usage.borrow_mut().insert(turn, usage);
            }
            AgentEvent::UsageUpdated { turn: None, .. } => {}
            AgentEvent::TurnFinished {
                turn,
                status,
                usage,
                resolved_model,
            } => {
                let recorded = self.turn_usage.borrow_mut().remove(&turn);
                let effective_usage = usage.or(recorded);
                let card = self.ensure_turn_card(turn);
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
                    self.session_state.set(SessionState::Ready);
                }
                self.composer.set_busy(false);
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
        let mut turns = self.turns.borrow_mut();
        if let Some(existing) = turns.get(&turn) {
            return existing.clone();
        }
        let width = self.current_measure_width();
        let card = AssistantTurnCard::new(
            self.cwd.clone(),
            self.home.clone(),
            self.dark.get(),
            width,
            self.callbacks.on_open.clone(),
            self.on_decide.clone(),
        );
        card.set_on_rendered(self.on_card_rendered.clone());
        self.messages_box.append(&card.widget);
        turns.insert(turn, card.clone());
        self.timeline
            .borrow_mut()
            .push(TimelineItem::LiveAssistant(turn));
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
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.add_css_class("chat-queued-row");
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
        let id = self.session_id.clone();
        self.worker.call::<Outcome<Option<String>>>(
            move |state| state.cancel_queued_turn(&id, queued_id),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(outcome) => this.handle_withdraw_result(queued_id, outcome),
                    Err(error) => this.show_host_error(&error),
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
        self.exited.set(true);
        self.session_state.set(SessionState::Exited);
        self.abnormal_exit
            .set(!exit.requested && exit.code != Some(0));
        self.composer.set_busy(false);
        self.composer.set_ready(false);
        self.composer.set_enabled(false);
        self.queued_user_turns.borrow_mut().clear();
        self.pending_inbox_count.set(0);
        self.refresh_queued_visibility();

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
            self.welcome_label
                .set_text(text(Key::ChatSessionExitedLabel));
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
        let show_retry = self.abnormal_exit.get() || self.had_retryable_error.get();
        let can_resume = self.can_resume_external();
        self.retry_exited_btn.set_visible(show_retry);
        self.resume_btn.set_visible(!show_retry && can_resume);
    }

    fn trigger_retry(&self) {
        let target = RetryTarget {
            session_id: self.session_id.clone(),
            external_id: self.engine_session_id.borrow().clone(),
            can_resume: self.can_resume_external(),
        };
        (self.callbacks.on_retry)(target);
    }

    pub fn sync_overview(self: &Rc<Self>, session: &SessionOverview) {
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

        self.waiting_strip.set_visible(session.waiting_reply);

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

        self.permission_mode.set(session.protocol.permission_mode);
        self.permission_locked
            .set(session.protocol.permission_locked);
        self.can_switch_permission_live
            .set(session.protocol.can_switch_permission_live);
        self.composer.set_permission_state(
            session.protocol.permission_mode,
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
            self.welcome_label
                .set_text(text(Key::ChatSessionExitedLabel));
        } else if starting {
            self.welcome_label
                .set_text(text(Key::ChatSessionStartingLabel));
        } else {
            self.welcome_label.set_text(text(Key::ChatWelcomeHint));
        }

        if !self.exited.get() {
            let next_state = session.protocol.state;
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
            let busy = matches!(
                next_state,
                SessionState::Running | SessionState::AwaitingApproval | SessionState::Cancelling
            );
            self.composer.set_ready(ready);
            self.composer.set_busy(busy);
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
    }

    fn select_model(self: &Rc<Self>, model_id: String) {
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| {
                state
                    .host()?
                    .set_session_model(&id, model_id)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(()) => {
                        this.refresh_controls_from_host();
                        (this.callbacks.on_toast)(text(Key::ChatSwitchedModelToast).to_owned());
                    }
                    Err(error) => this.show_host_error(&error),
                }
            ),
        );
    }

    fn select_thought_level(self: &Rc<Self>, level_id: String) {
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| {
                state
                    .host()?
                    .set_session_thought_level(&id, level_id)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(()) => {
                        this.refresh_controls_from_host();
                        (this.callbacks.on_toast)(text(Key::ChatSwitchedThoughtToast).to_owned());
                    }
                    Err(error) => this.show_host_error(&error),
                }
            ),
        );
    }

    fn select_permission_mode(self: &Rc<Self>, mode: ProtocolPermissionMode) {
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| {
                state
                    .host()?
                    .set_session_permission_mode(&id, mode)
                    .map_err(|error| state.error(error))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(()) => {
                        let applied: PermissionMode = mode.into();
                        this.permission_mode.set(applied);
                        this.composer.set_permission_state(
                            applied,
                            this.permission_locked.get(),
                            this.can_switch_permission_live.get(),
                        );
                        (this.callbacks.on_toast)(
                            text(Key::ChatSwitchedPermissionToast).to_owned(),
                        );
                    }
                    Err(error) => this.show_host_error(&error),
                }
            ),
        );
    }

    fn submit_turn(self: &Rc<Self>, draft: SubmittedDraft) {
        self.sticky_bottom.set(true);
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
                    if let Err(error) = result {
                        this.handle_submit_rejected_at(&raw, Some(edit_generation), &error);
                    }
                }
            ),
        );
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
        if matches!(
            self.session_state.get(),
            SessionState::Running | SessionState::AwaitingApproval
        ) {
            self.session_state.set(SessionState::Cancelling);
        }
        #[cfg(test)]
        self.cancel_count.set(self.cancel_count.get() + 1);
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
                    if let Err(error) = result {
                        this.show_host_error(&error);
                    }
                }
            ),
        );
    }

    fn decide_approval(self: &Rc<Self>, approval_id: ApprovalId, decision: ApprovalDecision) {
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
                    if let Err(error) = result {
                        this.show_host_error(&error);
                    }
                }
            ),
        );
    }

    pub fn show_runtime_error(&self, error: &RuntimeError) {
        self.show_localized_error(localize_runtime_error(error));
    }

    pub fn show_host_error(&self, raw: &str) {
        self.show_localized_error(localize_host_error(raw));
    }

    fn show_localized_error(&self, localized: LocalizedError) {
        self.error_label.set_text(localized.message);
        self.error_label
            .set_tooltip_text(Some(&localized.technical_detail));
        self.retry_banner_btn.set_visible(localized.retryable);
        if localized.retryable {
            self.had_retryable_error.set(true);
            self.refresh_exited_bar();
        }
        self.error_banner.set_visible(true);
    }

    fn snapshot_transcript_entries(&self) -> Vec<TranscriptEntry> {
        let turns = self.turns.borrow();
        let timeline = self.timeline.borrow();
        let mut entries = Vec::with_capacity(timeline.len());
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
                        let non_empty = !snap.text.trim().is_empty()
                            || !snap.thoughts.is_empty()
                            || !snap.tools.is_empty()
                            || !snap.approvals.is_empty();
                        if non_empty {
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
        let safe_detail = crate::worker::sanitize_credentials_in_error(detail.to_owned());
        self.error_label.set_text(text(Key::ChatTranscriptSaveError));
        self.error_label.set_tooltip_text(Some(&safe_detail));
        self.retry_banner_btn.set_visible(false);
        self.error_banner.set_visible(true);
    }

    pub fn has_dirty_transcript(&self) -> bool {
        self.transcript_dirty.get()
    }

    pub fn transcript_save_payload(&self) -> Option<(String, u64, String)> {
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

    fn persist_transcript(self: &Rc<Self>) {
        let Some((id, save_version, json)) = self.transcript_save_payload() else {
            return;
        };
        self.worker.call::<Outcome<Option<bool>>>(
            move |state| state.save_session_transcript_bounded(&id, &json),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(Some(_truncated)) => this.mark_transcript_saved(save_version),
                    Ok(None) => {}
                    Err(error) => this.handle_transcript_save_error(&error),
                }
            ),
        );
    }

    fn persist_transcript_on_teardown(self: &Rc<Self>) {
        let Some((id, save_version, json)) = self.transcript_save_payload() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let on_toast = self.callbacks.on_toast.clone();
        self.worker.call::<Outcome<Option<bool>>>(
            move |state| state.save_session_transcript_bounded(&id, &json),
            move |result| match result {
                Ok(Some(_truncated)) => {
                    if let Some(this) = weak.upgrade() {
                        this.mark_transcript_saved(save_version);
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
        self.sticky_bottom.set(true);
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
                    this.scroll_to_bottom_if_sticky();
                }
            ),
        );
        *self.scroll_confirm_source.borrow_mut() = Some(source);
    }

    fn scroll_to_bottom_if_sticky(self: &Rc<Self>) {
        if !self.sticky_bottom.get() || self.scroll_pending.replace(true) {
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                this.scroll_pending.set(false);
                if !this.sticky_bottom.get() {
                    return;
                }
                let adj = this.scroll.vadjustment();
                let target = (adj.upper() - adj.page_size()).max(adj.lower());
                this.suppressing_scroll.set(true);
                adj.set_value(target);
                this.last_scroll_value.set(adj.value());
                this.last_scroll_upper.set(adj.upper());
                this.suppressing_scroll.set(false);
            }
        ));
    }

    pub fn apply_theme(&self, dark: bool) {
        self.dark.set(dark);
        for bubble in self.user_bubbles.borrow().iter() {
            bubble.apply_theme(dark);
        }
        for card in self.gov_cards.borrow().iter() {
            card.apply_theme(dark);
        }
        for card in self.restored_cards.borrow().iter() {
            card.apply_theme(dark);
        }
        for turn in self.turns.borrow().values() {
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

    pub fn teardown(self: &Rc<Self>) {
        if self.transcript_dirty.get() || !self.timeline.borrow().is_empty() {
            self.persist_transcript_on_teardown();
        }
        self.teardown_resources();
    }

    pub fn teardown_resources(&self) {
        self.composer.popdown_all();
        if let Some(source) = self.poll_source.borrow_mut().take() {
            source.remove();
        }
        if let Some(source) = self.resize_source.borrow_mut().take() {
            source.remove();
        }
        if let Some(source) = self.scroll_confirm_source.borrow_mut().take() {
            source.remove();
        }
        for card in self.restored_cards.borrow().iter() {
            card.teardown();
        }
        for card in self.turns.borrow().values() {
            card.teardown();
        }
        self.restored_cards.borrow_mut().clear();
        self.turns.borrow_mut().clear();
        self.turn_usage.borrow_mut().clear();
        self.user_bubbles.borrow_mut().clear();
        self.gov_cards.borrow_mut().clear();
        self.timeline.borrow_mut().clear();
    }

    #[cfg(test)]
    pub fn composer(&self) -> &Rc<ChatComposer> {
        &self.composer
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
        self.sticky_bottom.get()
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
    pub fn test_mark_transcript_dirty(&self) {
        self.mark_transcript_dirty();
    }

    #[cfg(test)]
    pub fn test_is_exited(&self) -> bool {
        self.exited.get() || self.abnormal_exit.get()
    }

    #[cfg(test)]
    pub fn test_session_state(&self) -> SessionState {
        self.session_state.get()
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
