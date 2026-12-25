use super::{install_vertical_scroll_passthrough, parser::CodeBlockData, theme::MarkdownPalette};
use crate::{
    i18n::{Key, text},
    syntax::{self, Token},
};
use gtk4::{gdk, glib, prelude::*};
use std::{cell::RefCell, fmt::Write, rc::Rc, time::Duration};

pub struct CodeBlockCard {
    pub widget: gtk4::Box,
    code_label: gtk4::Label,
    code: String,
    spans: Vec<(Token, usize, usize)>,
}

impl CodeBlockCard {
    pub fn new(data: &CodeBlockData, dark: bool) -> Self {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("markdown-code-card");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        header.add_css_class("markdown-code-header");
        let lang_display = data
            .language
            .as_deref()
            .map(str::trim)
            .filter(|lang| !lang.is_empty())
            .map(str::to_ascii_uppercase)
            .unwrap_or_else(|| text(Key::CodePlainLabel).to_owned());
        let lang_label = gtk4::Label::new(Some(&lang_display));
        lang_label.add_css_class("markdown-code-lang");
        lang_label.set_xalign(0.0);
        lang_label.set_hexpand(true);
        header.append(&lang_label);

        let copy_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        copy_btn.add_css_class("flat");
        copy_btn.add_css_class("markdown-code-copy-btn");
        copy_btn.set_tooltip_text(Some(text(Key::CopyCodeBtn)));
        copy_btn.update_property(&[gtk4::accessible::Property::Label(text(Key::CopyCodeBtn))]);
        let code_for_copy = data.code.clone();
        let reset_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        {
            let reset_source = reset_source.clone();
            copy_btn.connect_clicked(move |button| {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&code_for_copy);
                }
                button.add_css_class("copied");
                button.set_icon_name("object-select-symbolic");
                button.set_tooltip_text(Some(text(Key::CopiedMessage)));
                if let Some(old) = reset_source.borrow_mut().take() {
                    old.remove();
                }
                let weak = button.downgrade();
                let reset_slot = reset_source.clone();
                let source = glib::timeout_add_local_once(Duration::from_millis(1600), move || {
                    reset_slot.borrow_mut().take();
                    if let Some(btn) = weak.upgrade() {
                        btn.remove_css_class("copied");
                        btn.set_icon_name("edit-copy-symbolic");
                        btn.set_tooltip_text(Some(text(Key::CopyCodeBtn)));
                    }
                });
                *reset_source.borrow_mut() = Some(source);
            });
        }
        copy_btn.connect_destroy(move |_| {
            if let Some(source) = reset_source.borrow_mut().take() {
                source.remove();
            }
        });
        header.append(&copy_btn);
        widget.append(&header);

        let mut spans = syntax::spans_for_language(data.language.as_deref(), &data.code);
        spans.sort_by_key(|&(_, start, end)| (start, end));

        let code_label = gtk4::Label::new(None);
        code_label.set_use_markup(true);
        crate::selection::enable_exclusive_selection(&code_label);
        code_label.set_wrap(false);
        code_label.set_xalign(0.0);
        code_label.set_yalign(0.0);
        code_label.set_hexpand(true);
        code_label.set_vexpand(false);
        code_label.add_css_class("markdown-code-view");

        let scroller = gtk4::ScrolledWindow::builder()
            .child(&code_label)
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .hexpand(true)
            .build();
        install_vertical_scroll_passthrough(&scroller);
        widget.append(&scroller);

        let card = Self {
            widget,
            code_label,
            code: data.code.clone(),
            spans,
        };
        card.apply_theme(dark);
        card
    }

    pub fn apply_theme(&self, dark: bool) {
        let palette = MarkdownPalette::for_theme(dark);
        let markup = code_to_pango_markup(&self.code, &self.spans, &palette);
        self.code_label.set_markup(&markup);
    }

    #[cfg(test)]
    pub fn code_label(&self) -> &gtk4::Label {
        &self.code_label
    }
}

fn code_to_pango_markup(
    code: &str,
    spans: &[(Token, usize, usize)],
    palette: &MarkdownPalette,
) -> String {
    if code.is_empty() {
        return String::new();
    }
    if spans.is_empty() {
        return glib::markup_escape_text(code).to_string();
    }
    let char_to_byte: Vec<usize> = code
        .char_indices()
        .map(|(byte_idx, _)| byte_idx)
        .chain(std::iter::once(code.len()))
        .collect();
    let total_chars = char_to_byte.len() - 1;

    let mut out = String::with_capacity(code.len() + spans.len() * 48);
    let mut cursor = 0usize;
    for &(token, raw_start, raw_end) in spans {
        let start = raw_start.min(total_chars);
        let end = raw_end.min(total_chars);
        if end <= cursor || start >= end {
            continue;
        }
        let start = start.max(cursor);
        if start > cursor {
            let plain = &code[char_to_byte[cursor]..char_to_byte[start]];
            out.push_str(&glib::markup_escape_text(plain));
        }
        let segment = &code[char_to_byte[start]..char_to_byte[end]];
        let escaped = glib::markup_escape_text(segment);
        let (color, extra) = match token {
            Token::Keyword => (palette.syntax_keyword, " weight=\"bold\""),
            Token::String => (palette.syntax_string, ""),
            Token::Comment => (palette.syntax_comment, " style=\"italic\""),
            Token::Number => (palette.syntax_number, ""),
            Token::Heading => (palette.syntax_heading, " weight=\"bold\""),
        };
        let _ = write!(out, "<span foreground=\"{color}\"{extra}>{escaped}</span>");
        cursor = end;
    }
    if cursor < total_chars {
        let tail = &code[char_to_byte[cursor]..char_to_byte[total_chars]];
        out.push_str(&glib::markup_escape_text(tail));
    }
    out
}
