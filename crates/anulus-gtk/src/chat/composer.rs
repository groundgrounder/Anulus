use crate::{
    i18n::{Key, text},
    location,
};
use anulus_core::{
    ProtocolPermissionMode,
    agent::{PermissionMode, SessionControls},
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita as adw;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

pub const NARROW_WIDTH_THRESHOLD: i32 = 420;

pub fn is_unmodified_escape(key: gdk::Key, mods: gdk::ModifierType) -> bool {
    if key != gdk::Key::Escape {
        return false;
    }
    let block_mods = gdk::ModifierType::SHIFT_MASK
        | gdk::ModifierType::CONTROL_MASK
        | gdk::ModifierType::ALT_MASK
        | gdk::ModifierType::SUPER_MASK
        | gdk::ModifierType::META_MASK
        | gdk::ModifierType::HYPER_MASK;
    !mods.intersects(block_mods)
}

#[derive(Clone)]
pub struct ComposerCallbacks {
    pub on_submit: Rc<dyn Fn(String)>,
    pub on_cancel: Rc<dyn Fn()>,
    pub on_escape: Rc<dyn Fn(gdk::Key, gdk::ModifierType) -> glib::Propagation>,
    pub on_select_model: Rc<dyn Fn(String)>,
    pub on_select_thought: Rc<dyn Fn(String)>,
    pub on_select_permission: Rc<dyn Fn(ProtocolPermissionMode)>,
}

#[cfg(test)]
impl ComposerCallbacks {
    pub fn basic(on_submit: Rc<dyn Fn(String)>, on_cancel: Rc<dyn Fn()>) -> Self {
        Self {
            on_submit,
            on_cancel,
            on_escape: Rc::new(|_, _| glib::Propagation::Proceed),
            on_select_model: Rc::new(|_| {}),
            on_select_thought: Rc::new(|_| {}),
            on_select_permission: Rc::new(|_| {}),
        }
    }
}

pub struct ChatComposer {
    pub widget: gtk4::Box,
    pub card: gtk4::Box,
    #[cfg(test)]
    pub input_scroll: gtk4::ScrolledWindow,
    pub input_view: gtk4::TextView,
    pub placeholder_label: gtk4::Label,
    pub model_btn: gtk4::MenuButton,
    pub thought_btn: gtk4::MenuButton,
    pub combined_btn: gtk4::MenuButton,
    pub perm_btn: gtk4::MenuButton,
    pub send_stop_btn: gtk4::Button,
    model_label: gtk4::Label,
    model_chevron: gtk4::Image,
    thought_label: gtk4::Label,
    combined_label: gtk4::Label,
    combined_chevron: gtk4::Image,
    perm_icon: gtk4::Image,
    perm_label: gtk4::Label,
    perm_chevron: gtk4::Image,
    model_popover: gtk4::Popover,
    thought_popover: gtk4::Popover,
    combined_popover: gtk4::Popover,
    perm_popover: gtk4::Popover,
    controls: RefCell<SessionControls>,
    fallback_model: RefCell<Option<String>>,
    permission_mode: Cell<PermissionMode>,
    permission_locked: Cell<bool>,
    can_switch_permission_live: Cell<bool>,
    ime_preediting: Rc<Cell<bool>>,
    ready: Cell<bool>,
    busy: Cell<bool>,
    enabled: Cell<bool>,
    narrow: Cell<bool>,
    callbacks: ComposerCallbacks,
}

impl ChatComposer {
    pub fn new(callbacks: ComposerCallbacks) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("chat-composer");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let clamp = adw::Clamp::builder()
            .maximum_size(820)
            .tightening_threshold(600)
            .hexpand(true)
            .build();

        // Upgraded Linux libadwaita rounded composer card: compact transparent TextView + frameless control row.
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        card.add_css_class("chat-composer-card");
        card.set_hexpand(true);
        card.set_vexpand(false);

        let input_view = gtk4::TextView::new();
        input_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        input_view.set_accepts_tab(false);
        input_view.set_top_margin(3);
        input_view.set_bottom_margin(2);
        input_view.set_left_margin(2);
        input_view.set_right_margin(2);
        input_view.set_hexpand(true);
        input_view.set_valign(gtk4::Align::Fill);
        input_view.add_css_class("chat-input-view");
        // Strip `.view` and use libadwaita `.inline` so user gtk.css never paints a solid dark box.
        input_view.remove_css_class("view");
        input_view.add_css_class("inline");

        let input_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(26)
            .max_content_height(132)
            .propagate_natural_height(true)
            .hexpand(true)
            .valign(gtk4::Align::Start)
            .child(&input_view)
            .build();
        input_scroll.add_css_class("chat-input-scroll");

        let placeholder_label = gtk4::Label::new(Some(text(Key::ChatInputPlaceholder)));
        placeholder_label.add_css_class("chat-input-placeholder");
        placeholder_label.set_can_target(false);
        placeholder_label.set_focusable(false);
        placeholder_label.set_halign(gtk4::Align::Start);
        placeholder_label.set_valign(gtk4::Align::Start);
        placeholder_label.set_margin_top(3);
        placeholder_label.set_xalign(0.0);
        placeholder_label.set_ellipsize(pango::EllipsizeMode::End);

        let input_overlay = gtk4::Overlay::new();
        input_overlay.set_hexpand(true);
        input_overlay.set_valign(gtk4::Align::Start);
        input_overlay.set_child(Some(&input_scroll));
        input_overlay.add_overlay(&placeholder_label);
        input_overlay.set_measure_overlay(&placeholder_label, false);

        // Bottom control row: Leading (Model + Thought or Narrow Combined) | Trailing (Permission + Send/Stop)
        let controls_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        controls_row.add_css_class("chat-composer-controls");
        controls_row.set_hexpand(true);

        let leading_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        leading_box.add_css_class("chat-composer-leading");
        leading_box.set_hexpand(true);
        leading_box.set_halign(gtk4::Align::Start);
        leading_box.set_valign(gtk4::Align::Center);

        let model_popover = build_control_popover();
        let (model_btn, model_label, model_chevron) = build_frameless_trigger(
            text(Key::ChatModelPlaceholder),
            &model_popover,
            "chat-mt-model",
        );

        let thought_popover = build_control_popover();
        let (thought_btn, thought_label, _thought_chevron) =
            build_frameless_trigger("", &thought_popover, "chat-mt-thought");
        thought_btn.set_visible(false);

        let combined_popover = build_control_popover();
        let (combined_btn, combined_label, combined_chevron) = build_frameless_trigger(
            text(Key::ChatModelPlaceholder),
            &combined_popover,
            "chat-mt-combined",
        );
        combined_btn.set_visible(false);

        leading_box.append(&model_btn);
        leading_box.append(&thought_btn);
        leading_box.append(&combined_btn);

        let trailing_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        trailing_box.add_css_class("chat-composer-trailing");
        trailing_box.set_hexpand(false);
        trailing_box.set_halign(gtk4::Align::End);
        trailing_box.set_valign(gtk4::Align::Center);

        let perm_popover = build_control_popover();
        let perm_btn = gtk4::MenuButton::new();
        perm_btn.add_css_class("flat");
        perm_btn.add_css_class("chat-perm-btn");
        perm_btn.set_direction(gtk4::ArrowType::Up);
        perm_btn.set_popover(Some(&perm_popover));
        perm_btn.set_valign(gtk4::Align::Center);
        let perm_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        perm_box.set_valign(gtk4::Align::Center);
        let perm_icon = gtk4::Image::from_icon_name("security-high-symbolic");
        perm_icon.set_pixel_size(14);
        let perm_label = gtk4::Label::new(Some(text(Key::ChatPermissionAsk)));
        perm_label.add_css_class("chat-perm-label");
        perm_label.set_single_line_mode(true);
        let perm_chevron = gtk4::Image::from_icon_name("pan-down-symbolic");
        perm_chevron.set_pixel_size(12);
        perm_chevron.add_css_class("chat-mt-chevron");
        perm_box.append(&perm_icon);
        perm_box.append(&perm_label);
        perm_box.append(&perm_chevron);
        perm_btn.set_child(Some(&perm_box));

        let send_stop_btn = gtk4::Button::from_icon_name("go-up-symbolic");
        send_stop_btn.add_css_class("chat-send-btn");
        send_stop_btn.add_css_class("circular");
        send_stop_btn.set_valign(gtk4::Align::Center);
        send_stop_btn.set_tooltip_text(Some(text(Key::ChatSendBtn)));
        send_stop_btn.update_property(&[gtk4::accessible::Property::Label(text(Key::ChatSendBtn))]);

        trailing_box.append(&perm_btn);
        trailing_box.append(&send_stop_btn);

        controls_row.append(&leading_box);
        controls_row.append(&trailing_box);

        card.append(&input_overlay);
        card.append(&controls_row);
        clamp.set_child(Some(&card));

        // Zero-layout-intrusion width probe so narrow stage/window width merges Model + Thought automatically.
        let stage_overlay = gtk4::Overlay::new();
        stage_overlay.set_hexpand(true);
        stage_overlay.set_vexpand(false);
        stage_overlay.set_child(Some(&clamp));
        let width_probe = gtk4::DrawingArea::new();
        width_probe.set_can_target(false);
        width_probe.set_focusable(false);
        width_probe.set_hexpand(true);
        width_probe.set_vexpand(true);
        stage_overlay.add_overlay(&width_probe);
        stage_overlay.set_measure_overlay(&width_probe, false);
        widget.append(&stage_overlay);

        let composer = Rc::new(Self {
            widget,
            card,
            #[cfg(test)]
            input_scroll,
            input_view,
            placeholder_label,
            model_btn,
            thought_btn,
            combined_btn,
            perm_btn,
            send_stop_btn,
            model_label,
            model_chevron,
            thought_label,
            combined_label,
            combined_chevron,
            perm_icon,
            perm_label,
            perm_chevron,
            model_popover,
            thought_popover,
            combined_popover,
            perm_popover,
            controls: RefCell::new(SessionControls::default()),
            fallback_model: RefCell::new(None),
            permission_mode: Cell::new(PermissionMode::Interactive),
            permission_locked: Cell::new(false),
            can_switch_permission_live: Cell::new(true),
            ime_preediting: Rc::new(Cell::new(false)),
            ready: Cell::new(false),
            busy: Cell::new(false),
            enabled: Cell::new(true),
            narrow: Cell::new(false),
            callbacks,
        });

        composer.bind(&width_probe);
        composer.rebuild_model_thought_popovers();
        composer.rebuild_perm_popover();
        composer.sync_state();
        composer.sync_controls_ui();
        composer
    }

    fn bind(self: &Rc<Self>, width_probe: &gtk4::DrawingArea) {
        width_probe.connect_resize(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, width, _| {
                if width > 0 {
                    this.set_stage_width(width);
                }
            }
        ));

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
                if is_unmodified_escape(key, mods) {
                    if this.ime_preediting.get() {
                        return glib::Propagation::Proceed;
                    }
                    return (this.callbacks.on_escape)(key, mods);
                }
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
                    (this.callbacks.on_cancel)();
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

    pub fn set_text_and_focus_end(&self, value: &str) {
        let buffer = self.input_view.buffer();
        buffer.set_text(value);
        let end = buffer.end_iter();
        buffer.place_cursor(&end);
        self.sync_state();
        self.focus();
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
        (self.callbacks.on_submit)(payload);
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

    pub fn set_stage_width(&self, width: i32) {
        let is_narrow = width > 0 && width <= NARROW_WIDTH_THRESHOLD;
        if self.narrow.replace(is_narrow) != is_narrow {
            self.model_popover.popdown();
            self.thought_popover.popdown();
            self.combined_popover.popdown();
            self.sync_controls_ui();
        }
    }

    pub fn set_ready(&self, ready: bool) {
        if self.ready.replace(ready) != ready {
            if !ready {
                self.popdown_all();
            }
            self.sync_controls_ui();
        }
    }

    pub fn set_busy(&self, busy: bool) {
        if self.busy.replace(busy) != busy {
            if busy {
                self.model_popover.popdown();
                self.thought_popover.popdown();
                self.combined_popover.popdown();
            }
            self.sync_state();
            self.sync_controls_ui();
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
                self.popdown_all();
            }
            self.sync_state();
            self.sync_controls_ui();
        }
    }

    pub fn set_controls(self: &Rc<Self>, controls: &SessionControls, fallback_model: Option<&str>) {
        let fallback_owned = fallback_model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        let controls_changed = *self.controls.borrow() != *controls;
        let fallback_changed = *self.fallback_model.borrow() != fallback_owned;
        if controls_changed {
            *self.controls.borrow_mut() = controls.clone();
        }
        if fallback_changed {
            *self.fallback_model.borrow_mut() = fallback_owned;
        }
        if controls_changed {
            self.rebuild_model_thought_popovers();
        }
        if controls_changed || fallback_changed {
            self.sync_controls_ui();
        }
    }

    pub fn set_permission_state(
        self: &Rc<Self>,
        mode: PermissionMode,
        locked: bool,
        can_switch_live: bool,
    ) {
        let mode_changed = self.permission_mode.replace(mode) != mode;
        let locked_changed = self.permission_locked.replace(locked) != locked;
        let live_changed =
            self.can_switch_permission_live.replace(can_switch_live) != can_switch_live;
        if mode_changed || locked_changed || live_changed {
            self.rebuild_perm_popover();
            self.sync_controls_ui();
        }
    }

    pub fn focus(&self) {
        if self.enabled.get() {
            self.input_view.grab_focus();
        }
    }

    pub fn is_ime_preediting(&self) -> bool {
        self.ime_preediting.get()
    }

    pub fn has_visible_popover(&self) -> bool {
        self.model_popover.is_visible()
            || self.thought_popover.is_visible()
            || self.combined_popover.is_visible()
            || self.perm_popover.is_visible()
    }

    pub fn popdown_all(&self) {
        self.model_popover.popdown();
        self.thought_popover.popdown();
        self.combined_popover.popdown();
        self.perm_popover.popdown();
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
                .set_tooltip_text(Some(text(Key::ChatStopShortcutTooltip)));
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

    fn sync_controls_ui(&self) {
        let controls = self.controls.borrow();
        let fallback = self.fallback_model.borrow();
        let narrow = self.narrow.get();
        let enabled = self.enabled.get();
        let ready = self.ready.get();
        let busy = self.busy.get();
        let can_edit_controls = enabled && ready && !busy;

        // Model display text: confirmed current model -> fallback (session.model/requested_model) -> placeholder.
        let model_display = resolve_current_model_display(&controls, fallback.as_deref());
        let has_models = !controls.models.is_empty();
        self.model_label.set_text(&model_display);
        self.model_chevron.set_visible(has_models);
        self.model_btn.set_visible(!narrow);
        self.model_btn
            .set_sensitive(can_edit_controls && has_models);
        self.model_btn.set_tooltip_text(Some(if busy {
            text(Key::ChatControlsBusyTooltip)
        } else if has_models {
            text(Key::ChatModelSelectTooltip)
        } else {
            text(Key::ChatModelReadonlyTooltip)
        }));

        // Thought level display text: native engine label; auto-hidden when engine offers none.
        let has_thoughts = !controls.thought_levels.is_empty();
        let thought_display = resolve_current_thought_display(&controls);
        self.thought_label.set_text(&thought_display);
        self.thought_btn.set_visible(!narrow && has_thoughts);
        self.thought_btn
            .set_sensitive(can_edit_controls && has_thoughts);
        self.thought_btn.set_tooltip_text(Some(if busy {
            text(Key::ChatControlsBusyTooltip)
        } else {
            text(Key::ChatThoughtSelectTooltip)
        }));

        // Narrow merged Model + Thought trigger.
        let combined_text = if has_thoughts && !thought_display.is_empty() {
            format!("{model_display} · {thought_display}")
        } else {
            model_display
        };
        let has_any = has_models || has_thoughts;
        self.combined_label.set_text(&combined_text);
        self.combined_chevron.set_visible(has_any);
        self.combined_btn.set_visible(narrow);
        self.combined_btn
            .set_sensitive(can_edit_controls && has_any);
        self.combined_btn.set_tooltip_text(Some(if busy {
            text(Key::ChatControlsBusyTooltip)
        } else if has_any {
            text(Key::ChatControlsCompactTooltip)
        } else {
            text(Key::ChatModelReadonlyTooltip)
        }));

        // Permission mode shield button (live-switchable while running unless locked/exited/not-ready).
        let mode = self.permission_mode.get();
        let locked = self.permission_locked.get() || mode == PermissionMode::ReadOnly;
        self.perm_btn.remove_css_class("perm-auto");
        self.perm_btn.remove_css_class("perm-readonly");
        let (perm_text, icon_name, tooltip) = if locked {
            self.perm_btn.add_css_class("perm-readonly");
            (
                text(Key::ChatPermissionReadOnly),
                "security-high-symbolic",
                text(Key::ChatPermissionLockedTooltip).to_owned(),
            )
        } else if mode == PermissionMode::AutoApprove {
            self.perm_btn.add_css_class("perm-auto");
            (
                text(Key::ChatPermissionAuto),
                "security-medium-symbolic",
                format!(
                    "{}：{}",
                    text(Key::ChatPermissionLabel),
                    text(Key::ChatPermissionAuto)
                ),
            )
        } else {
            (
                text(Key::ChatPermissionAsk),
                "security-high-symbolic",
                format!(
                    "{}：{}",
                    text(Key::ChatPermissionLabel),
                    text(Key::ChatPermissionAsk)
                ),
            )
        };
        self.perm_icon.set_icon_name(Some(icon_name));
        self.perm_label.set_text(perm_text);
        self.perm_label.set_visible(!narrow);
        self.perm_chevron.set_visible(!narrow && !locked);
        self.perm_btn.set_tooltip_text(Some(&tooltip));
        self.perm_btn.set_sensitive(enabled && ready && !locked);
    }

    fn rebuild_model_thought_popovers(self: &Rc<Self>) {
        let controls = self.controls.borrow().clone();

        // 1. Model popover
        let model_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        model_box.add_css_class("chat-pop-body");
        model_box.append(&popover_section_title(Key::ModelLabel));
        for opt in &controls.models {
            let label = option_display(&opt.name, &opt.id);
            let selected = controls.current_model_id.as_deref() == Some(opt.id.as_str());
            let item = build_popover_check_item(&label, selected);
            let id = opt.id.clone();
            let pop = self.model_popover.downgrade();
            let cb = self.callbacks.on_select_model.clone();
            item.connect_clicked(move |_| {
                if let Some(p) = pop.upgrade() {
                    p.popdown();
                }
                if !selected {
                    cb(id.clone());
                }
            });
            model_box.append(&item);
        }
        self.model_popover
            .set_child(Some(&wrap_popover_scroll(&model_box, 224, 280)));

        // 2. Thought level popover
        let thought_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        thought_box.add_css_class("chat-pop-body");
        thought_box.append(&popover_section_title(Key::ChatThoughtSectionTitle));
        for opt in &controls.thought_levels {
            let label = option_display(&opt.name, &opt.id);
            let selected = controls.current_thought_level_id.as_deref() == Some(opt.id.as_str());
            let item = build_popover_check_item(&label, selected);
            let id = opt.id.clone();
            let pop = self.thought_popover.downgrade();
            let cb = self.callbacks.on_select_thought.clone();
            item.connect_clicked(move |_| {
                if let Some(p) = pop.upgrade() {
                    p.popdown();
                }
                if !selected {
                    cb(id.clone());
                }
            });
            thought_box.append(&item);
        }
        self.thought_popover
            .set_child(Some(&wrap_popover_scroll(&thought_box, 148, 240)));

        // 3. Combined narrow popover (Model + Thought sections)
        let combined_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        combined_box.add_css_class("chat-pop-body");
        if !controls.models.is_empty() {
            combined_box.append(&popover_section_title(Key::ModelLabel));
            for opt in &controls.models {
                let label = option_display(&opt.name, &opt.id);
                let selected = controls.current_model_id.as_deref() == Some(opt.id.as_str());
                let item = build_popover_check_item(&label, selected);
                let id = opt.id.clone();
                let pop = self.combined_popover.downgrade();
                let cb = self.callbacks.on_select_model.clone();
                item.connect_clicked(move |_| {
                    if let Some(p) = pop.upgrade() {
                        p.popdown();
                    }
                    if !selected {
                        cb(id.clone());
                    }
                });
                combined_box.append(&item);
            }
        }
        if !controls.thought_levels.is_empty() {
            if !controls.models.is_empty() {
                let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
                sep.add_css_class("chat-pop-sep");
                combined_box.append(&sep);
            }
            combined_box.append(&popover_section_title(Key::ChatThoughtSectionTitle));
            for opt in &controls.thought_levels {
                let label = option_display(&opt.name, &opt.id);
                let selected =
                    controls.current_thought_level_id.as_deref() == Some(opt.id.as_str());
                let item = build_popover_check_item(&label, selected);
                let id = opt.id.clone();
                let pop = self.combined_popover.downgrade();
                let cb = self.callbacks.on_select_thought.clone();
                item.connect_clicked(move |_| {
                    if let Some(p) = pop.upgrade() {
                        p.popdown();
                    }
                    if !selected {
                        cb(id.clone());
                    }
                });
                combined_box.append(&item);
            }
        }
        self.combined_popover
            .set_child(Some(&wrap_popover_scroll(&combined_box, 224, 320)));
    }

    fn rebuild_perm_popover(self: &Rc<Self>) {
        let mode = self.permission_mode.get();
        let locked = self.permission_locked.get() || mode == PermissionMode::ReadOnly;
        let can_ask = self.can_switch_permission_live.get() && !locked;

        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        body.add_css_class("chat-pop-body");
        body.set_width_request(180);
        body.append(&popover_section_title(Key::ChatPermissionLabel));

        let ask_selected = !locked && mode == PermissionMode::Interactive;
        let ask_item = build_popover_check_item(text(Key::ChatPermissionAsk), ask_selected);
        ask_item.set_sensitive(can_ask);
        let pop = self.perm_popover.downgrade();
        let cb = self.callbacks.on_select_permission.clone();
        ask_item.connect_clicked(move |_| {
            if let Some(p) = pop.upgrade() {
                p.popdown();
            }
            if !ask_selected {
                cb(ProtocolPermissionMode::Interactive);
            }
        });
        body.append(&ask_item);

        let auto_selected = !locked && mode == PermissionMode::AutoApprove;
        let auto_item = build_popover_check_item(text(Key::ChatPermissionAuto), auto_selected);
        auto_item.set_sensitive(!locked);
        let pop = self.perm_popover.downgrade();
        let cb = self.callbacks.on_select_permission.clone();
        auto_item.connect_clicked(move |_| {
            if let Some(p) = pop.upgrade() {
                p.popdown();
            }
            if !auto_selected {
                cb(ProtocolPermissionMode::AutoApprove);
            }
        });
        body.append(&auto_item);

        if !can_ask && !locked {
            let hint = gtk4::Label::new(Some(text(Key::ChatPermissionCannotAskHint)));
            hint.add_css_class("chat-pop-hint");
            hint.set_xalign(0.0);
            hint.set_wrap(true);
            hint.set_wrap_mode(pango::WrapMode::WordChar);
            hint.set_max_width_chars(22);
            body.append(&hint);
        }

        self.perm_popover.set_child(Some(&body));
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

    #[cfg(test)]
    pub fn is_narrow(&self) -> bool {
        self.narrow.get()
    }

    #[cfg(test)]
    pub fn model_label_text(&self) -> String {
        self.model_label.text().to_string()
    }

    #[cfg(test)]
    pub fn thought_label_text(&self) -> String {
        self.thought_label.text().to_string()
    }

    #[cfg(test)]
    pub fn combined_label_text(&self) -> String {
        self.combined_label.text().to_string()
    }

    #[cfg(test)]
    pub fn perm_label_text(&self) -> String {
        self.perm_label.text().to_string()
    }

    #[cfg(test)]
    pub fn perm_label_visible(&self) -> bool {
        self.perm_label.is_visible()
    }

    #[cfg(test)]
    pub fn model_popover(&self) -> &gtk4::Popover {
        &self.model_popover
    }

    #[cfg(test)]
    pub fn thought_popover(&self) -> &gtk4::Popover {
        &self.thought_popover
    }

    #[cfg(test)]
    pub fn combined_popover(&self) -> &gtk4::Popover {
        &self.combined_popover
    }

    #[cfg(test)]
    pub fn perm_popover(&self) -> &gtk4::Popover {
        &self.perm_popover
    }
}

fn option_display<'a>(name: &'a str, id: &'a str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        id.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn resolve_current_model_display(
    controls: &SessionControls,
    fallback_model: Option<&str>,
) -> String {
    if let Some(current_id) = controls
        .current_model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(opt) = controls.models.iter().find(|m| m.id == current_id) {
            return option_display(&opt.name, &opt.id);
        }
        return current_id.to_owned();
    }
    if let Some(model) = fallback_model.map(str::trim).filter(|s| !s.is_empty()) {
        return model.to_owned();
    }
    text(Key::ChatModelPlaceholder).to_owned()
}

fn resolve_current_thought_display(controls: &SessionControls) -> String {
    if controls.thought_levels.is_empty() {
        return String::new();
    }
    if let Some(current_id) = controls
        .current_thought_level_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(opt) = controls.thought_levels.iter().find(|l| l.id == current_id) {
            return option_display(&opt.name, &opt.id);
        }
        return current_id.to_owned();
    }
    controls
        .thought_levels
        .first()
        .map(|opt| option_display(&opt.name, &opt.id))
        .unwrap_or_default()
}

fn build_control_popover() -> gtk4::Popover {
    let popover = gtk4::Popover::new();
    popover.add_css_class("chat-control-popover");
    popover.set_autohide(true);
    popover.set_has_arrow(true);
    popover.set_position(gtk4::PositionType::Top);
    popover
}

fn build_frameless_trigger(
    initial: &str,
    popover: &gtk4::Popover,
    extra_class: &str,
) -> (gtk4::MenuButton, gtk4::Label, gtk4::Image) {
    let btn = gtk4::MenuButton::new();
    btn.add_css_class("flat");
    btn.add_css_class("chat-mt-btn");
    btn.add_css_class(extra_class);
    btn.set_direction(gtk4::ArrowType::Up);
    btn.set_popover(Some(popover));
    btn.set_valign(gtk4::Align::Center);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
    row.set_valign(gtk4::Align::Center);
    let label = gtk4::Label::new(Some(initial));
    label.add_css_class("chat-mt-label");
    label.set_single_line_mode(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    label.set_max_width_chars(24);
    label.set_xalign(0.0);

    let chevron = gtk4::Image::from_icon_name("pan-down-symbolic");
    chevron.set_pixel_size(12);
    chevron.add_css_class("chat-mt-chevron");

    row.append(&label);
    row.append(&chevron);
    btn.set_child(Some(&row));
    (btn, label, chevron)
}

fn popover_section_title(key: Key) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text(key)));
    label.add_css_class("chat-pop-section");
    label.set_xalign(0.0);
    label
}

fn build_popover_check_item(title: &str, selected: bool) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("flat");
    btn.add_css_class("chat-pop-item");
    btn.set_hexpand(true);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_hexpand(true);
    let label = gtk4::Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_single_line_mode(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    row.append(&label);
    if selected {
        let check = gtk4::Image::from_icon_name("object-select-symbolic");
        check.set_pixel_size(14);
        check.add_css_class("chat-pop-check");
        row.append(&check);
    }
    btn.set_child(Some(&row));
    btn
}

fn wrap_popover_scroll(child: &gtk4::Box, min_width: i32, max_height: i32) -> gtk4::ScrolledWindow {
    child.set_width_request(min_width);
    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(max_height)
        .child(child)
        .build()
}
