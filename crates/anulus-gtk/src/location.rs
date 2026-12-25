use std::path::Path;

pub use anulus_core::document::location::{
    Location, ResolvedLinkTarget, encode_plain_path_for_markdown, find_paths, location,
    merge_detected_paths, resolve_markdown_link_target,
};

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

/// Convert plain text into Pango markup where detected workspace paths become clickable links.
pub fn linkify_plain_text(text: &str, base_dir: Option<&Path>, link_fg: &str) -> String {
    let paths = find_paths(text, base_dir);
    if paths.is_empty() {
        return glib::markup_escape_text(text).to_string();
    }
    let mut out = String::with_capacity(text.len() + paths.len() * 40);
    let mut byte_cursor = 0usize;
    let mut char_cursor = 0usize;
    let mut iter = text.char_indices();

    let advance_to = |target_char: usize,
                      char_cursor: &mut usize,
                      byte_cursor: &mut usize,
                      iter: &mut std::str::CharIndices<'_>|
     -> Option<usize> {
        while *char_cursor < target_char {
            let (idx, ch) = iter.next()?;
            *byte_cursor = idx + ch.len_utf8();
            *char_cursor += 1;
        }
        Some(*byte_cursor)
    };

    for item in paths {
        if item.start_char < char_cursor || item.end_char < item.start_char {
            continue;
        }
        let prev_byte = byte_cursor;
        let Some(start_byte) = advance_to(
            item.start_char,
            &mut char_cursor,
            &mut byte_cursor,
            &mut iter,
        ) else {
            break;
        };
        if start_byte > prev_byte {
            out.push_str(&glib::markup_escape_text(&text[prev_byte..start_byte]));
        }
        if advance_to(item.end_char, &mut char_cursor, &mut byte_cursor, &mut iter).is_none() {
            break;
        }
        let href = glib::markup_escape_text(&item.raw);
        let label = glib::markup_escape_text(&item.raw);
        out.push_str(&format!(
            "<a href=\"{href}\"><span foreground=\"{link_fg}\">{label}</span></a>"
        ));
    }
    if byte_cursor < text.len() {
        out.push_str(&glib::markup_escape_text(&text[byte_cursor..]));
    }
    out
}
