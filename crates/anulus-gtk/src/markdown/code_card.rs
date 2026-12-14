use super::{install_vertical_scroll_passthrough, parser::CodeBlockData, theme::MarkdownPalette};
use crate::{
    i18n::{Key, text},
    syntax::{self, Token},
};
use gtk4::{gdk, glib, pango, prelude::*};
use std::time::Duration;

pub struct CodeBlockCard {
    pub widget: gtk4::Box,
    buffer: gtk4::TextBuffer,
}

impl CodeBlockCard {
    pub fn new(data: &CodeBlockData, dark: bool) -> Self {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("markdown-code-card");
        widget.set_hexpand(true);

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
        copy_btn.connect_clicked(move |button| {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&code_for_copy);
            }
            button.set_icon_name("object-select-symbolic");
            button.set_tooltip_text(Some(text(Key::CopiedMessage)));
            let weak = button.downgrade();
            glib::timeout_add_local_once(Duration::from_millis(1600), move || {
                if let Some(btn) = weak.upgrade() {
                    btn.set_icon_name("edit-copy-symbolic");
                    btn.set_tooltip_text(Some(text(Key::CopyCodeBtn)));
                }
            });
        });
        header.append(&copy_btn);
        widget.append(&header);

        let view = gtk4::TextView::new();
        view.set_editable(false);
        view.set_cursor_visible(false);
        view.set_monospace(true);
        view.set_wrap_mode(gtk4::WrapMode::None);
        view.set_top_margin(10);
        view.set_bottom_margin(10);
        view.set_left_margin(12);
        view.set_right_margin(12);
        view.set_pixels_above_lines(1);
        view.set_pixels_below_lines(1);
        view.add_css_class("markdown-code-view");

        let buffer = view.buffer();
        for (tag, weight, italic) in [
            ("keyword", 700, false),
            ("string", 400, false),
            ("comment", 400, true),
            ("number", 400, false),
            ("heading", 700, false),
        ] {
            let mut builder = gtk4::TextTag::builder().name(tag).weight(weight);
            if italic {
                builder = builder.style(pango::Style::Italic);
            }
            buffer.tag_table().add(&builder.build());
        }
        buffer.set_text(&data.code);
        for (token, start, end) in syntax::spans_for_language(data.language.as_deref(), &data.code)
        {
            let name = match token {
                Token::Keyword => "keyword",
                Token::String => "string",
                Token::Comment => "comment",
                Token::Number => "number",
                Token::Heading => "heading",
            };
            buffer.apply_tag_by_name(
                name,
                &buffer.iter_at_offset(start as i32),
                &buffer.iter_at_offset(end as i32),
            );
        }

        let scroller = gtk4::ScrolledWindow::builder()
            .child(&view)
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .hexpand(true)
            .build();
        install_vertical_scroll_passthrough(&scroller);
        widget.append(&scroller);

        let card = Self { widget, buffer };
        card.apply_theme(dark);
        card
    }

    pub fn apply_theme(&self, dark: bool) {
        let palette = MarkdownPalette::for_theme(dark);
        for (name, color) in [
            ("keyword", palette.syntax_keyword),
            ("string", palette.syntax_string),
            ("comment", palette.syntax_comment),
            ("number", palette.syntax_number),
            ("heading", palette.syntax_heading),
        ] {
            if let Some(tag) = self.buffer.tag_table().lookup(name) {
                tag.set_foreground(Some(color));
            }
        }
    }
}
