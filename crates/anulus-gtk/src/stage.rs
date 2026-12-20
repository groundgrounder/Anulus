use crate::{
    chat::{ChatSessionCallbacks, ChatSessionView},
    i18n::{Key, text},
    worker::Worker,
};
use anulus_core::SessionOverview;
use gtk4::prelude::*;
use libadwaita as adw;
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc};

pub struct SessionStage {
    pub widget: gtk4::Box,
    stack: gtk4::Stack,
    empty: adw::StatusPage,
    sessions: RefCell<BTreeMap<String, Rc<ChatSessionView>>>,
}

impl SessionStage {
    pub fn new() -> Self {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.add_css_class("session-stage");

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        let empty = adw::StatusPage::builder()
            .icon_name("system-run-symbolic")
            .title(text(Key::AppTitle))
            .description(text(Key::Loading))
            .vexpand(true)
            .hexpand(true)
            .build();
        empty.add_css_class("stage-status");
        stack.add_named(&empty, Some("welcome"));
        widget.append(&stack);

        Self {
            widget,
            stack,
            empty,
            sessions: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn show_ready(&self) {
        self.empty.set_icon_name(Some("system-run-symbolic"));
        self.empty.set_title(text(Key::AppTitle));
        self.empty.set_description(Some(text(Key::SelectWorkspace)));
        self.empty.set_tooltip_text(None);
        if self.stack.visible_child_name().is_none() {
            self.stack.set_visible_child_name("welcome");
        }
    }

    pub fn show_config_missing(&self, detail: &str) {
        let safe_detail = crate::worker::sanitize_credentials_in_error(detail.to_owned());
        self.empty.set_icon_name(Some("dialog-warning-symbolic"));
        self.empty.set_title(text(Key::ConfigErrorTitle));
        self.empty.set_description(Some(text(Key::ConfigMissing)));
        self.empty.set_tooltip_text(Some(&safe_detail));
        self.stack.set_visible_child_name("welcome");
    }

    pub fn apply_theme(&self) {
        let dark = adw::StyleManager::default().is_dark();
        for view in self.sessions.borrow().values() {
            view.apply_theme(dark);
        }
    }

    pub fn open_session_view(
        &self,
        worker: &Worker,
        id: &str,
        cwd: PathBuf,
        home: PathBuf,
        callbacks: ChatSessionCallbacks,
    ) {
        if self.sessions.borrow().contains_key(id) {
            return;
        }
        let view = ChatSessionView::new(worker, id.to_owned(), cwd, home, callbacks);
        self.stack.add_named(&view.widget, Some(id));
        self.sessions.borrow_mut().insert(id.to_owned(), view);
    }

    pub fn replace_session_view(&self, id: &str) {
        if let Some(old) = self.sessions.borrow_mut().remove(id) {
            old.teardown();
            self.stack.remove(&old.widget);
        }
    }

    pub fn select_session(&self, id: &str) {
        self.stack.set_visible_child_name(id);
        self.focus_session(id);
    }

    pub fn focus_session(&self, id: &str) {
        if let Some(view) = self.sessions.borrow().get(id) {
            view.focus_input();
        }
    }

    pub fn sync_overview(&self, session: &SessionOverview) {
        if let Some(view) = self.sessions.borrow().get(&session.session_id) {
            view.sync_overview(session);
        }
    }

    pub fn teardown(&self) {
        for view in self.sessions.borrow().values() {
            view.teardown();
        }
        self.sessions.borrow_mut().clear();
    }
}
