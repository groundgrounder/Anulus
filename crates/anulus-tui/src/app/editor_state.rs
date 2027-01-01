//! Lightweight multi-line source editor with bounded undo/redo and conflict-checked atomic save.

use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const MAX_UNDO_ENTRIES: usize = 100;
const MAX_SAVE_CHECK_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
struct EditorSnapshot {
    lines: Vec<String>,
    cursor_line: usize,
    cursor_col: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SaveOutcome {
    Saved,
    Conflict,
    Error(String),
}

/// Editable in-memory text document backing inspector `Source` mode.
#[derive(Clone, Debug)]
pub struct SourceEditorState {
    pub lines: Vec<String>,
    pub cursor_line: usize,
    pub cursor_col: usize,
    pub scroll_y: usize,
    pub scroll_x: usize,
    pub dirty: bool,
    pub conflict_pending: bool,
    line_ending: &'static str,
    trailing_newline: bool,
    baseline_bytes: Vec<u8>,
    undo_stack: Vec<EditorSnapshot>,
    redo_stack: Vec<EditorSnapshot>,
}

impl SourceEditorState {
    pub fn from_content(
        content: &str,
        baseline_bytes: Vec<u8>,
        target_line: Option<usize>,
    ) -> Self {
        let crlf_count = content.matches("\r\n").count();
        let total_lf = content.matches('\n').count();
        let line_ending = if crlf_count > 0 && crlf_count * 2 >= total_lf {
            "\r\n"
        } else {
            "\n"
        };
        let (body, trailing_newline) = if let Some(stripped) = content.strip_suffix("\r\n") {
            (stripped, true)
        } else if let Some(stripped) = content.strip_suffix('\n') {
            (stripped, true)
        } else {
            (content, false)
        };
        let lines: Vec<String> = body
            .split('\n')
            .map(|chunk| chunk.strip_suffix('\r').unwrap_or(chunk).to_owned())
            .collect();
        let cursor_line = target_line
            .map(|l| l.saturating_sub(1).min(lines.len() - 1))
            .unwrap_or(0);
        Self {
            lines,
            cursor_line,
            cursor_col: 0,
            scroll_y: cursor_line.saturating_sub(4),
            scroll_x: 0,
            dirty: false,
            conflict_pending: false,
            line_ending,
            trailing_newline,
            baseline_bytes,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn line_ending(&self) -> &'static str {
        self.line_ending
    }

    pub fn content(&self) -> String {
        let mut out = self.lines.join(self.line_ending);
        if self.trailing_newline {
            out.push_str(self.line_ending);
        }
        out
    }

    fn snapshot(&self) -> EditorSnapshot {
        EditorSnapshot {
            lines: self.lines.clone(),
            cursor_line: self.cursor_line,
            cursor_col: self.cursor_col,
        }
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_ENTRIES {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.snapshot());
        self.redo_stack.clear();
        self.conflict_pending = false;
    }

    fn byte_index(line: &str, grapheme_col: usize) -> usize {
        line.grapheme_indices(true)
            .nth(grapheme_col)
            .map_or(line.len(), |(idx, _)| idx)
    }

    fn line_len_chars(line: &str) -> usize {
        line.graphemes(true).count()
    }

    pub fn cursor_display_col(line: &str, grapheme_col: usize) -> usize {
        let mut col = 0usize;
        for g in line.graphemes(true).take(grapheme_col) {
            if g == "\t" {
                col += 4 - (col % 4);
            } else {
                col += UnicodeWidthStr::width(g);
            }
        }
        col
    }

    pub fn grapheme_col_for_display_col(line: &str, target_col: usize) -> usize {
        let mut col = 0usize;
        let mut count = 0usize;
        for g in line.graphemes(true) {
            if col >= target_col {
                return count;
            }
            let gw = if g == "\t" {
                4 - (col % 4)
            } else {
                UnicodeWidthStr::width(g)
            };
            if col + gw > target_col {
                return count;
            }
            col += gw;
            count += 1;
        }
        count
    }

    pub fn insert_char(&mut self, ch: char) {
        if ch == '\n' {
            self.insert_newline();
            return;
        }
        self.push_undo();
        let line = &mut self.lines[self.cursor_line];
        let byte = Self::byte_index(line, self.cursor_col);
        line.insert(byte, ch);
        let new_byte = byte + ch.len_utf8();
        self.cursor_col = Self::line_len_chars(&line[..new_byte]);
        self.dirty = true;
    }

    /// Insert a possibly multi-line string (normalizing CRLF/CR to LF) as one undo step.
    pub fn insert_str(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
        let parts: Vec<&str> = normalized.split('\n').collect();
        self.push_undo();
        let line = &mut self.lines[self.cursor_line];
        let byte = Self::byte_index(line, self.cursor_col);
        let tail = line.split_off(byte);
        if parts.len() == 1 {
            line.push_str(parts[0]);
            let prefix_len = Self::line_len_chars(line);
            line.push_str(&tail);
            self.cursor_col = prefix_len;
        } else {
            line.push_str(parts[0]);
            let last_idx = parts.len() - 1;
            for (offset, middle) in parts[1..last_idx].iter().enumerate() {
                self.lines
                    .insert(self.cursor_line + 1 + offset, (*middle).to_owned());
            }
            let last_prefix = parts[last_idx];
            let last_col = Self::line_len_chars(last_prefix);
            let mut final_line = last_prefix.to_owned();
            final_line.push_str(&tail);
            self.cursor_line += last_idx;
            self.lines.insert(self.cursor_line, final_line);
            self.cursor_col = last_col;
        }
        self.dirty = true;
    }

    pub fn insert_newline(&mut self) {
        self.push_undo();
        let line = &mut self.lines[self.cursor_line];
        let byte = Self::byte_index(line, self.cursor_col);
        let tail = line.split_off(byte);
        self.cursor_line += 1;
        self.cursor_col = 0;
        self.lines.insert(self.cursor_line, tail);
        self.dirty = true;
    }

    pub fn backspace(&mut self) {
        if self.cursor_col > 0 {
            self.push_undo();
            let line = &mut self.lines[self.cursor_line];
            let end = Self::byte_index(line, self.cursor_col);
            let start = Self::byte_index(line, self.cursor_col - 1);
            line.drain(start..end);
            self.cursor_col -= 1;
            self.dirty = true;
        } else if self.cursor_line > 0 {
            self.push_undo();
            let current = self.lines.remove(self.cursor_line);
            self.cursor_line -= 1;
            let prev = &mut self.lines[self.cursor_line];
            self.cursor_col = Self::line_len_chars(prev);
            prev.push_str(&current);
            self.dirty = true;
        }
    }

    pub fn delete(&mut self) {
        let len = Self::line_len_chars(&self.lines[self.cursor_line]);
        if self.cursor_col < len {
            self.push_undo();
            let line = &mut self.lines[self.cursor_line];
            let start = Self::byte_index(line, self.cursor_col);
            let end = Self::byte_index(line, self.cursor_col + 1);
            line.drain(start..end);
            self.dirty = true;
        } else if self.cursor_line + 1 < self.lines.len() {
            self.push_undo();
            let next = self.lines.remove(self.cursor_line + 1);
            self.lines[self.cursor_line].push_str(&next);
            self.dirty = true;
        }
    }

    pub fn delete_line(&mut self) {
        self.push_undo();
        if self.lines.len() == 1 {
            self.lines[0].clear();
            self.cursor_col = 0;
        } else {
            self.lines.remove(self.cursor_line);
            if self.cursor_line >= self.lines.len() {
                self.cursor_line = self.lines.len() - 1;
            }
            let max_col = Self::line_len_chars(&self.lines[self.cursor_line]);
            self.cursor_col = self.cursor_col.min(max_col);
        }
        self.dirty = true;
    }

    pub fn move_left(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_line > 0 {
            self.cursor_line -= 1;
            self.cursor_col = Self::line_len_chars(&self.lines[self.cursor_line]);
        }
    }

    pub fn move_right(&mut self) {
        let len = Self::line_len_chars(&self.lines[self.cursor_line]);
        if self.cursor_col < len {
            self.cursor_col += 1;
        } else if self.cursor_line + 1 < self.lines.len() {
            self.cursor_line += 1;
            self.cursor_col = 0;
        }
    }

    pub fn move_up(&mut self) {
        if self.cursor_line > 0 {
            let target_col =
                Self::cursor_display_col(&self.lines[self.cursor_line], self.cursor_col);
            self.cursor_line -= 1;
            self.cursor_col =
                Self::grapheme_col_for_display_col(&self.lines[self.cursor_line], target_col);
        }
    }

    pub fn move_down(&mut self) {
        if self.cursor_line + 1 < self.lines.len() {
            let target_col =
                Self::cursor_display_col(&self.lines[self.cursor_line], self.cursor_col);
            self.cursor_line += 1;
            self.cursor_col =
                Self::grapheme_col_for_display_col(&self.lines[self.cursor_line], target_col);
        }
    }

    pub fn move_home(&mut self) {
        self.cursor_col = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor_col = Self::line_len_chars(&self.lines[self.cursor_line]);
    }

    pub fn move_word_forward(&mut self) {
        let graphemes: Vec<&str> = self.lines[self.cursor_line].graphemes(true).collect();
        let mut idx = self.cursor_col.min(graphemes.len());
        while idx < graphemes.len() && !graphemes[idx].chars().all(char::is_whitespace) {
            idx += 1;
        }
        while idx < graphemes.len() && graphemes[idx].chars().all(char::is_whitespace) {
            idx += 1;
        }
        if idx == self.cursor_col && self.cursor_line + 1 < self.lines.len() {
            self.cursor_line += 1;
            self.cursor_col = 0;
        } else {
            self.cursor_col = idx;
        }
    }

    pub fn move_word_backward(&mut self) {
        let graphemes: Vec<&str> = self.lines[self.cursor_line].graphemes(true).collect();
        let mut idx = self.cursor_col.min(graphemes.len());
        if idx == 0 && self.cursor_line > 0 {
            self.cursor_line -= 1;
            self.cursor_col = Self::line_len_chars(&self.lines[self.cursor_line]);
            return;
        }
        while idx > 0 && graphemes[idx - 1].chars().all(char::is_whitespace) {
            idx -= 1;
        }
        while idx > 0 && !graphemes[idx - 1].chars().all(char::is_whitespace) {
            idx -= 1;
        }
        self.cursor_col = idx;
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        if self.redo_stack.len() >= MAX_UNDO_ENTRIES {
            self.redo_stack.remove(0);
        }
        self.redo_stack.push(self.snapshot());
        self.lines = prev.lines;
        self.cursor_line = prev.cursor_line;
        self.cursor_col = prev.cursor_col;
        self.conflict_pending = false;
        self.dirty = self.content().as_bytes() != self.baseline_bytes.as_slice();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        if self.undo_stack.len() >= MAX_UNDO_ENTRIES {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.snapshot());
        self.lines = next.lines;
        self.cursor_line = next.cursor_line;
        self.cursor_col = next.cursor_col;
        self.conflict_pending = false;
        self.dirty = self.content().as_bytes() != self.baseline_bytes.as_slice();
        true
    }

    pub fn ensure_cursor_visible(&mut self, viewport_rows: usize) {
        let h = viewport_rows.max(1);
        if self.cursor_line < self.scroll_y {
            self.scroll_y = self.cursor_line;
        } else if self.cursor_line >= self.scroll_y + h {
            self.scroll_y = self.cursor_line + 1 - h;
        }
    }

    pub fn ensure_cursor_visible_with_cols(&mut self, viewport_rows: usize, viewport_cols: usize) {
        self.ensure_cursor_visible(viewport_rows);
        if viewport_cols == 0 {
            return;
        }
        let cx = Self::cursor_display_col(&self.lines[self.cursor_line], self.cursor_col);
        if cx < self.scroll_x {
            self.scroll_x = cx;
        } else if cx >= self.scroll_x + viewport_cols {
            self.scroll_x = cx + 1 - viewport_cols;
        }
    }

    /// Atomically save edited content back to `path` with optimistic external-modification guard.
    pub fn save(&mut self, path: &Path, force: bool) -> SaveOutcome {
        let allow_overwrite = force || self.conflict_pending;
        if !allow_overwrite {
            match read_bounded_regular(path, MAX_SAVE_CHECK_BYTES) {
                Ok(disk) if disk != self.baseline_bytes => {
                    self.conflict_pending = true;
                    return SaveOutcome::Conflict;
                }
                Err(err)
                    if err.kind() == io::ErrorKind::NotFound && !self.baseline_bytes.is_empty() =>
                {
                    self.conflict_pending = true;
                    return SaveOutcome::Conflict;
                }
                Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
                    return SaveOutcome::Error(err.to_string());
                }
                Err(err)
                    if err.kind() != io::ErrorKind::NotFound && !self.baseline_bytes.is_empty() =>
                {
                    self.conflict_pending = true;
                    return SaveOutcome::Conflict;
                }
                _ => {}
            }
        }
        let payload = self.content();
        match atomic_write_file(path, payload.as_bytes()) {
            Ok(()) => {
                self.baseline_bytes = payload.into_bytes();
                self.dirty = false;
                self.conflict_pending = false;
                SaveOutcome::Saved
            }
            Err(error) => SaveOutcome::Error(error),
        }
    }
}

fn read_bounded_regular(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = anulus_core::agent::open_regular_file_nonblocking(path)?;
    let mut buf = Vec::new();
    file.take(limit + 1).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Write `bytes` to `path` via a synced same-directory temporary file and atomic rename.
/// Preserves symbolic link targets, respects read-only permissions, and avoids cross-device renames.
pub fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let (target, existing_perms) = match fs::symlink_metadata(path) {
        Ok(_) => {
            let resolved = fs::canonicalize(path).map_err(|e| e.to_string())?;
            let meta = fs::metadata(&resolved).map_err(|e| e.to_string())?;
            if !meta.file_type().is_file() {
                return Err("cannot overwrite non-regular file".into());
            }
            if !anulus_core::agent::is_path_writable(&resolved).map_err(|e| e.to_string())? {
                return Err("file is read-only".into());
            }
            (resolved, Some(meta.permissions()))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => (path.to_path_buf(), None),
        Err(err) => return Err(err.to_string()),
    };
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("directory is not writable: {e}"))?;
    staged.write_all(bytes).map_err(|e| e.to_string())?;
    if let Some(perms) = existing_perms {
        let _ = staged.as_file().set_permissions(perms);
    }
    staged.as_file().sync_all().map_err(|e| e.to_string())?;
    staged.persist(&target).map_err(|e| e.error.to_string())?;
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}
