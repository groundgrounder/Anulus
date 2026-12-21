use crate::{
    i18n::{Key, text},
    location::Location,
    markdown::{self, MarkdownCallbacks, MarkdownSurface, RenderOptions, RenderStyle},
    settings::model::abbreviate_home_path,
    syntax::{self, Token},
    worker::{Outcome, Worker, problem},
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    cell::{Cell, RefCell},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

const LIMIT: u64 = 2_000_000;

#[derive(Clone)]
pub struct EditorCallbacks {
    pub can_insert_path: Rc<dyn Fn() -> bool>,
    pub on_insert_path: Rc<dyn Fn(PathBuf) -> bool>,
    pub on_toast: Rc<dyn Fn(Key)>,
}

impl Default for EditorCallbacks {
    fn default() -> Self {
        Self {
            can_insert_path: Rc::new(|| false),
            on_insert_path: Rc::new(|_| false),
            on_toast: Rc::new(|_| {}),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewKind {
    Markdown,
    Mermaid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewMode {
    Preview,
    Source,
}

#[derive(Clone)]
struct Document {
    path: PathBuf,
    original: String,
}

struct Entry {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

pub struct Editor {
    pub widget: adw::ToolbarView,
    worker: Worker,
    window: gtk4::Widget,
    stack: gtk4::Stack,
    mode_stack: gtk4::Stack,
    preview_host: gtk4::Box,
    preview_scroll: gtk4::ScrolledWindow,
    surface: RefCell<Option<Rc<MarkdownSurface>>>,
    root_bar: gtk4::Box,
    root_path_label: gtk4::Label,
    listing: gtk4::Box,
    active_context_popover: RefCell<Option<gtk4::Popover>>,
    callbacks: RefCell<EditorCallbacks>,
    home: RefCell<PathBuf>,
    header_title: adw::WindowTitle,
    list_button: gtk4::Button,
    mode_toggle: gtk4::Button,
    reveal: gtk4::Button,
    external: gtk4::Button,
    save: gtk4::Button,
    buffer: gtk4::TextBuffer,
    view: gtk4::TextView,
    banner: gtk4::Box,
    conflict: RefCell<Option<String>>,
    document: RefCell<Option<Document>>,
    root: RefCell<Option<PathBuf>>,
    view_mode: Cell<ViewMode>,
    revision: Cell<u64>,
    edit_version: Cell<u64>,
    preview_gen: Cell<u64>,
    tree_revision: Cell<u64>,
    watching: Cell<bool>,
    applying: Cell<bool>,
    poll_source: RefCell<Option<glib::SourceId>>,
}

impl Editor {
    pub fn new(
        worker: &Worker,
        window: &impl IsA<gtk4::Widget>,
        right_toggle: &gtk4::ToggleButton,
    ) -> Rc<Self> {
        let widget = adw::ToolbarView::new();
        widget.add_css_class("files-pane");

        let header = adw::HeaderBar::new();
        header.add_css_class("pane-header");
        header.add_css_class("compact-header");
        header.set_show_start_title_buttons(false);
        header.set_show_end_title_buttons(true);

        let header_title = adw::WindowTitle::new("", "");
        header.set_title_widget(Some(&header_title));

        let list_button = super::window::icon_button("go-previous-symbolic", Key::BackBtn);
        let mode_toggle = super::window::icon_button("document-edit-symbolic", Key::EditSourceBtn);
        let reveal = super::window::icon_button("folder-open-symbolic", Key::FileMenuRevealInFiles);
        let external = super::window::icon_button("document-open-symbolic", Key::ExternalBtn);
        let save = super::window::icon_button("document-save-symbolic", Key::SaveBtn);
        let end_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        end_actions.set_valign(gtk4::Align::Center);
        end_actions.append(&mode_toggle);
        end_actions.append(&save);
        end_actions.append(&reveal);
        end_actions.append(&external);
        header.pack_start(right_toggle);
        header.pack_start(&list_button);
        header.pack_end(&end_actions);
        widget.add_top_bar(&header);

        let stack = gtk4::Stack::new();
        stack.set_vexpand(true);
        let tree_page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        tree_page.set_vexpand(true);
        let root_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        root_bar.add_css_class("file-root-bar");
        root_bar.set_visible(false);
        let root_path_label = gtk4::Label::new(None);
        root_path_label.add_css_class("file-root-label");
        root_path_label.add_css_class("dim-label");
        root_path_label.set_xalign(0.0);
        root_path_label.set_hexpand(true);
        root_path_label.set_single_line_mode(true);
        root_path_label.set_ellipsize(pango::EllipsizeMode::Middle);
        root_bar.append(&root_path_label);
        tree_page.append(&root_bar);

        let listing = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        listing.add_css_class("file-list");
        let browser = super::window::scroll(&listing);
        tree_page.append(&browser);
        stack.add_named(&tree_page, Some("tree"));

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        page.add_css_class("source-page");

        let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        banner.add_css_class("conflict-card");
        let banner_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let warning = gtk4::Image::from_icon_name("dialog-warning-symbolic");
        warning.add_css_class("warning-icon");
        warning.set_valign(gtk4::Align::Start);
        let explanation = gtk4::Label::new(Some(text(Key::ConflictMessage)));
        explanation.set_wrap(true);
        explanation.set_xalign(0.0);
        explanation.set_hexpand(true);
        banner_head.append(&warning);
        banner_head.append(&explanation);
        banner.append(&banner_head);

        let decisions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let reload = gtk4::Button::with_label(text(Key::ReloadBtn));
        reload.add_css_class("compact-btn");
        reload.add_css_class("suggested-action");
        let keep = gtk4::Button::with_label(text(Key::KeepBtn));
        keep.add_css_class("compact-btn");
        decisions.append(&reload);
        decisions.append(&keep);
        banner.append(&decisions);
        banner.set_visible(false);
        page.append(&banner);

        let mode_stack = gtk4::Stack::new();
        mode_stack.set_vexpand(true);
        mode_stack.set_hexpand(true);

        let preview_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        preview_host.add_css_class("markdown-preview-host");
        preview_host.set_hexpand(true);
        preview_host.set_vexpand(true);
        let preview_scroll = super::window::scroll(&preview_host);
        mode_stack.add_named(&preview_scroll, Some("preview"));

        let view = gtk4::TextView::new();
        view.set_monospace(true);
        view.set_top_margin(14);
        view.set_bottom_margin(14);
        view.set_left_margin(16);
        view.set_right_margin(16);
        view.set_pixels_above_lines(3);
        view.set_pixels_below_lines(3);
        view.set_pixels_inside_wrap(3);
        view.set_wrap_mode(gtk4::WrapMode::WordChar);
        view.add_css_class("source-view");
        let buffer = view.buffer();
        for (tag, weight, italic) in [
            ("keyword", 700, false),
            ("string", 400, false),
            ("comment", 400, true),
            ("number", 400, false),
            ("heading", 700, false),
            ("line-flash", 400, false),
        ] {
            let mut builder = gtk4::TextTag::builder().name(tag).weight(weight);
            if italic {
                builder = builder.style(pango::Style::Italic);
            }
            buffer.tag_table().add(&builder.build());
        }
        let source = super::window::scroll(&view);
        mode_stack.add_named(&source, Some("source"));
        page.append(&mode_stack);

        stack.add_named(&page, Some("source"));
        widget.set_content(Some(&stack));

        let default_home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let editor = Rc::new(Self {
            widget,
            worker: worker.clone(),
            window: window.clone().upcast(),
            stack,
            mode_stack,
            preview_host,
            preview_scroll,
            surface: RefCell::new(None),
            root_bar,
            root_path_label,
            listing,
            active_context_popover: RefCell::new(None),
            callbacks: RefCell::new(EditorCallbacks::default()),
            home: RefCell::new(default_home),
            header_title,
            list_button,
            mode_toggle,
            reveal,
            external,
            save,
            buffer,
            view,
            banner,
            conflict: RefCell::new(None),
            document: RefCell::new(None),
            root: RefCell::new(None),
            view_mode: Cell::new(ViewMode::Source),
            revision: Cell::new(0),
            edit_version: Cell::new(0),
            preview_gen: Cell::new(0),
            tree_revision: Cell::new(0),
            watching: Cell::new(false),
            applying: Cell::new(false),
            poll_source: RefCell::new(None),
        });
        editor.controls(false, false);
        editor.listing.append(&centered_message(Key::SelectFile));
        editor.apply_theme();
        editor.bind(&reload, &keep);
        editor
    }

    fn bind(self: &Rc<Self>, reload: &gtk4::Button, keep: &gtk4::Button) {
        self.list_button.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.confirm_discard(|this| this.show_tree())
        ));
        self.mode_toggle.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.toggle_mode()
        ));
        self.reveal.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some((path, is_dir)) = this.reveal_target() {
                    this.reveal_in_file_manager(path, is_dir);
                }
            }
        ));
        self.external.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.external_open()
        ));
        self.save.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.save()
        ));
        reload.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                let path = this
                    .document
                    .borrow()
                    .as_ref()
                    .map(|document| document.path.clone());
                if let Some(path) = path {
                    let keep_mode = this.view_mode.get();
                    this.load(
                        Location {
                            path,
                            line: None,
                            col: None,
                        },
                        Some(keep_mode),
                    );
                }
            }
        ));
        keep.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                let latest = this.conflict.borrow_mut().take();
                if let (Some(latest), Some(document)) =
                    (latest, this.document.borrow_mut().as_mut())
                {
                    document.original = latest;
                    this.banner.set_visible(false);
                }
            }
        ));
        self.preview_scroll
            .hadjustment()
            .connect_page_size_notify(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |adj| {
                    let width = adj.page_size();
                    if width > 120.0
                        && let Some(surface) = this.surface.borrow().as_ref()
                    {
                        surface.relayout_to_width(width);
                    }
                }
            ));
        self.buffer.connect_modified_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if !this.applying.get() {
                    let dirty = this.buffer.is_modified();
                    this.save.set_sensitive(dirty);
                    if dirty {
                        this.save.set_tooltip_text(Some(text(Key::SaveBtn)));
                    }
                    this.update_header();
                }
            }
        ));
        let highlighting = Rc::new(RefCell::new(None::<glib::SourceId>));
        self.buffer.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if this.applying.get() {
                    return;
                }
                this.edit_version
                    .set(this.edit_version.get().wrapping_add(1));
                this.save.set_sensitive(true);
                this.save.set_tooltip_text(Some(text(Key::SaveBtn)));
                this.update_header();
                if let Some(old) = highlighting.borrow_mut().take() {
                    old.remove();
                }
                let source = glib::timeout_add_local_once(
                    Duration::from_millis(130),
                    glib::clone!(
                        #[weak]
                        this,
                        #[strong]
                        highlighting,
                        move || {
                            highlighting.borrow_mut().take();
                            this.highlight();
                        }
                    ),
                );
                *highlighting.borrow_mut() = Some(source);
            }
        ));
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| {
                if matches!(key, gdk::Key::s | gdk::Key::S)
                    && state.contains(gdk::ModifierType::CONTROL_MASK)
                    && this.stack.visible_child_name().as_deref() == Some("source")
                {
                    this.save();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        self.widget.add_controller(keys);
        let source = glib::timeout_add_local(
            Duration::from_millis(650),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    this.poll_file();
                    glib::ControlFlow::Continue
                }
            ),
        );
        *self.poll_source.borrow_mut() = Some(source);
        self.widget.connect_destroy(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(source) = this.poll_source.borrow_mut().take() {
                    source.remove();
                }
            }
        ));
    }

    pub fn set_callbacks(&self, callbacks: EditorCallbacks) {
        *self.callbacks.borrow_mut() = callbacks;
    }

    pub fn set_home(&self, home: PathBuf) {
        *self.home.borrow_mut() = home;
        self.update_root_path_hint();
    }

    pub fn dismiss_context_popover(&self) {
        let popover = self.active_context_popover.borrow_mut().take();
        if let Some(popover) = popover {
            popover.popdown();
            if popover.parent().is_some() {
                popover.unparent();
            }
        }
    }

    fn update_root_path_hint(&self) {
        let root = self.root.borrow();
        let Some(root_path) = root.as_deref() else {
            self.root_bar.set_visible(false);
            self.root_path_label.set_text("");
            self.root_path_label.set_tooltip_text(None);
            return;
        };
        let home = self.home.borrow();
        let display = abbreviate_home_path(root_path, &home);
        let full = root_path.display().to_string();
        self.root_path_label.set_text(&display);
        self.root_path_label.set_tooltip_text(Some(&full));
        self.root_bar.set_visible(true);
    }

    pub fn is_dirty(&self) -> bool {
        self.document.borrow().is_some() && self.buffer.is_modified()
    }

    pub fn initialize_root(self: &Rc<Self>, root: PathBuf) {
        if self.root.borrow().is_none() {
            self.set_root(root, || {});
        }
    }

    pub fn set_root(self: &Rc<Self>, root: PathBuf, then: impl FnOnce() + 'static) {
        if self.root.borrow().as_ref() == Some(&root) {
            then();
            return;
        }
        self.confirm_discard(move |this| {
            *this.root.borrow_mut() = Some(root.clone());
            this.update_root_path_hint();
            this.browse(root);
            then();
        });
    }

    fn confirm_discard(self: &Rc<Self>, next: impl FnOnce(&Rc<Self>) + 'static) {
        if !self.buffer.is_modified() {
            next(self);
            return;
        }
        let dialog = super::window::question(
            &self.window,
            Key::DiscardTitle,
            Key::DiscardMessage,
            Key::DiscardBtn,
        );
        let next = RefCell::new(Some(next));
        dialog.connect_response(
            Some("accept"),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_, _| {
                    if let Some(next) = next.borrow_mut().take() {
                        next(&this);
                    }
                }
            ),
        );
    }

    pub fn reveal_target(&self) -> Option<(PathBuf, bool)> {
        if let Some(doc) = self.document.borrow().as_ref() {
            Some((doc.path.clone(), false))
        } else {
            self.root.borrow().as_ref().map(|root| (root.clone(), true))
        }
    }

    fn sync_reveal_visibility(&self) {
        self.reveal.set_visible(self.reveal_target().is_some());
    }

    fn controls(&self, source: bool, previewable: bool) {
        self.list_button.set_visible(source);
        self.mode_toggle.set_visible(source && previewable);
        self.external.set_visible(source);
        self.save.set_visible(source);
        self.save.set_sensitive(false);
        self.sync_reveal_visibility();
    }

    fn update_mode_toggle(&self) {
        let (icon, key) = match self.view_mode.get() {
            ViewMode::Preview => ("document-edit-symbolic", Key::EditSourceBtn),
            ViewMode::Source => ("view-reveal-symbolic", Key::ReadPreviewBtn),
        };
        self.mode_toggle.set_icon_name(icon);
        self.mode_toggle.set_tooltip_text(Some(text(key)));
        self.mode_toggle
            .update_property(&[gtk4::accessible::Property::Label(text(key))]);
    }

    fn current_preview_kind(&self) -> Option<PreviewKind> {
        self.document
            .borrow()
            .as_ref()
            .and_then(|doc| preview_kind(&doc.path))
    }

    pub fn toggle_mode(self: &Rc<Self>) {
        if self.current_preview_kind().is_none() {
            return;
        }
        let next = match self.view_mode.get() {
            ViewMode::Preview => ViewMode::Source,
            ViewMode::Source => ViewMode::Preview,
        };
        self.set_view_mode(next);
    }

    fn release_source_focus(&self) {
        if self.view.has_focus()
            && let Some(root) = self.widget.root()
        {
            if self.mode_toggle.is_visible() && self.mode_toggle.is_sensitive() {
                self.mode_toggle.grab_focus();
            } else {
                root.set_focus(gtk4::Widget::NONE);
            }
        }
    }

    fn release_preview_focus(&self) {
        if let Some(root) = self.widget.root()
            && let Some(focused) = root.focus()
            && focused.is_ancestor(&self.preview_host)
        {
            root.set_focus(gtk4::Widget::NONE);
        }
    }

    fn set_view_mode(self: &Rc<Self>, requested: ViewMode) {
        let effective = if requested == ViewMode::Preview && self.current_preview_kind().is_some() {
            ViewMode::Preview
        } else {
            ViewMode::Source
        };
        self.view_mode.set(effective);
        self.update_mode_toggle();
        match effective {
            ViewMode::Preview => {
                self.release_source_focus();
                self.mode_stack.set_visible_child_name("preview");
                self.refresh_preview();
            }
            ViewMode::Source => {
                self.bump_preview();
                self.release_preview_focus();
                self.mode_stack.set_visible_child_name("source");
                self.view.grab_focus();
            }
        }
    }

    fn update_header(&self) {
        let root = self.root.borrow();
        let document = self.document.borrow();
        let doc_path = document.as_ref().map(|doc| doc.path.as_path());
        let dirty = doc_path.is_some() && self.buffer.is_modified();
        let (title, subtitle) = header_titles(root.as_deref(), doc_path, dirty);
        self.header_title.set_title(&title);
        self.header_title.set_subtitle(&subtitle);
        let tooltip = doc_path.map(|path| {
            root.as_deref()
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path)
                .display()
                .to_string()
        });
        self.header_title.set_tooltip_text(tooltip.as_deref());
    }

    fn bump(&self) -> u64 {
        let value = self.revision.get() + 1;
        self.revision.set(value);
        value
    }

    fn bump_preview(&self) -> u64 {
        let value = self.preview_gen.get().wrapping_add(1);
        self.preview_gen.set(value);
        value
    }

    fn show_tree(&self) {
        self.dismiss_context_popover();
        self.bump();
        self.bump_preview();
        self.release_source_focus();
        self.release_preview_focus();
        self.document.borrow_mut().take();
        self.controls(false, false);
        self.surface.borrow_mut().take();
        super::window::clear(&self.preview_host);
        self.view_mode.set(ViewMode::Source);
        self.applying.set(true);
        self.buffer.set_modified(false);
        self.applying.set(false);
        self.banner.set_visible(false);
        self.conflict.borrow_mut().take();
        self.stack.set_visible_child_name("tree");
        self.update_header();
    }

    fn browse(self: &Rc<Self>, dir: PathBuf) {
        self.show_tree();
        self.tree_revision.set(self.tree_revision.get() + 1);
        self.load_directory(dir, &self.listing);
    }

    fn load_directory(self: &Rc<Self>, dir: PathBuf, target: &gtk4::Box) {
        self.dismiss_context_popover();
        super::window::clear(target);
        target.append(&centered_message(Key::Loading));
        let revision = self.tree_revision.get();
        self.worker.call::<Outcome<Vec<Entry>>>(
            move |_| read_directory(&dir).map_err(problem),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                target,
                move |result| {
                    if this.tree_revision.get() != revision {
                        return;
                    }
                    this.dismiss_context_popover();
                    super::window::clear(&target);
                    match result {
                        Ok(entries) => {
                            if entries.is_empty() {
                                target.append(&centered_message(Key::FileEmpty));
                            }
                            for entry in entries {
                                this.file_entry(entry, &target);
                            }
                        }
                        Err(error) => this.error(Key::FileError, &error),
                    }
                }
            ),
        );
    }

    fn file_entry(self: &Rc<Self>, entry: Entry, target: &gtk4::Box) {
        let row = gtk4::Button::new();
        row.add_css_class("flat");
        row.add_css_class("file-entry");
        let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let disclosure = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        disclosure.set_width_request(16);
        disclosure.set_hexpand(false);
        content.append(&disclosure);

        let icon = gtk4::Image::from_icon_name(file_icon_name(&entry.path, entry.is_dir));
        icon.set_pixel_size(14);
        icon.add_css_class("tree-icon");
        if entry.is_dir {
            icon.add_css_class("tree-icon-folder");
        } else {
            icon.add_css_class("tree-icon-file");
        }
        content.append(&icon);
        let label = gtk4::Label::new(Some(&entry.name));
        label.set_ellipsize(pango::EllipsizeMode::Middle);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        content.append(&label);
        row.set_child(Some(&content));
        self.attach_context_menu(&row, entry.path.clone(), entry.is_dir);

        if entry.is_dir {
            row.add_css_class("folder-row");
            row.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);
            let arrow = gtk4::Image::from_icon_name("pan-end-symbolic");
            arrow.set_pixel_size(12);
            arrow.set_hexpand(true);
            arrow.set_halign(gtk4::Align::Center);
            arrow.add_css_class("file-disclosure-arrow");
            disclosure.append(&arrow);

            let branch = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            branch.append(&row);
            let children = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            children.add_css_class("folder-children");
            children.set_visible(false);
            branch.append(&children);
            row.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                children,
                #[weak]
                arrow,
                move |row| {
                    let expanded = !children.is_visible();
                    this.dismiss_context_popover();
                    children.set_visible(expanded);
                    row.update_state(&[gtk4::accessible::State::Expanded(Some(expanded))]);
                    arrow.set_icon_name(Some(if expanded {
                        "pan-down-symbolic"
                    } else {
                        "pan-end-symbolic"
                    }));
                    if expanded {
                        this.load_directory(entry.path.clone(), &children);
                    }
                }
            ));
            target.append(&branch);
        } else {
            disclosure.add_css_class("file-disclosure-spacer");
            row.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.open(Location {
                    path: entry.path.clone(),
                    line: None,
                    col: None,
                })
            ));
            target.append(&row);
        }
    }

    fn attach_context_menu(
        self: &Rc<Self>,
        widget: &impl IsA<gtk4::Widget>,
        path: PathBuf,
        is_dir: bool,
    ) {
        let click = gtk4::GestureClick::builder().button(3).build();
        click.set_propagation_phase(gtk4::PropagationPhase::Bubble);
        let anchor_widget = widget.upcast_ref::<gtk4::Widget>().downgrade();
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |gesture, _, x, y| {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                if let Some(anchor) = anchor_widget.upgrade() {
                    this.show_entry_context_menu(&anchor, path.clone(), is_dir, x, y);
                }
            }
        ));
        widget.add_controller(click);
    }

    fn show_entry_context_menu(
        self: &Rc<Self>,
        anchor: &gtk4::Widget,
        path: PathBuf,
        is_dir: bool,
        x: f64,
        y: f64,
    ) {
        self.dismiss_context_popover();
        let callbacks = self.callbacks.borrow().clone();
        let can_insert = (callbacks.can_insert_path)();

        let popover = gtk4::Popover::new();
        popover.add_css_class("file-context-popover");
        popover.set_autohide(true);
        popover.set_has_arrow(false);
        popover.set_position(gtk4::PositionType::Bottom);
        popover.set_parent(anchor);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));

        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        body.add_css_class("file-ctx-body");

        // 1. Insert path into active composer
        let insert_btn = context_menu_button("insert-text-symbolic", Key::FileMenuInsertPath);
        insert_btn.set_sensitive(can_insert);
        let insert_path = path.clone();
        let on_insert = callbacks.on_insert_path.clone();
        let pop_weak = popover.downgrade();
        insert_btn.connect_clicked(move |_| {
            if let Some(pop) = pop_weak.upgrade() {
                pop.popdown();
            }
            let _ = on_insert(insert_path.clone());
        });
        body.append(&insert_btn);

        // 2. Copy relative path
        let copy_btn = context_menu_button("edit-copy-symbolic", Key::FileMenuCopyRelativePath);
        let copy_path = path.clone();
        let pop_weak = popover.downgrade();
        copy_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(pop) = pop_weak.upgrade() {
                    pop.popdown();
                }
                this.copy_relative_path(&copy_path);
            }
        ));
        body.append(&copy_btn);

        let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        sep.add_css_class("chat-pop-sep");
        body.append(&sep);

        // 3. Open externally
        let ext_btn = context_menu_button("document-open-symbolic", Key::ExternalBtn);
        let ext_path = path.clone();
        let pop_weak = popover.downgrade();
        ext_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(pop) = pop_weak.upgrade() {
                    pop.popdown();
                }
                this.external_open_path(ext_path.clone());
            }
        ));
        body.append(&ext_btn);

        // 4. Reveal in file manager
        let reveal_btn = context_menu_button("folder-open-symbolic", Key::FileMenuRevealInFiles);
        let reveal_path = path;
        let pop_weak = popover.downgrade();
        reveal_btn.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if let Some(pop) = pop_weak.upgrade() {
                    pop.popdown();
                }
                this.reveal_in_file_manager(reveal_path.clone(), is_dir);
            }
        ));
        body.append(&reveal_btn);

        popover.set_child(Some(&body));
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |pop| {
                if let Ok(mut slot) = this.active_context_popover.try_borrow_mut()
                    && slot.as_ref().is_some_and(|current| current == pop)
                {
                    slot.take();
                }
                if pop.parent().is_some() {
                    pop.unparent();
                }
            }
        ));
        *self.active_context_popover.borrow_mut() = Some(popover.clone());
        popover.popup();
    }

    pub fn copy_relative_path(&self, path: &Path) -> String {
        let relative = relative_path_for(self.root.borrow().as_deref(), path);
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(&relative);
        }
        (self.callbacks.borrow().on_toast)(Key::CopiedMessage);
        relative
    }

    fn reveal_in_file_manager(self: &Rc<Self>, path: PathBuf, is_dir: bool) {
        let uri = gio::File::for_path(&path).uri().to_string();
        gio::bus_get(
            gio::BusType::Session,
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |bus_res| match bus_res {
                    Ok(connection) => {
                        let params = (vec![uri.as_str()], "").to_variant();
                        connection.call(
                            Some("org.freedesktop.FileManager1"),
                            "/org/freedesktop/FileManager1",
                            "org.freedesktop.FileManager1",
                            "ShowItems",
                            Some(&params),
                            None,
                            gio::DBusCallFlags::NONE,
                            5_000,
                            gio::Cancellable::NONE,
                            glib::clone!(
                                #[weak]
                                this,
                                move |call_res| {
                                    if call_res.is_err() {
                                        this.reveal_with_file_launcher(path, is_dir);
                                    }
                                }
                            ),
                        );
                    }
                    Err(_) => {
                        this.reveal_with_file_launcher(path, is_dir);
                    }
                }
            ),
        );
    }

    fn reveal_with_file_launcher(self: &Rc<Self>, path: PathBuf, is_dir: bool) {
        let parent_win = self.window.root().and_downcast::<gtk4::Window>();
        let fallback_dir = if is_dir {
            path.clone()
        } else {
            path.parent().unwrap_or(&path).to_path_buf()
        };
        let launcher = gtk4::FileLauncher::new(Some(&gio::File::for_path(&path)));
        launcher.open_containing_folder(
            parent_win.as_ref(),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if result.is_err() {
                        let fallback_win = this.window.root().and_downcast::<gtk4::Window>();
                        let fallback_launcher =
                            gtk4::FileLauncher::new(Some(&gio::File::for_path(&fallback_dir)));
                        fallback_launcher.launch(
                            fallback_win.as_ref(),
                            gio::Cancellable::NONE,
                            glib::clone!(
                                #[weak]
                                this,
                                move |fallback_res| {
                                    if let Err(error) = fallback_res {
                                        this.error(Key::OpenError, &error.to_string());
                                    }
                                }
                            ),
                        );
                    }
                }
            ),
        );
    }

    pub fn open(self: &Rc<Self>, location: Location) {
        let normalized = normalize_path(&location.path);
        if self
            .document
            .borrow()
            .as_ref()
            .is_some_and(|doc| doc.path == normalized)
        {
            if location.line.is_some() {
                self.set_view_mode(ViewMode::Source);
            }
            self.locate(location.line, location.col);
            return;
        }
        self.confirm_discard(move |this| this.load(location, None));
    }

    fn load(self: &Rc<Self>, location: Location, forced_mode: Option<ViewMode>) {
        let revision = self.bump();
        let start_edit_version = self.edit_version.get();
        let start_doc_path = self.document.borrow().as_ref().map(|doc| doc.path.clone());
        self.worker.call(
            {
                let path = location.path.clone();
                move |state| -> Outcome<Document> {
                    let path = path.canonicalize().map_err(|error| state.error(error))?;
                    let original = read_text(&path).map_err(|error| state.error(error))?;
                    Ok(Document { path, original })
                }
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.revision.get() != revision {
                        return;
                    }
                    let current_doc_path =
                        this.document.borrow().as_ref().map(|doc| doc.path.clone());
                    let edited_during_load = this.edit_version.get() != start_edit_version
                        && current_doc_path == start_doc_path
                        && this.is_dirty();
                    if edited_during_load {
                        match result {
                            Ok(document) => {
                                let mode = forced_mode.unwrap_or_else(|| {
                                    initial_view_mode(&document.path, location.line)
                                });
                                this.confirm_discard(move |this| {
                                    if this.revision.get() != revision {
                                        return;
                                    }
                                    this.render(document, mode);
                                    this.locate(location.line, location.col);
                                });
                            }
                            Err(error) => this.error(Key::FileError, &error),
                        }
                        return;
                    }
                    match result {
                        Ok(document) => {
                            let mode = forced_mode.unwrap_or_else(|| {
                                initial_view_mode(&document.path, location.line)
                            });
                            this.render(document, mode);
                            this.locate(location.line, location.col);
                        }
                        Err(error) => this.error(Key::FileError, &error),
                    }
                }
            ),
        );
    }

    fn render(self: &Rc<Self>, document: Document, requested_mode: ViewMode) {
        self.dismiss_context_popover();
        let previewable = preview_kind(&document.path).is_some();
        let mode = if previewable && requested_mode == ViewMode::Preview {
            ViewMode::Preview
        } else {
            ViewMode::Source
        };
        let same_document = self
            .document
            .borrow()
            .as_ref()
            .is_some_and(|existing| existing.path == document.path);
        self.applying.set(true);
        self.buffer.set_text(&document.original);
        self.buffer.set_modified(false);
        self.applying.set(false);
        self.conflict.borrow_mut().take();
        self.banner.set_visible(false);
        *self.document.borrow_mut() = Some(document);
        if !same_document {
            self.preview_scroll.vadjustment().set_value(0.0);
        }
        self.stack.set_visible_child_name("source");
        self.controls(true, previewable);
        self.save.set_tooltip_text(Some(text(Key::SaveBtn)));
        self.update_header();
        self.highlight();
        self.view_mode.set(mode);
        self.update_mode_toggle();
        match mode {
            ViewMode::Preview => {
                self.release_source_focus();
                self.mode_stack.set_visible_child_name("preview");
                self.refresh_preview();
            }
            ViewMode::Source => {
                self.bump_preview();
                self.release_preview_focus();
                self.mode_stack.set_visible_child_name("source");
            }
        }
    }

    fn refresh_preview(self: &Rc<Self>) {
        let (path, kind) = {
            let document = self.document.borrow();
            let Some(doc) = document.as_ref() else {
                return;
            };
            let Some(kind) = preview_kind(&doc.path) else {
                return;
            };
            (doc.path.clone(), kind)
        };
        let generation = self.bump_preview();
        let source = self.value();
        let mmd = kind == PreviewKind::Mermaid;
        let dark = adw::StyleManager::default().is_dark();
        let base_dir = path.parent().map(Path::to_path_buf);
        let content_width = f64::from(self.preview_scroll.width())
            .max(f64::from(self.widget.width()))
            .max(320.0);
        let options = RenderOptions {
            style: RenderStyle::Document,
            dark,
            content_width,
            base_dir,
        };

        glib::MainContext::default().spawn_local(glib::clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let (prepared, engine) = gio::spawn_blocking(move || {
                    let engine = markdown::shared_diagram_engine();
                    let prepared =
                        markdown::prepare_markdown(&source, mmd, options, engine.as_ref());
                    (prepared, engine)
                })
                .await
                .unwrap_or_else(|_| {
                    let fallback = markdown::prepare_markdown(
                        "",
                        false,
                        RenderOptions {
                            style: RenderStyle::Document,
                            dark,
                            content_width,
                            base_dir: None,
                        },
                        None,
                    );
                    (fallback, None)
                });
                if this.preview_gen.get() != generation || this.view_mode.get() != ViewMode::Preview
                {
                    return;
                }
                let callbacks = MarkdownCallbacks {
                    on_open_path: Some(Rc::new(glib::clone!(
                        #[weak]
                        this,
                        move |target, line, col| {
                            this.open(Location {
                                path: target,
                                line,
                                col,
                            });
                        }
                    ))),
                    on_open_uri: None,
                };
                let surface = Rc::new(markdown::mount_prepared(prepared, engine, callbacks));
                this.release_preview_focus();
                super::window::clear(&this.preview_host);
                this.preview_host.append(&surface.widget);
                let live_dark = adw::StyleManager::default().is_dark();
                if live_dark != dark {
                    surface.apply_theme(live_dark);
                }
                let live_width = f64::from(this.preview_scroll.width());
                if live_width > 120.0 {
                    surface.relayout_to_width(live_width);
                }
                this.preview_host.queue_resize();
                *this.surface.borrow_mut() = Some(surface);
            }
        ));
    }

    fn value(&self) -> String {
        self.buffer
            .text(&self.buffer.start_iter(), &self.buffer.end_iter(), true)
            .into()
    }

    fn highlight(&self) {
        if let Some(document) = self.document.borrow().as_ref() {
            let start = self.buffer.start_iter();
            let end = self.buffer.end_iter();
            for name in ["keyword", "string", "comment", "number", "heading"] {
                self.buffer.remove_tag_by_name(name, &start, &end);
            }
            for (token, start, end) in syntax::spans(&document.path, &self.value()) {
                let name = match token {
                    Token::Keyword => "keyword",
                    Token::String => "string",
                    Token::Comment => "comment",
                    Token::Number => "number",
                    Token::Heading => "heading",
                };
                self.buffer.apply_tag_by_name(
                    name,
                    &self.buffer.iter_at_offset(start as i32),
                    &self.buffer.iter_at_offset(end as i32),
                );
            }
        }
    }

    pub fn apply_theme(&self) {
        let dark = adw::StyleManager::default().is_dark();
        for (name, light, dark_color) in [
            ("keyword", "#6a3ea1", "#c9a5f4"),
            ("string", "#1f6d4c", "#86d4a8"),
            ("comment", "#68707a", "#8e98a4"),
            ("number", "#9a4b14", "#ebb07c"),
            ("heading", "#1c5ca8", "#8eb8f5"),
        ] {
            if let Some(tag) = self.buffer.tag_table().lookup(name) {
                tag.set_foreground(Some(if dark { dark_color } else { light }));
            }
        }
        if let Some(tag) = self.buffer.tag_table().lookup("line-flash") {
            tag.set_background(Some(if dark { "#2d425c" } else { "#ddeaff" }));
        }
        if let Some(surface) = self.surface.borrow().as_ref() {
            surface.apply_theme(dark);
        }
    }

    fn locate(&self, line: Option<usize>, col: Option<usize>) {
        let Some(line) = line else {
            return;
        };
        let row = line
            .saturating_sub(1)
            .min(self.buffer.line_count().saturating_sub(1) as usize) as i32;
        let Some(start) = self.buffer.iter_at_line(row) else {
            return;
        };
        let mut end = start;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        let mut cursor = start;
        let offset = col
            .unwrap_or(1)
            .saturating_sub(1)
            .min(end.line_offset() as usize);
        cursor.forward_chars(offset as i32);
        self.buffer.remove_tag_by_name(
            "line-flash",
            &self.buffer.start_iter(),
            &self.buffer.end_iter(),
        );
        self.buffer.apply_tag_by_name("line-flash", &start, &end);
        self.buffer.place_cursor(&cursor);
        self.view.grab_focus();
        if let Some(mark) = self.buffer.mark("insert") {
            self.view.scroll_to_mark(&mark, 0.1, true, 0.0, 0.35);
        }
        let buffer = self.buffer.downgrade();
        glib::timeout_add_local_once(Duration::from_secs(2), move || {
            if let Some(buffer) = buffer.upgrade() {
                buffer.remove_tag_by_name("line-flash", &buffer.start_iter(), &buffer.end_iter());
            }
        });
    }

    fn poll_file(self: &Rc<Self>) {
        let Some(document) = self.document.borrow().clone() else {
            return;
        };
        if self.watching.replace(true) {
            return;
        }
        let revision = self.revision.get();
        self.worker.call(
            move |_| {
                read_text(&document.path)
                    .ok()
                    .filter(|current| *current != document.original)
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |current| {
                    this.watching.set(false);
                    if this.revision.get() == revision
                        && let Some(current) = current
                    {
                        this.file_changed(current);
                    }
                }
            ),
        );
    }

    fn file_changed(self: &Rc<Self>, current: String) {
        if self.buffer.is_modified() {
            *self.conflict.borrow_mut() = Some(current);
            self.banner.set_visible(true);
            return;
        }
        let document = self.document.borrow().clone();
        if let Some(mut document) = document {
            let keep_mode = self.view_mode.get();
            document.original = current;
            let cursor = self.buffer.cursor_position();
            self.render(document, keep_mode);
            self.buffer.place_cursor(
                &self
                    .buffer
                    .iter_at_offset(cursor.min(self.buffer.char_count())),
            );
        }
    }

    fn save(self: &Rc<Self>) {
        self.save_with_callback(|_| {});
    }

    pub fn save_with_callback(self: &Rc<Self>, done: impl FnOnce(bool) + 'static) {
        let Some(document) = self.document.borrow().clone() else {
            done(true);
            return;
        };
        if !self.buffer.is_modified() {
            done(true);
            return;
        }
        let saved = self.value();
        let revision = self.bump();
        self.save.set_sensitive(false);
        let done = RefCell::new(Some(done));
        self.worker.call(
            {
                let saved = saved.clone();
                move |_| write_if_current(&document.path, &document.original, &saved)
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    let finish = |ok: bool| {
                        if let Some(done) = done.borrow_mut().take() {
                            done(ok);
                        }
                    };
                    if this.revision.get() != revision {
                        finish(false);
                        return;
                    }
                    let ok = match result {
                        Ok(None) => {
                            if let Some(document) = this.document.borrow_mut().as_mut() {
                                document.original.clone_from(&saved);
                            }
                            this.conflict.borrow_mut().take();
                            this.banner.set_visible(false);
                            let still_dirty = this.value() != saved;
                            this.buffer.set_modified(still_dirty);
                            this.save.set_tooltip_text(Some(text(Key::SavedMessage)));
                            this.update_header();
                            !still_dirty
                        }
                        Ok(Some(actual)) => {
                            this.file_changed(actual);
                            false
                        }
                        Err(error) => {
                            this.error(Key::SaveError, &error.to_string());
                            false
                        }
                    };
                    this.save.set_sensitive(this.buffer.is_modified());
                    finish(ok);
                }
            ),
        );
    }

    fn error(&self, title: Key, detail: &str) {
        super::window::alert(&self.window, title, Some(detail));
    }

    fn external_open(self: &Rc<Self>) {
        let Some(document) = self.document.borrow().clone() else {
            return;
        };
        self.external_open_path(document.path);
    }

    pub fn external_open_path(self: &Rc<Self>, path: PathBuf) {
        self.worker.call(
            {
                let path = path.clone();
                move |state| {
                    let command = state.host()?.runtime_settings().external_editor;
                    launch_external(command.as_deref(), &path).map_err(|error| state.error(error))
                }
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    match result {
                        Ok(true) => {}
                        Ok(false) => {
                            let launcher =
                                gtk4::FileLauncher::new(Some(&gio::File::for_path(path)));
                            launcher.launch(
                                this.window.root().and_downcast::<gtk4::Window>().as_ref(),
                                gio::Cancellable::NONE,
                                glib::clone!(
                                    #[weak]
                                    this,
                                    move |result| {
                                        if let Err(error) = result {
                                            this.error(Key::OpenError, &error.to_string());
                                        }
                                    }
                                ),
                            );
                        }
                        Err(error) => this.error(Key::OpenError, &error),
                    }
                }
            ),
        );
    }

    #[cfg(test)]
    pub fn test_root_path_text(&self) -> String {
        self.root_path_label.text().into()
    }

    #[cfg(test)]
    pub fn test_open_entry_context_menu(self: &Rc<Self>, path: PathBuf, is_dir: bool) {
        let anchor: gtk4::Widget = self.listing.clone().upcast();
        self.show_entry_context_menu(&anchor, path, is_dir, 12.0, 12.0);
    }

    #[cfg(test)]
    pub fn test_context_popover(&self) -> Option<gtk4::Popover> {
        self.active_context_popover.borrow().clone()
    }

    #[cfg(test)]
    pub fn test_view_mode(&self) -> ViewMode {
        self.view_mode.get()
    }

    #[cfg(test)]
    pub fn test_is_dirty(&self) -> bool {
        self.buffer.is_modified()
    }

    #[cfg(test)]
    pub fn test_banner_visible(&self) -> bool {
        self.banner.is_visible()
    }

    #[cfg(test)]
    pub fn test_mode_toggle_visible(&self) -> bool {
        self.mode_toggle.is_visible()
    }

    #[cfg(test)]
    pub fn test_reveal_visible(&self) -> bool {
        self.reveal.is_visible()
    }

    #[cfg(test)]
    pub fn test_reveal_target(&self) -> Option<(PathBuf, bool)> {
        self.reveal_target()
    }

    #[cfg(test)]
    pub fn test_header_title(&self) -> String {
        self.header_title.title().into()
    }

    #[cfg(test)]
    pub fn test_set_buffer_text(&self, text: &str) {
        self.buffer.set_text(text);
    }

    #[cfg(test)]
    pub fn test_surface(&self) -> Option<Rc<MarkdownSurface>> {
        self.surface.borrow().clone()
    }

    #[cfg(test)]
    pub fn test_file_changed(self: &Rc<Self>, current: String) {
        self.file_changed(current);
    }

    #[cfg(test)]
    pub fn test_value(&self) -> String {
        self.value()
    }

    #[cfg(test)]
    pub fn test_document_path(&self) -> Option<PathBuf> {
        self.document.borrow().as_ref().map(|doc| doc.path.clone())
    }
}

fn context_menu_button(icon_name: &str, label_key: Key) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("flat");
    btn.add_css_class("file-ctx-item");
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_valign(gtk4::Align::Center);
    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.set_pixel_size(14);
    let lbl = gtk4::Label::new(Some(text(label_key)));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    row.append(&icon);
    row.append(&lbl);
    btn.set_child(Some(&row));
    btn
}

pub fn relative_path_for(root: Option<&Path>, path: &Path) -> String {
    if let Some(root) = root {
        if let Ok(rel) = path.strip_prefix(root) {
            let text = rel.display().to_string();
            return if text.is_empty() {
                ".".to_owned()
            } else {
                text
            };
        }
        let norm_root = normalize_path(root);
        let norm_path = normalize_path(path);
        if let Ok(rel) = norm_path.strip_prefix(&norm_root) {
            let text = rel.display().to_string();
            return if text.is_empty() {
                ".".to_owned()
            } else {
                text
            };
        }
    }
    path.display().to_string()
}

pub fn preview_kind(path: &Path) -> Option<PreviewKind> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "md" | "markdown" => Some(PreviewKind::Markdown),
        "mmd" | "mermaid" => Some(PreviewKind::Mermaid),
        _ => None,
    }
}

pub fn initial_view_mode(path: &Path, line: Option<usize>) -> ViewMode {
    if preview_kind(path).is_some() && line.is_none() {
        ViewMode::Preview
    } else {
        ViewMode::Source
    }
}

pub fn header_titles(
    root: Option<&Path>,
    document: Option<&Path>,
    dirty: bool,
) -> (String, String) {
    let Some(doc) = document else {
        return (String::new(), String::new());
    };
    let root_name = root
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty());
    let filename = doc
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| doc.display().to_string());
    let title = if dirty {
        format!("• {filename}")
    } else {
        filename
    };
    let subtitle = match root.and_then(|base| doc.strip_prefix(base).ok()) {
        Some(relative) => match relative.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.display().to_string(),
            _ => root_name.unwrap_or_default(),
        },
        None => doc
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.display().to_string())
            .unwrap_or_default(),
    };
    (title, subtitle)
}

pub fn file_icon_name(path: &Path, is_dir: bool) -> &'static str {
    if is_dir {
        return "folder-symbolic";
    }
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" | "py" | "js" | "jsx" | "ts" | "tsx" | "sh" | "bash" | "zsh" | "c" | "h" | "cc"
        | "cpp" | "hpp" | "go" | "java" | "kt" | "swift" | "rb" | "lua" | "nix" | "css"
        | "scss" | "html" | "htm" | "xml" | "sql" | "toml" | "yaml" | "yml" | "json" | "jsonc"
        | "jsonl" | "ini" | "cfg" | "conf" | "env" | "lock" => "document-properties-symbolic",
        _ => "text-x-generic-symbolic",
    }
}

fn centered_message(key: Key) -> gtk4::Label {
    let label = super::window::message(key);
    label.set_halign(gtk4::Align::Center);
    label.set_valign(gtk4::Align::Center);
    label.set_vexpand(true);
    label.set_justify(gtk4::Justification::Center);
    label.add_css_class("dim-label");
    label.add_css_class("file-empty-message");
    label
}

pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn read_directory(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let kind = entry.file_type().ok()?;
            Some(Entry {
                path: entry.path(),
                name,
                is_dir: kind.is_dir(),
            })
        })
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

fn read_text(path: &Path) -> io::Result<String> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            text(Key::LargeFile),
        ));
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT || text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            crate::i18n::text(Key::LargeFile),
        ));
    }
    Ok(text)
}

pub fn write_if_current(path: &Path, expected: &str, content: &str) -> io::Result<Option<String>> {
    let actual = read_text(path)?;
    if actual != expected {
        return Ok(Some(actual));
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    output
        .as_file()
        .set_permissions(fs::metadata(path)?.permissions())?;
    output.write_all(content.as_bytes())?;
    output.as_file().sync_all()?;
    let actual = read_text(path)?;
    if actual != expected {
        return Ok(Some(actual));
    }
    output.persist(path)?;
    Ok(None)
}

pub fn launch_external(command: Option<&[String]>, path: &Path) -> io::Result<bool> {
    let Some(command) = command else {
        return Ok(false);
    };
    let (program, args) = command
        .split_first()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).arg(path);
    if std::env::var_os("ANULUS_FALLBACK_FONTCONFIG").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        cmd.env_remove("FONTCONFIG_FILE")
            .env_remove("ANULUS_FALLBACK_FONTCONFIG");
    }
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(true)
}
