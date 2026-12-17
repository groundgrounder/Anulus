use super::{
    cards::{
        ApprovalDecisionCallback, AssistantTurnCard, GovernanceCard, OpenLocationCallback,
        UserBubble,
    },
    composer::ChatComposer,
};
use crate::{
    i18n::{Key, text},
    worker::{Outcome, Worker, problem},
};
use anulus_core::{
    HostSessionEvent, SessionOverview, TurnOrigin,
    agent::{
        AgentEvent, ApprovalDecision, ApprovalId, Capabilities, EngineSessionId, ExitOutcome,
        SessionState, TurnId, TurnStatus, TurnUsage,
    },
};
use gtk4::{glib, pango, prelude::*};
use libadwaita as adw;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};

pub type ResumeSessionCallback = Rc<dyn Fn(EngineSessionId)>;

pub struct ChatSessionView {
    pub widget: gtk4::Box,
    session_id: String,
    cwd: PathBuf,
    home: PathBuf,
    worker: Worker,
    error_banner: gtk4::Box,
    error_label: gtk4::Label,
    waiting_strip: gtk4::Box,
    scroll: gtk4::ScrolledWindow,
    messages_box: gtk4::Box,
    welcome_box: gtk4::Box,
    welcome_label: gtk4::Label,
    queued_bar: gtk4::Box,
    queued_label: gtk4::Label,
    exited_bar: gtk4::Box,
    exited_label: gtk4::Label,
    resume_btn: gtk4::Button,
    composer: Rc<ChatComposer>,
    turns: RefCell<BTreeMap<TurnId, Rc<AssistantTurnCard>>>,
    turn_usage: RefCell<BTreeMap<TurnId, TurnUsage>>,
    active_turn: Cell<Option<TurnId>>,
    user_bubbles: RefCell<Vec<UserBubble>>,
    gov_cards: RefCell<Vec<GovernanceCard>>,
    capabilities: RefCell<Option<Capabilities>>,
    engine_session_id: RefCell<Option<EngineSessionId>>,
    exited: Cell<bool>,
    dark: Cell<bool>,
    content_width: Cell<f64>,
    sticky_bottom: Cell<bool>,
    suppressing_scroll: Cell<bool>,
    scroll_pending: Cell<bool>,
    poll_source: RefCell<Option<glib::SourceId>>,
    resize_source: RefCell<Option<glib::SourceId>>,
    on_open: OpenLocationCallback,
    on_decide: ApprovalDecisionCallback,
    on_resume: ResumeSessionCallback,
}

impl ChatSessionView {
    pub fn new(
        worker: &Worker,
        session_id: String,
        cwd: PathBuf,
        home: PathBuf,
        on_open: OpenLocationCallback,
        on_resume: ResumeSessionCallback,
    ) -> Rc<Self> {
        let dark = adw::StyleManager::default().is_dark();

        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("chat-session-view");
        widget.set_hexpand(true);
        widget.set_vexpand(true);

        // Dismissible inline error banner.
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
        let dismiss_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        dismiss_btn.add_css_class("flat");
        dismiss_btn.add_css_class("chat-dismiss-btn");
        dismiss_btn.set_valign(gtk4::Align::Center);
        dismiss_btn.set_tooltip_text(Some(text(Key::ChatDismissBtn)));
        dismiss_btn
            .update_property(&[gtk4::accessible::Property::Label(text(Key::ChatDismissBtn))]);
        error_banner.append(&error_icon);
        error_banner.append(&error_label);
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

        // Optional queued messages hint strip.
        let queued_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        queued_bar.add_css_class("chat-queued-bar");
        queued_bar.set_halign(gtk4::Align::Center);
        let queued_label = gtk4::Label::new(None);
        queued_label.add_css_class("chat-queued-label");
        queued_label.add_css_class("numeric");
        queued_bar.append(&queued_label);
        queued_bar.set_visible(false);
        widget.append(&queued_bar);

        // Exited session bar with optional cold-resume button.
        let exited_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        exited_bar.add_css_class("chat-exited-bar");
        let exited_label = gtk4::Label::new(Some(text(Key::ChatSessionExitedLabel)));
        exited_label.add_css_class("chat-exited-text");
        exited_label.set_xalign(0.0);
        exited_label.set_hexpand(true);
        exited_label.set_ellipsize(pango::EllipsizeMode::End);
        let resume_btn = gtk4::Button::new();
        resume_btn.add_css_class("compact-btn");
        resume_btn.add_css_class("suggested-action");
        let resume_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        resume_box.append(&gtk4::Image::from_icon_name("view-refresh-symbolic"));
        resume_box.append(&gtk4::Label::new(Some(text(Key::ChatResumeBtn))));
        resume_btn.set_child(Some(&resume_box));
        resume_btn.set_visible(false);
        exited_bar.append(&exited_label);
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

        let on_submit: Rc<dyn Fn(String)> = {
            let holder = self_holder.clone();
            Rc::new(move |payload| {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.submit_turn(payload);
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
        let on_decide: ApprovalDecisionCallback = {
            let holder = self_holder.clone();
            Rc::new(move |approval_id, decision| {
                if let Some(view) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    view.decide_approval(approval_id, decision);
                }
            })
        };

        let composer = ChatComposer::new(on_submit, on_cancel);
        widget.append(&composer.widget);

        let view = Rc::new(Self {
            widget,
            session_id,
            cwd,
            home,
            worker: worker.clone(),
            error_banner,
            error_label,
            waiting_strip,
            scroll,
            messages_box,
            welcome_box,
            welcome_label,
            queued_bar,
            queued_label,
            exited_bar,
            exited_label,
            resume_btn,
            composer,
            turns: RefCell::new(BTreeMap::new()),
            turn_usage: RefCell::new(BTreeMap::new()),
            active_turn: Cell::new(None),
            user_bubbles: RefCell::new(Vec::new()),
            gov_cards: RefCell::new(Vec::new()),
            capabilities: RefCell::new(None),
            engine_session_id: RefCell::new(None),
            exited: Cell::new(false),
            dark: Cell::new(dark),
            content_width: Cell::new(640.0),
            sticky_bottom: Cell::new(true),
            suppressing_scroll: Cell::new(false),
            scroll_pending: Cell::new(false),
            poll_source: RefCell::new(None),
            resize_source: RefCell::new(None),
            on_open,
            on_decide,
            on_resume,
        });
        *self_holder.borrow_mut() = Some(Rc::downgrade(&view));

        dismiss_btn.connect_clicked(glib::clone!(
            #[weak]
            view,
            move |_| view.error_banner.set_visible(false)
        ));

        view.resume_btn.connect_clicked(glib::clone!(
            #[weak]
            view,
            move |_| {
                if let Some(external_id) = view.engine_session_id.borrow().clone() {
                    (view.on_resume)(external_id);
                }
            }
        ));

        view.bind_scroll_and_resize();
        view.subscribe_events();
        view
    }

    fn bind_scroll_and_resize(self: &Rc<Self>) {
        let vadj = self.scroll.vadjustment();
        vadj.connect_value_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |adj| {
                if this.suppressing_scroll.get() {
                    return;
                }
                let at_bottom = adj.value() + adj.page_size() >= adj.upper() - 32.0;
                this.sticky_bottom.set(at_bottom);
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
                state
                    .host
                    .as_ref()
                    .and_then(|host| host.subscribe_session_events(&id))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |subscription| {
                    if let Some((history, receiver)) = subscription {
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
                        self.on_open.clone(),
                    );
                    self.messages_box.append(&bubble.widget);
                    self.user_bubbles.borrow_mut().push(bubble);
                    self.sticky_bottom.set(true);
                } else {
                    let card = GovernanceCard::new(
                        origin,
                        &content,
                        self.cwd.clone(),
                        self.home.clone(),
                        self.dark.get(),
                        self.on_open.clone(),
                    );
                    self.messages_box.append(&card.widget);
                    self.gov_cards.borrow_mut().push(card);
                }
                self.ensure_turn_card(turn);
                self.active_turn.set(Some(turn));
                self.composer.set_busy(true);
                self.scroll_to_bottom_if_sticky();
            }
            HostSessionEvent::QueueUpdated(_) => {}
            HostSessionEvent::Agent(agent_event) => self.apply_agent_event(agent_event),
        }
    }

    fn apply_agent_event(self: &Rc<Self>, event: AgentEvent) {
        match event {
            AgentEvent::Ready {
                identity,
                capabilities,
            } => {
                *self.engine_session_id.borrow_mut() = Some(identity.engine_session_id);
                *self.capabilities.borrow_mut() = Some(capabilities);
                self.welcome_label.set_text(text(Key::ChatWelcomeHint));
                self.refresh_exited_bar();
            }
            AgentEvent::ControlsUpdated(_) => {}
            AgentEvent::TurnStarted { turn } => {
                self.welcome_box.set_visible(false);
                self.ensure_turn_card(turn);
                self.active_turn.set(Some(turn));
                self.composer.set_busy(true);
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::TextDelta { turn, text, .. } => {
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(turn);
                card.append_text(&text);
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ThoughtDelta { turn, item, text } => {
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(turn);
                card.append_thought(item, &text);
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ToolUpdated(update) => {
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(update.turn);
                card.upsert_tool(&update);
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ApprovalRequested(request) => {
                self.welcome_box.set_visible(false);
                let card = self.ensure_turn_card(request.turn);
                card.add_approval(&request);
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::ApprovalResolved { id, disposition } => {
                for card in self.turns.borrow().values() {
                    if card.resolve_approval(id, disposition) {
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
                if self.active_turn.get() == Some(turn) {
                    self.active_turn.set(None);
                }
                self.composer.set_busy(false);
                self.scroll_to_bottom_if_sticky();
            }
            AgentEvent::Error(error) => {
                self.show_error(&error.to_string());
            }
            AgentEvent::Exited(exit) => {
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
            self.on_open.clone(),
            self.on_decide.clone(),
        );
        self.messages_box.append(&card.widget);
        turns.insert(turn, card.clone());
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

    fn mark_exited(&self, exit: ExitOutcome) {
        if let Some(active) = self.active_turn.take()
            && let Some(card) = self.turns.borrow().get(&active).cloned()
        {
            card.finalize(TurnStatus::Failed, None, None);
        }
        self.exited.set(true);
        self.composer.set_busy(false);
        self.composer.set_enabled(false);
        self.queued_bar.set_visible(false);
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
        self.refresh_exited_bar();
    }

    fn refresh_exited_bar(&self) {
        if !self.exited.get() {
            self.exited_bar.set_visible(false);
            return;
        }
        self.exited_bar.set_visible(true);
        let can_resume = self.engine_session_id.borrow().is_some()
            && self
                .capabilities
                .borrow()
                .as_ref()
                .is_some_and(|cap| cap.load_session || cap.resume_session);
        self.resume_btn.set_visible(can_resume);
    }

    pub fn sync_overview(&self, session: &SessionOverview) {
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

        if matches!(
            session.protocol.state,
            SessionState::Starting | SessionState::Handshaking | SessionState::Opening
        ) {
            self.welcome_label
                .set_text(text(Key::ChatSessionStartingLabel));
        } else {
            self.welcome_label.set_text(text(Key::ChatWelcomeHint));
        }

        let busy = matches!(
            session.protocol.state,
            SessionState::Running | SessionState::AwaitingApproval | SessionState::Cancelling
        );
        if !self.exited.get() {
            self.composer.set_busy(busy);
        }

        let queued = session.protocol.pending_inbox_count;
        if queued > 0 && !self.exited.get() {
            self.queued_label
                .set_text(&format!("{} {queued}", text(Key::ChatQueuedLabel)));
            self.queued_bar.set_visible(true);
        } else {
            self.queued_bar.set_visible(false);
        }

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

    fn submit_turn(self: &Rc<Self>, payload: String) {
        self.sticky_bottom.set(true);
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| state.host()?.submit_turn(&id, payload).map_err(problem),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if let Err(error) = result {
                        this.show_error(&error);
                    }
                }
            ),
        );
    }

    fn cancel_turn(self: &Rc<Self>) {
        let id = self.session_id.clone();
        self.worker.call::<Outcome<()>>(
            move |state| state.host()?.cancel_turn(&id).map_err(problem),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if let Err(error) = result {
                        this.show_error(&error);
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
                    .map_err(problem)
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if let Err(error) = result {
                        this.show_error(&error);
                    }
                }
            ),
        );
    }

    fn show_error(&self, detail: &str) {
        self.error_label
            .set_text(&format!("{}：{detail}", text(Key::ChatErrorBannerPrefix)));
        self.error_banner.set_visible(true);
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
        for turn in self.turns.borrow().values() {
            turn.apply_theme(dark);
        }
    }

    pub fn focus_input(&self) {
        self.composer.focus();
    }

    pub fn teardown(&self) {
        if let Some(source) = self.poll_source.borrow_mut().take() {
            source.remove();
        }
        if let Some(source) = self.resize_source.borrow_mut().take() {
            source.remove();
        }
        for card in self.turns.borrow().values() {
            card.teardown();
        }
        self.turns.borrow_mut().clear();
        self.turn_usage.borrow_mut().clear();
        self.user_bubbles.borrow_mut().clear();
        self.gov_cards.borrow_mut().clear();
    }

    #[cfg(test)]
    pub fn composer(&self) -> &Rc<ChatComposer> {
        &self.composer
    }

    #[cfg(test)]
    pub fn resume_button_visible(&self) -> bool {
        self.resume_btn.is_visible()
    }

    #[cfg(test)]
    pub fn exited_bar_visible(&self) -> bool {
        self.exited_bar.is_visible()
    }

    #[cfg(test)]
    pub fn turn_card(&self, turn: TurnId) -> Option<Rc<AssistantTurnCard>> {
        self.turns.borrow().get(&turn).cloned()
    }
}
