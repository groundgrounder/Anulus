use super::{parser::CodeBlockData, theme::MarkdownPalette};
use crate::{
    i18n::{Key, text},
    palette::ThemeMode,
    syntax::Token,
    ui,
};
use gtk4::{glib, prelude::*};
use std::fmt::Write;

pub struct CodeBlockCard {
    pub widget: gtk4::Box,
    code_label: gtk4::Label,
    code: String,
    spans: Vec<(Token, usize, usize)>,
}

impl CodeBlockCard {
    pub fn new(data: &CodeBlockData, mut spans: Vec<(Token, usize, usize)>, dark: bool) -> Self {
        let widget = ui::vbox(0, &["markdown-code-card"]);
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        let header = ui::hbox(8, &["markdown-code-header"]);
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

        let code_for_copy = data.code.clone();
        let copy_btn = ui::copy_button("markdown-code-copy-btn", Key::CopyCodeBtn, move || {
            Some(code_for_copy.clone())
        });
        header.append(&copy_btn);
        widget.append(&header);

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

        let scroller = ui::h_scroll_with_vertical_passthrough(&code_label, None);
        widget.append(&scroller);

        let card = Self {
            widget,
            code_label,
            code: data.code.clone(),
            spans,
        };
        card.apply_theme_mode(ThemeMode::new(dark, ThemeMode::current().high_contrast));
        card
    }

    pub fn apply_theme_mode(&self, mode: ThemeMode) {
        let palette = MarkdownPalette::for_mode(mode);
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
            Token::Keyword => (palette.syntax.keyword, " weight=\"bold\""),
            Token::String => (palette.syntax.string, ""),
            Token::Comment => (palette.syntax.comment, " style=\"italic\""),
            Token::Number => (palette.syntax.number, ""),
            Token::Heading => (palette.syntax.heading, " weight=\"bold\""),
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
