use crate::{
    chat::{ChatSessionCallbacks, ChatSessionInit, ChatSessionView},
    i18n::{self, Key, text},
    settings::model::abbreviate_home_path,
    worker::Worker,
};
use anulus_core::SessionOverview;
use gtk4::{pango, prelude::*};
use libadwaita as adw;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
    rc::Rc,
};

pub const DEFAULT_SETUP_WORKSPACE: &str = "~/anulus-workspace";

pub struct FirstLaunchControls {
    entry: gtk4::Entry,
    choose_btn: gtk4::Button,
    start_btn: gtk4::Button,
    error_label: gtk4::Label,
    submitting: Cell<bool>,
}

impl FirstLaunchControls {
    pub fn set_folder_path(&self, path: &str) {
        self.entry.set_text(path);
        self.clear_error();
    }

    pub fn set_busy(&self, busy: bool) {
        self.submitting.set(busy);
        self.entry.set_sensitive(!busy);
        self.choose_btn.set_sensitive(!busy);
        self.start_btn.set_sensitive(!busy);
    }

    pub fn show_error(&self, message: &str, detail: Option<&str>) {
        self.error_label.set_text(message);
        self.error_label.set_tooltip_text(detail);
        self.error_label.set_visible(true);
        self.set_busy(false);
    }

    pub fn clear_error(&self) {
        self.error_label.set_visible(false);
        self.error_label.set_tooltip_text(None);
    }

    #[cfg(test)]
    pub fn folder_path(&self) -> String {
        self.entry.text().to_string()
    }
}

fn narrow_label(value: &str, css_class: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(value));
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_width_chars(1);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.add_css_class(css_class);
    label
}

pub struct SessionStage {
    pub widget: gtk4::Box,
    stack: gtk4::Stack,
    empty: adw::StatusPage,
    first_launch: RefCell<Option<Rc<FirstLaunchControls>>>,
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
            first_launch: RefCell::new(None),
            sessions: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn show_ready(&self) {
        self.first_launch.borrow_mut().take();
        self.empty.set_icon_name(Some("system-run-symbolic"));
        self.empty.set_title(text(Key::AppTitle));
        self.empty.set_description(Some(text(Key::SelectWorkspace)));
        self.empty.set_tooltip_text(None);
        self.empty.set_child(None::<&gtk4::Widget>);
        if self.stack.visible_child_name().is_none() {
            self.stack.set_visible_child_name("welcome");
        }
    }

    #[cfg(test)]
    pub fn show_config_missing(&self, detail: &str) {
        self.first_launch.borrow_mut().take();
        let safe_detail = crate::worker::sanitize_config_error(detail.to_owned());
        self.empty.set_icon_name(Some("dialog-warning-symbolic"));
        self.empty.set_title(text(Key::ConfigErrorTitle));
        self.empty.set_description(Some(text(Key::ConfigMissing)));
        self.empty.set_tooltip_text(Some(&safe_detail));
        self.empty.set_child(None::<&gtk4::Widget>);
        self.stack.set_visible_child_name("welcome");
    }

    pub fn show_first_launch_setup(
        &self,
        config_path: &Path,
        home: &Path,
        on_submit: impl Fn(String, Rc<FirstLaunchControls>) + 'static,
        on_choose_folder: impl Fn(Rc<FirstLaunchControls>) + 'static,
    ) -> Rc<FirstLaunchControls> {
        self.empty.set_icon_name(Some("folder-open-symbolic"));
        self.empty.set_title(text(Key::SetupWelcomeTitle));
        self.empty
            .set_description(Some(text(Key::SetupWelcomeDescription)));
        self.empty.set_tooltip_text(None);

        let clamp = adw::Clamp::builder().maximum_size(440).build();
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        body.add_css_class("setup-form");

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let entry = gtk4::Entry::builder()
            .placeholder_text(text(Key::SetupFolderPlaceholder))
            .hexpand(true)
            .build();
        entry.set_text(DEFAULT_SETUP_WORKSPACE);
        entry.add_css_class("settings-mono-input");

        let choose_btn = gtk4::Button::with_label(text(Key::SetupChooseFolderBtn));
        choose_btn.set_valign(gtk4::Align::Center);
        row.append(&entry);
        row.append(&choose_btn);
        body.append(&row);

        let abbreviated = abbreviate_home_path(config_path, home);
        let config_label = narrow_label(
            &i18n::colon_pair(Key::SetupConfigPathLabel, &abbreviated),
            "dim-label",
        );
        config_label.add_css_class("setup-meta-label");
        body.append(&config_label);

        let error_label = narrow_label("", "setup-error-label");
        error_label.set_visible(false);
        body.append(&error_label);

        let start_btn = gtk4::Button::with_label(text(Key::SetupStartBtn));
        start_btn.add_css_class("suggested-action");
        start_btn.add_css_class("pill");
        start_btn.add_css_class("setup-start-btn");
        start_btn.set_halign(gtk4::Align::Center);
        body.append(&start_btn);

        let hint_label = narrow_label(text(Key::SetupNextStepHint), "dim-label");
        hint_label.add_css_class("setup-hint-label");
        hint_label.set_justify(gtk4::Justification::Center);
        hint_label.set_xalign(0.5);
        body.append(&hint_label);

        let controls = Rc::new(FirstLaunchControls {
            entry,
            choose_btn,
            start_btn,
            error_label,
            submitting: Cell::new(false),
        });

        let on_submit = Rc::new(on_submit);
        let submit = {
            let weak = Rc::downgrade(&controls);
            let on_submit = on_submit.clone();
            Rc::new(move || {
                let Some(controls) = weak.upgrade() else {
                    return;
                };
                if controls.submitting.get() {
                    return;
                }
                let path = controls.entry.text().trim().to_owned();
                if path.is_empty() {
                    controls.show_error(text(Key::SetupErrorGeneric), None);
                    return;
                }
                controls.clear_error();
                controls.set_busy(true);
                on_submit(path, controls);
            })
        };

        {
            let submit = submit.clone();
            controls.start_btn.connect_clicked(move |_| submit());
        }
        {
            let submit = submit;
            controls.entry.connect_activate(move |_| submit());
        }
        {
            let weak = Rc::downgrade(&controls);
            controls.entry.connect_changed(move |_| {
                if let Some(controls) = weak.upgrade()
                    && !controls.submitting.get()
                {
                    controls.clear_error();
                }
            });
        }
        {
            let weak = Rc::downgrade(&controls);
            controls.choose_btn.connect_clicked(move |_| {
                if let Some(controls) = weak.upgrade()
                    && !controls.submitting.get()
                {
                    on_choose_folder(controls);
                }
            });
        }

        clamp.set_child(Some(&body));
        self.empty.set_child(Some(&clamp));
        self.stack.set_visible_child_name("welcome");
        *self.first_launch.borrow_mut() = Some(controls.clone());
        controls
    }

    pub fn show_config_error(
        &self,
        config_path: &Path,
        home: &Path,
        description: &str,
        detail: &str,
        on_reload: impl Fn() + 'static,
    ) {
        self.first_launch.borrow_mut().take();
        let safe_detail = crate::worker::sanitize_config_error(detail.to_owned());
        self.empty.set_icon_name(Some("dialog-warning-symbolic"));
        self.empty.set_title(text(Key::ConfigErrorTitle));
        self.empty.set_description(Some(description));
        self.empty.set_tooltip_text(Some(&safe_detail));

        let clamp = adw::Clamp::builder().maximum_size(440).build();
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        body.add_css_class("setup-form");

        let abbreviated = abbreviate_home_path(config_path, home);
        let config_label = narrow_label(
            &i18n::colon_pair(Key::SetupConfigPathLabel, &abbreviated),
            "dim-label",
        );
        config_label.add_css_class("setup-meta-label");
        config_label.set_justify(gtk4::Justification::Center);
        config_label.set_xalign(0.5);
        body.append(&config_label);

        let reload_btn = gtk4::Button::with_label(text(Key::ReloadBtn));
        reload_btn.add_css_class("pill");
        reload_btn.add_css_class("setup-reload-btn");
        reload_btn.set_halign(gtk4::Align::Center);
        reload_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            on_reload();
        });
        body.append(&reload_btn);

        clamp.set_child(Some(&body));
        self.empty.set_child(Some(&clamp));
        self.stack.set_visible_child_name("welcome");
    }

    #[cfg(test)]
    pub fn empty_status_page(&self) -> &adw::StatusPage {
        &self.empty
    }

    #[cfg(test)]
    pub fn empty_tooltip(&self) -> Option<String> {
        self.empty.tooltip_text().map(|value| value.to_string())
    }

    pub fn apply_theme(&self) {
        let dark = adw::StyleManager::default().is_dark();
        let views: Vec<Rc<ChatSessionView>> = self.sessions.borrow().values().cloned().collect();
        for view in views {
            view.apply_theme(dark);
        }
    }

    pub fn refresh_controls_display(&self) {
        let views: Vec<Rc<ChatSessionView>> = self.sessions.borrow().values().cloned().collect();
        for view in views {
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
        let old = self.sessions.borrow_mut().remove(id);
        if let Some(old) = old {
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
        let old = self.sessions.borrow_mut().remove(id);
        if let Some(old) = old {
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
        let view = self.sessions.borrow().get(id).cloned();
        if let Some(view) = view {
            view.focus_input();
        }
    }

    pub fn can_insert_path(&self, id: &str) -> bool {
        let view = self.sessions.borrow().get(id).cloned();
        view.is_some_and(|view| view.can_insert_path())
    }

    pub fn insert_path(&self, id: &str, path: &std::path::Path) -> bool {
        let view = self.sessions.borrow().get(id).cloned();
        view.is_some_and(|view| view.insert_path(path))
    }

    pub fn sync_overview(&self, session: &SessionOverview) {
        let view = self.sessions.borrow().get(&session.session_id).cloned();
        if let Some(view) = view {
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
        self.first_launch.borrow_mut().take();
        let views: Vec<Rc<ChatSessionView>> = std::mem::take(&mut *self.sessions.borrow_mut())
            .into_values()
            .collect();
        for view in views {
            view.teardown_resources();
        }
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
