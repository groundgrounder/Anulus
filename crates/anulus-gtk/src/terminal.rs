use crate::{
    i18n::{Key, text},
    worker::Worker,
};
use gtk4::{gdk, gio, prelude::*};
use portable_pty::PtySize;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::Duration,
};
use vte4::prelude::*;

pub const PATH_PATTERN: &str = r#"(?<![\p{L}\p{N}_./])(?:file://[^\s<>"'\x00-\x1f]+|(?:~/|/|\./|\.\./)?(?:[\p{L}\p{N}_~.+@%=-]+/)*[\p{L}\p{N}_+-]+(?:\.[\p{L}\p{N}_+-]+)+(?::[1-9][0-9]*(?::[1-9][0-9]*)?)?|(?:~/|/|\./|\.\./|[\p{L}\p{N}_~.+@%=-]+/)(?:[\p{L}\p{N}_~.+@%=-]+/)*[\p{L}\p{N}_+-]+(?::[1-9][0-9]*(?::[1-9][0-9]*)?)?|[\p{L}\p{N}_+-]+:[1-9][0-9]*(?::[1-9][0-9]*)?)(?![\p{L}\p{N}_/])"#;

#[derive(Debug, Eq, PartialEq)]
pub struct Location {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub col: Option<usize>,
}

pub fn location(value: &str, cwd: &Path, home: &Path) -> Option<Location> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let (value, anchor) = value
        .split_once("#L")
        .map_or((value, None), |(file, line)| {
            (file, line.parse::<usize>().ok().filter(|line| *line > 0))
        });
    let path = if let Some(uri) = value.strip_prefix("file://") {
        let uri = if uri.starts_with('/') {
            uri
        } else {
            uri.strip_prefix("localhost")?
                .strip_prefix('/')
                .map(|_| &uri["localhost".len()..])?
        };
        glib::uri_unescape_string(uri, None::<&str>)?.to_string()
    } else {
        if value.contains("://") {
            return None;
        }
        value.to_owned()
    };
    let split_number = |value: &str| {
        value.rsplit_once(':').and_then(|(body, digits)| {
            digits
                .parse::<usize>()
                .ok()
                .filter(|number| *number > 0)
                .map(|number| (body.len(), number))
        })
    };
    let (path, line, col) = match (anchor, split_number(&path)) {
        (Some(line), _) => (path.as_str(), Some(line), None),
        (None, Some((end, number))) => {
            let body = &path[..end];
            if let Some((end, line)) = split_number(body) {
                (&body[..end], Some(line), Some(number))
            } else {
                (body, Some(number), None)
            }
        }
        (None, None) => (path.as_str(), None, None),
    };
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    let path = if let Some(relative) = path.strip_prefix("~/") {
        home.join(relative.trim_start_matches('/'))
    } else {
        cwd.join(path)
    };
    Some(Location { path, line, col })
}

pub fn quoted_files<'a>(paths: impl IntoIterator<Item = &'a Path>) -> String {
    paths
        .into_iter()
        .filter_map(|path| {
            let name = path.to_str()?;
            (!name.chars().any(char::is_control)).then(|| shell_words::quote(name).into_owned())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// GTK's named libadwaita palette is still available through the style context.
#[allow(deprecated)]
fn css_color(terminal: &vte4::Terminal, name: &str) -> Option<gdk::RGBA> {
    terminal.style_context().lookup_color(name)
}

fn rgb(value: u32) -> gdk::RGBA {
    let channel = |shift: u32| ((value >> shift) & 255) as f32 / 255.0;
    gdk::RGBA::new(channel(16), channel(8), channel(0), 1.0)
}

pub fn contrast(a: gdk::RGBA, b: gdk::RGBA) -> f32 {
    let light = |sample: gdk::RGBA| {
        let linear = |value: f32| {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(sample.red())
            + 0.7152 * linear(sample.green())
            + 0.0722 * linear(sample.blue())
    };
    let a = light(a);
    let b = light(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn accessible(mut color: gdk::RGBA, bg: gdk::RGBA, toward: gdk::RGBA) -> gdk::RGBA {
    let next = |from, to| from * 0.82 + to * 0.18;
    for _ in 0..40 {
        if contrast(color, bg) >= 4.5 {
            return color;
        }
        color = gdk::RGBA::new(
            next(color.red(), toward.red()),
            next(color.green(), toward.green()),
            next(color.blue(), toward.blue()),
            1.0,
        );
    }
    toward
}

pub fn palette(bg: gdk::RGBA, theme_fg: gdk::RGBA) -> (gdk::RGBA, [gdk::RGBA; 16]) {
    let white = rgb(0xffffff);
    let black = rgb(0x000000);
    let extreme = if contrast(white, bg) > contrast(black, bg) {
        white
    } else {
        black
    };
    let fg = accessible(theme_fg, bg, extreme);
    let palette = [
        0x555961, 0xbc3a45, 0x267349, 0x8b5b13, 0x285fbb, 0x874596, 0x16737d, 0xb7bac1, 0x767b86,
        0xe36572, 0x4ea66d, 0xb98737, 0x5789de, 0xaf74c5, 0x4aa2a9, 0xe8eaef,
    ]
    .map(|color| accessible(rgb(color), bg, extreme));
    (fg, palette)
}

pub fn style(terminal: &vte4::Terminal) {
    let dark = libadwaita::StyleManager::default().is_dark();
    let bg = css_color(terminal, "view_bg_color")
        .unwrap_or_else(|| rgb(if dark { 0x1e1e1e } else { 0xffffff }));
    let text_color = css_color(terminal, "view_fg_color")
        .unwrap_or_else(|| rgb(if dark { 0xffffff } else { 0x252528 }));
    let (fg, colors) = palette(bg, text_color);
    let colors = colors.iter().collect::<Vec<_>>();
    terminal.set_colors(Some(&fg), Some(&bg), &colors);
    terminal.set_color_cursor(Some(&fg));
    terminal.set_color_cursor_foreground(Some(&bg));
}

pub fn create(
    worker: &Worker,
    session: &str,
    on_path: impl Fn(&str) -> bool + 'static,
) -> vte4::Terminal {
    let terminal = vte4::Terminal::new();
    terminal.set_hexpand(true);
    terminal.set_vexpand(true);
    terminal.set_allow_hyperlink(true);
    terminal.set_scrollback_lines(12_000);
    terminal.set_font(Some(&pango::FontDescription::from_string("Monospace 11")));
    terminal.set_mouse_autohide(true);
    // PCRE2_MULTILINE is required for VTE match regexes.
    if let Ok(regex) = vte4::Regex::for_match(PATH_PATTERN, 0x400) {
        let tag = terminal.match_add_regex(&regex, 0);
        terminal.match_set_cursor_name(tag, "pointer");
    }
    style(&terminal);
    terminal.connect_map(style);
    terminal.connect_commit({
        let worker = worker.clone();
        let session = session.to_owned();
        move |_, data, _| {
            let data = data.as_bytes().to_vec();
            let session = session.clone();
            worker.post(move |state| {
                if let Some(host) = &state.host {
                    let _ = host.write_user(&session, &data);
                }
            });
        }
    });
    bind_size(&terminal, worker, session);
    bind_input(&terminal, on_path);
    terminal
}

fn bind_size(terminal: &vte4::Terminal, worker: &Worker, session: &str) {
    let terminal = terminal.downgrade();
    let worker = worker.clone();
    let session = session.to_owned();
    let mut previous = (0, 0, 0, 0);
    glib::timeout_add_local(Duration::from_millis(75), move || {
        let Some(terminal) = terminal.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if terminal.is_mapped() && terminal.is_input_enabled() {
            let next = (
                terminal.row_count(),
                terminal.column_count(),
                terminal.width(),
                terminal.height(),
            );
            if next != previous && next.0 > 0 && next.1 > 0 {
                previous = next;
                let size = PtySize {
                    rows: u16::try_from(next.0).unwrap_or(u16::MAX),
                    cols: u16::try_from(next.1).unwrap_or(u16::MAX),
                    pixel_width: u16::try_from(next.2).unwrap_or_default(),
                    pixel_height: u16::try_from(next.3).unwrap_or_default(),
                };
                let session = session.clone();
                worker.post(move |state| {
                    if let Some(host) = &state.host {
                        let _ = host.resize(&session, size);
                    }
                });
            }
        }
        glib::ControlFlow::Continue
    });
}

fn paste(terminal: &vte4::Terminal) {
    terminal
        .clipboard()
        .read_text_async(gio::Cancellable::NONE, {
            let terminal = terminal.downgrade();
            move |result| {
                if let (Some(terminal), Ok(Some(value))) = (terminal.upgrade(), result) {
                    let cleaned: String = value
                        .chars()
                        .filter(|ch| !ch.is_control() || *ch == '\t' || *ch == '\n')
                        .collect();
                    terminal.paste_text(&cleaned);
                }
            }
        });
}

fn bind_input(terminal: &vte4::Terminal, on_path: impl Fn(&str) -> bool + 'static) {
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let terminal = terminal.downgrade();
        move |_, key, _, modifiers| {
            let Some(terminal) = terminal.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if !modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            use gdk::Key as GdkKey;
            match (key, modifiers.contains(gdk::ModifierType::SHIFT_MASK)) {
                (GdkKey::C | GdkKey::c, true) => terminal.copy_clipboard_format(vte4::Format::Text),
                (GdkKey::V | GdkKey::v, true) => paste(&terminal),
                (GdkKey::equal | GdkKey::plus, _) => {
                    terminal.set_font_scale((terminal.font_scale() + 0.1).min(2.5))
                }
                (GdkKey::minus, _) => {
                    terminal.set_font_scale((terminal.font_scale() - 0.1).max(0.6))
                }
                (GdkKey::_0, _) => terminal.set_font_scale(1.0),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    });
    terminal.add_controller(keys);

    let click = gtk4::GestureClick::new();
    click.set_button(1);
    click.set_propagation_phase(gtk4::PropagationPhase::Capture);
    click.connect_pressed(move |gesture, count, x, y| {
        if count == 1
            && let Some(terminal) = gesture.widget().and_downcast::<vte4::Terminal>()
        {
            let path = terminal
                .check_hyperlink_at(x, y)
                .or_else(|| terminal.check_match_at(x, y).0);
            if path.is_some_and(|path| on_path(&path)) {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
            }
        }
    });
    terminal.add_controller(click);

    let menu = gtk4::Popover::new();
    let menu_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let copy = gtk4::Button::with_label(text(Key::CopyMenu));
    let paste_button = gtk4::Button::with_label(text(Key::PasteMenu));
    for button in [&copy, &paste_button] {
        button.add_css_class("flat");
        menu_box.append(button);
    }
    menu.set_child(Some(&menu_box));
    menu.set_has_arrow(false);
    menu.connect_closed(|menu| {
        if menu.parent().is_some() {
            menu.unparent();
        }
    });
    copy.connect_clicked({
        let terminal = terminal.downgrade();
        let menu = menu.downgrade();
        move |_| {
            if let Some(terminal) = terminal.upgrade() {
                terminal.copy_clipboard_format(vte4::Format::Text);
            }
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
        }
    });
    paste_button.connect_clicked({
        let terminal = terminal.downgrade();
        let menu = menu.downgrade();
        move |_| {
            if let Some(terminal) = terminal.upgrade() {
                paste(&terminal);
            }
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
        }
    });
    let context = gtk4::GestureClick::new();
    context.set_button(3);
    context.set_propagation_phase(gtk4::PropagationPhase::Capture);
    context.connect_pressed(move |gesture, _, x, y| {
        if menu.parent().is_none()
            && let Some(widget) = gesture.widget()
        {
            menu.set_parent(&widget);
        }
        menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        gesture.set_state(gtk4::EventSequenceState::Claimed);
        menu.popup();
    });
    terminal.add_controller(context);
    let drop = gtk4::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    drop.connect_drop(|controller, value, _, _| {
        let (Ok(files), Some(terminal)) = (
            value.get::<gdk::FileList>(),
            controller.widget().and_downcast::<vte4::Terminal>(),
        ) else {
            return false;
        };
        paste_files(&terminal, &files)
    });
    terminal.add_controller(drop);
}

pub fn paste_files(terminal: &vte4::Terminal, files: &gdk::FileList) -> bool {
    let paths = files
        .files()
        .iter()
        .filter_map(gio::File::path)
        .collect::<Vec<_>>();
    let input = quoted_files(paths.iter().map(PathBuf::as_path));
    if input.is_empty() {
        return false;
    }
    terminal.paste_text(&input);
    true
}

pub fn feed(terminal: &vte4::Terminal, tail: Vec<u8>, output: Receiver<Vec<u8>>) {
    terminal.feed(&tail);
    let terminal = terminal.downgrade();
    glib::timeout_add_local(Duration::from_millis(18), move || {
        let Some(terminal) = terminal.upgrade() else {
            return glib::ControlFlow::Break;
        };
        for _ in 0..64 {
            match output.try_recv() {
                Ok(bytes) => terminal.feed(&bytes),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return glib::ControlFlow::Break;
                }
            }
        }
        glib::ControlFlow::Continue
    });
}
