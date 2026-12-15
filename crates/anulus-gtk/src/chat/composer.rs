use crate::{
    i18n::{Key, text},
    location,
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita as adw;
use std::{cell::Cell, path::PathBuf, rc::Rc};

pub struct ChatComposer {
    pub widget: gtk4::Box,
    pub card: gtk4::Box,
    #[cfg(test)]
    pub input_scroll: gtk4::ScrolledWindow,
    pub input_view: gtk4::TextView,
    pub placeholder_label: gtk4::Label,
    pub send_stop_btn: gtk4::Button,
    ime_preediting: Rc<Cell<bool>>,
    busy: Rc<Cell<bool>>,
    enabled: Rc<Cell<bool>>,
    on_submit: Rc<dyn Fn(String)>,
}

impl ChatComposer {
    pub fn new(on_submit: Rc<dyn Fn(String)>, on_cancel: Rc<dyn Fn()>) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("chat-composer");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let clamp = adw::Clamp::builder()
            .maximum_size(820)
            .tightening_threshold(600)
            .hexpand(true)
            .build();

        // Compact single-row rounded input card with vertically centered text and action button.
        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        card.add_css_class("chat-composer-card");
        card.set_hexpand(true);
        card.set_vexpand(false);

        let input_view = gtk4::TextView::new();
        input_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        input_view.set_accepts_tab(false);
        input_view.set_top_margin(4);
        input_view.set_bottom_margin(4);
        input_view.set_left_margin(2);
        input_view.set_right_margin(2);
        input_view.set_hexpand(true);
        input_view.set_valign(gtk4::Align::Center);
        input_view.add_css_class("chat-input-view");
        // Strip `.view` and use libadwaita `.inline` so user gtk.css never paints a solid dark box.
        input_view.remove_css_class("view");
        input_view.add_css_class("inline");

        let input_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(28)
            .max_content_height(140)
            .propagate_natural_height(true)
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .child(&input_view)
            .build();
        input_scroll.add_css_class("chat-input-scroll");

        let placeholder_label = gtk4::Label::new(Some(text(Key::ChatInputPlaceholder)));
        placeholder_label.add_css_class("chat-input-placeholder");
        placeholder_label.set_can_target(false);
        placeholder_label.set_focusable(false);
        placeholder_label.set_halign(gtk4::Align::Start);
        placeholder_label.set_valign(gtk4::Align::Center);
        placeholder_label.set_xalign(0.0);
        placeholder_label.set_ellipsize(pango::EllipsizeMode::End);

        let input_overlay = gtk4::Overlay::new();
        input_overlay.set_hexpand(true);
        input_overlay.set_valign(gtk4::Align::Center);
        input_overlay.set_child(Some(&input_scroll));
        input_overlay.add_overlay(&placeholder_label);
        input_overlay.set_measure_overlay(&placeholder_label, false);

        let send_stop_btn = gtk4::Button::from_icon_name("go-up-symbolic");
        send_stop_btn.add_css_class("chat-send-btn");
        send_stop_btn.add_css_class("circular");
        send_stop_btn.set_valign(gtk4::Align::Center);
        send_stop_btn.set_tooltip_text(Some(text(Key::ChatSendBtn)));
        send_stop_btn.update_property(&[gtk4::accessible::Property::Label(text(Key::ChatSendBtn))]);

        card.append(&input_overlay);
        card.append(&send_stop_btn);
        clamp.set_child(Some(&card));
        widget.append(&clamp);

        let composer = Rc::new(Self {
            widget,
            card,
            #[cfg(test)]
            input_scroll,
            input_view,
            placeholder_label,
            send_stop_btn,
            ime_preediting: Rc::new(Cell::new(false)),
            busy: Rc::new(Cell::new(false)),
            enabled: Rc::new(Cell::new(true)),
            on_submit,
        });

        composer.bind(on_cancel);
        composer.sync_state();
        composer
    }

    fn bind(self: &Rc<Self>, on_cancel: Rc<dyn Fn()>) {
        self.input_view.buffer().connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.sync_state()
        ));

        self.input_view.connect_preedit_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, preedit| {
                this.ime_preediting.set(!preedit.is_empty());
                this.sync_state();
            }
        ));

        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| {
                if !matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                    return glib::Propagation::Proceed;
                }
                if this.ime_preediting.get() {
                    return glib::Propagation::Proceed;
                }
                let block_mods = gdk::ModifierType::SHIFT_MASK
                    | gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK;
                if mods.intersects(block_mods) {
                    return glib::Propagation::Proceed;
                }
                if this.enabled.get() {
                    this.submit_current();
                }
                glib::Propagation::Stop
            }
        ));
        self.input_view.add_controller(keys);

        self.send_stop_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if !this.enabled.get() {
                    return;
                }
                if this.busy.get() {
                    on_cancel();
                } else {
                    this.submit_current();
                }
            }
        ));

        let drop = gtk4::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.connect_drop(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            false,
            move |_, value, _, _| {
                if !this.enabled.get() {
                    return false;
                }
                let Ok(files) = value.get::<gdk::FileList>() else {
                    return false;
                };
                this.insert_files(&files)
            }
        ));
        self.input_view.add_controller(drop);
    }

    pub fn text(&self) -> String {
        let buffer = self.input_view.buffer();
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .to_string()
    }

    pub fn submit_current(&self) -> bool {
        if !self.enabled.get() {
            return false;
        }
        let raw = self.text();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        let payload = trimmed.to_owned();
        self.input_view.buffer().set_text("");
        self.sync_state();
        (self.on_submit)(payload);
        true
    }

    pub fn insert_files(&self, files: &gdk::FileList) -> bool {
        let paths: Vec<PathBuf> = files.files().iter().filter_map(gio::File::path).collect();
        let quoted = location::quoted_files(paths.iter().map(PathBuf::as_path));
        if quoted.is_empty() {
            return false;
        }
        let buffer = self.input_view.buffer();
        let mut iter = buffer.iter_at_mark(&buffer.get_insert());
        let needs_space = iter.offset() > 0 && {
            let mut prev = iter;
            prev.backward_char();
            !prev.char().is_whitespace()
        };
        if needs_space {
            buffer.insert(&mut iter, " ");
        }
        buffer.insert(&mut iter, &quoted);
        self.sync_state();
        self.input_view.grab_focus();
        true
    }

    pub fn set_busy(&self, busy: bool) {
        if self.busy.replace(busy) != busy {
            self.sync_state();
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        if self.enabled.replace(enabled) != enabled {
            self.input_view.set_editable(enabled);
            self.input_view.set_cursor_visible(enabled);
            self.input_view.set_sensitive(enabled);
            if enabled {
                self.card.remove_css_class("disabled");
            } else {
                self.card.add_css_class("disabled");
            }
            self.sync_state();
        }
    }

    pub fn focus(&self) {
        if self.enabled.get() {
            self.input_view.grab_focus();
        }
    }

    fn sync_state(&self) {
        let buffer = self.input_view.buffer();
        let has_text = buffer.char_count() > 0;
        let has_non_blank = !self.text().trim().is_empty();
        let preediting = self.ime_preediting.get();
        self.placeholder_label
            .set_visible(!has_text && !preediting && self.enabled.get());

        let busy = self.busy.get();
        let enabled = self.enabled.get();
        if busy {
            self.send_stop_btn
                .set_icon_name("media-playback-stop-symbolic");
            self.send_stop_btn
                .set_tooltip_text(Some(text(Key::ChatStopBtn)));
            self.send_stop_btn
                .update_property(&[gtk4::accessible::Property::Label(text(Key::ChatStopBtn))]);
            self.send_stop_btn.remove_css_class("suggested-action");
            self.send_stop_btn.add_css_class("chat-stop-btn");
            self.send_stop_btn.add_css_class("destructive-action");
            self.send_stop_btn.set_sensitive(enabled);
        } else {
            self.send_stop_btn.set_icon_name("go-up-symbolic");
            self.send_stop_btn
                .set_tooltip_text(Some(text(Key::ChatSendBtn)));
            self.send_stop_btn
                .update_property(&[gtk4::accessible::Property::Label(text(Key::ChatSendBtn))]);
            self.send_stop_btn.remove_css_class("chat-stop-btn");
            self.send_stop_btn.remove_css_class("destructive-action");
            if enabled && has_non_blank {
                self.send_stop_btn.add_css_class("suggested-action");
            } else {
                self.send_stop_btn.remove_css_class("suggested-action");
            }
            self.send_stop_btn.set_sensitive(enabled && has_non_blank);
        }
    }

    #[cfg(test)]
    pub fn set_ime_preediting_for_test(&self, active: bool) {
        self.ime_preediting.set(active);
        self.sync_state();
    }

    #[cfg(test)]
    pub fn is_busy(&self) -> bool {
        self.busy.get()
    }
}
