use std::path::{Path, PathBuf};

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

fn unescape_file_uri(uri: &str) -> Option<String> {
    let uri = if uri.starts_with('/') {
        uri
    } else {
        uri.strip_prefix("localhost")?
            .strip_prefix('/')
            .map(|_| &uri["localhost".len()..])?
    };
    glib::uri_unescape_string(uri, None::<&str>).map(|value| value.to_string())
}

fn resolve_path_location(
    path: String,
    anchor: Option<usize>,
    cwd: &Path,
    home: &Path,
) -> Option<Location> {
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
        if value.contains("%23") {
            value.replace("%23", "#")
        } else {
            value.to_owned()
        }
    };
    resolve_path_location(path, anchor, cwd, home)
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

/// Detect clickable file path tokens (including optional `:line`, `:line:col`, or `#Lline`)
/// inside arbitrary text without false positives on URLs, numbers, or version tags (`v0.2.0`).
pub fn find_paths(text: &str, base_dir: Option<&Path>) -> Vec<DetectedPath> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let len = chars.len();
    let mut found = Vec::new();
    let mut i = 0;

    while i < len {
        if is_token_delimiter(chars[i].1) {
            i += 1;
            continue;
        }
        let token_start = i;
        while i < len && !is_token_delimiter(chars[i].1) {
            i += 1;
        }
        let token_end = i;

        // Trim surrounding quotes/brackets/punctuation.
        let mut s = token_start;
        let mut e = token_end;
        while s < e && is_leading_punct(chars[s].1) {
            s += 1;
        }
        while e > s && is_trailing_punct(chars[e - 1].1) {
            e -= 1;
        }
        if s >= e {
            continue;
        }

        // Also handle key=path forms like `l3_report=/abs/path.md` or `path=src/main.rs:12`.
        if let Some(eq_rel) = chars[s..e].iter().position(|(_, ch)| *ch == '=') {
            let after_eq = s + eq_rel + 1;
            if after_eq < e {
                let mut sub_s = after_eq;
                let mut sub_e = e;
                while sub_s < sub_e && is_leading_punct(chars[sub_s].1) {
                    sub_s += 1;
                }
                while sub_e > sub_s && is_trailing_punct(chars[sub_e - 1].1) {
                    sub_e -= 1;
                }
                if sub_s < sub_e {
                    let candidate = slice_chars(text, &chars, sub_s, sub_e);
                    if looks_like_workspace_path(candidate, base_dir) {
                        found.push(DetectedPath {
                            start_char: sub_s,
                            end_char: sub_e,
                            raw: candidate.to_owned(),
                        });
                        continue;
                    }
                }
            }
        }

        let candidate = slice_chars(text, &chars, s, e);
        if looks_like_workspace_path(candidate, base_dir) {
            found.push(DetectedPath {
                start_char: s,
                end_char: e,
                raw: candidate.to_owned(),
            });
        }
    }

    found
}

/// Convert plain text into Pango markup where detected workspace paths become clickable links.
pub fn linkify_plain_text(text: &str, base_dir: Option<&Path>, link_fg: &str) -> String {
    let paths = find_paths(text, base_dir);
    if paths.is_empty() {
        return glib::markup_escape_text(text).to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + paths.len() * 40);
    let mut cursor = 0usize;
    for item in paths {
        if item.start_char < cursor || item.end_char > chars.len() {
            continue;
        }
        if item.start_char > cursor {
            let plain: String = chars[cursor..item.start_char].iter().collect();
            out.push_str(&glib::markup_escape_text(&plain));
        }
        let href = glib::markup_escape_text(&item.raw);
        let label = glib::markup_escape_text(&item.raw);
        out.push_str(&format!(
            "<a href=\"{href}\"><span foreground=\"{link_fg}\">{label}</span></a>"
        ));
        cursor = item.end_char;
    }
    if cursor < chars.len() {
        let rest: String = chars[cursor..].iter().collect();
        out.push_str(&glib::markup_escape_text(&rest));
    }
    out
}

fn slice_chars<'a>(text: &'a str, chars: &[(usize, char)], start: usize, end: usize) -> &'a str {
    let byte_start = chars[start].0;
    let byte_end = if end < chars.len() {
        chars[end].0
    } else {
        text.len()
    };
    &text[byte_start..byte_end]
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

fn looks_like_workspace_path(token: &str, base_dir: Option<&Path>) -> bool {
    if token.len() < 2 || token.chars().any(char::is_control) {
        return false;
    }
    if let Some(rest) = token.strip_prefix("file://") {
        return rest.starts_with('/') || rest.starts_with("localhost/");
    }
    if token.contains("://") || token.starts_with("mailto:") || token.contains('@') {
        return false;
    }
    let (without_anchor, anchor_line) = split_line_anchor(token);
    let has_anchor = anchor_line.is_some();
    let (raw_path, has_line) = strip_line_col_suffix(without_anchor);
    if raw_path.is_empty() || raw_path.ends_with('/') {
        return false;
    }
    // Reject pure numbers, decimals, and semantic versions like `v0.2.0`, `1.2.3`.
    if is_version_or_number(raw_path) {
        return false;
    }
    let has_slash = raw_path.contains('/');
    if has_slash {
        // Require at least one alphanumeric path segment and valid characters.
        let segments: Vec<&str> = raw_path.split('/').filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return false;
        }
        let last = *segments.last().unwrap();
        if last == "." || last == ".." {
            return false;
        }
        if !last.chars().any(|c| c.is_alphanumeric()) {
            return false;
        }
        // Reject ratios like `1/2` or dates like `2026/12/15`.
        if segments
            .iter()
            .all(|seg| seg.chars().all(|c| c.is_ascii_digit()))
        {
            return false;
        }
        if raw_path.starts_with('/')
            || raw_path.starts_with("~/")
            || raw_path.starts_with("./")
            || raw_path.starts_with("../")
        {
            return true;
        }
        if has_known_extension(last) || has_line || has_anchor {
            return true;
        }
        return base_dir.is_some_and(|dir| dir.join(raw_path).exists());
    }

    // Bare filename without slash: require a known extension or an existing file under base_dir.
    if !raw_path.contains('.') {
        return false;
    }
    if has_known_extension(raw_path) {
        return true;
    }
    if (has_line || has_anchor) && base_dir.is_some_and(|dir| dir.join(raw_path).is_file()) {
        return true;
    }
    base_dir.is_some_and(|dir| dir.join(raw_path).is_file())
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
