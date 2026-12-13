use crate::{
    i18n::{Key, text},
    syntax::{self, Token},
    terminal::Location,
    worker::{Outcome, Worker, problem},
};
use gtk4::{gdk, gio, prelude::*};
use libadwaita::prelude::*;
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
    pub widget: gtk4::Box,
    worker: Worker,
    window: gtk4::Widget,
    stack: gtk4::Stack,
    listing: gtk4::Box,
    title: gtk4::Label,
    filename: gtk4::Label,
    list_button: gtk4::Button,
    external: gtk4::Button,
    save: gtk4::Button,
    buffer: gtk4::TextBuffer,
    view: gtk4::TextView,
    banner: gtk4::Box,
    conflict: RefCell<Option<String>>,
    document: RefCell<Option<Document>>,
    root: RefCell<Option<PathBuf>>,
    revision: Cell<u64>,
    tree_revision: Cell<u64>,
    watching: Cell<bool>,
    applying: Cell<bool>,
}

impl Editor {
    pub fn new(worker: &Worker, window: &impl IsA<gtk4::Widget>) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("files-pane");
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        head.add_css_class("pane-heading");
        let title = gtk4::Label::new(Some(text(Key::FilesTitle)));
        title.add_css_class("heading");
        title.set_hexpand(true);
        title.set_xalign(0.0);
        title.set_ellipsize(pango::EllipsizeMode::Middle);
        let list_button = super::window::icon_button("go-previous-symbolic", Key::BackBtn);
        let external = super::window::icon_button("document-open-symbolic", Key::ExternalBtn);
        let save = super::window::icon_button("document-save-symbolic", Key::SaveBtn);
        head.append(&list_button);
        head.append(&title);
        head.append(&save);
        head.append(&external);
        widget.append(&head);

        let stack = gtk4::Stack::new();
        stack.set_vexpand(true);
        let listing = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        listing.add_css_class("file-list");
        let browser = super::window::scroll(&listing);
        stack.add_named(&browser, Some("tree"));

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let filename = gtk4::Label::new(None);
        filename.set_xalign(0.0);
        filename.set_ellipsize(pango::EllipsizeMode::Middle);
        filename.add_css_class("file-path");
        page.append(&filename);
        let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        banner.add_css_class("notice");
        let explanation = gtk4::Label::new(Some(text(Key::ConflictMessage)));
        explanation.set_wrap(true);
        explanation.set_xalign(0.0);
        banner.append(&explanation);
        let decisions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let reload = gtk4::Button::with_label(text(Key::ReloadBtn));
        let keep = gtk4::Button::with_label(text(Key::KeepBtn));
        decisions.append(&reload);
        decisions.append(&keep);
        banner.append(&decisions);
        banner.set_visible(false);
        page.append(&banner);

        let view = gtk4::TextView::new();
        view.set_monospace(true);
        view.set_top_margin(12);
        view.set_bottom_margin(12);
        view.set_left_margin(12);
        view.set_right_margin(12);
        view.set_wrap_mode(gtk4::WrapMode::WordChar);
        view.add_css_class("source-view");
        let buffer = view.buffer();
        for (tag, weight) in [
            ("keyword", 700),
            ("string", 400),
            ("comment", 400),
            ("number", 400),
            ("heading", 700),
            ("line-flash", 400),
        ] {
            buffer
                .tag_table()
                .add(&gtk4::TextTag::builder().name(tag).weight(weight).build());
        }
        let source = super::window::scroll(&view);
        page.append(&source);
        stack.add_named(&page, Some("source"));
        widget.append(&stack);
        let editor = Rc::new(Self {
            widget,
            worker: worker.clone(),
            window: window.clone().upcast(),
            stack,
            listing,
            title,
            filename,
            list_button,
            external,
            save,
            buffer,
            view,
            banner,
            conflict: RefCell::new(None),
            document: RefCell::new(None),
            root: RefCell::new(None),
            revision: Cell::new(0),
            tree_revision: Cell::new(0),
            watching: Cell::new(false),
            applying: Cell::new(false),
        });
        editor.controls(false);
        editor
            .listing
            .append(&super::window::message(Key::SelectFile));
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
                    this.load(Location {
                        path,
                        line: None,
                        col: None,
                    });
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
        self.buffer.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if !this.applying.get() {
                    this.save.set_sensitive(true);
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
        glib::timeout_add_local(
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

    fn controls(&self, source: bool) {
        self.list_button.set_visible(source);
        self.external.set_visible(source);
        self.save.set_visible(source);
        self.save.set_sensitive(false);
    }

    fn bump(&self) -> u64 {
        let value = self.revision.get() + 1;
        self.revision.set(value);
        value
    }

    fn show_tree(&self) {
        self.bump();
        self.controls(false);
        self.document.borrow_mut().take();
        self.buffer.set_modified(false);
        self.banner.set_visible(false);
        self.conflict.borrow_mut().take();
        self.stack.set_visible_child_name("tree");
        self.title.set_text(text(Key::FilesTitle));
    }

    fn browse(self: &Rc<Self>, dir: PathBuf) {
        self.show_tree();
        self.tree_revision.set(self.tree_revision.get() + 1);
        self.load_directory(dir, &self.listing);
    }

    fn load_directory(self: &Rc<Self>, dir: PathBuf, target: &gtk4::Box) {
        super::window::clear(target);
        target.append(&super::window::message(Key::Loading));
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
                    super::window::clear(&target);
                    match result {
                        Ok(entries) => {
                            if entries.is_empty() {
                                target.append(&super::window::message(Key::FileEmpty));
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
        let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 9);
        let icon = gtk4::Image::from_icon_name(if entry.is_dir {
            "folder-symbolic"
        } else {
            "text-x-generic-symbolic"
        });
        icon.add_css_class("dim-label");
        content.append(&icon);
        let label = gtk4::Label::new(Some(&entry.name));
        label.set_ellipsize(pango::EllipsizeMode::Middle);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        content.append(&label);

        if entry.is_dir {
            let branch = gtk4::Expander::new(None);
            branch.add_css_class("folder-entry");
            branch.set_label_widget(Some(&content));
            let children = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            children.set_margin_start(18);
            branch.set_child(Some(&children));
            branch.connect_expanded_notify(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |branch| {
                    if branch.is_expanded() {
                        this.load_directory(entry.path.clone(), &children);
                    }
                }
            ));
            target.append(&branch);
        } else {
            let row = gtk4::Button::new();
            row.add_css_class("flat");
            row.set_child(Some(&content));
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

    pub fn open(self: &Rc<Self>, location: Location) {
        let normalized = normalize_path(&location.path);
        if self
            .document
            .borrow()
            .as_ref()
            .is_some_and(|doc| doc.path == normalized)
        {
            self.locate(location.line, location.col);
            return;
        }
        self.confirm_discard(move |this| this.load(location));
    }

    fn load(self: &Rc<Self>, location: Location) {
        let revision = self.bump();
        self.worker.call(
            {
                let path = location.path.clone();
                move |_| -> Outcome<Document> {
                    let path = path.canonicalize().map_err(problem)?;
                    let original = read_text(&path).map_err(problem)?;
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
                    match result {
                        Ok(document) => {
                            this.render(document);
                            this.locate(location.line, location.col);
                        }
                        Err(error) => this.error(Key::FileError, &error),
                    }
                }
            ),
        );
    }

    fn render(&self, document: Document) {
        self.applying.set(true);
        self.buffer.set_text(&document.original);
        self.buffer.set_modified(false);
        self.applying.set(false);
        self.conflict.borrow_mut().take();
        self.banner.set_visible(false);
        let display = self.root.borrow();
        let relative = display
            .as_ref()
            .and_then(|root| document.path.strip_prefix(root).ok());
        self.filename
            .set_text(&relative.unwrap_or(&document.path).display().to_string());
        *self.document.borrow_mut() = Some(document);
        self.stack.set_visible_child_name("source");
        self.controls(true);
        self.highlight();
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
        let dark = libadwaita::StyleManager::default().is_dark();
        for (name, light, dark_color) in [
            ("keyword", "#673b9c", "#cda8f5"),
            ("string", "#246e4e", "#8ed8af"),
            ("comment", "#58616d", "#aab5c2"),
            ("number", "#884013", "#efb383"),
            ("heading", "#245da0", "#98bcf3"),
        ] {
            if let Some(tag) = self.buffer.tag_table().lookup(name) {
                tag.set_foreground(Some(if dark { dark_color } else { light }));
            }
        }
        if let Some(tag) = self.buffer.tag_table().lookup("line-flash") {
            tag.set_background(Some(if dark { "#384c65" } else { "#d8e9ff" }));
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

    fn file_changed(&self, current: String) {
        if self.buffer.is_modified() {
            *self.conflict.borrow_mut() = Some(current);
            self.banner.set_visible(true);
            return;
        }
        let document = self.document.borrow().clone();
        if let Some(mut document) = document {
            document.original = current;
            let cursor = self.buffer.cursor_position();
            self.render(document);
            self.buffer.place_cursor(
                &self
                    .buffer
                    .iter_at_offset(cursor.min(self.buffer.char_count())),
            );
        }
    }

    fn save(self: &Rc<Self>) {
        let Some(document) = self.document.borrow().clone() else {
            return;
        };
        if !self.buffer.is_modified() {
            return;
        }
        let saved = self.value();
        let revision = self.bump();
        self.save.set_sensitive(false);
        self.worker.call(
            {
                let saved = saved.clone();
                move |_| write_if_current(&document.path, &document.original, &saved)
            },
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.revision.get() != revision {
                        return;
                    }
                    match result {
                        Ok(None) => {
                            if let Some(document) = this.document.borrow_mut().as_mut() {
                                document.original.clone_from(&saved);
                            }
                            this.conflict.borrow_mut().take();
                            this.banner.set_visible(false);
                            this.buffer.set_modified(this.value() != saved);
                            this.save.set_tooltip_text(Some(text(Key::SavedMessage)));
                        }
                        Ok(Some(actual)) => this.file_changed(actual),
                        Err(error) => this.error(Key::SaveError, &error.to_string()),
                    }
                    this.save.set_sensitive(this.buffer.is_modified());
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
        let path = document.path;
        self.worker.call(
            {
                let path = path.clone();
                move |state| {
                    let command = state.host()?.runtime_settings().external_editor;
                    launch_external(command.as_deref(), &path).map_err(problem)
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
    let mut child = std::process::Command::new(program)
        .args(args)
        .arg(path)
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(true)
}
