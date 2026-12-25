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

fn split_line_anchor(value: &str) -> (&str, Option<usize>) {
    let Some((file, fragment)) = value.rsplit_once('#') else {
        return (value, None);
    };
    let line = fragment
        .strip_prefix('L')
        .or_else(|| fragment.strip_prefix('l'))
        .and_then(|digits| digits.parse::<usize>().ok())
        .filter(|line| *line > 0);
    line.map_or((value, None), |line| (file, Some(line)))
}

fn unescape_uri_path(value: &str) -> Option<String> {
    let mut source = value.bytes();
    let mut decoded = Vec::with_capacity(value.len());
    while let Some(byte) = source.next() {
        if byte == b'%' {
            let high = char::from(source.next()?).to_digit(16)?;
            let low = char::from(source.next()?).to_digit(16)?;
            let out = (high * 16 + low) as u8;
            if out == 0 {
                return None;
            }
            decoded.push(out);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded)
        .ok()
        .filter(|text| !text.chars().any(char::is_control))
}

fn unescape_file_uri(uri: &str) -> Option<String> {
    let path = if uri.starts_with('/') {
        uri
    } else {
        uri.strip_prefix("localhost")
            .filter(|rest| rest.starts_with('/'))?
    };
    unescape_uri_path(path)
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
        .any(|scheme| prefix.eq_ignore_ascii_case(scheme))
    {
        return true;
    }
    let positive = |s: &str| s.parse::<usize>().ok().is_some_and(|n| n > 0);
    !rest
        .split_once(':')
        .map_or_else(|| positive(rest), |(l, c)| positive(l) && positive(c))
}

fn has_parent_traversal(path: &str) -> bool {
    let has_dots = |candidate: &str| {
        candidate.contains('\0')
            || Path::new(candidate)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            || candidate.split(['/', '\\']).any(|seg| seg == "..")
    };
    if has_dots(path) {
        return true;
    }
    path.contains('%') && unescape_uri_path(path).is_none_or(|decoded| has_dots(&decoded))
}

fn resolve_path_location(
    path: String,
    anchor: Option<usize>,
    cwd: &Path,
    home: &Path,
) -> Option<Location> {
    if has_blocked_opaque_scheme(&path) {
        return None;
    }
    let split_num = |value: &str| {
        value.rsplit_once(':').and_then(|(body, digits)| {
            digits
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .map(|n| (body.len(), n))
        })
    };
    let (path, line, col) = match (anchor, split_num(&path)) {
        (Some(line), _) => (path.as_str(), Some(line), None),
        (None, Some((end, n))) => {
            let body = &path[..end];
            if let Some((end, line)) = split_num(body) {
                (&body[..end], Some(line), Some(n))
            } else {
                (body, Some(n), None)
            }
        }
        (None, None) => (path.as_str(), None, None),
    };
    if path.is_empty() || path.chars().any(char::is_control) || has_parent_traversal(path) {
        return None;
    }
    let path = if let Some(relative) = path.strip_prefix("~/") {
        let trimmed = relative.trim_start_matches('/');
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
    if value.chars().any(char::is_control) {
        return None;
    }
    let (value, anchor) = split_line_anchor(value);
    let path = if let Some(uri) = value.strip_prefix("file://") {
        unescape_file_uri(uri)?
    } else if value.contains("://") {
        return None;
    } else {
        value.to_owned()
    };
    resolve_path_location(path, anchor, cwd, home)
}

/// Markdown local-link URI resolution: parses `#L<line>`, strips `#heading`, and decodes `%23`.
pub fn markdown_location(value: &str, cwd: &Path, home: &Path) -> Option<Location> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let (value, anchor) = value
        .split_once('#')
        .map_or((value, None), |(file, fragment)| {
            let line = fragment
                .strip_prefix('L')
                .and_then(|line| line.parse::<usize>().ok())
                .filter(|line| *line > 0);
            (file, line)
        });
    let path = if let Some(uri) = value.strip_prefix("file://") {
        unescape_file_uri(uri)?
    } else if value.contains("://") {
        return None;
    } else if value.contains("%23") {
        value.replace("%23", "#")
    } else {
        value.to_owned()
    };
    resolve_path_location(path, anchor, cwd, home)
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
        .any(|prefix| lower.starts_with(prefix))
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
    match line {
        Some(line) => format!("{encoded}#L{line}"),
        None => encoded,
    }
}

/// Stream over `text` without allocating `Vec<(usize, char)>` or running filesystem `stat` probes.
pub fn find_path_candidates(text: &str) -> Vec<PathCandidate> {
    let mut found = Vec::new();
    let mut iter = text.char_indices().peekable();
    let mut char_pos = 0usize;
    while let Some(&(byte_start, ch)) = iter.peek() {
        if is_token_delimiter(ch) {
            iter.next();
            char_pos += 1;
            continue;
        }
        let (tok_b_start, tok_c_start) = (byte_start, char_pos);
        let mut tok_b_end = byte_start;
        while let Some(&(b, c)) = iter.peek() {
            if is_token_delimiter(c) {
                break;
            }
            tok_b_end = b + c.len_utf8();
            iter.next();
            char_pos += 1;
        }
        let token = &text[tok_b_start..tok_b_end];
        let Some((s_b, e_b, s_c, e_c)) = trim_token_punct(token, tok_c_start, char_pos) else {
            continue;
        };
        let trimmed = &token[s_b..e_b];
        if let Some(eq_b) = trimmed.find('=') {
            let after = &trimmed[eq_b + 1..];
            let after_c = s_c + trimmed[..eq_b].chars().count() + 1;
            if let Some((sb, eb, sc, ec)) = trim_token_punct(after, after_c, e_c)
                && let Some(cand) = classify_candidate(&after[sb..eb], sc, ec)
            {
                found.push(cand);
                continue;
            }
        }
        if let Some(cand) = classify_candidate(trimmed, s_c, e_c) {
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
    let mut found = Vec::with_capacity(candidates.len());
    let mut probes_used = 0usize;
    for cand in candidates {
        let accepted = match cand.probe_path {
            None => true,
            Some(ref probe) => base_dir.is_some_and(|dir| {
                if probes_used >= max_stat_probes {
                    return false;
                }
                probes_used += 1;
                let meta = fs::metadata(dir.join(probe));
                if cand.require_file {
                    meta.is_ok_and(|m| m.is_file())
                } else {
                    meta.is_ok()
                }
            }),
        };
        if accepted {
            found.push(DetectedPath {
                start_char: cand.start_char,
                end_char: cand.end_char,
                raw: cand.raw,
            });
        }
    }
    found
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
        existing_links.sort_by_key(|link| link.start);
        return;
    }
    existing_links.sort_by_key(|link| (link.start, link.end));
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
        .all(|pair| pair[0].start_char <= pair[1].start_char)
    {
        detected.sort_by_key(|item| (item.start_char, item.end_char));
    }
    let mut cursor = 0usize;
    let mut added = Vec::new();
    for path in detected {
        while cursor < occupied.len() && occupied[cursor].1 <= path.start_char {
            cursor += 1;
        }
        let overlaps = occupied
            .get(cursor)
            .is_some_and(|&(s, e)| path.start_char < e && path.end_char > s);
        if !overlaps {
            added.push(LinkSpan {
                start: path.start_char,
                end: path.end_char,
                destination: encode_destination(&path.raw),
            });
        }
    }
    if !added.is_empty() {
        existing_links.extend(added);
        existing_links.sort_by_key(|link| link.start);
    }
}

fn trim_token_punct(
    token: &str,
    char_start: usize,
    char_end: usize,
) -> Option<(usize, usize, usize, usize)> {
    let (mut sb, mut sc) = (0usize, char_start);
    for ch in token.chars() {
        if matches!(ch, '(' | '[' | '{' | '<' | '\'' | '"' | '`' | '*' | '_') {
            sb += ch.len_utf8();
            sc += 1;
        } else {
            break;
        }
    }
    let (mut eb, mut ec) = (token.len(), char_end);
    for ch in token[sb..].chars().rev() {
        if matches!(
            ch,
            '.' | ','
                | ';'
                | ':'
                | '!'
                | '?'
                | ')'
                | ']'
                | '}'
                | '>'
                | '\''
                | '"'
                | '`'
                | '*'
                | '_'
        ) {
            eb -= ch.len_utf8();
            ec -= 1;
        } else {
            break;
        }
    }
    (sb < eb).then_some((sb, eb, sc, ec))
}

fn classify_candidate(token: &str, start_char: usize, end_char: usize) -> Option<PathCandidate> {
    if token.len() < 2 || token.chars().any(char::is_control) {
        return None;
    }
    let confirmed = || {
        Some(PathCandidate {
            start_char,
            end_char,
            raw: token.to_owned(),
            probe_path: None,
            require_file: false,
        })
    };
    if let Some(rest) = token.strip_prefix("file://") {
        let decoded = unescape_file_uri(split_line_anchor(rest).0)?;
        let (path_only, _) = strip_line_col_suffix(&decoded);
        return (!path_only.is_empty() && !has_parent_traversal(path_only))
            .then(confirmed)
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
        if raw_path.starts_with('/')
            || raw_path.starts_with("~/")
            || raw_path.starts_with("./")
            || has_known_extension(last)
            || has_line
            || anchor_line.is_some()
        {
            return confirmed();
        }
        return Some(PathCandidate {
            start_char,
            end_char,
            raw: token.to_owned(),
            probe_path: Some(raw_path.to_owned()),
            require_file: false,
        });
    }
    if !raw_path.contains('.') {
        return None;
    }
    if has_known_extension(raw_path) {
        return confirmed();
    }
    Some(PathCandidate {
        start_char,
        end_char,
        raw: token.to_owned(),
        probe_path: Some(raw_path.to_owned()),
        require_file: true,
    })
}

fn is_token_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '，' | '。'
                | '；'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '「'
                | '」'
                | '、'
                | '|'
        )
}

fn strip_line_col_suffix(value: &str) -> (&str, bool) {
    fn split_one(s: &str) -> Option<&str> {
        s.rsplit_once(':').and_then(|(head, tail)| {
            (!head.is_empty() && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()))
                .then_some(head)
        })
    }
    if let Some(once) = split_one(value) {
        return (split_one(once).unwrap_or(once), true);
    }
    (value, false)
}

fn is_version_or_number(value: &str) -> bool {
    let trimmed = value.strip_prefix(['v', 'V']).unwrap_or(value);
    !trimmed.is_empty()
        && !trimmed.contains('/')
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        && trimmed.chars().any(|c| c.is_ascii_digit())
}

fn has_known_extension(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 10
        && KNOWN_EXTENSIONS
            .split_ascii_whitespace()
            .any(|known| ext.eq_ignore_ascii_case(known))
}
