use crate::{
    i18n::{Key, text},
    terminal,
    window::scroll,
    worker::Worker,
};
use gtk4::prelude::*;
use libadwaita as adw;
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf};
use vte4::prelude::*;

pub struct SessionStage {
    pub widget: gtk4::Box,
    approval: gtk4::Box,
    stack: gtk4::Stack,
    empty: adw::StatusPage,
    terminals: RefCell<BTreeMap<String, vte4::Terminal>>,
}

impl SessionStage {
    pub fn new() -> Self {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.add_css_class("session-stage");

        let approval = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        approval.add_css_class("approval-card");
        let warning_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
        warning_icon.add_css_class("warning-icon");
        warning_icon.set_valign(gtk4::Align::Center);
        let approval_label = gtk4::Label::new(Some(text(Key::ApprovalMessage)));
        approval_label.set_wrap(true);
        approval_label.set_xalign(0.0);
        approval_label.set_hexpand(true);
        approval.append(&warning_icon);
        approval.append(&approval_label);
        approval.set_visible(false);
        widget.append(&approval);

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        let empty = adw::StatusPage::builder()
            .icon_name("utilities-terminal-symbolic")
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
            approval,
            stack,
            empty,
            terminals: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn show_ready(&self) {
        self.empty
            .set_icon_name(Some("utilities-terminal-symbolic"));
        self.empty.set_title(text(Key::AppTitle));
        self.empty.set_description(Some(text(Key::SelectWorkspace)));
        self.empty.set_tooltip_text(None);
        if self.stack.visible_child_name().is_none() {
            self.stack.set_visible_child_name("welcome");
        }
    }

    pub fn show_config_missing(&self, detail: &str) {
        self.empty.set_icon_name(Some("dialog-warning-symbolic"));
        self.empty.set_title(text(Key::ConfigErrorTitle));
        self.empty.set_description(Some(text(Key::ConfigMissing)));
        self.empty.set_tooltip_text(Some(detail));
        self.stack.set_visible_child_name("welcome");
    }

    pub fn set_approval_visible(&self, visible: bool) {
        self.approval.set_visible(visible);
    }

    pub fn apply_theme(&self) {
        for terminal in self.terminals.borrow().values() {
            terminal::style(terminal);
        }
    }

    pub fn ensure_session(
        &self,
        worker: &Worker,
        id: &str,
        on_path: impl Fn(&str) -> bool + 'static,
    ) {
        if self.terminals.borrow().contains_key(id) {
            return;
        }
        let terminal = terminal::create(worker, id, on_path);
        let scrolled = scroll(&terminal);
        scrolled.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

        let viewport = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        viewport.add_css_class("terminal-viewport");
        viewport.set_hexpand(true);
        viewport.set_vexpand(true);
        viewport.append(&scrolled);

        self.stack.add_named(&viewport, Some(id));
        self.terminals
            .borrow_mut()
            .insert(id.to_owned(), terminal.clone());

        worker.call(
            {
                let id = id.to_owned();
                move |state| {
                    state
                        .host
                        .as_ref()
                        .and_then(|host| host.subscribe_output_with_tail(&id))
                }
            },
            move |output| {
                if let Some((tail, output)) = output {
                    terminal::feed(&terminal, tail, output);
                }
            },
        );
    }

    pub fn select_session(&self, id: &str) {
        self.stack.set_visible_child_name(id);
        self.focus_session(id);
    }

    pub fn focus_session(&self, id: &str) {
        if let Some(terminal) = self.terminals.borrow().get(id) {
            terminal.grab_focus();
        }
    }

    pub fn set_input_enabled(&self, id: &str, enabled: bool) {
        if let Some(terminal) = self.terminals.borrow().get(id) {
            terminal.set_input_enabled(enabled);
        }
    }

    pub fn open_path_session(
        &self,
        worker: &Worker,
        id: &str,
        cwd: PathBuf,
        home: PathBuf,
        on_location: impl Fn(terminal::Location) + 'static,
    ) {
        self.ensure_session(worker, id, move |value| {
            if let Some(location) = terminal::location(value, &cwd, &home) {
                on_location(location);
                true
            } else {
                false
            }
        });
    }
}
