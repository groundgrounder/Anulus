use std::path::Path;

#[cfg(test)]
pub use anulus_core::document::location::find_paths;
pub use anulus_core::document::location::{
    DEFAULT_MAX_STAT_PROBES, DetectedPath, Location, PathCandidate, ResolvedLinkTarget,
    encode_plain_path_for_markdown, find_path_candidates, location, merge_detected_paths,
    resolve_markdown_link_target, verify_path_candidates,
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

/// Convert plain text into Pango markup using already-detected workspace paths (zero I/O).
pub fn linkify_detected_paths(text: &str, paths: &[DetectedPath], link_fg: &str) -> String {
    if paths.is_empty() {
        return glib::markup_escape_text(text).to_string();
    }
    let mut out = String::with_capacity(text.len() + paths.len() * 40);
    let (mut byte_cur, mut char_cur, mut iter) = (0usize, 0usize, text.char_indices());
    for item in paths {
        if item.start_char < char_cur || item.end_char < item.start_char {
            continue;
        }
        let prev = byte_cur;
        while char_cur < item.start_char {
            let Some((idx, ch)) = iter.next() else { break };
            byte_cur = idx + ch.len_utf8();
            char_cur += 1;
        }
        if char_cur < item.start_char {
            break;
        }
        if byte_cur > prev {
            out.push_str(&glib::markup_escape_text(&text[prev..byte_cur]));
        }
        while char_cur < item.end_char {
            let Some((idx, ch)) = iter.next() else { break };
            byte_cur = idx + ch.len_utf8();
            char_cur += 1;
        }
        if char_cur < item.end_char {
            break;
        }
        let escaped = glib::markup_escape_text(&item.raw);
        out.push_str(&format!(
            "<a href=\"{escaped}\"><span foreground=\"{link_fg}\">{escaped}</span></a>"
        ));
    }
    if byte_cur < text.len() {
        out.push_str(&glib::markup_escape_text(&text[byte_cur..]));
    }
    out
}

/// Filter zero-I/O candidates down to confident paths that require no filesystem `stat`.
pub fn confident_paths_from_candidates(candidates: &[PathCandidate]) -> Vec<DetectedPath> {
    candidates
        .iter()
        .filter(|cand| cand.probe_path.is_none())
        .map(|cand| DetectedPath {
            start_char: cand.start_char,
            end_char: cand.end_char,
            raw: cand.raw.clone(),
        })
        .collect()
}
