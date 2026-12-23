use crate::{
    chat::{ChatSessionCallbacks, ChatSessionInit, ChatSessionView},
    i18n::{Key, text},
    worker::Worker,
};
use anulus_core::SessionOverview;
use gtk4::prelude::*;
use libadwaita as adw;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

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
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);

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
        let safe_detail = crate::worker::sanitize_config_error(detail.to_owned());
        self.empty.set_icon_name(Some("dialog-warning-symbolic"));
        self.empty.set_title(text(Key::ConfigErrorTitle));
        self.empty.set_description(Some(text(Key::ConfigMissing)));
        self.empty.set_tooltip_text(Some(&safe_detail));
        self.stack.set_visible_child_name("welcome");
    }

    #[cfg(test)]
    pub fn empty_tooltip(&self) -> Option<String> {
        self.empty.tooltip_text().map(|value| value.to_string())
    }

    pub fn apply_theme(&self) {
        let dark = adw::StyleManager::default().is_dark();
        for view in self.sessions.borrow().values() {
            view.apply_theme(dark);
        }
    }

    pub fn refresh_controls_display(&self) {
        for view in self.sessions.borrow().values() {
            view.refresh_controls_display();
        }
    }

    pub fn open_session_view(
        &self,
        worker: &Worker,
        init: ChatSessionInit,
        callbacks: ChatSessionCallbacks,
    ) {
        if self.sessions.borrow().contains_key(&init.session_id) {
            return;
        }
        let id = init.session_id.clone();
        let view = ChatSessionView::new_with_init(worker, init, callbacks);
        self.stack.add_named(&view.widget, Some(&id));
        self.sessions.borrow_mut().insert(id, view);
    }

    pub fn flush_session_view<F>(&self, worker: &Worker, id: &str, only_if_dirty: bool, on_done: F)
    where
        F: FnOnce(Result<(), String>) + 'static,
    {
        let Some(view) = self.sessions.borrow().get(id).cloned() else {
            on_done(Ok(()));
            return;
        };
        let payload = if only_if_dirty {
            if view.has_dirty_transcript() {
                view.transcript_save_payload()
            } else {
                None
            }
        } else {
            view.take_teardown_transcript_payload()
        };
        let Some((flush_id, version, json)) = payload else {
            on_done(Ok(()));
            return;
        };
        let weak = Rc::downgrade(&view);
        worker.call::<crate::worker::Outcome<Option<bool>>>(
            move |state| state.save_session_transcript_bounded(&flush_id, &json),
            move |result| match result {
                Ok(Some(_truncated)) => {
                    if let Some(view) = weak.upgrade() {
                        view.mark_transcript_saved(version);
                    }
                    on_done(Ok(()));
                }
                Ok(None) => on_done(Ok(())),
                Err(error) => {
                    if let Some(view) = weak.upgrade() {
                        view.handle_transcript_save_error(&error);
                    }
                    on_done(Err(error));
                }
            },
        );
    }

    pub fn remove_session_view(&self, id: &str) {
        if let Some(old) = self.sessions.borrow_mut().remove(id) {
            let was_visible = self.stack.visible_child_name().as_deref() == Some(id);
            old.teardown_resources();
            self.stack.remove(&old.widget);
            if was_visible {
                self.stack.set_visible_child_name("welcome");
            }
        }
    }

    pub fn session_ids(&self) -> Vec<String> {
        self.sessions.borrow().keys().cloned().collect()
    }

    pub fn mark_session_missing_from_overview(&self, id: &str) {
        if let Some(view) = self.sessions.borrow().get(id).cloned() {
            view.mark_missing_from_overview();
        }
    }

    pub fn evict_missing_session(&self, worker: &Worker, id: &str) {
        if let Some(old) = self.sessions.borrow_mut().remove(id) {
            let was_visible = self.stack.visible_child_name().as_deref() == Some(id);
            old.mark_missing_from_overview();
            if let Some((flush_id, _version, json)) = old.take_teardown_transcript_payload() {
                worker.post(move |state| {
                    let _ = state.save_session_transcript_bounded(&flush_id, &json);
                });
            }
            old.teardown_resources();
            self.stack.remove(&old.widget);
            if was_visible {
                self.stack.set_visible_child_name("welcome");
            }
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

    pub fn can_insert_path(&self, id: &str) -> bool {
        self.sessions
            .borrow()
            .get(id)
            .is_some_and(|view| view.can_insert_path())
    }

    pub fn insert_path(&self, id: &str, path: &std::path::Path) -> bool {
        self.sessions
            .borrow()
            .get(id)
            .is_some_and(|view| view.insert_path(path))
    }

    pub fn sync_overview(&self, session: &SessionOverview) {
        if let Some(view) = self.sessions.borrow().get(&session.session_id) {
            view.sync_overview(session);
        }
    }

    pub fn flush_dirty_transcripts<F>(&self, worker: &Worker, on_done: F)
    where
        F: FnOnce(Vec<(String, String)>) + 'static,
    {
        let mut payloads = Vec::new();
        let mut views = Vec::new();
        for view in self.sessions.borrow().values() {
            if view.has_dirty_transcript()
                && let Some((id, version, json)) = view.transcript_save_payload()
            {
                payloads.push((id, version, json));
                views.push(Rc::downgrade(view));
            }
        }
        if payloads.is_empty() {
            on_done(Vec::new());
            return;
        }
        worker.call(
            move |state| {
                payloads
                    .into_iter()
                    .map(|(id, version, json)| {
                        let result = state.save_session_transcript_bounded(&id, &json);
                        (id, version, result)
                    })
                    .collect::<Vec<_>>()
            },
            move |results| {
                let mut failures = Vec::new();
                for (weak, (id, version, result)) in views.into_iter().zip(results) {
                    match result {
                        Ok(Some(_truncated)) => {
                            if let Some(view) = weak.upgrade() {
                                view.mark_transcript_saved(version);
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            if let Some(view) = weak.upgrade() {
                                view.handle_transcript_save_error(&error);
                            }
                            failures.push((id, error));
                        }
                    }
                }
                on_done(failures);
            },
        );
    }

    pub fn teardown_after_flush(&self) {
        for view in self.sessions.borrow().values() {
            view.teardown_resources();
        }
        self.sessions.borrow_mut().clear();
    }

    #[cfg(test)]
    pub fn test_session_view(&self, id: &str) -> Option<Rc<ChatSessionView>> {
        self.sessions.borrow().get(id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xvfb_stage_stack_is_non_homogeneous() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        assert_eq!(std::env::var("GDK_BACKEND").as_deref(), Ok("x11"));
        assert_eq!(
            std::env::var("ANULUS_GTK_ISOLATED_TEST").as_deref(),
            Ok("1")
        );
        const CHILD: &str = "ANULUS_STAGE_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let test_name = concat!(module_path!(), "::xvfb_stage_stack_is_non_homogeneous")
                .split_once("::")
                .unwrap()
                .1;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test_name, "--nocapture"])
                .env(CHILD, "1")
                .env("G_DEBUG", "fatal-warnings")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        libadwaita::init().unwrap();
        let stage = SessionStage::new();
        assert!(!stage.stack.is_hhomogeneous());
        assert!(!stage.stack.is_vhomogeneous());
    }
}
