use crate::{
    i18n::{Key, text},
    location::Location,
    markdown::{self, MarkdownCallbacks, MarkdownSurface, RenderOptions, RenderStyle},
    settings::model::abbreviate_home_path,
    syntax::Token,
    ui,
    worker::{Outcome, Worker, problem},
};
use anulus_core::daemon::{
    MAX_REMOTE_DIR_ENTRIES, MAX_REMOTE_FILE_BYTES, RemoteDirEntry, RemoteDirListing,
    RemoteEntryKind, RemoteFileContent,
};
use gtk4::{gdk, gio, glib, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    cell::{Cell, RefCell},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

const EDIT_LIMIT: u64 = 2 * 1024 * 1024;
const PREVIEW_LIMIT: u64 = 5 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 25 * 1024 * 1024;
const HIGHLIGHT_BUFFER_LINES: usize = 80;
const HIGHLIGHT_SCROLL_DEBOUNCE_MS: u64 = 40;
const HIGHLIGHT_EDIT_SLICE_CHAR_THRESHOLD: i32 = 256 * 1024;
const FILE_POLL_FALLBACK_MS: u64 = 2500;
const PANGO_MAX_LINE_BYTES: usize = 64 * 1024;
const PANGO_SOFT_CHUNK_BYTES: usize = 4 * 1024;

fn has_overlong_line(text: &str) -> bool {
    text.split('\n')
        .any(|line| line.len() > anulus_core::document::syntax::MAX_SYNTAX_LINE_BYTES)
}

fn has_pango_hazard_line(text: &str) -> bool {
    text.split('\n')
        .any(|line| line.len() > PANGO_MAX_LINE_BYTES)
}

/// Break pathological single lines (> 64 KiB) into UTF-8-safe display chunks for read-only
/// `GtkTextView` rendering so Pango/GtkTextLayout never stalls on multi-megabyte single lines.
fn format_read_only_display_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / PANGO_SOFT_CHUNK_BYTES);
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if line.len() <= PANGO_MAX_LINE_BYTES {
            out.push_str(line);
            continue;
        }
        let mut pos = 0usize;
        while pos < line.len() {
            if pos > 0 {
                out.push('\n');
            }
            let mut end = (pos + PANGO_SOFT_CHUNK_BYTES).min(line.len());
            while end > pos && !line.is_char_boundary(end) {
                end -= 1;
            }
            if end == pos {
                end = line[pos..]
                    .chars()
                    .next()
                    .map_or(line.len(), |ch| pos + ch.len_utf8());
            }
            out.push_str(&line[pos..end]);
            pos = end;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

fn read_file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some(FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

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
    content: DocumentContent,
    read_only: bool,
    stamp: Option<FileStamp>,
}

impl Document {
    fn is_text(&self) -> bool {
        matches!(self.content, DocumentContent::Text(_))
    }
}

#[derive(Clone)]
enum DocumentContent {
    Text(String),
    Image { bytes: u64 },
    NonText { bytes: u64, reason: NonTextReason },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NonTextReason {
    Binary,
    Large,
    BrokenImage,
}

enum OpenTarget {
    Document(Document),
    Directory(PathBuf),
}

struct Entry {
    path: PathBuf,
    name: String,
    is_dir: bool,
    remote_rel_path: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EditorContextTarget {
    LocalRoot(PathBuf),
    LocalFile {
        root: Option<PathBuf>,
        location: Location,
    },
    RemoteSession {
        peer_id: String,
        session_id: String,
        cwd: PathBuf,
    },
    RemoteNoSession {
        peer_id: Option<String>,
    },
    ClearLocal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RemoteSessionContext {
    peer_id: String,
    session_id: String,
    cwd: PathBuf,
}

pub struct Editor {
    pub widget: adw::ToolbarView,
    worker: Worker,
    window: glib::WeakRef<gtk4::Widget>,
    stack: gtk4::Stack,
    mode_stack: gtk4::Stack,
    preview_host: gtk4::Box,
    preview_scroll: gtk4::ScrolledWindow,
    image_page: gtk4::Box,
    nontext_page: gtk4::Box,
    surface: RefCell<Option<Rc<MarkdownSurface>>>,
    root_bar: gtk4::Box,
    root_path_label: gtk4::Label,
    listing: gtk4::Box,
    active_context_popover: RefCell<Option<gtk4::PopoverMenu>>,
    callbacks: RefCell<EditorCallbacks>,
    home: RefCell<PathBuf>,
    header_end_controls_slot: gtk4::Box,
    header_title: adw::WindowTitle,
    list_button: gtk4::Button,
    mode_toggle: gtk4::Button,
    reveal: gtk4::Button,
    external: gtk4::Button,
    save: gtk4::Button,
    buffer: gtk4::TextBuffer,
    view: gtk4::TextView,
    source_scroll: gtk4::ScrolledWindow,
    banner: gtk4::Box,
    remote_truncated_banner: adw::Banner,
    remote_mode: Cell<bool>,
    remote_peer_id: RefCell<Option<String>>,
    remote_context: RefCell<Option<RemoteSessionContext>>,
    remote_rel_path: RefCell<Option<String>>,
    conflict: RefCell<Option<String>>,
    document: RefCell<Option<Document>>,
    root: RefCell<Option<PathBuf>>,
    cached_text: RefCell<Option<Arc<String>>>,
    cached_text_rev: Cell<u64>,
    file_monitor: RefCell<Option<(gio::FileMonitor, glib::SignalHandlerId)>>,
    watched_stamp: Cell<Option<FileStamp>>,
    view_mode: Cell<ViewMode>,
    revision: Cell<u64>,
    edit_version: Cell<u64>,
    preview_gen: Cell<u64>,
    highlight_gen: Cell<u64>,
    tree_revision: Cell<u64>,
    root_load_gen: Rc<Cell<u64>>,
    watching: Cell<bool>,
    applying: Cell<bool>,
    poll_source: RefCell<Option<glib::SourceId>>,
    highlight_source: RefCell<Option<glib::SourceId>>,
    #[cfg(test)]
    last_highlight_window: Cell<Option<(usize, usize)>>,
}

impl Editor {
    pub fn new(
        worker: &Worker,
        window: &impl IsA<gtk4::Widget>,
        right_toggle: &gtk4::ToggleButton,
    ) -> Rc<Self> {
        let widget = adw::ToolbarView::new();
        widget.add_css_class("files-pane");

        let header_title = adw::WindowTitle::new("", "");
        let header = ui::PaneHeader::new(true, Some(header_title.upcast_ref()));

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
        header.append_start(right_toggle);
        header.append_start(&list_button);
        header.append_end(&end_actions);
        let header_end_controls_slot = header.end_controls_slot.clone();
        widget.add_top_bar(&header.widget);

        let stack = gtk4::Stack::new();
        stack.set_vexpand(true);
        let tree_page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        tree_page.set_vexpand(true);
        let root_bar = ui::hbox(6, &["file-root-bar"]);
        root_bar.set_visible(false);
        let root_path_label = ui::ellipsized_label(
            None,
            &["file-root-label", "dim-label"],
            0.0,
            true,
            pango::EllipsizeMode::Middle,
        );
        root_bar.append(&root_path_label);
        tree_page.append(&root_bar);

        let listing = ui::vbox(2, &["file-list"]);
        let browser = super::window::scroll(&listing);
        tree_page.append(&browser);
        stack.add_named(&tree_page, Some("tree"));

        let page = ui::vbox(0, &["source-page"]);

        let banner = ui::vbox(8, &["conflict-card"]);
        let banner_head = ui::InlineBanner::horizontal(
            "conflict-card-head",
            "dialog-warning-symbolic",
            "warning-icon",
            Some(text(Key::ConflictMessage)),
            "conflict-card-text",
            false,
        );
        banner_head.widget.set_visible(true);
        banner.append(&banner_head.widget);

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

        let remote_truncated_banner = ui::adw_banner(text(Key::RemotePreviewTruncated), None, None);
        page.append(&remote_truncated_banner);

        let mode_stack = gtk4::Stack::new();
        mode_stack.set_vexpand(true);
        mode_stack.set_hexpand(true);
        mode_stack.set_hhomogeneous(false);
        mode_stack.set_vhomogeneous(false);

        let preview_host = ui::vbox(0, &["markdown-preview-host"]);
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
        let source_scroll = source;
        let image_page = ui::vbox(12, &["file-image-page"]);
        mode_stack.add_named(&image_page, Some("image"));
        let nontext_page = ui::vbox(12, &["file-info-page"]);
        nontext_page.set_valign(gtk4::Align::Center);
        mode_stack.add_named(&super::window::scroll(&nontext_page), Some("nontext"));
        page.append(&mode_stack);

        stack.add_named(&page, Some("source"));
        widget.set_content(Some(&stack));

        let default_home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let editor = Rc::new(Self {
            widget,
            worker: worker.clone(),
            window: window.upcast_ref::<gtk4::Widget>().downgrade(),
            stack,
            mode_stack,
            preview_host,
            preview_scroll,
            image_page,
            nontext_page,
            surface: RefCell::new(None),
            root_bar,
            root_path_label,
            listing,
            active_context_popover: RefCell::new(None),
            callbacks: RefCell::new(EditorCallbacks::default()),
            home: RefCell::new(default_home),
            header_end_controls_slot,
            header_title,
            list_button,
            mode_toggle,
            reveal,
            external,
            save,
            buffer,
            view,
            source_scroll,
            banner,
            remote_truncated_banner,
            remote_mode: Cell::new(false),
            remote_peer_id: RefCell::new(None),
            remote_context: RefCell::new(None),
            remote_rel_path: RefCell::new(None),
            conflict: RefCell::new(None),
            document: RefCell::new(None),
            root: RefCell::new(None),
            cached_text: RefCell::new(None),
            cached_text_rev: Cell::new(0),
            file_monitor: RefCell::new(None),
            watched_stamp: Cell::new(None),
            view_mode: Cell::new(ViewMode::Source),
            revision: Cell::new(0),
            edit_version: Cell::new(0),
            preview_gen: Cell::new(0),
            highlight_gen: Cell::new(0),
            tree_revision: Cell::new(0),
            root_load_gen: Rc::new(Cell::new(0)),
            watching: Cell::new(false),
            applying: Cell::new(false),
            poll_source: RefCell::new(None),
            highlight_source: RefCell::new(None),
            #[cfg(test)]
            last_highlight_window: Cell::new(None),
        });
        editor.controls(false, false, false);
        editor.listing.append(&centered_message(Key::SelectFile));
        editor.apply_theme();
        editor.bind(&reload, &keep);
        editor
    }

    pub fn header_end_controls_slot(&self) -> &gtk4::Box {
        &self.header_end_controls_slot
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
                let updated = if let Some(latest) = latest {
                    let mut doc = this.document.borrow_mut();
                    if let Some(document) = doc.as_mut() {
                        if let DocumentContent::Text(original) = &mut document.content {
                            *original = latest;
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if updated {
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
                    if width > 120.0 {
                        let surface = this.surface.borrow().clone();
                        if let Some(surface) = surface {
                            surface.relayout_to_width(width);
                        }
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
        self.source_scroll
            .vadjustment()
            .connect_value_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    if this.view_mode.get() == ViewMode::Source
                        && this.stack.visible_child_name().as_deref() == Some("source")
                    {
                        this.schedule_highlight(HIGHLIGHT_SCROLL_DEBOUNCE_MS, None);
                    }
                }
            ));
        self.source_scroll
            .vadjustment()
            .connect_page_size_notify(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    if this.view_mode.get() == ViewMode::Source
                        && this.stack.visible_child_name().as_deref() == Some("source")
                    {
                        this.schedule_highlight(HIGHLIGHT_SCROLL_DEBOUNCE_MS, None);
                    }
                }
            ));
        self.buffer.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if this.applying.get() {
                    return;
                }
                this.edit_version
                    .set(this.edit_version.get().wrapping_add(1));
                this.cached_text.borrow_mut().take();
                this.save.set_sensitive(true);
                this.save.set_tooltip_text(Some(text(Key::SaveBtn)));
                this.update_header();
                this.schedule_highlight(130, None);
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
        // Lightweight metadata-only (mtime, len) fallback for mounts without inotify.
        let source = glib::timeout_add_local(
            Duration::from_millis(FILE_POLL_FALLBACK_MS),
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
                this.cancel_timers();
            }
        ));
    }

    fn clear_file_monitor(&self) {
        if let Some((monitor, sig)) = self.file_monitor.borrow_mut().take() {
            monitor.disconnect(sig);
            monitor.cancel();
        }
    }

    fn install_file_monitor(self: &Rc<Self>, path: &Path, stamp: Option<FileStamp>) {
        self.clear_file_monitor();
        self.watched_stamp.set(stamp);
        let gfile = gio::File::for_path(path);
        if let Ok(monitor) = gfile.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            let sig = monitor.connect_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_, _, _, event| {
                    if matches!(
                        event,
                        gio::FileMonitorEvent::Changed
                            | gio::FileMonitorEvent::ChangesDoneHint
                            | gio::FileMonitorEvent::Created
                            | gio::FileMonitorEvent::Deleted
                            | gio::FileMonitorEvent::MovedIn
                            | gio::FileMonitorEvent::MovedOut
                            | gio::FileMonitorEvent::Renamed
                    ) {
                        this.poll_file();
                    }
                }
            ));
            *self.file_monitor.borrow_mut() = Some((monitor, sig));
        }
    }

    fn cancel_timers(&self) {
        self.clear_file_monitor();
        let poll = self.poll_source.borrow_mut().take();
        if let Some(source) = poll {
            source.remove();
        }
        let highlight = self.highlight_source.borrow_mut().take();
        if let Some(source) = highlight {
            source.remove();
        }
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
        if let Some(ctx) = self.remote_context.borrow().as_ref() {
            let leaf = ctx
                .cwd
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty());
            let display = match leaf {
                Some(name) => format!("@{} · {name}", ctx.peer_id),
                None => format!("@{}", ctx.peer_id),
            };
            let full = format!("@{}:{}", ctx.peer_id, ctx.cwd.display());
            self.root_path_label.set_text(&display);
            self.root_path_label.set_tooltip_text(Some(&full));
            self.root_bar.set_visible(true);
            return;
        }
        if let Some(peer_id) = self.remote_peer_id.borrow().as_deref() {
            let display = format!("@{peer_id}");
            self.root_path_label.set_text(&display);
            self.root_path_label.set_tooltip_text(Some(&display));
            self.root_bar.set_visible(true);
            return;
        }
        let info = {
            let root = self.root.borrow();
            root.as_deref().map(|root_path| {
                let home = self.home.borrow();
                (
                    abbreviate_home_path(root_path, &home),
                    root_path.display().to_string(),
                )
            })
        };
        let Some((display, full)) = info else {
            self.root_bar.set_visible(false);
            self.root_path_label.set_text("");
            self.root_path_label.set_tooltip_text(None);
            return;
        };
        self.root_path_label.set_text(&display);
        self.root_path_label.set_tooltip_text(Some(&full));
        self.root_bar.set_visible(true);
    }

    pub fn is_remote_mode(&self) -> bool {
        self.remote_mode.get()
            || self.remote_peer_id.borrow().is_some()
            || self.remote_context.borrow().is_some()
    }

    pub fn has_root(&self) -> bool {
        self.root.borrow().is_some()
    }

    /// Single right-column context switching entry point with monotonic generation invalidation
    /// and dirty-buffer confirmation before discarding local unsaved edits.
    pub fn switch_context(
        self: &Rc<Self>,
        target: EditorContextTarget,
        then: impl FnOnce() + 'static,
    ) {
        match &target {
            EditorContextTarget::LocalRoot(root) => {
                if !self.is_remote_mode() && self.root.borrow().as_ref() == Some(root) {
                    then();
                    return;
                }
            }
            EditorContextTarget::LocalFile {
                root: None,
                location,
            } if !self.is_remote_mode() => {
                if self.try_focus_same_local_document(location) {
                    then();
                    return;
                }
            }
            EditorContextTarget::RemoteSession {
                peer_id,
                session_id,
                cwd,
            } => {
                if self.remote_context.borrow().as_ref().is_some_and(|cur| {
                    cur.peer_id == *peer_id && cur.session_id == *session_id && cur.cwd == *cwd
                }) {
                    then();
                    return;
                }
            }
            EditorContextTarget::RemoteNoSession { peer_id } => {
                if self.is_remote_mode()
                    && self.remote_context.borrow().is_none()
                    && *self.remote_peer_id.borrow() == *peer_id
                {
                    then();
                    return;
                }
            }
            EditorContextTarget::ClearLocal => {
                if !self.is_remote_mode()
                    && self.root.borrow().is_none()
                    && self.document.borrow().is_none()
                {
                    then();
                    return;
                }
            }
            EditorContextTarget::LocalFile { .. } => {}
        }

        if !self.is_remote_mode() && self.buffer.is_modified() {
            self.confirm_discard(move |this| {
                this.apply_context_target(target);
                then();
            });
        } else {
            self.apply_context_target(target);
            then();
        }
    }

    fn apply_context_target(self: &Rc<Self>, target: EditorContextTarget) {
        match target {
            EditorContextTarget::LocalRoot(root) => {
                self.remote_mode.set(false);
                *self.remote_peer_id.borrow_mut() = None;
                self.remote_context.borrow_mut().take();
                self.remote_rel_path.borrow_mut().take();
                *self.root.borrow_mut() = Some(root.clone());
                self.update_root_path_hint();
                self.browse(root);
            }
            EditorContextTarget::LocalFile { root, location } => {
                let was_remote = self.is_remote_mode();
                self.remote_mode.set(false);
                *self.remote_peer_id.borrow_mut() = None;
                self.remote_context.borrow_mut().take();
                self.remote_rel_path.borrow_mut().take();
                self.tree_revision.set(self.tree_revision.get() + 1);
                self.root_load_gen
                    .set(self.root_load_gen.get().wrapping_add(1));
                if let Some(root_dir) = root {
                    *self.root.borrow_mut() = Some(root_dir.clone());
                    self.update_root_path_hint();
                    self.browse(root_dir);
                } else if was_remote {
                    self.show_tree();
                    super::window::clear(&self.listing);
                    self.listing.append(&centered_message(Key::SelectFile));
                    self.update_root_path_hint();
                }
                self.load(location, None);
            }
            EditorContextTarget::RemoteSession {
                peer_id,
                session_id,
                cwd,
            } => {
                self.set_remote_session(peer_id, session_id, cwd);
            }
            EditorContextTarget::RemoteNoSession { peer_id } => {
                self.show_remote_no_session(peer_id);
            }
            EditorContextTarget::ClearLocal => {
                self.set_remote_peer_mode(false);
            }
        }
    }

    pub fn set_remote_peer_mode(&self, enabled: bool) {
        if !enabled && !self.is_remote_mode() {
            return;
        }
        self.dismiss_context_popover();
        self.clear_file_monitor();
        self.bump();
        self.bump_preview();
        self.tree_revision.set(self.tree_revision.get() + 1);
        self.root_load_gen
            .set(self.root_load_gen.get().wrapping_add(1));
        self.highlight_gen
            .set(self.highlight_gen.get().wrapping_add(1));
        if let Some(source) = self.highlight_source.borrow_mut().take() {
            source.remove();
        }
        self.cached_text.borrow_mut().take();
        self.watched_stamp.set(None);
        self.release_source_focus();
        self.document.borrow_mut().take();
        self.root.borrow_mut().take();
        self.remote_context.borrow_mut().take();
        self.remote_rel_path.borrow_mut().take();
        self.conflict.borrow_mut().take();
        self.banner.set_visible(false);
        self.remote_truncated_banner.set_revealed(false);
        self.clear_file_pages();
        self.view_mode.set(ViewMode::Source);
        self.applying.set(true);
        self.buffer.set_text("");
        self.buffer.set_modified(false);
        self.view.set_editable(!enabled);
        self.view.set_wrap_mode(gtk4::WrapMode::WordChar);
        self.applying.set(false);
        self.remote_mode.set(enabled);
        *self.remote_peer_id.borrow_mut() = None;
        super::window::clear(&self.listing);
        self.listing.append(&centered_message(if enabled {
            Key::RemoteNoSessionEmpty
        } else {
            Key::SelectFile
        }));
        self.controls(false, false, false);
        self.stack.set_visible_child_name("tree");
        self.update_root_path_hint();
        self.update_header();
    }

    pub fn set_remote_session(self: &Rc<Self>, peer_id: String, session_id: String, cwd: PathBuf) {
        let next = RemoteSessionContext {
            peer_id: peer_id.clone(),
            session_id,
            cwd,
        };
        if self.remote_context.borrow().as_ref() == Some(&next) {
            return;
        }
        self.remote_mode.set(true);
        *self.remote_peer_id.borrow_mut() = Some(peer_id);
        *self.remote_context.borrow_mut() = Some(next.clone());
        self.root.borrow_mut().take();
        self.update_root_path_hint();
        self.show_tree();
        self.tree_revision.set(self.tree_revision.get() + 1);
        self.root_load_gen
            .set(self.root_load_gen.get().wrapping_add(1));
        self.load_remote_directory(
            next,
            ".".to_owned(),
            &self.listing,
            &self.root_load_gen,
            false,
        );
    }

    pub fn show_remote_no_session(&self, peer_id: Option<String>) {
        self.remote_mode.set(true);
        *self.remote_peer_id.borrow_mut() = peer_id;
        self.root.borrow_mut().take();
        self.remote_context.borrow_mut().take();
        self.remote_rel_path.borrow_mut().take();
        self.tree_revision.set(self.tree_revision.get() + 1);
        self.root_load_gen
            .set(self.root_load_gen.get().wrapping_add(1));
        self.show_tree();
        super::window::clear(&self.listing);
        self.listing
            .append(&centered_message(Key::RemoteNoSessionEmpty));
        self.update_root_path_hint();
    }

    pub fn is_dirty(&self) -> bool {
        !self.is_remote_mode() && self.document.borrow().is_some() && self.buffer.is_modified()
    }

    pub fn initialize_root(self: &Rc<Self>, root: PathBuf) {
        if self.is_remote_mode() {
            return;
        }
        if self.root.borrow().is_none() {
            self.set_root(root, || {});
        }
    }

    pub fn set_root(self: &Rc<Self>, root: PathBuf, then: impl FnOnce() + 'static) {
        if self.is_remote_mode() {
            then();
            return;
        }
        self.switch_context(EditorContextTarget::LocalRoot(root), then);
    }

    fn confirm_discard(self: &Rc<Self>, next: impl FnOnce(&Rc<Self>) + 'static) {
        if !self.buffer.is_modified() {
            next(self);
            return;
        }
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let dialog = super::window::question(
            &window,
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
                    let next = next.borrow_mut().take();
                    if let Some(next) = next {
                        next(&this);
                    }
                }
            ),
        );
    }

    pub fn reveal_target(&self) -> Option<(PathBuf, bool)> {
        if self.is_remote_mode() {
            return None;
        }
        if let Some(doc) = self.document.borrow().as_ref() {
            Some((doc.path.clone(), false))
        } else {
            self.root.borrow().as_ref().map(|root| (root.clone(), true))
        }
    }

    fn sync_reveal_visibility(&self) {
        if self.is_remote_mode() {
            self.reveal.set_visible(false);
            return;
        }
        self.reveal.set_visible(self.reveal_target().is_some());
    }

    fn controls(&self, document: bool, editable: bool, previewable: bool) {
        if self.is_remote_mode() {
            self.list_button.set_visible(document);
            self.mode_toggle.set_visible(document && previewable);
            self.external.set_visible(false);
            self.save.set_visible(false);
            self.save.set_sensitive(false);
            self.reveal.set_visible(false);
            return;
        }
        self.list_button.set_visible(document);
        self.mode_toggle.set_visible(previewable);
        self.external.set_visible(document);
        self.save.set_visible(editable);
        self.save.set_sensitive(false);
        self.sync_reveal_visibility();
    }

    fn show_image(&self, path: &Path, bytes: u64, texture: &gdk::Texture) {
        let frame = ui::vbox(8, &["file-image-frame"]);
        frame.set_hexpand(true);
        frame.set_vexpand(true);
        let picture = gtk4::Picture::for_paintable(texture);
        picture.set_content_fit(gtk4::ContentFit::Contain);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        frame.append(&picture);
        let details = ui::centered_wrapping_label(
            Some(&format!(
                "{} · {} × {} · {}",
                file_format(path),
                texture.width(),
                texture.height(),
                format_size(bytes)
            )),
            &["dim-label"],
        );
        frame.append(&details);
        self.image_page.append(&frame);
    }

    fn show_nontext_inner(
        self: &Rc<Self>,
        file: &Path,
        subtitle: &str,
        bytes: u64,
        reason: NonTextReason,
        allow_local_actions: bool,
    ) {
        let card = ui::vbox(12, &["file-info-card"]);
        card.set_halign(gtk4::Align::Fill);
        card.set_valign(gtk4::Align::Center);
        card.set_hexpand(true);
        card.set_margin_top(32);
        card.set_margin_bottom(32);
        let clamp = adw::Clamp::builder()
            .maximum_size(360)
            .tightening_threshold(240)
            .hexpand(true)
            .build();
        clamp.set_child(Some(&card));
        let icon = gtk4::Image::from_icon_name(file_icon_name(file, false));
        icon.set_pixel_size(40);
        card.append(&icon);
        card.append(&ui::centered_wrapping_label(
            Some(&file.file_name().unwrap_or_default().to_string_lossy()),
            &["title-3"],
        ));
        card.append(&ui::centered_wrapping_label(
            Some(&format!("{} · {}", file_format(file), format_size(bytes))),
            &["dim-label"],
        ));
        card.append(&ui::centered_wrapping_label(Some(subtitle), &["dim-label"]));
        let message = match reason {
            NonTextReason::Binary => Key::FileBinaryMessage,
            NonTextReason::Large => Key::FileLargeMessage,
            NonTextReason::BrokenImage => Key::FileImageErrorMessage,
        };
        card.append(&ui::centered_wrapping_label(Some(text(message)), &[]));
        if allow_local_actions {
            let actions = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            actions.set_halign(gtk4::Align::Center);
            let open = gtk4::Button::with_label(text(Key::ExternalBtn));
            open.add_css_class("suggested-action");
            open.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.external_open()
            ));
            let reveal = gtk4::Button::with_label(text(Key::FileMenuRevealInFiles));
            reveal.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.reveal.emit_clicked()
            ));
            actions.append(&open);
            actions.append(&reveal);
            card.append(&actions);
        }
        self.nontext_page.append(&clamp);
    }

    fn show_nontext(self: &Rc<Self>, file: &Path, bytes: u64, reason: NonTextReason) {
        let subtitle = relative_path_for(self.root.borrow().as_deref(), file);
        self.show_nontext_inner(file, &subtitle, bytes, reason, true);
    }

    fn update_mode_toggle(&self) {
        let (icon, key) = match self.view_mode.get() {
            ViewMode::Preview if self.is_remote_mode() => {
                ("text-x-generic-symbolic", Key::ViewSourceBtn)
            }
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
            .filter(|doc| doc.is_text())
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
                let pango_chunked = self
                    .cached_text
                    .borrow()
                    .as_deref()
                    .is_some_and(|text| has_pango_hazard_line(text));
                if !pango_chunked {
                    self.highlight_window(None);
                }
                self.view.grab_focus();
            }
        }
    }

    fn update_header(&self) {
        if self.is_remote_mode() {
            let (title, subtitle, tooltip) = {
                let rel = self.remote_rel_path.borrow();
                let ctx = self.remote_context.borrow();
                match (rel.as_deref(), ctx.as_ref()) {
                    (Some(rel_path), Some(ctx)) => {
                        let path = Path::new(rel_path);
                        let filename = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| rel_path.to_owned());
                        let parent = path
                            .parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .map(|p| p.display().to_string());
                        let subtitle = match parent {
                            Some(parent) => format!("@{} · {parent}", ctx.peer_id),
                            None => format!("@{}", ctx.peer_id),
                        };
                        let tooltip = format!("@{}:{rel_path}", ctx.peer_id);
                        (filename, subtitle, Some(tooltip))
                    }
                    _ => (String::new(), String::new(), None),
                }
            };
            self.header_title.set_title(&title);
            self.header_title.set_subtitle(&subtitle);
            self.header_title.set_tooltip_text(tooltip.as_deref());
            return;
        }
        let (title, subtitle, tooltip) = {
            let root = self.root.borrow();
            let document = self.document.borrow();
            let doc_path = document.as_ref().map(|doc| doc.path.as_path());
            let dirty = doc_path.is_some() && self.buffer.is_modified();
            let (title, subtitle) = header_titles(root.as_deref(), doc_path, dirty);
            let tooltip = doc_path.map(|path| path.to_string_lossy().into_owned());
            (title, subtitle, tooltip)
        };
        self.header_title.set_title(&title);
        self.header_title.set_subtitle(&subtitle);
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
        self.clear_file_monitor();
        self.bump();
        self.bump_preview();
        self.highlight_gen
            .set(self.highlight_gen.get().wrapping_add(1));
        if let Some(source) = self.highlight_source.borrow_mut().take() {
            source.remove();
        }
        self.cached_text.borrow_mut().take();
        self.watched_stamp.set(None);
        self.release_source_focus();
        self.document.borrow_mut().take();
        self.remote_rel_path.borrow_mut().take();
        self.view.set_editable(!self.is_remote_mode());
        self.view.set_wrap_mode(gtk4::WrapMode::WordChar);
        self.controls(false, false, false);
        self.clear_file_pages();
        self.view_mode.set(ViewMode::Source);
        self.applying.set(true);
        self.buffer.set_text("");
        self.buffer.set_modified(false);
        self.applying.set(false);
        self.banner.set_visible(false);
        self.remote_truncated_banner.set_revealed(false);
        self.conflict.borrow_mut().take();
        self.stack.set_visible_child_name("tree");
        self.update_header();
    }

    fn clear_file_pages(&self) {
        self.release_preview_focus();
        self.surface.borrow_mut().take();
        super::window::clear(&self.preview_host);
        super::window::clear(&self.image_page);
        super::window::clear(&self.nontext_page);
    }

    fn browse(self: &Rc<Self>, dir: PathBuf) {
        self.show_tree();
        self.tree_revision.set(self.tree_revision.get() + 1);
        self.load_directory(dir, &self.listing, &self.root_load_gen, false);
    }

    fn load_directory(
        self: &Rc<Self>,
        dir: PathBuf,
        target: &gtk4::Box,
        node_gen: &Rc<Cell<u64>>,
        require_visible: bool,
    ) {
        self.dismiss_context_popover();
        super::window::clear(target);
        target.append(&centered_message(Key::Loading));
        let revision = self.tree_revision.get();
        let expected_node_gen = node_gen.get().wrapping_add(1);
        node_gen.set(expected_node_gen);
        let node_gen = node_gen.clone();
        self.worker.call::<Outcome<Vec<Entry>>>(
            move |_| read_directory(&dir).map_err(problem),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                target,
                move |result| {
                    if this.is_remote_mode()
                        || this.tree_revision.get() != revision
                        || node_gen.get() != expected_node_gen
                        || (require_visible && !target.is_visible())
                    {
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

    fn load_remote_directory(
        self: &Rc<Self>,
        ctx: RemoteSessionContext,
        rel_path: String,
        target: &gtk4::Box,
        node_gen: &Rc<Cell<u64>>,
        require_visible: bool,
    ) {
        self.dismiss_context_popover();
        super::window::clear(target);
        target.append(&centered_message(Key::Loading));
        let revision = self.tree_revision.get();
        let expected_node_gen = node_gen.get().wrapping_add(1);
        node_gen.set(expected_node_gen);
        let node_gen = node_gen.clone();
        let session_id = ctx.session_id.clone();
        self.worker.call::<Outcome<RemoteDirListing>>(
            move |state| state.list_session_dir(&session_id, &rel_path, MAX_REMOTE_DIR_ENTRIES),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                target,
                move |result| {
                    if this.tree_revision.get() != revision
                        || node_gen.get() != expected_node_gen
                        || this.remote_context.borrow().as_ref() != Some(&ctx)
                        || (require_visible && !target.is_visible())
                    {
                        return;
                    }
                    this.dismiss_context_popover();
                    super::window::clear(&target);
                    match result {
                        Ok(listing) => {
                            if listing.entries.is_empty() {
                                target.append(&centered_message(Key::FileEmpty));
                            }
                            for entry in listing.entries {
                                this.file_entry(remote_entry_to_view(entry), &target);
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
        self.attach_context_menu(
            &row,
            entry.path.clone(),
            entry.is_dir,
            entry.remote_rel_path.clone(),
        );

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
            let children = ui::vbox(2, &["folder-children"]);
            children.set_visible(false);
            branch.append(&children);
            let node_gen = Rc::new(Cell::new(0u64));
            let remote_rel = entry.remote_rel_path.clone();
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
                        if let Some(rel) = remote_rel.clone() {
                            if let Some(ctx) = this.remote_context.borrow().clone() {
                                this.load_remote_directory(ctx, rel, &children, &node_gen, true);
                            }
                        } else {
                            this.load_directory(entry.path.clone(), &children, &node_gen, true);
                        }
                    } else {
                        node_gen.set(node_gen.get().wrapping_add(1));
                    }
                }
            ));
            target.append(&branch);
        } else {
            disclosure.add_css_class("file-disclosure-spacer");
            let remote_rel = entry.remote_rel_path.clone();
            row.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    if let Some(rel) = remote_rel.clone() {
                        this.open_remote(rel, None, None);
                    } else {
                        this.open(Location {
                            path: entry.path.clone(),
                            line: None,
                            col: None,
                        });
                    }
                }
            ));
            target.append(&row);
        }
    }

    fn attach_context_menu(
        self: &Rc<Self>,
        widget: &impl IsA<gtk4::Widget>,
        path: PathBuf,
        is_dir: bool,
        remote_rel_path: Option<String>,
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
                    this.show_entry_context_menu(
                        &anchor,
                        path.clone(),
                        is_dir,
                        remote_rel_path.clone(),
                        x,
                        y,
                    );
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
        remote_rel_path: Option<String>,
        x: f64,
        y: f64,
    ) {
        self.dismiss_context_popover();
        let callbacks = self.callbacks.borrow().clone();
        let can_insert = (callbacks.can_insert_path)();
        let is_remote = remote_rel_path.is_some() || self.is_remote_mode();

        let insert_target = remote_rel_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| path.clone());
        let on_insert = callbacks.on_insert_path.clone();
        let copy_path = path.clone();
        let copy_rel = remote_rel_path;
        let ext_path = path.clone();
        let reveal_path = path;

        let mut sections = vec![vec![
            ui::MenuAction::new(
                "insert-path",
                text(Key::FileMenuInsertPath),
                can_insert,
                move || {
                    let _ = on_insert(insert_target.clone());
                },
            ),
            ui::MenuAction::new(
                "copy-relative-path",
                text(Key::FileMenuCopyRelativePath),
                true,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || {
                        if let Some(rel) = copy_rel.as_deref() {
                            this.copy_text_with_toast(rel);
                        } else {
                            this.copy_relative_path(&copy_path);
                        }
                    }
                ),
            ),
        ]];
        if !is_remote {
            sections.push(vec![
                ui::MenuAction::new(
                    "open-externally",
                    text(Key::ExternalBtn),
                    true,
                    glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move || {
                            if is_dir {
                                this.launch_system_file(ext_path.clone());
                            } else {
                                this.external_open_entry(ext_path.clone());
                            }
                        }
                    ),
                ),
                ui::MenuAction::new(
                    "reveal-in-files",
                    text(Key::FileMenuRevealInFiles),
                    true,
                    glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move || {
                            this.reveal_in_file_manager(reveal_path.clone(), is_dir);
                        }
                    ),
                ),
            ]);
        }

        let popover = ui::context_popover_menu(anchor, x, y, "file-ctx", sections);
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |pop| {
                // Defer unparent until after GtkModelButton's RUN_LAST clicked handler activates
                // the menu's GAction through the live widget hierarchy.
                let pop = pop.clone();
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    this,
                    move || {
                        if !pop.is_visible() {
                            if let Ok(mut slot) = this.active_context_popover.try_borrow_mut()
                                && slot.as_ref().is_some_and(|current| current == &pop)
                            {
                                slot.take();
                            }
                            if pop.parent().is_some() {
                                pop.unparent();
                            }
                        }
                    }
                ));
            }
        ));
        *self.active_context_popover.borrow_mut() = Some(popover.clone());
        if anchor
            .native()
            .and_then(|native| native.surface())
            .is_some()
        {
            popover.popup();
        }
    }

    fn copy_text_with_toast(&self, value: &str) {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(value);
        }
        let on_toast = self.callbacks.borrow().on_toast.clone();
        on_toast(Key::CopiedMessage);
    }

    pub fn copy_relative_path(&self, path: &Path) -> String {
        let relative = relative_path_for(self.root.borrow().as_deref(), path);
        self.copy_text_with_toast(&relative);
        relative
    }

    fn reveal_in_file_manager(self: &Rc<Self>, path: PathBuf, is_dir: bool) {
        if self.is_remote_mode() {
            return;
        }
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
        let parent_win = self
            .window
            .upgrade()
            .and_then(|w| w.root())
            .and_downcast::<gtk4::Window>();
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
                        let fallback_win = this
                            .window
                            .upgrade()
                            .and_then(|w| w.root())
                            .and_downcast::<gtk4::Window>();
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

    fn map_path_to_remote_rel(&self, target: &Path) -> Option<String> {
        let ctx = self.remote_context.borrow();
        let ctx = ctx.as_ref()?;
        let normalized_cwd = normalize_path(&ctx.cwd);
        let normalized_target = if target.is_absolute() {
            normalize_path(target)
        } else {
            normalize_path(&normalized_cwd.join(target))
        };
        let rel = normalized_target.strip_prefix(&normalized_cwd).ok()?;
        if rel.as_os_str().is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        for comp in rel.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::Normal(seg) => {
                    parts.push(seg.to_string_lossy().into_owned());
                }
                std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_) => return None,
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("/"))
        }
    }

    pub fn open_remote(self: &Rc<Self>, rel_path: String, line: Option<usize>, col: Option<usize>) {
        let Some(ctx) = self.remote_context.borrow().clone() else {
            let on_toast = self.callbacks.borrow().on_toast.clone();
            on_toast(Key::RemotePathUnavailableToast);
            return;
        };
        let revision = self.bump();
        let session_id = ctx.session_id.clone();
        let rel_for_call = rel_path.clone();
        self.worker.call::<Outcome<RemoteFileContent>>(
            move |state| state.read_session_file(&session_id, &rel_for_call, MAX_REMOTE_FILE_BYTES),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.revision.get() != revision
                        || this.remote_context.borrow().as_ref() != Some(&ctx)
                    {
                        return;
                    }
                    match result {
                        Ok(content) => this.show_remote_file(content, line, col),
                        Err(error) => this.error(Key::FileError, &error),
                    }
                }
            ),
        );
    }

    fn show_remote_file(
        self: &Rc<Self>,
        file: RemoteFileContent,
        line: Option<usize>,
        col: Option<usize>,
    ) {
        self.dismiss_context_popover();
        self.clear_file_monitor();
        self.watched_stamp.set(None);
        self.conflict.borrow_mut().take();
        self.banner.set_visible(false);
        self.highlight_gen
            .set(self.highlight_gen.get().wrapping_add(1));
        if let Some(source) = self.highlight_source.borrow_mut().take() {
            source.remove();
        }
        let pseudo_path = PathBuf::from(&file.rel_path);
        *self.remote_rel_path.borrow_mut() = Some(file.rel_path.clone());
        if file.is_binary || file.content.is_none() {
            self.remote_truncated_banner.set_revealed(false);
            self.clear_file_pages();
            self.cached_text.borrow_mut().take();
            let subtitle = self
                .remote_context
                .borrow()
                .as_ref()
                .map(|ctx| format!("@{}:{}", ctx.peer_id, file.rel_path))
                .unwrap_or_else(|| file.rel_path.clone());
            self.show_nontext_inner(
                &pseudo_path,
                &subtitle,
                file.total_bytes,
                NonTextReason::Binary,
                false,
            );
            let document = Document {
                path: pseudo_path,
                content: DocumentContent::NonText {
                    bytes: file.total_bytes,
                    reason: NonTextReason::Binary,
                },
                read_only: true,
                stamp: None,
            };
            self.finish_nontext_render(document, "nontext");
            return;
        }
        let text_value = file.content.unwrap_or_default();
        self.remote_truncated_banner.set_revealed(file.truncated);
        super::window::clear(&self.image_page);
        super::window::clear(&self.nontext_page);
        let previewable = preview_kind(&pseudo_path).is_some();
        let mode = if previewable && line.is_none() {
            ViewMode::Preview
        } else {
            ViewMode::Source
        };
        let overlong_line = has_overlong_line(&text_value);
        let pango_chunked = has_pango_hazard_line(&text_value);
        let display_text = if pango_chunked {
            format_read_only_display_text(&text_value)
        } else {
            text_value.clone()
        };
        let cached = Arc::new(display_text.clone());
        self.applying.set(true);
        self.view.set_wrap_mode(if overlong_line {
            gtk4::WrapMode::None
        } else {
            gtk4::WrapMode::WordChar
        });
        self.buffer.set_text(&display_text);
        self.buffer.set_modified(false);
        self.view.set_editable(false);
        self.applying.set(false);
        *self.cached_text.borrow_mut() = Some(cached);
        self.cached_text_rev.set(self.edit_version.get());
        *self.document.borrow_mut() = Some(Document {
            path: pseudo_path,
            content: DocumentContent::Text(text_value),
            read_only: true,
            stamp: None,
        });
        self.preview_scroll.vadjustment().set_value(0.0);
        self.stack.set_visible_child_name("source");
        self.controls(true, false, previewable);
        self.update_header();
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
                if !pango_chunked {
                    self.highlight_window(None);
                }
                self.locate(line, col);
            }
        }
    }

    fn try_focus_same_local_document(self: &Rc<Self>, location: &Location) -> bool {
        let normalized = normalize_path(&location.path);
        let same_document = self.document.borrow().as_ref().and_then(|doc| {
            if doc.path != normalized {
                return None;
            }
            let is_text = doc.is_text();
            let matching_svg_mode = if location.line.is_some() {
                is_text
            } else {
                matches!(doc.content, DocumentContent::Image { .. })
            };
            (!is_svg_path(&normalized) || matching_svg_mode).then_some(is_text)
        });
        if let Some(is_text) = same_document {
            if is_text && location.line.is_some() {
                self.set_view_mode(ViewMode::Source);
            }
            self.locate(location.line, location.col);
            return true;
        }
        false
    }

    pub fn open(self: &Rc<Self>, location: Location) {
        if self.is_remote_mode() {
            if let Some(rel) = self.map_path_to_remote_rel(&location.path) {
                self.open_remote(rel, location.line, location.col);
            } else {
                let on_toast = self.callbacks.borrow().on_toast.clone();
                on_toast(Key::RemotePathUnavailableToast);
            }
            return;
        }
        self.switch_context(
            EditorContextTarget::LocalFile {
                root: None,
                location,
            },
            || {},
        );
    }

    fn load(self: &Rc<Self>, location: Location, forced_mode: Option<ViewMode>) {
        let revision = self.bump();
        let start_edit_version = self.edit_version.get();
        let start_doc_path = self.document.borrow().as_ref().map(|doc| doc.path.clone());
        self.worker.call(
            {
                let path = location.path.clone();
                let image_allowed = forced_mode.is_none();
                let line = location.line;
                move |state| {
                    read_open_target(&path, image_allowed && line.is_none())
                        .map_err(|error| state.error(error))
                }
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.is_remote_mode() || this.revision.get() != revision {
                        return;
                    }
                    let current_doc_path =
                        this.document.borrow().as_ref().map(|doc| doc.path.clone());
                    let edited_during_load = this.edit_version.get() != start_edit_version
                        && current_doc_path == start_doc_path
                        && this.is_dirty();
                    if edited_during_load {
                        match result {
                            Ok(target) => {
                                this.confirm_discard(move |this| {
                                    if this.revision.get() != revision {
                                        return;
                                    }
                                    this.show_open_target(target, &location, forced_mode);
                                });
                            }
                            Err(error) => this.error(Key::FileError, &error),
                        }
                        return;
                    }
                    match result {
                        Ok(target) => this.show_open_target(target, &location, forced_mode),
                        Err(error) => this.error(Key::FileError, &error),
                    }
                }
            ),
        );
    }

    fn show_open_target(
        self: &Rc<Self>,
        target: OpenTarget,
        location: &Location,
        forced_mode: Option<ViewMode>,
    ) {
        match target {
            OpenTarget::Document(document) => {
                let mode =
                    forced_mode.unwrap_or_else(|| initial_view_mode(&document.path, location.line));
                self.render(document, mode);
                self.locate(location.line, location.col);
            }
            OpenTarget::Directory(dir) => {
                *self.root.borrow_mut() = Some(dir.clone());
                self.update_root_path_hint();
                self.browse(dir);
            }
        }
    }

    fn render(self: &Rc<Self>, mut document: Document, requested_mode: ViewMode) {
        self.dismiss_context_popover();
        if !document.is_text() {
            self.clear_file_monitor();
            self.cached_text.borrow_mut().take();
            self.watched_stamp.set(None);
            self.highlight_gen
                .set(self.highlight_gen.get().wrapping_add(1));
            match document.content {
                DocumentContent::Image { bytes } => {
                    let expected_rev = self.revision.get();
                    let path = document.path.clone();
                    let path_for_decode = path.clone();
                    glib::MainContext::default().spawn_local(glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        async move {
                            let decoded = gio::spawn_blocking(move || {
                                gdk::Texture::from_file(&gio::File::for_path(&path_for_decode))
                            })
                            .await
                            .unwrap_or_else(|_| {
                                Err(glib::Error::new(
                                    gdk::TextureError::CorruptImage,
                                    "image decode worker failed",
                                ))
                            });
                            if this.revision.get() != expected_rev {
                                return;
                            }
                            let page = match decoded {
                                Ok(texture) => {
                                    this.clear_file_pages();
                                    this.show_image(&path, bytes, &texture);
                                    "image"
                                }
                                Err(error)
                                    if error.domain() == gio::IOErrorEnum::domain()
                                        || error.domain() == glib::FileError::domain() =>
                                {
                                    this.error(Key::FileError, &error.to_string());
                                    return;
                                }
                                Err(_) => {
                                    let reason = NonTextReason::BrokenImage;
                                    document.content = DocumentContent::NonText { bytes, reason };
                                    this.clear_file_pages();
                                    this.show_nontext(&path, bytes, reason);
                                    "nontext"
                                }
                            };
                            this.finish_nontext_render(document, page);
                        }
                    ));
                    return;
                }
                DocumentContent::NonText { bytes, reason } => {
                    self.clear_file_pages();
                    self.show_nontext(&document.path, bytes, reason);
                    self.finish_nontext_render(document, "nontext");
                    return;
                }
                DocumentContent::Text(_) => unreachable!(),
            }
        }
        let DocumentContent::Text(original) = &document.content else {
            unreachable!();
        };
        super::window::clear(&self.image_page);
        super::window::clear(&self.nontext_page);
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
        let read_only = document.read_only;
        let path_for_monitor = document.path.clone();
        let stamp_for_monitor = document.stamp;
        let overlong_line = has_overlong_line(original);
        let pango_chunked = has_pango_hazard_line(original);
        let effective_read_only = read_only || pango_chunked;
        let display_text = if pango_chunked {
            format_read_only_display_text(original)
        } else {
            original.clone()
        };
        let cached = Arc::new(display_text.clone());
        self.applying.set(true);
        self.view.set_wrap_mode(if overlong_line {
            gtk4::WrapMode::None
        } else {
            gtk4::WrapMode::WordChar
        });
        self.buffer.set_text(&display_text);
        self.buffer.set_modified(false);
        self.view.set_editable(!effective_read_only);
        self.applying.set(false);
        *self.cached_text.borrow_mut() = Some(cached);
        self.cached_text_rev.set(self.edit_version.get());
        self.conflict.borrow_mut().take();
        self.banner.set_visible(false);
        *self.document.borrow_mut() = Some(document);
        self.install_file_monitor(&path_for_monitor, stamp_for_monitor);
        if !same_document {
            self.preview_scroll.vadjustment().set_value(0.0);
        }
        self.stack.set_visible_child_name("source");
        self.controls(true, !effective_read_only, previewable);
        self.save.set_tooltip_text(Some(text(Key::SaveBtn)));
        self.update_header();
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
                if !pango_chunked {
                    self.highlight_window(None);
                }
            }
        }
    }

    fn finish_nontext_render(&self, document: Document, page: &str) {
        self.bump_preview();
        self.applying.set(true);
        self.buffer.set_text("");
        self.buffer.set_modified(false);
        self.view.set_editable(false);
        self.applying.set(false);
        self.conflict.borrow_mut().take();
        self.banner.set_visible(false);
        self.view_mode.set(ViewMode::Source);
        *self.document.borrow_mut() = Some(document);
        self.controls(true, false, false);
        self.release_source_focus();
        self.update_header();
        self.mode_stack.set_visible_child_name(page);
        self.stack.set_visible_child_name("source");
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
        let base_dir = if self.is_remote_mode() {
            let ctx = self.remote_context.borrow();
            let rel = self.remote_rel_path.borrow();
            match (ctx.as_ref(), rel.as_deref()) {
                (Some(ctx), Some(rel_path)) => normalize_path(&ctx.cwd.join(rel_path))
                    .parent()
                    .map(Path::to_path_buf),
                (Some(ctx), None) => Some(normalize_path(&ctx.cwd)),
                _ => None,
            }
        } else {
            path.parent().map(Path::to_path_buf)
        };
        let content_width = f64::from(self.preview_scroll.width())
            .max(f64::from(self.widget.width()))
            .max(320.0);
        let probe_local_fs = !self.is_remote_mode();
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
                    markdown::prepare_markdown_auto_with_probe(
                        &source,
                        mmd,
                        options,
                        probe_local_fs,
                    )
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

    fn schedule_highlight(self: &Rc<Self>, delay_ms: u64, anchor_line: Option<usize>) {
        if let Some(old) = self.highlight_source.borrow_mut().take() {
            old.remove();
        }
        let source = glib::timeout_add_local_once(
            Duration::from_millis(delay_ms),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.highlight_source.borrow_mut().take();
                    this.highlight_window(anchor_line);
                }
            ),
        );
        *self.highlight_source.borrow_mut() = Some(source);
    }

    fn visible_line_window(&self, anchor_line: Option<usize>) -> (usize, usize) {
        let total_lines = self.buffer.line_count().max(1) as usize;
        let (vis_start, vis_end) = if let Some(anchor) = anchor_line {
            let clamped = anchor.min(total_lines.saturating_sub(1));
            (clamped, (clamped + 1).min(total_lines))
        } else {
            let rect = self.view.visible_rect();
            if rect.height() > 0 {
                let (top_iter, _) = self.view.line_at_y(rect.y());
                let (bot_iter, _) = self.view.line_at_y(rect.y() + rect.height());
                (
                    top_iter.line().max(0) as usize,
                    (bot_iter.line().max(0) as usize + 1).min(total_lines),
                )
            } else {
                let cursor_line = self
                    .buffer
                    .iter_at_offset(self.buffer.cursor_position())
                    .line()
                    .max(0) as usize;
                (cursor_line, (cursor_line + 1).min(total_lines))
            }
        };
        let start = vis_start.saturating_sub(HIGHLIGHT_BUFFER_LINES);
        let end = (vis_end + HIGHLIGHT_BUFFER_LINES).min(total_lines);
        (start, end.max(start + 1).min(total_lines))
    }

    fn highlight_window(self: &Rc<Self>, anchor_line: Option<usize>) {
        if self.stack.visible_child_name().as_deref() != Some("source")
            || self.view_mode.get() != ViewMode::Source
        {
            return;
        }
        let doc_info = self.document.borrow().as_ref().map(|doc| {
            let chunked = matches!(
                &doc.content,
                DocumentContent::Text(text) if has_pango_hazard_line(text)
            );
            (doc.path.clone(), chunked)
        });
        let Some((path, chunked)) = doc_info else {
            return;
        };
        if chunked {
            return;
        }
        let language = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_owned);
        let (win_start_line, win_end_line) = self.visible_line_window(anchor_line);
        let Some(win_start_iter) = self.buffer.iter_at_line(win_start_line as i32) else {
            return;
        };
        let win_end_iter = self
            .buffer
            .iter_at_line(win_end_line as i32)
            .unwrap_or_else(|| self.buffer.end_iter());
        let win_start_char = win_start_iter.offset().max(0) as usize;
        let win_end_char = win_end_iter.offset().max(win_start_iter.offset()) as usize;

        let cached_matches = self.cached_text_rev.get() == self.edit_version.get();
        let cached_snapshot = if cached_matches {
            self.cached_text.borrow().clone()
        } else {
            None
        };
        let char_count = self.buffer.char_count();
        let (source_arc, base_char_offset, scan_start_line, scan_end_line) =
            if let Some(arc) = cached_snapshot {
                (arc, 0usize, win_start_line, win_end_line)
            } else if char_count > HIGHLIGHT_EDIT_SLICE_CHAR_THRESHOLD {
                // Avoid copying a multi-hundred-KiB/multi-MB buffer on the GTK main thread while typing.
                let slice: String = self
                    .buffer
                    .text(&win_start_iter, &win_end_iter, true)
                    .into();
                (
                    Arc::new(slice),
                    win_start_char,
                    0usize,
                    win_end_line.saturating_sub(win_start_line),
                )
            } else {
                let full = Arc::new(self.value());
                *self.cached_text.borrow_mut() = Some(full.clone());
                self.cached_text_rev.set(self.edit_version.get());
                (full, 0usize, win_start_line, win_end_line)
            };

        let highlight_gen = self.highlight_gen.get().wrapping_add(1);
        self.highlight_gen.set(highlight_gen);
        let edit_ver = self.edit_version.get();
        glib::MainContext::default().spawn_local(glib::clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let spans = gio::spawn_blocking(move || {
                    anulus_core::document::syntax::spans_for_line_window(
                        language.as_deref(),
                        &source_arc,
                        scan_start_line,
                        scan_end_line,
                    )
                })
                .await
                .unwrap_or_default();
                if this.highlight_gen.get() != highlight_gen || this.edit_version.get() != edit_ver
                {
                    return;
                }
                let Some(start_iter) = this.buffer.iter_at_line(win_start_line as i32) else {
                    return;
                };
                let end_iter = this
                    .buffer
                    .iter_at_line(win_end_line as i32)
                    .unwrap_or_else(|| this.buffer.end_iter());
                for name in ["keyword", "string", "comment", "number", "heading"] {
                    this.buffer.remove_tag_by_name(name, &start_iter, &end_iter);
                }
                let max_offset = this.buffer.char_count().max(0) as usize;
                for (token, raw_start, raw_end) in spans {
                    let s = (base_char_offset + raw_start).max(win_start_char);
                    let e = (base_char_offset + raw_end)
                        .min(win_end_char)
                        .min(max_offset);
                    if s >= e {
                        continue;
                    }
                    let name = match token {
                        Token::Keyword => "keyword",
                        Token::String => "string",
                        Token::Comment => "comment",
                        Token::Number => "number",
                        Token::Heading => "heading",
                    };
                    this.buffer.apply_tag_by_name(
                        name,
                        &this.buffer.iter_at_offset(s as i32),
                        &this.buffer.iter_at_offset(e as i32),
                    );
                }
                #[cfg(test)]
                this.last_highlight_window
                    .set(Some((win_start_line, win_end_line)));
            }
        ));
    }

    pub fn apply_theme(&self) {
        let mode = crate::palette::ThemeMode::current();
        let syntax = mode.syntax();
        for (name, color) in [
            ("keyword", syntax.keyword),
            ("string", syntax.string),
            ("comment", syntax.comment),
            ("number", syntax.number),
            ("heading", syntax.heading),
        ] {
            if let Some(tag) = self.buffer.tag_table().lookup(name) {
                tag.set_foreground(Some(color));
            }
        }
        if let Some(tag) = self.buffer.tag_table().lookup("line-flash") {
            tag.set_background(Some(syntax.line_flash_bg));
        }
        let surface = self.surface.borrow().clone();
        if let Some(surface) = surface {
            surface.apply_theme_mode(mode);
        }
    }

    fn locate(self: &Rc<Self>, line: Option<usize>, col: Option<usize>) {
        if self
            .document
            .borrow()
            .as_ref()
            .is_none_or(|document| !document.is_text())
        {
            return;
        }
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
        self.highlight_window(Some(row as usize));
        let buffer = self.buffer.downgrade();
        glib::timeout_add_local_once(Duration::from_secs(2), move || {
            if let Some(buffer) = buffer.upgrade() {
                buffer.remove_tag_by_name("line-flash", &buffer.start_iter(), &buffer.end_iter());
            }
        });
    }

    fn poll_file(self: &Rc<Self>) {
        if self.is_remote_mode() {
            return;
        }
        let Some(document) = self.document.borrow().clone() else {
            return;
        };
        let DocumentContent::Text(original) = document.content else {
            return;
        };
        if self.watching.replace(true) {
            return;
        }
        let revision = self.revision.get();
        let expected_stamp = self.watched_stamp.get();
        let path = document.path;
        glib::MainContext::default().spawn_local(glib::clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let checked = gio::spawn_blocking(move || {
                    let stamp = read_file_stamp(&path);
                    if let Some(prev) = expected_stamp
                        && stamp.is_some()
                        && stamp == Some(prev)
                    {
                        return None;
                    }
                    let changed = read_text(&path).ok().filter(|current| *current != original);
                    Some((stamp, changed))
                })
                .await
                .unwrap_or(None);
                this.watching.set(false);
                if this.revision.get() != revision {
                    return;
                }
                if let Some((stamp, changed)) = checked {
                    this.watched_stamp.set(stamp);
                    if let Some(current) = changed {
                        this.file_changed(current);
                    }
                }
            }
        ));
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
            let DocumentContent::Text(original) = &mut document.content else {
                return;
            };
            *original = current;
            let cursor = self.buffer.cursor_position();
            self.render(document, keep_mode);
            self.buffer.place_cursor(
                &self
                    .buffer
                    .iter_at_offset(cursor.min(self.buffer.char_count())),
            );
        }
    }

    pub fn save(self: &Rc<Self>) {
        self.save_with_callback(|_| {});
    }

    pub fn save_with_callback(self: &Rc<Self>, done: impl FnOnce(bool) + 'static) {
        if self.is_remote_mode() {
            done(true);
            return;
        }
        let Some(Document {
            path,
            content: DocumentContent::Text(original),
            read_only,
            ..
        }) = self.document.borrow().clone()
        else {
            done(true);
            return;
        };
        if read_only || !self.buffer.is_modified() {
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
                move |_| write_if_current(&path, &original, &saved)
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
                            let new_stamp = this
                                .document
                                .borrow()
                                .as_ref()
                                .and_then(|doc| read_file_stamp(&doc.path));
                            if let Some(Document {
                                content: DocumentContent::Text(original),
                                stamp,
                                ..
                            }) = this.document.borrow_mut().as_mut()
                            {
                                original.clone_from(&saved);
                                *stamp = new_stamp;
                            }
                            this.watched_stamp.set(new_stamp);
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
        if let Some(window) = self.window.upgrade() {
            super::window::alert(&window, title, Some(detail));
        }
    }

    fn external_open(self: &Rc<Self>) {
        if self.is_remote_mode() {
            return;
        }
        let target = self
            .document
            .borrow()
            .as_ref()
            .map(|doc| (doc.path.clone(), doc.is_text()));
        let Some((path, is_text)) = target else {
            return;
        };
        if is_text {
            self.external_open_text(path);
        } else {
            self.launch_system_file(path);
        }
    }

    fn external_open_entry(self: &Rc<Self>, path: PathBuf) {
        self.worker.call(
            {
                let path = path.clone();
                move |state| {
                    read_document(&path, true)
                        .map(|doc| doc.is_text())
                        .map_err(|error| state.error(error))
                }
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(true) => this.external_open_text(path),
                    Ok(false) => this.launch_system_file(path),
                    Err(error) => this.error(Key::FileError, &error),
                }
            ),
        );
    }

    fn launch_system_file(self: &Rc<Self>, path: PathBuf) {
        let launcher = gtk4::FileLauncher::new(Some(&gio::File::for_path(path)));
        let parent_win = self
            .window
            .upgrade()
            .and_then(|w| w.root())
            .and_downcast::<gtk4::Window>();
        launcher.launch(
            parent_win.as_ref(),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if let Err(error) = result {
                        this.error(Key::OpenError, &error.to_string());
                    }
                }
            ),
        );
    }

    fn external_open_text(self: &Rc<Self>, path: PathBuf) {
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
                        Ok(false) => this.launch_system_file(path),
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
        self.show_entry_context_menu(&anchor, path, is_dir, None, 12.0, 12.0);
    }

    #[cfg(test)]
    pub fn test_open_remote_context_menu(self: &Rc<Self>, rel_path: String, is_dir: bool) {
        let anchor: gtk4::Widget = self.listing.clone().upcast();
        self.show_entry_context_menu(
            &anchor,
            PathBuf::from(&rel_path),
            is_dir,
            Some(rel_path),
            12.0,
            12.0,
        );
    }

    #[cfg(test)]
    pub fn test_is_remote_mode(&self) -> bool {
        self.is_remote_mode()
    }

    #[cfg(test)]
    pub fn test_remote_rel_path(&self) -> Option<String> {
        self.remote_rel_path.borrow().clone()
    }

    #[cfg(test)]
    pub fn test_remote_truncated_visible(&self) -> bool {
        self.remote_truncated_banner.is_revealed()
    }

    #[cfg(test)]
    pub fn test_save_visible(&self) -> bool {
        self.save.is_visible()
    }

    #[cfg(test)]
    pub fn test_external_visible(&self) -> bool {
        self.external.is_visible()
    }

    #[cfg(test)]
    pub fn test_list_button_visible(&self) -> bool {
        self.list_button.is_visible()
    }

    #[cfg(test)]
    pub fn test_header_subtitle(&self) -> String {
        self.header_title.subtitle().into()
    }

    #[cfg(test)]
    pub fn test_context_popover(&self) -> Option<gtk4::PopoverMenu> {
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
    pub fn test_tree_revision(&self) -> u64 {
        self.tree_revision.get()
    }

    #[cfg(test)]
    pub fn test_root_load_gen(&self) -> u64 {
        self.root_load_gen.get()
    }

    #[cfg(test)]
    pub fn test_map_path_to_remote_rel(&self, target: &Path) -> Option<String> {
        self.map_path_to_remote_rel(target)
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

    #[cfg(test)]
    pub fn test_is_read_only(&self) -> bool {
        self.document
            .borrow()
            .as_ref()
            .is_some_and(|doc| doc.read_only)
            && !self.view.is_editable()
    }

    #[cfg(test)]
    pub fn test_highlight_window(&self) -> Option<(usize, usize)> {
        self.last_highlight_window.get()
    }

    #[cfg(test)]
    pub fn test_file_stamp(&self) -> Option<(u64, Option<std::time::SystemTime>)> {
        self.watched_stamp
            .get()
            .map(|stamp| (stamp.len, stamp.modified))
    }

    #[cfg(test)]
    pub fn test_mode_stack_name(&self) -> Option<String> {
        self.mode_stack.visible_child_name().map(Into::into)
    }

    #[cfg(test)]
    pub fn test_poll_file(self: &Rc<Self>) {
        self.poll_file();
    }

    #[cfg(test)]
    pub fn test_listing(&self) -> &gtk4::Box {
        &self.listing
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.cancel_timers();
    }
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
    if (preview_kind(path).is_some() || is_image_path(path)) && line.is_none() {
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
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" => {
            "image-x-generic-symbolic"
        }
        "pdf" => "x-office-document-symbolic",
        "zip" | "gz" | "tar" | "7z" | "rar" => "package-x-generic-symbolic",
        "mp4" | "mkv" | "mov" | "webm" => "video-x-generic-symbolic",
        "mp3" | "wav" | "ogg" | "flac" => "audio-x-generic-symbolic",
        "rs" | "py" | "js" | "jsx" | "ts" | "tsx" | "sh" | "bash" | "zsh" | "c" | "h" | "cc"
        | "cpp" | "hpp" | "go" | "java" | "kt" | "swift" | "rb" | "lua" | "nix" | "css"
        | "scss" | "html" | "htm" | "xml" | "sql" | "toml" | "yaml" | "yml" | "json" | "jsonc"
        | "jsonl" | "ini" | "cfg" | "conf" | "env" | "lock" => "document-properties-symbolic",
        _ => "text-x-generic-symbolic",
    }
}

fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg"
            )
        })
}

fn file_format(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| text(Key::FileTypeLabel).to_owned())
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut amount = bytes as f64;
    let mut unit = 0;
    while amount >= 1024.0 && unit < UNITS.len() - 1 {
        amount /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{amount:.1} {}", UNITS[unit])
    }
}

fn centered_message(key: Key) -> adw::StatusPage {
    let icon = match key {
        Key::Loading => "document-open-recent-symbolic",
        _ => "folder-symbolic",
    };
    let page = ui::empty_state(icon, text(key), None);
    page.add_css_class("file-empty-message");
    page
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
                remote_rel_path: None,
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

fn remote_entry_to_view(entry: RemoteDirEntry) -> Entry {
    let is_dir = entry.kind == RemoteEntryKind::Directory;
    Entry {
        path: PathBuf::from(&entry.rel_path),
        name: entry.name,
        is_dir,
        remote_rel_path: Some(entry.rel_path),
    }
}

fn read_open_target(path: &Path, svg_preview: bool) -> io::Result<OpenTarget> {
    let path = path.canonicalize()?;
    let metadata = fs::metadata(&path)?;
    if metadata.is_dir() {
        fs::read_dir(&path)?;
        return Ok(OpenTarget::Directory(path));
    }
    if !metadata.is_file() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    read_document(&path, svg_preview).map(OpenTarget::Document)
}

fn read_document(path: &Path, svg_preview: bool) -> io::Result<Document> {
    let path = path.canonicalize()?;
    let meta = fs::metadata(&path)?;
    if !meta.is_file() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    // Open even oversized files to check permissions before offering a preview card.
    let file = fs::File::open(&path)?;
    let fmeta = file.metadata()?;
    let bytes = fmeta.len();
    let stamp = Some(FileStamp {
        len: bytes,
        modified: fmeta.modified().ok(),
    });
    let image = is_image_path(&path) && (!is_svg_path(&path) || svg_preview);
    let limit = if image { IMAGE_LIMIT } else { PREVIEW_LIMIT };
    let mut read_only = false;
    let content = if bytes > limit {
        DocumentContent::NonText {
            bytes,
            reason: NonTextReason::Large,
        }
    } else if image {
        DocumentContent::Image { bytes }
    } else {
        let mut data = Vec::new();
        (&file).take(PREVIEW_LIMIT + 1).read_to_end(&mut data)?;
        if data.len() as u64 > PREVIEW_LIMIT {
            DocumentContent::NonText {
                bytes: bytes.max(data.len() as u64),
                reason: NonTextReason::Large,
            }
        } else {
            read_only = data.len() as u64 > EDIT_LIMIT;
            match String::from_utf8(data) {
                Ok(value) if !value.contains('\0') => {
                    if has_pango_hazard_line(&value) {
                        read_only = true;
                    }
                    DocumentContent::Text(value)
                }
                _ => {
                    read_only = false;
                    DocumentContent::NonText {
                        bytes,
                        reason: NonTextReason::Binary,
                    }
                }
            }
        }
    };
    Ok(Document {
        path,
        content,
        read_only,
        stamp,
    })
}

fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

fn read_text(path: &Path) -> io::Result<String> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > PREVIEW_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            text(Key::LargeFile),
        ));
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(PREVIEW_LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > PREVIEW_LIMIT || text.contains('\0') {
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

#[cfg(test)]
mod anl_lnx_07_tests {
    use super::*;

    fn wait_for(mut ready: impl FnMut() -> bool, path: &Path) {
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(
                std::time::Instant::now() < deadline,
                "editor did not finish opening {}",
                path.display()
            );
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn collect_label_widths(widget: &gtk4::Widget, out: &mut Vec<(String, i32)>) {
        if let Ok(label) = widget.clone().downcast::<gtk4::Label>() {
            out.push((
                label.text().to_string(),
                label.measure(gtk4::Orientation::Horizontal, -1).0,
            ));
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            collect_label_widths(&next, out);
            child = next.next_sibling();
        }
    }

    fn assert_label_min_widths(root: &impl IsA<gtk4::Widget>, page: &str) {
        let mut widths = Vec::new();
        collect_label_widths(root.upcast_ref(), &mut widths);
        assert!(!widths.is_empty(), "{page} must contain labels");
        for (text, width) in widths {
            assert!(
                width <= 260,
                "{page} label {text:?} horizontal min width {width} exceeds 260px"
            );
        }
    }

    #[test]
    fn opens_native_file_previews_on_x11() {
        crate::tests::assert_isolated_xvfb_env();
        // This module cannot share the private GTK thread in tests.rs.
        const CHILD: &str = "ANULUS_FILE_PREVIEW_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    concat!(module_path!(), "::opens_native_file_previews_on_x11")
                        .split_once("::")
                        .unwrap()
                        .1,
                    "--nocapture",
                ])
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

        let _log_guard = crate::tests::GtkLogGuard::new();
        libadwaita::init().unwrap();
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let empty_dir = root.join("empty");
        fs::create_dir(&empty_dir).unwrap();
        let png = root.join("sample.PNG");
        let pixels =
            gtk4::gdk_pixbuf::Pixbuf::new(gtk4::gdk_pixbuf::Colorspace::Rgb, false, 8, 32, 16)
                .unwrap();
        pixels.fill(0x589cd8ff);
        pixels.savev(&png, "png", &[]).unwrap();
        let jpg = root.join("sample.jpg");
        pixels.savev(&jpg, "jpeg", &[]).unwrap();
        let bmp = root.join("sample.bmp");
        pixels.savev(&bmp, "bmp", &[]).unwrap();
        let broken = root.join("broken.png");
        fs::write(&broken, b"invalid image").unwrap();
        let binary = root.join("sample.bin");
        fs::write(&binary, b"\0\xff").unwrap();
        let nul = root.join("nul.txt");
        fs::write(&nul, b"text\0with a NUL").unwrap();
        let large = root.join("large.txt");
        fs::write(&large, vec![b'x'; PREVIEW_LIMIT as usize + 1]).unwrap();
        let large_image = root.join("large.png");
        fs::File::create(&large_image)
            .unwrap()
            .set_len(IMAGE_LIMIT + 1)
            .unwrap();
        let svg = root.join("sample.svg");
        let svg_source = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"16\">\n<rect width=\"32\" height=\"16\" fill=\"blue\"/>\n</svg>";
        fs::write(&svg, svg_source).unwrap();

        let window = adw::Window::new();
        window.set_default_size(300, 480);
        let editor = Editor::new(&Worker::new(), &window, &gtk4::ToggleButton::new());
        window.set_content(Some(&editor.widget));
        window.present();
        editor.initialize_root(root.clone());

        let open = |path: &Path, line, page: &str| {
            let was_open = editor.test_document_path().as_deref() == Some(path);
            editor.open(Location {
                path: path.to_owned(),
                line,
                col: None,
            });
            wait_for(
                || {
                    (editor.test_document_path().as_deref() == Some(path)
                        && (!was_open
                            || editor.mode_stack.visible_child_name().as_deref() == Some(page)))
                        || window.visible_dialog().is_some()
                },
                path,
            );
            assert!(
                window.visible_dialog().is_none(),
                "unexpected alert opening {}",
                path.display()
            );
            assert_eq!(
                editor.mode_stack.visible_child_name().as_deref(),
                Some(page),
                "{}",
                path.display()
            );
        };
        let check_controls = || {
            assert!(editor.list_button.is_visible());
            assert!(editor.reveal.is_visible());
            assert!(editor.external.is_visible());
            assert!(!editor.save.is_visible());
            assert!(!editor.mode_toggle.is_visible());
            assert!(!editor.is_dirty());
            assert_eq!(editor.value(), "");
            editor.poll_file();
            assert!(!editor.watching.get());
        };
        let gif = root.join("sample.gif");
        fs::write(&gif, b"GIF89a\x02\0\x01\0\xf0\0\0\0\0\xff\0\0\0!\xf9\x04\0\0\0\0\0,\0\0\0\0\x02\0\x01\0\0\x02\x02\x04\x0a\0;").unwrap();
        let webp = root.join("sample.webp");
        fs::write(&webp, b"RIFF\x1c\0\0\0WEBPVP8L\x0f\0\0\0\x2f\x01\0\0\0\x07\x10\xd1\xff\xfe\x07\x22\xa2\xff\x01\0").unwrap();
        for (path, dimensions) in [
            (&png, (32, 16)),
            (&jpg, (32, 16)),
            (&bmp, (32, 16)),
            (&gif, (2, 1)),
            (&webp, (2, 1)),
            (&svg, (32, 16)),
        ] {
            open(path, None, "image");
            check_controls();
            let frame = editor.image_page.first_child().unwrap();
            let picture = frame
                .first_child()
                .unwrap()
                .downcast::<gtk4::Picture>()
                .unwrap();
            let texture = picture.paintable().unwrap();
            assert_eq!(
                (texture.intrinsic_width(), texture.intrinsic_height()),
                dimensions
            );
            assert!(picture.can_shrink());
            assert_eq!(picture.content_fit(), gtk4::ContentFit::Contain);
            assert_label_min_widths(&editor.image_page, "image preview");
            let details = frame
                .last_child()
                .unwrap()
                .downcast::<gtk4::Label>()
                .unwrap();
            assert!(
                details
                    .text()
                    .contains(&format!("{} × {}", dimensions.0, dimensions.1))
            );
            assert!(
                details
                    .text()
                    .contains(&format_size(fs::metadata(path).unwrap().len()))
            );
            assert_eq!(
                editor.header_title.title(),
                path.file_name().unwrap().to_str().unwrap()
            );
            assert_eq!(editor.header_title.tooltip_text().as_deref(), path.to_str());
        }
        open(&svg, Some(1), "source");
        assert_eq!(editor.value(), svg_source);
        assert_eq!(editor.buffer.cursor_position(), 0);
        assert!(editor.save.is_visible());
        open(&svg, None, "image");
        let mut padded_svg = svg_source.to_owned();
        padded_svg.extend(std::iter::repeat_n(' ', PREVIEW_LIMIT as usize));
        let large_svg = root.join("large.svg");
        fs::write(&large_svg, padded_svg).unwrap();
        open(&large_svg, Some(1), "nontext");
        open(&large_svg, None, "image");
        editor.list_button.emit_clicked();
        assert_eq!(editor.stack.visible_child_name().as_deref(), Some("tree"));

        for (path, reason, message) in [
            (
                &broken,
                NonTextReason::BrokenImage,
                Key::FileImageErrorMessage,
            ),
            (&binary, NonTextReason::Binary, Key::FileBinaryMessage),
            (&nul, NonTextReason::Binary, Key::FileBinaryMessage),
            (&large, NonTextReason::Large, Key::FileLargeMessage),
            (&large_image, NonTextReason::Large, Key::FileLargeMessage),
        ] {
            open(path, None, "nontext");
            check_controls();
            assert!(
                matches!(editor.document.borrow().as_ref().unwrap().content, DocumentContent::NonText { reason: actual, .. } if actual == reason)
            );
            let clamp = editor.nontext_page.first_child().unwrap();
            assert_label_min_widths(&editor.nontext_page, "nontext card");
            let card = clamp.first_child().unwrap();
            let mut child = card.first_child();
            let labels: Vec<_> = std::iter::from_fn(|| {
                let widget = child.take()?;
                child = widget.next_sibling();
                Some(widget)
            })
            .filter_map(|widget| {
                widget
                    .downcast::<gtk4::Label>()
                    .ok()
                    .map(|label| label.text())
            })
            .collect();
            assert!(labels.iter().any(|label| label == text(message)));
            assert!(
                labels
                    .iter()
                    .any(|label| label == path.file_name().unwrap().to_str().unwrap())
            );
            assert!(
                labels
                    .iter()
                    .any(|label| label.contains(&format_size(fs::metadata(path).unwrap().len())))
            );
            let actions = card.last_child().unwrap();
            let external = actions
                .first_child()
                .unwrap()
                .downcast::<gtk4::Button>()
                .unwrap();
            let reveal = actions
                .last_child()
                .unwrap()
                .downcast::<gtk4::Button>()
                .unwrap();
            assert_eq!(external.label().as_deref(), Some(text(Key::ExternalBtn)));
            assert_eq!(
                reveal.label().as_deref(),
                Some(text(Key::FileMenuRevealInFiles))
            );
            editor.locate(Some(1), None);
            editor.save_with_callback(|ok| assert!(ok));
        }
        let listing_has = |expected: &str| {
            let mut labels = Vec::new();
            collect_label_widths(editor.listing.upcast_ref(), &mut labels);
            labels.iter().any(|(label, _)| label == expected)
        };
        let missing = root.join("missing.txt");
        editor.open(Location {
            path: missing.clone(),
            line: None,
            col: None,
        });
        wait_for(|| window.visible_dialog().is_some(), &missing);
        let dialog = window
            .visible_dialog()
            .unwrap()
            .downcast::<adw::AlertDialog>()
            .unwrap();
        assert_eq!(dialog.heading().as_deref(), Some(text(Key::GenericError)));
        assert_eq!(dialog.body().as_str(), text(Key::FileError));
        assert_label_min_widths(&dialog, "file error alert");
        dialog.force_close();
        wait_for(|| window.visible_dialog().is_none(), &missing);
        assert_label_min_widths(&editor.listing, "file tree");

        let note = root.join("note.txt");
        fs::write(&note, "original\n").unwrap();
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        for dir in [&empty_dir, &root] {
            editor.open(Location {
                path: dir.clone(),
                line: None,
                col: None,
            });
            let expected_listing = if dir == &empty_dir {
                text(Key::FileEmpty).to_owned()
            } else {
                "sample.PNG".to_owned()
            };
            wait_for(
                || {
                    editor.stack.visible_child_name().as_deref() == Some("tree")
                        && editor.reveal_target() == Some((dir.clone(), true))
                        && listing_has(&expected_listing)
                },
                dir,
            );
            assert!(
                window.visible_dialog().is_none(),
                "unexpected alert opening directory {}",
                dir.display()
            );
            assert_eq!(editor.stack.visible_child_name().as_deref(), Some("tree"));
            assert_eq!(editor.reveal_target(), Some((dir.clone(), true)));
            assert_eq!(
                editor.test_root_path_text(),
                abbreviate_home_path(dir, &home)
            );
            assert_label_min_widths(&editor.listing, "file tree");
            if dir == &empty_dir {
                assert_label_min_widths(&editor.listing, "empty state");
            } else {
                assert!(listing_has("empty"));
                assert!(listing_has("note.txt"));
            }
        }

        editor.open(Location {
            path: note.clone(),
            line: None,
            col: None,
        });
        wait_for(
            || {
                editor.test_document_path().as_deref() == Some(note.as_path())
                    && editor.stack.visible_child_name().as_deref() == Some("source")
            },
            &note,
        );
        assert!(window.visible_dialog().is_none());
        editor.test_set_buffer_text("dirty draft\n");
        assert!(editor.is_dirty());

        editor.open(Location {
            path: empty_dir.clone(),
            line: None,
            col: None,
        });
        wait_for(|| window.visible_dialog().is_some(), &empty_dir);
        let discard = window
            .visible_dialog()
            .unwrap()
            .downcast::<adw::AlertDialog>()
            .unwrap();
        assert_eq!(discard.heading().as_deref(), Some(text(Key::DiscardTitle)));
        discard.emit_by_name::<()>("response", &[&"cancel"]);
        discard.force_close();
        wait_for(|| window.visible_dialog().is_none(), &empty_dir);
        assert_eq!(editor.test_value(), "dirty draft\n");
        assert!(editor.is_dirty());
        assert_eq!(editor.test_document_path().as_deref(), Some(note.as_path()));
        assert_eq!(editor.stack.visible_child_name().as_deref(), Some("source"));
        assert_eq!(editor.reveal_target(), Some((note.clone(), false)));
        assert_eq!(
            editor.test_root_path_text(),
            abbreviate_home_path(&root, &home)
        );

        editor.open(Location {
            path: empty_dir.clone(),
            line: None,
            col: None,
        });
        wait_for(|| window.visible_dialog().is_some(), &empty_dir);
        let discard = window
            .visible_dialog()
            .unwrap()
            .downcast::<adw::AlertDialog>()
            .unwrap();
        assert_eq!(discard.heading().as_deref(), Some(text(Key::DiscardTitle)));
        discard.emit_by_name_with_details::<()>(
            "response",
            glib::Quark::from_str("accept"),
            &[&"accept"],
        );
        discard.force_close();
        wait_for(
            || {
                window.visible_dialog().is_none()
                    && editor.stack.visible_child_name().as_deref() == Some("tree")
                    && editor.reveal_target() == Some((empty_dir.clone(), true))
                    && listing_has(text(Key::FileEmpty))
            },
            &empty_dir,
        );
        assert!(!editor.is_dirty());
        assert_eq!(
            editor.test_root_path_text(),
            abbreviate_home_path(&empty_dir, &home)
        );
        window.close();
    }

    #[test]
    fn recognizes_supported_image_extensions_without_case_sensitivity() {
        for extension in ["png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "svg"] {
            assert!(is_image_path(&Path::new("image").with_extension(extension)));
            assert!(is_image_path(
                &Path::new("IMAGE").with_extension(extension.to_ascii_uppercase())
            ));
        }
        assert!(!is_image_path(Path::new("document.pdf")));
    }

    #[test]
    fn formats_file_sizes_with_readable_units() {
        assert_eq!(format_size(17), "17 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_size(1024 * 1024 * 1024), "1.0 GB");
    }

    #[test]
    fn chooses_image_and_source_modes_for_svg_locations() {
        let svg = Path::new("diagram.svg");
        assert_eq!(initial_view_mode(svg, None), ViewMode::Preview);
        assert_eq!(initial_view_mode(svg, Some(1)), ViewMode::Source);
    }

    #[test]
    fn recognizes_common_non_text_file_icons() {
        assert_eq!(
            file_icon_name(Path::new("image.png"), false),
            "image-x-generic-symbolic"
        );
        assert_eq!(
            file_icon_name(Path::new("document.pdf"), false),
            "x-office-document-symbolic"
        );
        assert_eq!(
            file_icon_name(Path::new("archive.zip"), false),
            "package-x-generic-symbolic"
        );
        assert_eq!(
            file_icon_name(Path::new("movie.mp4"), false),
            "video-x-generic-symbolic"
        );
    }
}
