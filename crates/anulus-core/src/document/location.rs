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
    /// Relative path requiring a bounded filesystem probe when not syntactically self-evident.
    pub probe_path: Option<String>,
    /// True when the probe requires a regular file (`is_file`); false when any existing path matches.
    pub require_file: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResolvedLinkTarget {
    ExternalUri(String),
    LocalPath(Location),
}

const KNOWN_EXTENSIONS: &[&str] = &[
    "rs",
    "md",
    "mmd",
    "mermaid",
    "toml",
    "yaml",
    "yml",
    "json",
    "jsonl",
    "py",
    "ts",
    "tsx",
    "js",
    "jsx",
    "mjs",
    "cjs",
    "sh",
    "bash",
    "zsh",
    "nix",
    "css",
    "scss",
    "html",
    "htm",
    "xml",
    "svg",
    "txt",
    "log",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
    "go",
    "java",
    "kt",
    "swift",
    "rb",
    "php",
    "sql",
    "csv",
    "ini",
    "cfg",
    "conf",
    "lock",
    "diff",
    "patch",
    "makefile",
    "dockerfile",
];

const BLOCKED_SCHEMES: &[&str] = &[
    "javascript",
    "data",
    "vbscript",
    "about",
    "blob",
    "mailto",
    "http",
    "https",
    "ftp",
    "ftps",
    "ws",
    "wss",
    "tel",
    "sms",
    "file",
    "chrome",
    "edge",
    "safari",
    "view-source",
    "jar",
    "smb",
    "ssh",
    "git",
];

fn split_line_anchor(value: &str) -> (&str, Option<usize>) {
    let Some((file, fragment)) = value.rsplit_once('#') else {
        return (value, None);
    };
    let Some(digits) = fragment
        .strip_prefix('L')
        .or_else(|| fragment.strip_prefix('l'))
    else {
        return (value, None);
    };
    let Some(line) = digits.parse::<usize>().ok().filter(|line| *line > 0) else {
        return (value, None);
    };
    (file, Some(line))
}

fn unescape_uri_path(value: &str) -> Option<String> {
    let mut source = value.bytes();
    let mut decoded = Vec::with_capacity(value.len());
    while let Some(byte) = source.next() {
        if byte == b'%' {
            let high = char::from(source.next()?).to_digit(16)?;
            let low = char::from(source.next()?).to_digit(16)?;
            let decoded_byte = (high * 16 + low) as u8;
            if decoded_byte == 0 {
                return None;
            }
            decoded.push(decoded_byte);
        } else {
            decoded.push(byte);
        }
    }
    let text = String::from_utf8(decoded).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

fn unescape_file_uri(uri: &str) -> Option<String> {
    let uri = if uri.starts_with('/') {
        uri
    } else {
        uri.strip_prefix("localhost")?
            .strip_prefix('/')
            .map(|_| &uri["localhost".len()..])?
    };
    unescape_uri_path(uri)
}

fn is_valid_line_col_suffix(rest: &str) -> bool {
    if rest.is_empty() {
        return false;
    }
    if let Some((line, col)) = rest.split_once(':') {
        line.parse::<usize>().ok().is_some_and(|n| n > 0)
            && col.parse::<usize>().ok().is_some_and(|n| n > 0)
    } else {
        rest.parse::<usize>().ok().is_some_and(|n| n > 0)
    }
}

fn has_blocked_opaque_scheme(value: &str) -> bool {
    let Some((prefix, rest)) = value.split_once(':') else {
        return false;
    };
    if prefix.is_empty() {
        return false;
    }
    let mut bytes = prefix.bytes();
    let first = bytes.next().unwrap();
    if !first.is_ascii_alphabetic() {
        return false;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-')) {
        return false;
    }
    let lower = prefix.to_ascii_lowercase();
    if BLOCKED_SCHEMES.contains(&lower.as_str()) {
        return true;
    }
    !is_valid_line_col_suffix(rest)
}

fn has_parent_traversal(path: &str) -> bool {
    if path.contains('\0') {
        return true;
    }
    let check_segments = |candidate: &str| {
        Path::new(candidate)
            .components()
            .any(|component| matches!(component, Component::ParentDir))
            || candidate.split(['/', '\\']).any(|segment| segment == "..")
    };
    if check_segments(path) {
        return true;
    }
    if path.contains('%') {
        // Reject malformed escapes or percent-encoded traversal like `%2e%2e` / `%2f` / `%5c`.
        let Some(decoded) = unescape_uri_path(path) else {
            return true;
        };
        if check_segments(&decoded) {
            return true;
        }
    }
    false
}

fn decode_markdown_hash(value: &str) -> String {
    if !value.contains('%') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 2 < bytes.len() && bytes[i] == b'%' && bytes[i + 1] == b'2' && bytes[i + 2] == b'3' {
            out.push('#');
            i += 3;
        } else {
            let ch = value[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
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

/// Plain-text workspace path resolution (chat plain text, tool outputs, governance cards).
/// Preserves literal `#` in real filenames such as `notes#draft.md`, only parsing trailing
/// `#L<line>` / `#l<line>` line anchors.
pub fn location(value: &str, cwd: &Path, home: &Path) -> Option<Location> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let (value, anchor) = split_line_anchor(value);
    let path = if let Some(uri) = value.strip_prefix("file://") {
        unescape_file_uri(uri)?
    } else {
        if value.contains("://") {
            return None;
        }
        value.to_owned()
    };
    resolve_path_location(path, anchor, cwd, home)
}

/// Markdown local-link URI resolution: parses `#L<line>` line numbers, strips ordinary `#heading`
/// fragments (e.g. `guide.md#intro` -> `guide.md`), and decodes `%23` into `#` (e.g.
/// `notes%231.md#intro` -> `notes#1.md`).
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
    } else {
        if value.contains("://") {
            return None;
        }
        decode_markdown_hash(value)
    };
    resolve_path_location(path, anchor, cwd, home)
}

/// Resolve a Markdown link destination against an optional `base_dir` and explicit `home_dir`.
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
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return Some(ResolvedLinkTarget::ExternalUri(trimmed.to_owned()));
    }
    let base = base_dir.unwrap_or_else(|| Path::new("."));
    let loc = markdown_location(trimmed, base, home_dir)?;
    Some(ResolvedLinkTarget::LocalPath(loc))
}

/// Resolve a plain-text path or URI target against an optional `base_dir` and explicit `home_dir`.
pub fn resolve_plain_link_target(
    destination: &str,
    base_dir: Option<&Path>,
    home_dir: &Path,
) -> Option<ResolvedLinkTarget> {
    let trimmed = destination.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.chars().any(char::is_control) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return Some(ResolvedLinkTarget::ExternalUri(trimmed.to_owned()));
    }
    let base = base_dir.unwrap_or_else(|| Path::new("."));
    let loc = location(trimmed, base, home_dir)?;
    Some(ResolvedLinkTarget::LocalPath(loc))
}

/// Encode literal `#` characters in a plain-text auto-detected path before placing it in a
/// Markdown link destination so `markdown_location` recovers the exact filename.
pub fn encode_plain_path_for_markdown(raw: &str) -> String {
    if raw.starts_with("file://") {
        return raw.to_owned();
    }
    let (base, line) = split_line_anchor(raw);
    let encoded = if base.contains('#') {
        base.replace('#', "%23")
    } else {
        base.to_owned()
    };
    match line {
        Some(line) => format!("{encoded}#L{line}"),
        None => encoded,
    }
}

/// Stream over `text` without allocating a full `Vec<(usize, char)>` and without performing any
/// filesystem `stat` calls, returning syntactic candidates plus optional probe metadata.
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
        let token_byte_start = byte_start;
        let token_char_start = char_pos;
        let mut token_byte_end = byte_start;
        while let Some(&(b, c)) = iter.peek() {
            if is_token_delimiter(c) {
                break;
            }
            token_byte_end = b + c.len_utf8();
            iter.next();
            char_pos += 1;
        }
        let token = &text[token_byte_start..token_byte_end];
        let Some((s_byte, e_byte, s_char, e_char)) =
            trim_token_punct(token, token_char_start, char_pos)
        else {
            continue;
        };
        let trimmed = &token[s_byte..e_byte];

        // Also handle key=path forms like `l3_report=/abs/path.md` or `path=src/main.rs:12`.
        if let Some(eq_byte) = trimmed.find('=') {
            let eq_chars = trimmed[..eq_byte].chars().count();
            let after = &trimmed[eq_byte + 1..];
            if !after.is_empty()
                && let Some((sub_s_b, sub_e_b, sub_s_c, sub_e_c)) =
                    trim_token_punct(after, s_char + eq_chars + 1, e_char)
            {
                let sub_candidate = &after[sub_s_b..sub_e_b];
                if let Some(candidate) = classify_candidate(sub_candidate, sub_s_c, sub_e_c) {
                    found.push(candidate);
                    continue;
                }
            }
        }

        if let Some(candidate) = classify_candidate(trimmed, s_char, e_char) {
            found.push(candidate);
        }
    }

    found
}

/// Verify zero-`stat` candidates against `base_dir` while bounding total filesystem `stat` probes.
pub fn verify_path_candidates(
    candidates: Vec<PathCandidate>,
    base_dir: Option<&Path>,
    max_stat_probes: usize,
) -> Vec<DetectedPath> {
    let mut found = Vec::with_capacity(candidates.len());
    let mut probes_used = 0usize;
    for candidate in candidates {
        let accepted = match candidate.probe_path {
            None => true,
            Some(ref probe) => {
                if let Some(dir) = base_dir
                    && probes_used < max_stat_probes
                {
                    probes_used += 1;
                    let metadata = fs::metadata(dir.join(probe));
                    if candidate.require_file {
                        metadata.is_ok_and(|meta| meta.is_file())
                    } else {
                        metadata.is_ok()
                    }
                } else {
                    false
                }
            }
        };
        if accepted {
            found.push(DetectedPath {
                start_char: candidate.start_char,
                end_char: candidate.end_char,
                raw: candidate.raw,
            });
        }
    }
    found
}

/// Detect clickable file path tokens (including optional `:line`, `:line:col`, or `#Lline`/`#lline`)
/// using a caller-supplied maximum filesystem `stat` budget.
pub fn find_paths_with_budget(
    text: &str,
    base_dir: Option<&Path>,
    max_stat_probes: usize,
) -> Vec<DetectedPath> {
    verify_path_candidates(find_path_candidates(text), base_dir, max_stat_probes)
}

/// Detect clickable file path tokens with the default bounded filesystem `stat` budget (`256`).
pub fn find_paths(text: &str, base_dir: Option<&Path>) -> Vec<DetectedPath> {
    find_paths_with_budget(text, base_dir, DEFAULT_MAX_STAT_PROBES)
}

/// Merge auto-detected workspace paths into existing Markdown links without overlapping spans
/// in `O(K + M log M)` time using a sorted two-pointer sweep.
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
            .is_some_and(|&(start, end)| path.start_char < end && path.end_char > start);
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
    token_char_start: usize,
    token_char_end: usize,
) -> Option<(usize, usize, usize, usize)> {
    let mut s_byte = 0usize;
    let mut s_char = token_char_start;
    for ch in token.chars() {
        if is_leading_punct(ch) {
            s_byte += ch.len_utf8();
            s_char += 1;
        } else {
            break;
        }
    }
    let mut e_byte = token.len();
    let mut e_char = token_char_end;
    for ch in token[s_byte..].chars().rev() {
        if is_trailing_punct(ch) {
            e_byte -= ch.len_utf8();
            e_char -= 1;
        } else {
            break;
        }
    }
    (s_byte < e_byte).then_some((s_byte, e_byte, s_char, e_char))
}

fn classify_candidate(token: &str, start_char: usize, end_char: usize) -> Option<PathCandidate> {
    if token.len() < 2 || token.chars().any(char::is_control) {
        return None;
    }
    if let Some(rest) = token.strip_prefix("file://") {
        let (uri_path, _) = split_line_anchor(rest);
        let decoded = unescape_file_uri(uri_path)?;
        let (path_only, _) = strip_line_col_suffix(&decoded);
        if path_only.is_empty() || has_parent_traversal(path_only) {
            return None;
        }
        return Some(PathCandidate {
            start_char,
            end_char,
            raw: token.to_owned(),
            probe_path: None,
            require_file: false,
        });
    }
    if token.contains("://") || token.starts_with("mailto:") || token.contains('@') {
        return None;
    }
    let (without_anchor, anchor_line) = split_line_anchor(token);
    if has_blocked_opaque_scheme(without_anchor) {
        return None;
    }
    let has_anchor = anchor_line.is_some();
    let (raw_path, has_line) = strip_line_col_suffix(without_anchor);
    if raw_path.is_empty() || raw_path.ends_with('/') || has_parent_traversal(raw_path) {
        return None;
    }
    // Reject pure numbers, decimals, and semantic versions like `v0.2.0`, `1.2.3`.
    if is_version_or_number(raw_path) {
        return None;
    }
    if raw_path.contains('/') {
        let mut has_segment = false;
        let mut last = "";
        let mut all_digits = true;
        for seg in raw_path.split('/').filter(|s| !s.is_empty()) {
            has_segment = true;
            last = seg;
            if !seg.chars().all(|c| c.is_ascii_digit()) {
                all_digits = false;
            }
        }
        if !has_segment || last == "." || last == ".." {
            return None;
        }
        if !last.chars().any(|c| c.is_alphanumeric()) {
            return None;
        }
        // Reject ratios like `1/2` or dates like `2026/12/15`.
        if all_digits {
            return None;
        }
        if raw_path.starts_with('/')
            || raw_path.starts_with("~/")
            || raw_path.starts_with("./")
            || has_known_extension(last)
            || has_line
            || has_anchor
        {
            return Some(PathCandidate {
                start_char,
                end_char,
                raw: token.to_owned(),
                probe_path: None,
                require_file: false,
            });
        }
        return Some(PathCandidate {
            start_char,
            end_char,
            raw: token.to_owned(),
            probe_path: Some(raw_path.to_owned()),
            require_file: false,
        });
    }

    // Bare filename without slash: require a known extension or an existing file under base_dir.
    if !raw_path.contains('.') {
        return None;
    }
    if has_known_extension(raw_path) {
        return Some(PathCandidate {
            start_char,
            end_char,
            raw: token.to_owned(),
            probe_path: None,
            require_file: false,
        });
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

fn is_leading_punct(ch: char) -> bool {
    matches!(ch, '(' | '[' | '{' | '<' | '\'' | '"' | '`' | '*' | '_')
}

fn is_trailing_punct(ch: char) -> bool {
    matches!(
        ch,
        '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '>' | '\'' | '"' | '`' | '*' | '_'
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
        if let Some(twice) = split_one(once) {
            return (twice, true);
        }
        return (once, true);
    }
    (value, false)
}

fn is_version_or_number(value: &str) -> bool {
    let trimmed = value
        .strip_prefix('v')
        .or_else(|| value.strip_prefix('V'))
        .unwrap_or(value);
    !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '_')
        && trimmed.chars().any(|c| c.is_ascii_digit())
        && !trimmed.contains('/')
}

fn has_known_extension(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || ext.is_empty() || ext.len() > 10 {
        return false;
    }
    let lower = ext.to_ascii_lowercase();
    KNOWN_EXTENSIONS.contains(&lower.as_str())
}
