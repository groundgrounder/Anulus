//! Single shared GTK4 / libadwaita UI primitives reused across multiple panels.

use crate::i18n::{Key, text};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita as adw;
use std::{cell::RefCell, rc::Rc, time::Duration};

/// Shared horizontal/vertical `gtk4::Box` constructor with CSS classes.
pub fn hbox(spacing: i32, classes: &[&str]) -> gtk4::Box {
    styled_box(gtk4::Orientation::Horizontal, spacing, classes)
}

pub fn vbox(spacing: i32, classes: &[&str]) -> gtk4::Box {
    styled_box(gtk4::Orientation::Vertical, spacing, classes)
}

fn styled_box(orientation: gtk4::Orientation, spacing: i32, classes: &[&str]) -> gtk4::Box {
    let bx = gtk4::Box::new(orientation, spacing);
    for class in classes {
        bx.add_css_class(class);
    }
    bx
}

/// Wrapping label with strict narrow-pane `width_chars = 1` + `WordChar` contract.
pub fn wrapping_label(content: Option<&str>) -> gtk4::Label {
    let label = gtk4::Label::new(content);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_width_chars(1);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label
}

pub fn wrapping_label_styled(content: Option<&str>, classes: &[&str]) -> gtk4::Label {
    let label = wrapping_label(content);
    for class in classes {
        label.add_css_class(class);
    }
    label
}

pub fn centered_wrapping_label(content: Option<&str>, classes: &[&str]) -> gtk4::Label {
    let label = wrapping_label_styled(content, classes);
    label.set_justify(gtk4::Justification::Center);
    label.set_xalign(0.5);
    label
}

/// Shared styled label helper with explicit alignment.
pub fn label(content: Option<&str>, classes: &[&str], xalign: f32) -> gtk4::Label {
    let label = gtk4::Label::new(content);
    for class in classes {
        label.add_css_class(class);
    }
    label.set_xalign(xalign);
    label
}

/// Shared single-line ellipsized label helper.
pub fn ellipsized_label(
    content: Option<&str>,
    classes: &[&str],
    xalign: f32,
    hexpand: bool,
    mode: pango::EllipsizeMode,
) -> gtk4::Label {
    let lbl = label(content, classes, xalign);
    lbl.set_hexpand(hexpand);
    lbl.set_single_line_mode(true);
    lbl.set_ellipsize(mode);
    lbl
}

/// Shared flat icon button with localized tooltip and accessible label.
pub fn icon_button(icon_name: &str, tooltip_key: Key, extra_classes: &[&str]) -> gtk4::Button {
    let btn = gtk4::Button::from_icon_name(icon_name);
    btn.add_css_class("flat");
    for class in extra_classes {
        btn.add_css_class(class);
    }
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(text(tooltip_key)));
    btn.update_property(&[gtk4::accessible::Property::Label(text(tooltip_key))]);
    btn
}

/// Shared vertical slide-down `gtk4::Revealer`.
pub fn slide_revealer(reveal_child: bool, duration_ms: u32) -> gtk4::Revealer {
    gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideDown)
        .transition_duration(duration_ms)
        .reveal_child(reveal_child)
        .build()
}

/// Remove all children from a `gtk4::ListBox`.
pub fn clear_list_box(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

/// Shared copy icon button with checkmark feedback, rapid-click timer cancellation,
/// and automatic `connect_destroy` timer cleanup.
pub fn copy_button<F>(css_class: &str, tooltip_key: Key, get_text: F) -> gtk4::Button
where
    F: Fn() -> Option<String> + 'static,
{
    let btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
    btn.add_css_class("flat");
    btn.add_css_class(css_class);
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(text(tooltip_key)));
    btn.update_property(&[gtk4::accessible::Property::Label(text(tooltip_key))]);

    let reset_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let reset_source = reset_source.clone();
        btn.connect_clicked(move |button| {
            let Some(value) = get_text() else {
                return;
            };
            if value.is_empty() {
                return;
            }
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&value);
            }
            button.add_css_class("copied");
            button.set_icon_name("object-select-symbolic");
            button.set_tooltip_text(Some(text(Key::CopiedMessage)));
            if let Some(old) = reset_source.borrow_mut().take() {
                old.remove();
            }
            let weak = button.downgrade();
            let slot = reset_source.clone();
            let source = glib::timeout_add_local_once(Duration::from_millis(1500), move || {
                slot.borrow_mut().take();
                if let Some(button) = weak.upgrade() {
                    button.remove_css_class("copied");
                    button.set_icon_name("edit-copy-symbolic");
                    button.set_tooltip_text(Some(text(tooltip_key)));
                }
            });
            *reset_source.borrow_mut() = Some(source);
        });
    }
    btn.connect_destroy(move |_| {
        if let Some(source) = reset_source.borrow_mut().take() {
            source.remove();
        }
    });
    btn
}

/// Native `adw::Banner` builder for single-action or informational banners.
pub fn adw_banner(title: &str, button_key: Option<Key>, css_class: Option<&str>) -> adw::Banner {
    let banner = adw::Banner::new(title);
    banner.set_revealed(false);
    if let Some(key) = button_key {
        banner.set_button_label(Some(text(key)));
    }
    if let Some(class) = css_class {
        banner.add_css_class(class);
    }
    banner
}

/// Shared multi-action inline banner (used when a banner carries icon + text + >=1 custom buttons).
pub struct InlineBanner {
    pub widget: gtk4::Box,
    pub label: gtk4::Label,
    pub dismiss_btn: Option<gtk4::Button>,
}

impl InlineBanner {
    pub fn horizontal(
        container_class: &str,
        icon_name: &str,
        icon_class: &str,
        label_text: Option<&str>,
        label_class: &str,
        dismissible: bool,
    ) -> Self {
        let widget = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        widget.add_css_class(container_class);
        widget.set_visible(false);

        let icon = gtk4::Image::from_icon_name(icon_name);
        icon.add_css_class(icon_class);
        icon.set_valign(gtk4::Align::Center);
        widget.append(&icon);

        let label = wrapping_label_styled(label_text, &[label_class]);
        widget.append(&label);

        let dismiss_btn = dismissible.then(|| {
            let btn = gtk4::Button::from_icon_name("window-close-symbolic");
            btn.add_css_class("flat");
            btn.add_css_class("chat-dismiss-btn");
            btn.set_valign(gtk4::Align::Center);
            btn.set_tooltip_text(Some(text(Key::ChatDismissBtn)));
            btn.update_property(&[gtk4::accessible::Property::Label(text(Key::ChatDismissBtn))]);
            btn
        });
        Self {
            widget,
            label,
            dismiss_btn,
        }
    }

    pub fn append_action(&self, button: &impl IsA<gtk4::Widget>) {
        self.widget.append(button);
    }

    pub fn finalize_dismiss(&self) {
        if let Some(btn) = &self.dismiss_btn {
            self.widget.append(btn);
        }
    }
}

/// Native compact `adw::StatusPage` for panel empty states.
pub fn empty_state(icon_name: &str, title: &str, description: Option<&str>) -> adw::StatusPage {
    let page = adw::StatusPage::builder()
        .icon_name(icon_name)
        .title(title)
        .vexpand(true)
        .hexpand(true)
        .build();
    page.add_css_class("compact");
    if let Some(desc) = description {
        page.set_description(Some(desc));
    }
    page
}

/// Shared collapsible disclosure toggle button + chevron + revealer helper.
pub fn disclosure_toggle(css_class: &str) -> (gtk4::Button, gtk4::Box, gtk4::Image) {
    let toggle = gtk4::Button::new();
    toggle.add_css_class("flat");
    toggle.add_css_class(css_class);
    toggle.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);
    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    head.set_hexpand(true);
    let chevron = gtk4::Image::from_icon_name("pan-end-symbolic");
    chevron.add_css_class("chat-step-chevron");
    chevron.set_valign(gtk4::Align::Center);
    toggle.set_child(Some(&head));
    (toggle, head, chevron)
}

pub fn bind_disclosure_revealer(
    toggle: &gtk4::Button,
    chevron: &gtk4::Image,
    revealer: &gtk4::Revealer,
) {
    toggle.connect_clicked(glib::clone!(
        #[weak]
        revealer,
        #[weak]
        chevron,
        move |btn| {
            let next = !revealer.reveals_child();
            revealer.set_reveal_child(next);
            btn.update_state(&[gtk4::accessible::State::Expanded(Some(next))]);
            chevron.set_icon_name(Some(if next {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            }));
        }
    ));
}

/// Shared vertical scroller for popovers and compact lists.
pub fn popover_scroll(
    child: &impl IsA<gtk4::Widget>,
    min_width: Option<i32>,
    max_height: i32,
) -> gtk4::ScrolledWindow {
    if let Some(width) = min_width {
        child.set_width_request(width);
    }
    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_height(true)
        .propagate_natural_width(min_width.is_some())
        .max_content_height(max_height)
        .child(child)
        .build()
}

/// Shared horizontal scroller with vertical scroll passthrough for wide cards/tables/diagrams.
pub fn h_scroll_with_vertical_passthrough(
    child: &impl IsA<gtk4::Widget>,
    css_class: Option<&str>,
) -> gtk4::ScrolledWindow {
    let scroller = gtk4::ScrolledWindow::builder()
        .child(child)
        .hexpand(true)
        .vexpand(false)
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .build();
    if let Some(class) = css_class {
        scroller.add_css_class(class);
    }
    crate::markdown::install_vertical_scroll_passthrough(&scroller);
    scroller
}

pub struct MenuAction {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub on_activate: Box<dyn Fn()>,
}

impl MenuAction {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        enabled: bool,
        on_activate: impl Fn() + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            enabled,
            on_activate: Box::new(on_activate),
        }
    }
}

pub fn build_popover_menu(
    prefix: &str,
    sections: Vec<Vec<MenuAction>>,
) -> (gtk4::PopoverMenu, gio::SimpleActionGroup) {
    let root_menu = gio::Menu::new();
    let group = gio::SimpleActionGroup::new();
    let popover = gtk4::PopoverMenu::from_model(None::<&gio::MenuModel>);
    for section in sections {
        if section.is_empty() {
            continue;
        }
        let section_menu = gio::Menu::new();
        for item in section {
            let detailed = format!("{prefix}.{}", item.id);
            section_menu.append(Some(&item.label), Some(&detailed));
            let action = gio::SimpleAction::new(&item.id, None);
            action.set_enabled(item.enabled);
            let cb = item.on_activate;
            let weak_pop = popover.downgrade();
            action.connect_activate(move |_, _| {
                if let Some(pop) = weak_pop.upgrade() {
                    pop.popdown();
                }
                cb();
            });
            group.add_action(&action);
        }
        root_menu.append_section(None, &section_menu);
    }
    popover.set_menu_model(Some(&root_menu));
    popover.insert_action_group(prefix, Some(&group));
    (popover, group)
}

/// Shared per-column pane header backed by `gtk4::WindowHandle` + `gtk4::CenterBox`,
/// providing dedicated start/end slots so a window mounts a single pair of `WindowControls`.
pub struct PaneHeader {
    pub widget: gtk4::WindowHandle,
    pub start_box: gtk4::Box,
    pub start_controls_slot: gtk4::Box,
    pub end_box: gtk4::Box,
    pub end_controls_slot: gtk4::Box,
}

impl PaneHeader {
    pub fn new(compact: bool, title_widget: Option<&gtk4::Widget>) -> Self {
        let widget = gtk4::WindowHandle::new();
        widget.add_css_class("pane-header");
        if compact {
            widget.add_css_class("compact-header");
        }
        let center_box = gtk4::CenterBox::new();
        center_box.set_hexpand(true);
        center_box.set_shrink_center_last(false);

        let start_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        start_box.set_valign(gtk4::Align::Center);
        let start_controls_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        start_controls_slot.set_valign(gtk4::Align::Center);
        start_controls_slot.set_visible(false);
        start_box.append(&start_controls_slot);

        let end_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        end_box.set_valign(gtk4::Align::Center);
        let end_controls_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        end_controls_slot.set_valign(gtk4::Align::Center);
        end_controls_slot.set_visible(false);
        end_box.append(&end_controls_slot);

        center_box.set_start_widget(Some(&start_box));
        if let Some(title) = title_widget {
            center_box.set_center_widget(Some(title));
        }
        center_box.set_end_widget(Some(&end_box));
        widget.set_child(Some(&center_box));
        Self {
            widget,
            start_box,
            start_controls_slot,
            end_box,
            end_controls_slot,
        }
    }

    pub fn append_start(&self, child: &impl IsA<gtk4::Widget>) {
        self.start_box.append(child);
    }

    pub fn append_end(&self, child: &impl IsA<gtk4::Widget>) {
        self.end_box
            .insert_child_after(child, self.end_controls_slot.prev_sibling().as_ref());
    }
}

/// Declarative context menu built on `gio::Menu` + `gtk4::PopoverMenu`.
pub fn context_popover_menu(
    anchor: &gtk4::Widget,
    x: f64,
    y: f64,
    prefix: &str,
    sections: Vec<Vec<MenuAction>>,
) -> gtk4::PopoverMenu {
    let (popover, _group) = build_popover_menu(prefix, sections);
    popover.set_autohide(true);
    popover.set_has_arrow(false);
    popover.set_position(gtk4::PositionType::Bottom);
    popover.set_parent(anchor);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover
}
