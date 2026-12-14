use crate::{
    Options,
    editor::Editor,
    i18n::{self, Key, text},
    sidebar,
    stage::SessionStage,
    views,
    worker::{Choices, Outcome, Worker, problem},
};
use anulus_core::{
    EventKind, HostOverview, Role, WorkspaceOverview, config::ProxyOverride,
    orchestrator::SessionRequest, routing::StackCandidate,
};
use gtk4::{gdk, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

pub struct Window {
    pub widget: adw::ApplicationWindow,
    pub worker: Worker,
    pub tree: gtk4::Box,
    pub active: RefCell<Option<String>>,
    pub expanded: RefCell<BTreeSet<(String, String)>>,
    right: adw::OverlaySplitView,
    stage: SessionStage,
    editor: Rc<Editor>,
    middle_title: adw::WindowTitle,
    parent: gtk4::Button,
    inbox: gtk4::Button,
    inbox_count: gtk4::Label,
    stop: gtk4::Button,
    sign: gtk4::Button,
    diagnostics: gtk4::Button,
    toast: adw::ToastOverlay,
    overview: RefCell<Option<HostOverview>>,
    choices: RefCell<Option<Choices>>,
    tree_state: RefCell<String>,
    selecting: RefCell<Option<String>>,
    refreshing: Cell<bool>,
    closing: Cell<bool>,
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

        let widget = adw::ApplicationWindow::builder()
            .application(app)
            .title(text(Key::AppTitle))
            .default_width(1280)
            .default_height(800)
            .build();
        let worker = Worker::new();
        let toast = adw::ToastOverlay::new();
        widget.set_content(Some(&toast));

        let left = adw::OverlaySplitView::new();
        let right = adw::OverlaySplitView::new();
        right.set_sidebar_position(gtk4::PackType::End);
        left.set_content(Some(&right));
        toast.set_child(Some(&left));

        // Left pane: integrated HeaderBar + workspace tree + icon+label footer.
        let left_pane = adw::ToolbarView::new();
        left_pane.add_css_class("workspaces-pane");
        let left_header = adw::HeaderBar::new();
        left_header.add_css_class("pane-header");
        left_header.set_show_start_title_buttons(true);
        left_header.set_show_end_title_buttons(false);
        let left_title = adw::WindowTitle::new(text(Key::WorkspaceTitle), "");
        left_header.set_title_widget(Some(&left_title));
        let left_collapse = toggle(&left, "sidebar-show-symbolic", Key::WorkspaceTitle);
        left_header.pack_start(&left_collapse);
        left_pane.add_top_bar(&left_header);

        let tree = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        tree.add_css_class("workspace-tree");
        left_pane.set_content(Some(&scroll(&tree)));

        let bottom = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        bottom.add_css_class("workspace-footer");
        let settings = footer_button("preferences-system-symbolic", Key::SettingsTitle);
        let stats = footer_button("x-office-spreadsheet-symbolic", Key::StatsTitle);
        let diagnostics = icon_button("dialog-warning-symbolic", Key::DiagnosticsTitle);
        diagnostics.add_css_class("warning-icon");
        diagnostics.set_visible(false);
        bottom.append(&settings);
        bottom.append(&stats);
        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        bottom.append(&spacer);
        bottom.append(&diagnostics);
        left_pane.add_bottom_bar(&bottom);

        // Right pane: Editor with integrated HeaderBar and collapse button.
        let right_collapse = toggle(&right, "sidebar-show-right-symbolic", Key::FilesTitle);
        let editor = Editor::new(&worker, &widget, &right_collapse);

        split_pane(&left, &left_pane, gtk4::Align::End, 272.0, 1.0);
        split_pane(&right, &editor.widget, gtk4::Align::Start, 344.0, -1.0);

        // Middle pane: integrated HeaderBar + SessionStage container.
        let middle_pane = adw::ToolbarView::new();
        middle_pane.add_css_class("terminal-pane");
        let middle_header = adw::HeaderBar::new();
        middle_header.add_css_class("pane-header");
        left.bind_property("show-sidebar", &middle_header, "show-start-title-buttons")
            .invert_boolean()
            .sync_create()
            .build();
        right
            .bind_property("show-sidebar", &middle_header, "show-end-title-buttons")
            .invert_boolean()
            .sync_create()
            .build();

        let middle_left_expand = toggle(&left, "sidebar-show-symbolic", Key::WorkspaceTitle);
        left.bind_property("show-sidebar", &middle_left_expand, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        middle_header.pack_start(&middle_left_expand);

        let middle_title = adw::WindowTitle::new(text(Key::AppTitle), "");
        middle_header.set_title_widget(Some(&middle_title));

        let middle_right_expand = toggle(&right, "sidebar-show-right-symbolic", Key::FilesTitle);
        right
            .bind_property("show-sidebar", &middle_right_expand, "visible")
            .invert_boolean()
            .sync_create()
            .build();

        let parent = icon_text_button("go-previous-symbolic", Key::ReturnBtn);
        parent.add_css_class("header-action");

        let inbox = gtk4::Button::new();
        inbox.add_css_class("flat");
        inbox.add_css_class("header-action");
        inbox.add_css_class("inbox-action");
        inbox.set_tooltip_text(Some(text(Key::InboxBtn)));
        let inbox_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        inbox_box.set_valign(gtk4::Align::Center);
        let inbox_text = gtk4::Label::new(Some(text(Key::InboxBtn)));
        let inbox_count = gtk4::Label::new(None);
        inbox_count.add_css_class("inbox-count-pill");
        inbox_count.add_css_class("numeric");
        inbox_box.append(&inbox_text);
        inbox_box.append(&inbox_count);
        inbox.set_child(Some(&inbox_box));

        let sign = gtk4::Button::with_label(text(Key::SignBtn));
        sign.add_css_class("flat");
        sign.add_css_class("header-action");

        let stop = gtk4::Button::with_label(text(Key::StopBtn));
        stop.add_css_class("flat");
        stop.add_css_class("header-action");
        stop.add_css_class("stop-action");

        for button in [&parent, &inbox, &sign, &stop] {
            button.set_visible(false);
        }

        // Pack right-to-left on end side so visual order is:
        // [返回上级] [投递回执 N] [人工签收] [中止] [展开右栏(折叠时)] [窗口控制(折叠时)]
        middle_header.pack_end(&middle_right_expand);
        middle_header.pack_end(&stop);
        middle_header.pack_end(&sign);
        middle_header.pack_end(&inbox);
        middle_header.pack_end(&parent);
        middle_pane.add_top_bar(&middle_header);

        let stage = SessionStage::new();
        middle_pane.set_content(Some(&stage.widget));
        right.set_content(Some(&middle_pane));

        let window = Rc::new(Self {
            widget,
            worker,
            tree,
            active: RefCell::new(None),
            expanded: RefCell::new(BTreeSet::new()),
            right,
            stage,
            editor,
            middle_title,
            parent,
            inbox,
            inbox_count,
            stop,
            sign,
            diagnostics,
            toast,
            overview: RefCell::new(None),
            choices: RefCell::new(None),
            tree_state: RefCell::new(String::new()),
            selecting: RefCell::new(None),
            refreshing: Cell::new(false),
            closing: Cell::new(false),
            home: options.home.clone(),
        });
        settings.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| views::settings(&window)
        ));
        stats.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| views::stats(&window)
        ));
        window.attach(app);
        theme.connect_dark_notify(glib::clone!(
            #[weak]
            window,
            move |_| {
                window.stage.apply_theme();
                window.editor.apply_theme();
            }
        ));
        window.worker.call::<Outcome<Choices>>(
            move |state| state.start(options.config, &options.home),
            glib::clone!(
                #[weak]
                window,
                move |result| match result {
                    Ok(choices) => {
                        *window.choices.borrow_mut() = Some(choices);
                        window.stage.show_ready();
                        window.render_context();
                        window.refresh();
                        glib::timeout_add_local(
                            Duration::from_millis(325),
                            glib::clone!(
                                #[weak]
                                window,
                                #[upgrade_or]
                                glib::ControlFlow::Break,
                                move || {
                                    window.refresh();
                                    glib::ControlFlow::Continue
                                }
                            ),
                        );
                    }
                    Err(error) => {
                        window.stage.show_config_missing(&error);
                        window.render_context();
                    }
                }
            ),
        );
        window
    }

    pub fn present(&self) {
        self.widget.present();
    }

    fn current(&self) -> Option<anulus_core::SessionOverview> {
        let active = self.active.borrow();
        self.overview
            .borrow()
            .as_ref()?
            .sessions
            .iter()
            .find(|session| Some(&session.session_id) == active.as_ref())
            .cloned()
    }

    fn attach(self: &Rc<Self>, app: &adw::Application) {
        self.parent.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(parent) = this.current().and_then(|current| current.parent_session_id) {
                    this.select(&parent);
                }
            }
        ));
        self.inbox.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(session) = this.current() {
                    this.session_action(session.session_id, true);
                }
            }
        ));
        self.stop.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(session) = this.current() {
                    this.session_action(session.session_id, false);
                }
            }
        ));
        self.sign.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(session) = this.current()
                    && can_sign_off(&session)
                    && let (Some(workspace), Some(task)) =
                        (session.governance_workspace, session.task_id)
                {
                    this.sign_off(workspace, task);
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
                if !this.closing.replace(true) {
                    this.worker.call(
                        |state| {
                            state
                                .host
                                .as_ref()
                                .is_some_and(|host| host.has_active_sessions())
                        },
                        glib::clone!(
                            #[weak]
                            this,
                            #[weak]
                            app,
                            move |active| {
                                if active {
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
                glib::Propagation::Stop
            }
        ));
    }

    fn shutdown(&self, app: &adw::Application) {
        self.worker.call(
            |state| state.clear_host(),
            glib::clone!(
                #[weak]
                app,
                move |()| app.quit()
            ),
        );
    }

    pub fn notice(&self, key: Key) {
        self.toast.add_toast(adw::Toast::new(text(key)));
    }

    fn refresh(self: &Rc<Self>) {
        if self.closing.get() || self.refreshing.replace(true) {
            return;
        }
        self.worker.call(
            |state| {
                state
                    .host()
                    .and_then(|host| host.overview_status().map_err(problem))
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    this.refreshing.set(false);
                    if let Ok(overview) = result {
                        this.render(overview);
                    }
                }
            ),
        );
    }

    fn render(self: &Rc<Self>, overview: HostOverview) {
        *self.overview.borrow_mut() = Some(overview);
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
        }
        if self.editor.widget.is_visible() && self.active.borrow().is_none() {
            let root = self
                .overview
                .borrow()
                .as_ref()
                .and_then(|overview| overview.workspaces.first().cloned());
            if let Some(root) = root {
                self.editor.initialize_root(root.path);
            }
        }
        self.render_tree();
        self.render_context();
    }

    fn render_tree(self: &Rc<Self>) {
        let overview = self.overview.borrow();
        let Some(overview) = overview.as_ref() else {
            return;
        };
        let status = overview
            .sessions
            .iter()
            .map(|session| {
                (
                    &session.session_id,
                    &session.label,
                    session.role,
                    &session.handoff_origin,
                    sidebar::session_state(session),
                    session.pty.pending_inbox_count,
                )
            })
            .collect::<Vec<_>>();
        let mark = format!(
            "{:?}{:?}{:?}{:?}{:?}{:?}",
            overview.workspaces,
            overview.tasks,
            overview.batches,
            overview.pending_dispatches,
            status,
            self.active.borrow()
        );
        if *self.tree_state.borrow() != mark {
            sidebar::render(self, overview);
            *self.tree_state.borrow_mut() = mark;
        }
        self.diagnostics
            .set_visible(!overview.diagnostics.is_empty());
    }

    fn render_context(&self) {
        let Some(current) = self.current() else {
            let (title, subtitle) = empty_header_title();
            self.middle_title.set_title(title);
            self.middle_title.set_subtitle(subtitle);
            self.middle_title.set_tooltip_text(None);
            self.parent.set_visible(false);
            self.stop.set_visible(false);
            self.sign.set_visible(false);
            self.inbox.set_visible(false);
            self.stage.set_approval_visible(false);
            return;
        };
        let (title, subtitle) = header_title(&current);
        let tip = format!("{title} · {subtitle}");
        self.middle_title.set_title(&title);
        self.middle_title.set_subtitle(&subtitle);
        self.middle_title.set_tooltip_text(Some(&tip));
        self.parent.set_visible(current.parent_session_id.is_some());
        self.stop.set_visible(current.pty.exit.is_none());
        self.sign.set_visible(can_sign_off(&current));
        self.stage
            .set_approval_visible(current.pty.awaiting_approval);
        self.inbox
            .set_visible(current.pty.pending_inbox_count > 0 || current.pty.needs_manual_submit);
        self.inbox_count
            .set_text(&current.pty.pending_inbox_count.to_string());
        self.inbox_count
            .set_visible(current.pty.pending_inbox_count > 0);
        self.stage
            .set_input_enabled(&current.session_id, current.pty.exit.is_none());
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
        self.editor.set_root(
            session.cwd.clone(),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    let id = session.session_id;
                    this.ensure_terminal(&id, session.cwd);
                    this.stage.select_session(&id);
                    *this.active.borrow_mut() = Some(id);
                    this.render_tree();
                    this.render_context();
                }
            ),
        );
    }

    fn ensure_terminal(self: &Rc<Self>, id: &str, cwd: PathBuf) {
        self.stage.open_path_session(
            &self.worker,
            id,
            cwd,
            self.home.clone(),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |location| {
                    this.right.set_show_sidebar(true);
                    this.editor.open(location);
                }
            ),
        );
    }

    pub fn browse_workspace(self: &Rc<Self>, workspace: &WorkspaceOverview) {
        self.editor.set_root(
            workspace.path.clone(),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || this.right.set_show_sidebar(true)
            ),
        );
    }

    fn session_action(self: &Rc<Self>, id: String, deliver: bool) {
        self.worker.call::<Outcome<()>>(
            move |state| {
                let host = state.host()?;
                if deliver {
                    host.deliver_pending(&id)
                } else {
                    host.kill_session(&id)
                }
                .map_err(problem)
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    match result {
                        Ok(()) => {
                            if deliver && let Some(current) = this.current() {
                                this.stage.focus_session(&current.session_id);
                            }
                            this.refresh();
                        }
                        Err(error) => alert(&this.widget, Key::GenericError, Some(&error)),
                    }
                }
            ),
        );
    }

    pub fn confirm_dispatch(self: &Rc<Self>, job: String, allow: bool) {
        self.worker.call::<Outcome<serde_json::Value>>(
            move |state| state.host()?.confirm_dispatch(&job, allow).map_err(problem),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(_) => this.refresh(),
                    Err(error) => alert(&this.widget, Key::GenericError, Some(&error)),
                }
            ),
        );
    }

    pub fn sign_off(self: &Rc<Self>, workspace: String, task: String) {
        let dialog = adw::AlertDialog::new(Some(text(Key::SignBtn)), Some(&task));
        dialog.add_response("cancel", text(Key::CancelBtn));
        dialog.add_response("override", text(Key::OverrideBtn));
        dialog.add_response("sign", text(Key::ConfirmBtn));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("sign", adw::ResponseAppearance::Suggested);
        dialog.connect_response(
            None,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_, response| {
                    let kind = match response {
                        "sign" => EventKind::HumanSignedOff,
                        "override" => EventKind::ManualOverride,
                        _ => return,
                    };
                    let workspace = workspace.clone();
                    let task = task.clone();
                    this.worker.call::<Outcome<serde_json::Value>>(
                        move |state| {
                            state
                                .host()?
                                .record_human_event(
                                    &workspace,
                                    &task,
                                    kind,
                                    None,
                                    None,
                                    text(Key::SignSummary),
                                )
                                .map_err(problem)
                        },
                        glib::clone!(
                            #[weak]
                            this,
                            move |result| match result {
                                Ok(_) => this.refresh(),
                                Err(error) => alert(&this.widget, Key::GenericError, Some(&error)),
                            }
                        ),
                    );
                }
            ),
        );
        dialog.present(Some(&self.widget));
    }

    pub fn new_session(self: &Rc<Self>, workspace: WorkspaceOverview) {
        let choices = self.choices.borrow();
        let Some(choices) = choices.as_ref() else {
            return;
        };
        let profiles = choices.profiles.clone();
        let engines = choices.engines.clone();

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
        header.pack_start(&cancel);
        header.pack_end(&create);
        toolbar.add_top_bar(&header);

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        page.add_css_class("dialog-page");
        let content = adw::PreferencesGroup::new();
        let session_name = adw::EntryRow::builder()
            .title(text(Key::SessionNameLabel))
            .build();
        content.add(&session_name);
        let profile_labels = profiles.iter().map(String::as_str).collect::<Vec<_>>();
        let profile = combo(&content, Key::ProfileLabel, &profile_labels);
        if let Some(index) = profiles.iter().position(|value| value == "general") {
            profile.set_selected(index as u32);
        }
        let engine_labels = std::iter::once(text(Key::RouteLabel))
            .chain(engines.iter().map(String::as_str))
            .collect::<Vec<_>>();
        let engine = combo(&content, Key::EngineLabel, &engine_labels);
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
            #[strong]
            session_name,
            #[strong]
            model,
            move || {
                if submitted.replace(true) {
                    return;
                }
                let mut request = SessionRequest::new(
                    workspace.role,
                    workspace.id.clone(),
                    profiles
                        .get(profile.selected() as usize)
                        .map(String::as_str)
                        .unwrap_or("general"),
                );
                let custom_name = session_name.text();
                if !custom_name.trim().is_empty() {
                    request.label = Some(custom_name.trim().to_owned());
                }
                let input = model.text();
                if !input.trim().is_empty() {
                    request.model_override = Some(input.trim().to_owned());
                }
                if let Some(engine) = engine
                    .selected()
                    .checked_sub(1)
                    .and_then(|index| engines.get(index as usize))
                {
                    request.stack_override.push(StackCandidate {
                        engine: engine.clone(),
                        model: None,
                        model_family: None,
                    });
                }
                request.proxy_override = match proxy.selected() {
                    1 => ProxyOverride::ForceEnable(None),
                    2 => ProxyOverride::ForceDisable,
                    _ => ProxyOverride::FollowRules,
                };
                dialog.close();
                this.worker.call::<Outcome<String>>(
                    move |state| state.host()?.open_session(request).map_err(problem),
                    glib::clone!(
                        #[weak]
                        this,
                        move |result| match result {
                            Ok(id) => {
                                *this.selecting.borrow_mut() = Some(id);
                                this.refresh();
                            }
                            Err(error) => alert(&this.widget, Key::StartError, Some(&error)),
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
        dialog.present(Some(&self.widget));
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

pub fn can_sign_off(session: &anulus_core::SessionOverview) -> bool {
    session.task_id.is_some() && session.role != Role::L2Handoff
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

fn footer_button(icon: &str, name: Key) -> gtk4::Button {
    let button = icon_text_button(icon, name);
    button.add_css_class("footer-btn");
    button
}

fn split_pane(
    split: &adw::OverlaySplitView,
    body: &impl IsA<gtk4::Widget>,
    edge: gtk4::Align,
    initial: f64,
    direction: f64,
) {
    split.set_sidebar_width_unit(adw::LengthUnit::Px);
    let overlay = gtk4::Overlay::new();
    overlay.set_child(Some(body));
    let handle = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    handle.add_css_class("resize-handle");
    handle.set_width_request(6);
    handle.set_halign(edge);
    handle.set_valign(gtk4::Align::Fill);
    handle.set_cursor_from_name(Some("col-resize"));
    let line = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    line.add_css_class("resize-line");
    line.set_vexpand(true);
    line.set_halign(edge);
    handle.append(&line);
    overlay.add_overlay(&handle);
    split.set_sidebar(Some(&overlay));
    split.set_show_sidebar(true);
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
        #[weak]
        split,
        move |_, dx, _| {
            let available = split.width() as f64;
            let upper = (available - 320.0).clamp(218.0, 490.0);
            let next = (start.get() + direction * dx).clamp(218.0, upper);
            width.set(next);
            set_width(&split, next);
        }
    ));
    drag.connect_drag_end(glib::clone!(
        #[weak]
        handle,
        move |_, _, _| {
            handle.remove_css_class("dragging");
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

pub fn alert(parent: &impl IsA<gtk4::Widget>, title: Key, detail: Option<&str>) {
    let dialog = adw::AlertDialog::new(Some(text(title)), None);
    if let Some(detail) = detail {
        let list = gtk4::Expander::new(Some(text(Key::DiagDetails)));
        let label = gtk4::Label::new(Some(detail));
        label.set_selectable(true);
        label.set_wrap(true);
        label.set_max_width_chars(60);
        list.set_child(Some(&label));
        dialog.set_extra_child(Some(&list));
    }
    dialog.add_response("close", text(Key::CloseBtn));
    dialog.set_close_response("close");
    dialog.present(Some(parent));
}

pub fn icon_button(icon: &str, name: Key) -> gtk4::Button {
    let button = gtk4::Button::from_icon_name(icon);
    button.add_css_class("flat");
    button.set_tooltip_text(Some(text(name)));
    button.update_property(&[gtk4::accessible::Property::Label(text(name))]);
    button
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
    let label = gtk4::Label::new(Some(text(key)));
    label.set_wrap(true);
    label.add_css_class("empty-message");
    label
}
