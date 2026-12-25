use crate::{
    i18n::{Key, text},
    location,
};
use anulus_core::{
    ProtocolPermissionMode,
    agent::{ModelOption, PermissionMode, SessionControls},
    orchestrator::RuntimeOutputFilter,
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita as adw;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

static PASTED_IMAGE_SEQ: AtomicU64 = AtomicU64::new(1);

pub const NARROW_WIDTH_THRESHOLD: i32 = 420;
const MODEL_SEARCH_THRESHOLD: usize = 10;
const MODEL_SEARCH_RESERVED_HEIGHT: i32 = 36;
const POPOVER_MAX_CONTENT_WIDTH: i32 = 320;
const POPOVER_ITEM_MAX_CHARS: i32 = 28;
const POPOVER_TAG_MAX_CHARS: i32 = 14;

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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubmittedDraft {
    pub payload: String,
    pub raw: String,
    pub edit_generation: u64,
}

#[derive(Clone)]
pub struct ComposerCallbacks {
    pub on_submit: Rc<dyn Fn(SubmittedDraft)>,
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
            on_submit: Rc::new(move |draft: SubmittedDraft| on_submit(draft.payload)),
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
    model_popover_state: RefCell<Option<Rc<ModelPopoverState>>>,
    combined_popover_state: RefCell<Option<Rc<ModelPopoverState>>>,
    controls: RefCell<SessionControls>,
    fallback_model: RefCell<Option<String>>,
    output_filter: RefCell<Option<Arc<RuntimeOutputFilter>>>,
    permission_mode: Cell<PermissionMode>,
    permission_locked: Cell<bool>,
    can_switch_permission_live: Cell<bool>,
    ime_preediting: Rc<Cell<bool>>,
    edit_generation: Cell<u64>,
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
            .min_content_height(24)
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
            model_popover_state: RefCell::new(None),
            combined_popover_state: RefCell::new(None),
            controls: RefCell::new(SessionControls::default()),
            fallback_model: RefCell::new(None),
            output_filter: RefCell::new(None),
            permission_mode: Cell::new(PermissionMode::Interactive),
            permission_locked: Cell::new(false),
            can_switch_permission_live: Cell::new(true),
            ime_preediting: Rc::new(Cell::new(false)),
            edit_generation: Cell::new(0),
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
            move |_| {
                this.edit_generation
                    .set(this.edit_generation.get().wrapping_add(1));
                this.sync_state();
            }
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
                let paste_extra_mods = gdk::ModifierType::SHIFT_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::META_MASK
                    | gdk::ModifierType::HYPER_MASK;
                if matches!(key, gdk::Key::v | gdk::Key::V)
                    && mods.contains(gdk::ModifierType::CONTROL_MASK)
                    && !mods.intersects(paste_extra_mods)
                {
                    if this.enabled.get() && !this.ime_preediting.get() {
                        let clipboard = this.input_view.clipboard();
                        if this.paste_from_clipboard(&clipboard) {
                            return glib::Propagation::Stop;
                        }
                    }
                    return glib::Propagation::Proceed;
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

        self.input_view.connect_paste_clipboard(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |view| {
                if !this.enabled.get() {
                    return;
                }
                let clipboard = view.clipboard();
                if this.paste_from_clipboard(&clipboard) {
                    view.stop_signal_emission_by_name("paste-clipboard");
                }
            }
        ));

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

        self.model_popover.connect_show(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |popover| {
                if let Some(state) = this.model_popover_state.borrow().clone() {
                    prepare_model_popover_on_show(popover, &state);
                }
            }
        ));
        self.model_popover.connect_closed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(state) = this.model_popover_state.borrow().clone() {
                    reset_model_popover_state(&state);
                }
            }
        ));

        self.combined_popover.connect_show(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |popover| {
                if let Some(state) = this.combined_popover_state.borrow().clone() {
                    prepare_model_popover_on_show(popover, &state);
                }
            }
        ));
        self.combined_popover.connect_closed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(state) = this.combined_popover_state.borrow().clone() {
                    reset_model_popover_state(&state);
                }
            }
        ));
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

    #[cfg(test)]
    pub fn restore_draft_if_empty(&self, draft: &str) -> bool {
        self.restore_draft_if_unedited(draft, None)
    }

    pub fn restore_draft_if_unedited(&self, draft: &str, expected_generation: Option<u64>) -> bool {
        if !self.text().is_empty() || self.ime_preediting.get() {
            return false;
        }
        if let Some(expected) = expected_generation
            && self.edit_generation.get() != expected
        {
            return false;
        }
        self.set_text_and_focus_end(draft);
        true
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
        let edit_generation = self.edit_generation.get();
        self.sync_state();
        (self.callbacks.on_submit)(SubmittedDraft {
            payload,
            raw,
            edit_generation,
        });
        true
    }

    pub fn insert_files(&self, files: &gdk::FileList) -> bool {
        let paths: Vec<PathBuf> = files.files().iter().filter_map(gio::File::path).collect();
        self.insert_paths(&paths)
    }

    pub fn insert_paths(&self, paths: &[PathBuf]) -> bool {
        if !self.enabled.get() {
            return false;
        }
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

    #[cfg(test)]
    pub fn insert_pasted_texture(
        &self,
        texture: &gdk::Texture,
        temp_root: &Path,
    ) -> Result<PathBuf, String> {
        let png = texture.save_to_png_bytes();
        let path = save_pasted_png_bytes(png.as_ref(), temp_root)?;
        if !self.insert_paths(std::slice::from_ref(&path)) {
            let _ = fs::remove_file(&path);
            return Err("failed to insert pasted image path".to_owned());
        }
        Ok(path)
    }

    pub fn paste_from_clipboard(self: &Rc<Self>, clipboard: &gdk::Clipboard) -> bool {
        if !self.enabled.get() {
            return false;
        }
        let formats = clipboard.formats();
        if formats.contains_type(gdk::FileList::static_type()) {
            let weak = Rc::downgrade(self);
            clipboard.read_value_async(
                gdk::FileList::static_type(),
                glib::Priority::DEFAULT,
                gio::Cancellable::NONE,
                move |result| {
                    if let (Some(this), Ok(value)) = (weak.upgrade(), result)
                        && let Ok(files) = value.get::<gdk::FileList>()
                    {
                        this.insert_files(&files);
                    }
                },
            );
            return true;
        }
        let has_plain_text = formats.contain_mime_type("text/plain")
            || formats.contain_mime_type("text/plain;charset=utf-8")
            || formats.contains_type(String::static_type());
        let has_image = formats.contains_type(gdk::Texture::static_type())
            || formats.contain_mime_type("image/png")
            || formats.contain_mime_type("image/jpeg")
            || formats.contain_mime_type("image/tiff")
            || formats.contain_mime_type("image/webp")
            || formats.contain_mime_type("image/bmp");
        if !has_plain_text && has_image {
            let weak = Rc::downgrade(self);
            let temp_root = std::env::temp_dir();
            clipboard.read_texture_async(gio::Cancellable::NONE, move |result| {
                let (Some(_this), Ok(Some(texture))) = (weak.upgrade(), result) else {
                    return;
                };
                let weak_insert = weak.clone();
                let temp_root = temp_root.clone();
                glib::MainContext::default().spawn_local(async move {
                    let saved = gio::spawn_blocking(move || {
                        let png = texture.save_to_png_bytes();
                        save_pasted_png_bytes(png.as_ref(), &temp_root)
                    })
                    .await
                    .unwrap_or_else(|_| Err("paste worker failed".to_owned()));
                    let Ok(path) = saved else {
                        return;
                    };
                    let inserted = weak_insert.upgrade().is_some_and(|this| {
                        this.enabled.get() && this.insert_paths(std::slice::from_ref(&path))
                    });
                    if !inserted {
                        let _ = gio::spawn_blocking(move || {
                            let _ = fs::remove_file(path);
                        })
                        .await;
                    }
                });
            });
            return true;
        }
        false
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

    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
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

    pub fn set_output_filter(self: &Rc<Self>, filter: Option<Arc<RuntimeOutputFilter>>) {
        let changed = {
            let mut slot = self.output_filter.borrow_mut();
            let same = match (slot.as_ref(), filter.as_ref()) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
            if same {
                false
            } else {
                *slot = filter;
                true
            }
        };
        if changed {
            self.rebuild_model_thought_popovers();
            self.sync_controls_ui();
        }
    }

    pub fn refresh_controls_display(self: &Rc<Self>) {
        self.rebuild_model_thought_popovers();
        self.sync_controls_ui();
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
        let filter = self.output_filter.borrow();
        let filter = filter.as_deref();
        let narrow = self.narrow.get();
        let enabled = self.enabled.get();
        let ready = self.ready.get();
        let busy = self.busy.get();
        let can_edit_controls = enabled && ready && !busy;

        // Model display text: confirmed current model -> fallback (session.model/requested_model) -> placeholder.
        let model_display = resolve_current_model_display(&controls, fallback.as_deref(), filter);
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
        let thought_display = resolve_current_thought_display(&controls, filter);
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
        let locked = self.permission_locked.get();
        self.perm_btn.remove_css_class("perm-auto");
        self.perm_btn.remove_css_class("perm-readonly");
        let (perm_text, icon_name) = if mode == PermissionMode::AutoApprove {
            (text(Key::ChatPermissionAuto), "security-medium-symbolic")
        } else {
            (text(Key::ChatPermissionAsk), "security-high-symbolic")
        };
        let tooltip = if locked {
            self.perm_btn.add_css_class("perm-readonly");
            text(Key::ChatPermissionLockedTooltip).to_owned()
        } else {
            if mode == PermissionMode::AutoApprove {
                self.perm_btn.add_css_class("perm-auto");
            }
            crate::i18n::colon_pair(Key::ChatPermissionLabel, perm_text)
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
        let filter = self.output_filter.borrow().clone();
        let filter_ref = filter.as_deref();
        let display_counts = count_model_display_names(&controls.models, filter_ref);
        let show_model_search = controls.models.len() >= MODEL_SEARCH_THRESHOLD;

        // 1. Model popover
        let model_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        model_box.add_css_class("chat-pop-body");
        model_box.append(&popover_section_title(Key::ModelLabel));
        let (model_entries, model_empty_label) = append_model_items(
            &model_box,
            &controls,
            &display_counts,
            filter_ref,
            &self.model_popover,
            &self.callbacks.on_select_model,
        );
        let model_scroll = wrap_popover_scroll(&model_box, 224, 280);
        let model_search = build_model_search_entry(&self.model_popover, show_model_search);
        let model_outer = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        model_outer.add_css_class("chat-pop-container");
        model_outer.append(&model_search);
        model_outer.append(&model_scroll);
        let model_state = Rc::new(ModelPopoverState {
            search_entry: model_search.clone(),
            scroll: model_scroll,
            content_box: model_box,
            empty_label: model_empty_label,
            entries: model_entries,
            has_search: show_model_search,
            show_generation: Cell::new(0),
        });
        let state_weak = Rc::downgrade(&model_state);
        model_search.connect_changed(move |entry| {
            if let Some(state) = state_weak.upgrade() {
                state.apply_filter(&entry.text());
            }
        });
        *self.model_popover_state.borrow_mut() = Some(model_state);
        self.model_popover.set_child(Some(&model_outer));

        // 2. Thought level popover
        let thought_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        thought_box.add_css_class("chat-pop-body");
        thought_box.append(&popover_section_title(Key::ChatThoughtSectionTitle));
        for opt in &controls.thought_levels {
            let label = option_display(&opt.name, &opt.id, filter_ref);
            let selected = controls.current_thought_level_id.as_deref() == Some(opt.id.as_str());
            let item = build_popover_check_item(&label, None, selected);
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
        let (combined_entries, combined_empty_label) = if !controls.models.is_empty() {
            combined_box.append(&popover_section_title(Key::ModelLabel));
            append_model_items(
                &combined_box,
                &controls,
                &display_counts,
                filter_ref,
                &self.combined_popover,
                &self.callbacks.on_select_model,
            )
        } else {
            let empty_label = build_model_empty_label();
            (Vec::new(), empty_label)
        };
        if !controls.thought_levels.is_empty() {
            if !controls.models.is_empty() {
                let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
                sep.add_css_class("chat-pop-sep");
                combined_box.append(&sep);
            }
            combined_box.append(&popover_section_title(Key::ChatThoughtSectionTitle));
            for opt in &controls.thought_levels {
                let label = option_display(&opt.name, &opt.id, filter_ref);
                let selected =
                    controls.current_thought_level_id.as_deref() == Some(opt.id.as_str());
                let item = build_popover_check_item(&label, None, selected);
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
        let combined_max_height = if show_model_search {
            320 - MODEL_SEARCH_RESERVED_HEIGHT
        } else {
            320
        };
        let combined_scroll = wrap_popover_scroll(&combined_box, 224, combined_max_height);
        let combined_search = build_model_search_entry(&self.combined_popover, show_model_search);
        let combined_outer = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        combined_outer.add_css_class("chat-pop-container");
        combined_outer.append(&combined_search);
        combined_outer.append(&combined_scroll);
        let combined_state = Rc::new(ModelPopoverState {
            search_entry: combined_search.clone(),
            scroll: combined_scroll,
            content_box: combined_box,
            empty_label: combined_empty_label,
            entries: combined_entries,
            has_search: show_model_search,
            show_generation: Cell::new(0),
        });
        let state_weak = Rc::downgrade(&combined_state);
        combined_search.connect_changed(move |entry| {
            if let Some(state) = state_weak.upgrade() {
                state.apply_filter(&entry.text());
            }
        });
        *self.combined_popover_state.borrow_mut() = Some(combined_state);
        self.combined_popover.set_child(Some(&combined_outer));
    }

    fn rebuild_perm_popover(self: &Rc<Self>) {
        let mode = self.permission_mode.get();
        let locked = self.permission_locked.get();
        let can_ask = self.can_switch_permission_live.get() && !locked;

        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        body.add_css_class("chat-pop-body");
        body.set_width_request(180);
        body.append(&popover_section_title(Key::ChatPermissionLabel));

        let ask_selected = !locked && mode == PermissionMode::Interactive;
        let ask_item = build_popover_check_item(text(Key::ChatPermissionAsk), None, ask_selected);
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
        let auto_item =
            build_popover_check_item(text(Key::ChatPermissionAuto), None, auto_selected);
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

    #[cfg(test)]
    pub fn model_search_entry(&self) -> Option<gtk4::SearchEntry> {
        self.model_popover_state
            .borrow()
            .as_ref()
            .map(|state| state.search_entry.clone())
    }

    #[cfg(test)]
    pub fn combined_search_entry(&self) -> Option<gtk4::SearchEntry> {
        self.combined_popover_state
            .borrow()
            .as_ref()
            .map(|state| state.search_entry.clone())
    }

    #[cfg(test)]
    pub fn model_popover_scroll(&self) -> Option<gtk4::ScrolledWindow> {
        self.model_popover_state
            .borrow()
            .as_ref()
            .map(|state| state.scroll.clone())
    }

    #[cfg(test)]
    pub fn combined_popover_scroll(&self) -> Option<gtk4::ScrolledWindow> {
        self.combined_popover_state
            .borrow()
            .as_ref()
            .map(|state| state.scroll.clone())
    }

    #[cfg(test)]
    pub fn model_empty_label(&self) -> Option<gtk4::Label> {
        self.model_popover_state
            .borrow()
            .as_ref()
            .map(|state| state.empty_label.clone())
    }

    #[cfg(test)]
    pub fn combined_empty_label(&self) -> Option<gtk4::Label> {
        self.combined_popover_state
            .borrow()
            .as_ref()
            .map(|state| state.empty_label.clone())
    }
}

struct ModelFilterEntry {
    button: gtk4::Button,
    name_lower: String,
    id_lower: String,
    selected: bool,
}

struct ModelPopoverState {
    search_entry: gtk4::SearchEntry,
    scroll: gtk4::ScrolledWindow,
    content_box: gtk4::Box,
    empty_label: gtk4::Label,
    entries: Vec<ModelFilterEntry>,
    has_search: bool,
    show_generation: Cell<u64>,
}

impl ModelPopoverState {
    fn apply_filter(&self, raw_query: &str) {
        let query = raw_query.trim().to_lowercase();
        let mut visible_count = 0usize;
        for entry in &self.entries {
            let matched = query.is_empty()
                || entry.name_lower.contains(&query)
                || entry.id_lower.contains(&query);
            entry.button.set_visible(matched);
            if matched {
                visible_count += 1;
            }
        }
        self.empty_label
            .set_visible(!self.entries.is_empty() && !query.is_empty() && visible_count == 0);
        let vadj = self.scroll.vadjustment();
        vadj.set_value(vadj.lower());
    }

    fn selected_button(&self) -> Option<gtk4::Button> {
        self.entries
            .iter()
            .find(|entry| entry.selected)
            .map(|entry| entry.button.clone())
    }
}

fn count_model_display_names(
    models: &[ModelOption],
    filter: Option<&RuntimeOutputFilter>,
) -> HashMap<String, usize> {
    let mut counts = HashMap::with_capacity(models.len());
    for opt in models {
        *counts
            .entry(option_display(&opt.name, &opt.id, filter))
            .or_insert(0) += 1;
    }
    counts
}

fn provider_prefix(model_id: &str) -> Option<&str> {
    let (prefix, _) = model_id.split_once('/')?;
    let trimmed = prefix.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn build_model_empty_label() -> gtk4::Label {
    let label = gtk4::Label::new(Some(text(Key::ChatModelNoMatchLabel)));
    label.add_css_class("chat-pop-empty");
    label.set_xalign(0.0);
    label.set_visible(false);
    label
}

fn build_model_search_entry(popover: &gtk4::Popover, visible: bool) -> gtk4::SearchEntry {
    let entry = gtk4::SearchEntry::new();
    entry.add_css_class("chat-pop-search");
    entry.set_placeholder_text(Some(text(Key::ChatModelSearchPlaceholder)));
    entry.set_hexpand(true);
    entry.set_width_chars(18);
    entry.set_max_width_chars(24);
    entry.set_visible(visible);
    let pop = popover.downgrade();
    entry.connect_stop_search(move |_| {
        if let Some(p) = pop.upgrade() {
            p.popdown();
        }
    });
    entry
}

fn append_model_items(
    container: &gtk4::Box,
    controls: &SessionControls,
    display_counts: &HashMap<String, usize>,
    filter: Option<&RuntimeOutputFilter>,
    popover: &gtk4::Popover,
    on_select_model: &Rc<dyn Fn(String)>,
) -> (Vec<ModelFilterEntry>, gtk4::Label) {
    let mut entries = Vec::with_capacity(controls.models.len());
    for opt in &controls.models {
        let label = option_display(&opt.name, &opt.id, filter);
        let safe_id = redact_display_text(&opt.id, filter);
        let tag = if display_counts.get(&label).copied().unwrap_or(0) >= 2 {
            provider_prefix(&safe_id)
        } else {
            None
        };
        let selected = controls.current_model_id.as_deref() == Some(opt.id.as_str());
        let item = build_popover_check_item(&label, tag, selected);
        item.set_tooltip_text(Some(&safe_id));
        let id = opt.id.clone();
        let pop = popover.downgrade();
        let cb = on_select_model.clone();
        item.connect_clicked(move |_| {
            if let Some(p) = pop.upgrade() {
                p.popdown();
            }
            if !selected {
                cb(id.clone());
            }
        });
        container.append(&item);
        entries.push(ModelFilterEntry {
            button: item,
            name_lower: label.to_lowercase(),
            id_lower: safe_id.to_lowercase(),
            selected,
        });
    }
    let empty_label = build_model_empty_label();
    container.append(&empty_label);
    (entries, empty_label)
}

fn search_entry_has_focus(entry: &gtk4::SearchEntry) -> bool {
    if entry.has_focus() {
        return true;
    }
    entry
        .root()
        .and_then(|root| root.focus())
        .is_some_and(|focused| focused == *entry || focused.is_ancestor(entry))
}

fn focus_search_entry_gently(entry: &gtk4::SearchEntry) {
    if !search_entry_has_focus(entry) {
        entry.grab_focus();
    }
}

fn reset_model_popover_state(state: &ModelPopoverState) {
    state
        .show_generation
        .set(state.show_generation.get().wrapping_add(1));
    if !state.search_entry.text().is_empty() {
        state.search_entry.set_text("");
    } else {
        state.apply_filter("");
    }
    let vadj = state.scroll.vadjustment();
    vadj.set_value(vadj.lower());
}

fn scroll_selected_into_view(
    scroll: &gtk4::ScrolledWindow,
    content_box: &gtk4::Box,
    selected_btn: &gtk4::Button,
) -> bool {
    let vadj = scroll.vadjustment();
    let page = vadj.page_size();
    let upper = vadj.upper();
    let lower = vadj.lower();
    if page <= 1.0 || upper <= 1.0 {
        return false;
    }
    let (_, nat_h, _, _) = content_box.measure(gtk4::Orientation::Vertical, -1);
    if f64::from(nat_h) > page + 4.0 && upper < f64::from(nat_h) * 0.9 {
        return false;
    }
    if upper <= page + 1.0 {
        return true;
    }
    if !selected_btn.is_mapped() || selected_btn.height() <= 0 || selected_btn.width() <= 0 {
        return false;
    }
    let Some(bounds) = selected_btn.compute_bounds(content_box) else {
        return false;
    };
    if bounds.y() < 0.0 || bounds.height() <= 0.0 {
        return false;
    }
    let item_top = f64::from(bounds.y());
    let item_bottom = item_top + f64::from(bounds.height());
    if item_bottom > upper + 4.0 {
        return false;
    }
    let view_top = vadj.value();
    let view_bottom = view_top + page;
    if item_top < view_top || item_bottom > view_bottom {
        let centered = item_top - (page - f64::from(bounds.height())) * 0.5;
        let max_val = (upper - page).max(lower);
        vadj.set_value(centered.clamp(lower, max_val));
    }
    true
}

fn schedule_selected_scroll_retry(
    popover: &gtk4::Popover,
    state: &Rc<ModelPopoverState>,
    selected_btn: &gtk4::Button,
    generation: u64,
    remaining_attempts: u8,
) {
    if remaining_attempts == 0 {
        return;
    }
    let pop_weak = popover.downgrade();
    let state_weak = Rc::downgrade(state);
    let btn_weak = selected_btn.downgrade();
    glib::timeout_add_local_once(Duration::from_millis(24), move || {
        let (Some(popover), Some(state), Some(btn)) =
            (pop_weak.upgrade(), state_weak.upgrade(), btn_weak.upgrade())
        else {
            return;
        };
        if state.show_generation.get() != generation
            || !popover.is_visible()
            || !state.search_entry.text().trim().is_empty()
        {
            return;
        }
        if state.has_search && state.search_entry.is_visible() {
            focus_search_entry_gently(&state.search_entry);
        }
        if !scroll_selected_into_view(&state.scroll, &state.content_box, &btn) {
            schedule_selected_scroll_retry(
                &popover,
                &state,
                &btn,
                generation,
                remaining_attempts - 1,
            );
        }
    });
}

fn prepare_model_popover_on_show(popover: &gtk4::Popover, state: &Rc<ModelPopoverState>) {
    let generation = state.show_generation.get().wrapping_add(1);
    state.show_generation.set(generation);
    if !state.search_entry.text().is_empty() {
        state.search_entry.set_text("");
    } else {
        state.apply_filter("");
    }
    let vadj = state.scroll.vadjustment();
    vadj.set_value(vadj.lower());

    let pop_weak = popover.downgrade();
    let state_weak = Rc::downgrade(state);
    glib::idle_add_local_once(move || {
        let (Some(popover), Some(state)) = (pop_weak.upgrade(), state_weak.upgrade()) else {
            return;
        };
        if state.show_generation.get() != generation || !popover.is_visible() {
            return;
        }
        if state.has_search && state.search_entry.is_visible() {
            focus_search_entry_gently(&state.search_entry);
        }
        let Some(selected_btn) = state.selected_button() else {
            return;
        };
        if !state.search_entry.text().trim().is_empty() {
            return;
        }
        if !scroll_selected_into_view(&state.scroll, &state.content_box, &selected_btn) {
            schedule_selected_scroll_retry(&popover, &state, &selected_btn, generation, 5);
        }
    });
}

fn redact_display_text(value: &str, filter: Option<&RuntimeOutputFilter>) -> String {
    let filtered = match filter {
        Some(filter) => filter.text(value.to_owned()),
        None => value.to_owned(),
    };
    crate::worker::sanitize_credentials_in_error(filtered)
}

fn option_display(name: &str, id: &str, filter: Option<&RuntimeOutputFilter>) -> String {
    let safe_name = redact_display_text(name.trim(), filter);
    if safe_name.trim().is_empty() {
        redact_display_text(id, filter)
    } else {
        safe_name
    }
}

fn resolve_current_model_display(
    controls: &SessionControls,
    fallback_model: Option<&str>,
    filter: Option<&RuntimeOutputFilter>,
) -> String {
    if let Some(current_id) = controls
        .current_model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(opt) = controls.models.iter().find(|m| m.id == current_id) {
            return option_display(&opt.name, &opt.id, filter);
        }
        return redact_display_text(current_id, filter);
    }
    if let Some(model) = fallback_model.map(str::trim).filter(|s| !s.is_empty()) {
        return redact_display_text(model, filter);
    }
    text(Key::ChatModelPlaceholder).to_owned()
}

fn resolve_current_thought_display(
    controls: &SessionControls,
    filter: Option<&RuntimeOutputFilter>,
) -> String {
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
            return option_display(&opt.name, &opt.id, filter);
        }
        return redact_display_text(current_id, filter);
    }
    controls
        .thought_levels
        .first()
        .map(|opt| option_display(&opt.name, &opt.id, filter))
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

fn build_popover_check_item(title: &str, tag: Option<&str>, selected: bool) -> gtk4::Button {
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
    label.set_max_width_chars(POPOVER_ITEM_MAX_CHARS);
    row.append(&label);
    if let Some(tag_text) = tag {
        let tag_label = gtk4::Label::new(Some(tag_text));
        tag_label.add_css_class("chat-pop-tag");
        tag_label.set_single_line_mode(true);
        tag_label.set_ellipsize(pango::EllipsizeMode::End);
        tag_label.set_max_width_chars(POPOVER_TAG_MAX_CHARS);
        tag_label.set_valign(gtk4::Align::Center);
        row.append(&tag_label);
    }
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
        .max_content_width(POPOVER_MAX_CONTENT_WIDTH)
        .child(child)
        .build()
}

pub const MAX_PASTED_PNG_BYTES: usize = 16 * 1024 * 1024;

pub fn save_pasted_png_bytes(bytes: &[u8], temp_root: &Path) -> Result<PathBuf, String> {
    if bytes.is_empty() {
        return Err("empty image payload".to_owned());
    }
    if bytes.len() > MAX_PASTED_PNG_BYTES {
        return Err("pasted image exceeds 16 MiB limit".to_owned());
    }
    let dir = temp_root.join("anulus-pasted-images");
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err("pasted image directory is invalid".to_owned());
            }
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .map_err(|err| err.to_string())?;
        }
        Err(error) => return Err(error.to_string()),
    }
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = PASTED_IMAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("pasted-{millis}-{pid}-{seq}.png"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&path);
                    return Err(err.to_string());
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("could not allocate unique pasted image file".to_owned())
}
