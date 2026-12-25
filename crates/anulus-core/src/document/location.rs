use super::markdown_parser::LinkSpan;
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

/// Default per-document filesystem `stat` budget when verifying ambiguous path candidates.
pub const DEFAULT_MAX_STAT_PROBES: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Location {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub col: Option<usize>,
}

/// Character-indexed path span detected in plain text or Markdown paragraphs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetectedPath {
    pub start_char: usize,
    pub end_char: usize,
    pub raw: String,
}

/// Zero-I/O path candidate produced by `find_path_candidates`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PathCandidate {
    pub start_char: usize,
    pub end_char: usize,
    pub raw: String,
    pub probe_path: Option<String>,
    pub require_file: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResolvedLinkTarget {
    ExternalUri(String),
    LocalPath(Location),
}

const KNOWN_EXTENSIONS: &str = "rs md mmd mermaid toml yaml yml json jsonl py ts tsx js jsx mjs cjs sh bash zsh nix css scss html htm xml svg txt log c h cc cpp hpp go java kt swift rb php sql csv ini cfg conf lock diff patch makefile dockerfile";
const BLOCKED_SCHEMES: &str = "javascript data vbscript about blob mailto http https ftp ftps ws wss tel sms file chrome edge safari view-source jar smb ssh git";
const LEADING_PUNCT: &str = "([{<'\"`*_";
const TRAILING_PUNCT: &str = ".,;:!?)]}>'\"`*_";
const TOKEN_DELIMITERS: &str = "，。；（）【】《》「」、|";

fn positive_usize(s: &str) -> Option<usize> {
    s.parse::<usize>().ok().filter(|n| *n > 0)
}

fn split_line_anchor(value: &str) -> (&str, Option<usize>) {
    value
        .rsplit_once('#')
        .and_then(|(file, frag)| Some((file, positive_usize(frag.strip_prefix(['L', 'l'])?))))
        .unwrap_or((value, None))
}

fn unescape_uri_path(value: &str) -> Option<String> {
    let (mut src, mut decoded) = (value.bytes(), Vec::with_capacity(value.len()));
    while let Some(b) = src.next() {
        let out = if b == b'%' {
            let v = (char::from(src.next()?).to_digit(16)? * 16
                + char::from(src.next()?).to_digit(16)?) as u8;
            if v == 0 {
                return None;
            }
            v
        } else {
            b
        };
        decoded.push(out);
    }
    String::from_utf8(decoded)
        .ok()
        .filter(|s| !s.chars().any(char::is_control))
}

fn unescape_file_uri(uri: &str) -> Option<String> {
    let path = uri.strip_prefix("localhost").unwrap_or(uri);
    path.starts_with('/').then(|| unescape_uri_path(path))?
}

fn has_blocked_opaque_scheme(value: &str) -> bool {
    let Some((prefix, rest)) = value.split_once(':') else {
        return false;
    };
    let mut bytes = prefix.bytes();
    if !bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-'))
    {
        return false;
    }
    if BLOCKED_SCHEMES
        .split_ascii_whitespace()
        .any(|s| prefix.eq_ignore_ascii_case(s))
    {
        return true;
    }
    !rest.split_once(':').map_or_else(
        || positive_usize(rest).is_some(),
        |(l, c)| positive_usize(l).is_some() && positive_usize(c).is_some(),
    )
}

fn has_parent_traversal(path: &str) -> bool {
    let has_dots = |s: &str| {
        s.contains('\0')
            || Path::new(s)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            || s.split(['/', '\\']).any(|seg| seg == "..")
    };
    has_dots(path) || (path.contains('%') && unescape_uri_path(path).is_none_or(|d| has_dots(&d)))
}

fn parse_location(value: &str, cwd: &Path, home: &Path, markdown: bool) -> Option<Location> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let (value, anchor) = if markdown {
        value.split_once('#').map_or((value, None), |(f, frag)| {
            (f, frag.strip_prefix('L').and_then(positive_usize))
        })
    } else {
        split_line_anchor(value)
    };
    let path = if let Some(uri) = value.strip_prefix("file://") {
        unescape_file_uri(uri)?
    } else if value.contains("://") {
        return None;
    } else if markdown && value.contains("%23") {
        value.replace("%23", "#")
    } else {
        value.to_owned()
    };
    if has_blocked_opaque_scheme(&path) {
        return None;
    }
    let split_num = |s: &str| {
        s.rsplit_once(':')
            .and_then(|(b, d)| Some((b.len(), positive_usize(d)?)))
    };
    let (path, line, col) = match (anchor, split_num(&path)) {
        (Some(line), _) => (path.as_str(), Some(line), None),
        (None, Some((end, n))) => match split_num(&path[..end]) {
            Some((end2, line)) => (&path[..end2], Some(line), Some(n)),
            None => (&path[..end], Some(n), None),
        },
        (None, None) => (path.as_str(), None, None),
    };
    if path.is_empty() || path.chars().any(char::is_control) || has_parent_traversal(path) {
        return None;
    }
    let path = if let Some(rel) = path.strip_prefix("~/") {
        let trimmed = rel.trim_start_matches('/');
        if trimmed.is_empty() || has_parent_traversal(trimmed) {
            return None;
        }
        home.join(trimmed)
    } else {
        cwd.join(path)
    };
    Some(Location { path, line, col })
}

/// Plain-text workspace path resolution: preserves literal `#` (e.g. `notes#draft.md`) and parses
/// trailing `#L<line>` / `#l<line>` anchors.
pub fn location(value: &str, cwd: &Path, home: &Path) -> Option<Location> {
    parse_location(value, cwd, home, false)
}

/// Markdown local-link URI resolution: parses `#L<line>`, strips `#heading`, and decodes `%23`.
pub fn markdown_location(value: &str, cwd: &Path, home: &Path) -> Option<Location> {
    parse_location(value, cwd, home, true)
}

pub fn resolve_markdown_link_target(
    destination: &str,
    base_dir: Option<&Path>,
    home_dir: &Path,
) -> Option<ResolvedLinkTarget> {
    let trimmed = destination.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.chars().any(char::is_control) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return Some(ResolvedLinkTarget::ExternalUri(trimmed.to_owned()));
    }
    let loc = markdown_location(
        trimmed,
        base_dir.unwrap_or_else(|| Path::new(".")),
        home_dir,
    )?;
    Some(ResolvedLinkTarget::LocalPath(loc))
}

pub fn encode_plain_path_for_markdown(raw: &str) -> String {
    if raw.starts_with("file://") {
        return raw.to_owned();
    }
    let (base, line) = split_line_anchor(raw);
    let encoded = base.replace('#', "%23");
    line.map_or(encoded.clone(), |line| format!("{encoded}#L{line}"))
}

/// Stream over `text` without allocating `Vec<(usize, char)>` or running filesystem `stat` probes.
pub fn find_path_candidates(text: &str) -> Vec<PathCandidate> {
    let (mut found, mut iter, mut char_pos) = (Vec::new(), text.char_indices().peekable(), 0usize);
    let is_delim = |c: char| c.is_whitespace() || TOKEN_DELIMITERS.contains(c);
    while let Some(&(b_start, ch)) = iter.peek() {
        if is_delim(ch) {
            iter.next();
            char_pos += 1;
            continue;
        }
        let (c_start, mut b_end) = (char_pos, b_start);
        while let Some(&(b, c)) = iter.peek() {
            if is_delim(c) {
                break;
            }
            b_end = b + c.len_utf8();
            iter.next();
            char_pos += 1;
        }
        let Some((trimmed, sc, ec)) = trim_token_punct(&text[b_start..b_end], c_start, char_pos)
        else {
            continue;
        };
        if let Some((before, after)) = trimmed.split_once('=')
            && let Some((rhs, asc, aec)) =
                trim_token_punct(after, sc + before.chars().count() + 1, ec)
            && let Some(cand) = classify_candidate(rhs, asc, aec)
        {
            found.push(cand);
        } else if let Some(cand) = classify_candidate(trimmed, sc, ec) {
            found.push(cand);
        }
    }
    found
}

/// Verify path candidates against `base_dir` within a bounded filesystem `stat` budget.
pub fn verify_path_candidates(
    candidates: Vec<PathCandidate>,
    base_dir: Option<&Path>,
    max_stat_probes: usize,
) -> Vec<DetectedPath> {
    let mut probes = 0usize;
    candidates
        .into_iter()
        .filter(|cand| match &cand.probe_path {
            None => true,
            Some(probe) => base_dir.is_some_and(|dir| {
                if probes >= max_stat_probes {
                    return false;
                }
                probes += 1;
                let meta = fs::metadata(dir.join(probe));
                if cand.require_file {
                    meta.is_ok_and(|m| m.is_file())
                } else {
                    meta.is_ok()
                }
            }),
        })
        .map(|c| DetectedPath {
            start_char: c.start_char,
            end_char: c.end_char,
            raw: c.raw,
        })
        .collect()
}

pub fn find_paths_with_budget(
    text: &str,
    base_dir: Option<&Path>,
    max_stat_probes: usize,
) -> Vec<DetectedPath> {
    verify_path_candidates(find_path_candidates(text), base_dir, max_stat_probes)
}

pub fn find_paths(text: &str, base_dir: Option<&Path>) -> Vec<DetectedPath> {
    find_paths_with_budget(text, base_dir, DEFAULT_MAX_STAT_PROBES)
}

/// Merge auto-detected workspace paths into existing Markdown links in `O(K + M log M)` time.
pub fn merge_detected_paths(
    existing_links: &mut Vec<LinkSpan>,
    mut detected: Vec<DetectedPath>,
    encode_destination: impl Fn(&str) -> String,
) {
    if detected.is_empty() {
        existing_links.sort_by_key(|l| l.start);
        return;
    }
    existing_links.sort_by_key(|l| (l.start, l.end));
    let mut occupied: Vec<(usize, usize)> = Vec::with_capacity(existing_links.len());
    for link in existing_links.iter() {
        if let Some(last) = occupied.last_mut()
            && link.start <= last.1
        {
            last.1 = last.1.max(link.end);
        } else {
            occupied.push((link.start, link.end));
        }
    }
    if !detected
        .windows(2)
        .all(|p| p[0].start_char <= p[1].start_char)
    {
        detected.sort_by_key(|p| (p.start_char, p.end_char));
    }
    let (mut cursor, mut added) = (0usize, Vec::new());
    for path in detected {
        while cursor < occupied.len() && occupied[cursor].1 <= path.start_char {
            cursor += 1;
        }
        if !occupied
            .get(cursor)
            .is_some_and(|&(s, e)| path.start_char < e && path.end_char > s)
        {
            added.push(LinkSpan {
                start: path.start_char,
                end: path.end_char,
                destination: encode_destination(&path.raw),
            });
        }
    }
    if !added.is_empty() {
        existing_links.extend(added);
        existing_links.sort_by_key(|l| l.start);
    }
}

fn trim_token_punct(token: &str, c_start: usize, c_end: usize) -> Option<(&str, usize, usize)> {
    let after_lead = token.trim_start_matches(|c| LEADING_PUNCT.contains(c));
    let trimmed = after_lead.trim_end_matches(|c| TRAILING_PUNCT.contains(c));
    // Both LEADING_PUNCT and TRAILING_PUNCT are ASCII-only, so byte delta equals char delta.
    (!trimmed.is_empty()).then_some((
        trimmed,
        c_start + (token.len() - after_lead.len()),
        c_end - (after_lead.len() - trimmed.len()),
    ))
}

fn classify_candidate(token: &str, start_char: usize, end_char: usize) -> Option<PathCandidate> {
    if token.len() < 2 || token.chars().any(char::is_control) {
        return None;
    }
    let make = |probe_path: Option<String>, require_file: bool| {
        Some(PathCandidate {
            start_char,
            end_char,
            raw: token.to_owned(),
            probe_path,
            require_file,
        })
    };
    if let Some(rest) = token.strip_prefix("file://") {
        let decoded = unescape_file_uri(split_line_anchor(rest).0)?;
        let (path_only, _) = strip_line_col_suffix(&decoded);
        return (!path_only.is_empty() && !has_parent_traversal(path_only))
            .then(|| make(None, false))
            .flatten();
    }
    if token.contains("://") || token.starts_with("mailto:") || token.contains('@') {
        return None;
    }
    let (without_anchor, anchor_line) = split_line_anchor(token);
    if has_blocked_opaque_scheme(without_anchor) {
        return None;
    }
    let (raw_path, has_line) = strip_line_col_suffix(without_anchor);
    if raw_path.is_empty()
        || raw_path.ends_with('/')
        || has_parent_traversal(raw_path)
        || is_version_or_number(raw_path)
    {
        return None;
    }
    if raw_path.contains('/') {
        let (mut count, mut last, mut all_digits) = (0usize, "", true);
        for seg in raw_path.split('/').filter(|s| !s.is_empty()) {
            count += 1;
            last = seg;
            all_digits &= seg.chars().all(|c| c.is_ascii_digit());
        }
        if count == 0
            || matches!(last, "." | "..")
            || all_digits
            || !last.chars().any(char::is_alphanumeric)
        {
            return None;
        }
        let confident = raw_path.starts_with('/')
            || raw_path.starts_with("~/")
            || raw_path.starts_with("./")
            || has_known_extension(last)
            || has_line
            || anchor_line.is_some();
        return make((!confident).then(|| raw_path.to_owned()), false);
    }
    if !raw_path.contains('.') {
        return None;
    }
    make(
        (!has_known_extension(raw_path)).then(|| raw_path.to_owned()),
        true,
    )
}

fn strip_line_col_suffix(value: &str) -> (&str, bool) {
    fn split_one(s: &str) -> Option<&str> {
        s.rsplit_once(':').and_then(|(h, t)| {
            (!h.is_empty() && !t.is_empty() && t.chars().all(|c| c.is_ascii_digit())).then_some(h)
        })
    }
    split_one(value).map_or((value, false), |once| {
        (split_one(once).unwrap_or(once), true)
    })
}

fn is_version_or_number(value: &str) -> bool {
    let t = value.strip_prefix(['v', 'V']).unwrap_or(value);
    !t.is_empty()
        && !t.contains('/')
        && t.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        && t.chars().any(|c| c.is_ascii_digit())
}

fn has_known_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 10
            && KNOWN_EXTENSIONS
                .split_ascii_whitespace()
                .any(|known| ext.eq_ignore_ascii_case(known))
    })
}
