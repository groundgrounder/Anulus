//! Inspector directory tree, syntax-highlighted reader, and lightweight source editor owner.

use super::editor_state::{SaveOutcome, SourceEditorState};
use anulus_core::document::syntax::{SyntaxTokenKind, spans_for_path};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

const MAX_INSPECTOR_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DIR_CHILDREN: usize = 200;
const MAX_TREE_NODES: usize = 1000;
const MAX_TREE_DEPTH: usize = 12;
const NOISE_NAMES: &[&str] = &[".git", "target", ".build", "node_modules", ".DS_Store"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceModeToggleError {
    NoFile,
    Binary,
    Truncated,
    NonUtf8,
    ReadOnly,
    OutsideWorkspace,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InspectorTab {
    Preview,
    #[default]
    Files,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PreviewMode {
    #[default]
    Reading,
    Source,
}

#[derive(Clone, Debug)]
pub struct TreeRow {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub is_expanded: bool,
}

#[derive(Clone, Debug, Default)]
pub struct InspectorState {
    pub root: Option<PathBuf>,
    pub tab: InspectorTab,
    pub mode: PreviewMode,
    pub expanded_dirs: BTreeSet<PathBuf>,
    pub tree_rows: Vec<TreeRow>,
    pub tree_cursor: usize,
    pub tree_scroll: usize,
    pub selected_file: Option<PathBuf>,
    pub preview_lines: Vec<String>,
    pub preview_line_spans: Vec<Vec<(SyntaxTokenKind, usize, usize)>>,
    pub preview_scroll: usize,
    pub highlight_line: Option<usize>,
    pub preview_truncated: bool,
    pub preview_binary: bool,
    pub preview_non_utf8: bool,
    pub preview_read_only: bool,
    pub preview_outside_workspace: bool,
    pub preview_error: Option<String>,
    pub dir_error: bool,
    pub tree_truncated: bool,
    pub file_index_truncated: bool,
    pub editor: Option<SourceEditorState>,
    pub search_match_line: Option<usize>,
}

impl InspectorState {
    pub fn load_root(&mut self, root: PathBuf) {
        if self.root.as_ref() == Some(&root) && (!self.tree_rows.is_empty() || self.dir_error) {
            return;
        }
        self.root = Some(root);
        self.expanded_dirs.clear();
        self.tree_cursor = 0;
        self.tree_scroll = 0;
        self.clear_preview();
        self.rebuild_tree();
    }

    pub fn rebuild_tree(&mut self) {
        self.tree_rows.clear();
        self.dir_error = false;
        self.tree_truncated = false;
        let Some(root) = self.root.clone() else {
            return;
        };
        let Ok(root_meta) = fs::metadata(&root) else {
            self.dir_error = true;
            return;
        };
        if !root_meta.is_dir() {
            self.dir_error = true;
            return;
        }
        let mut ancestors = BTreeSet::new();
        ancestors.insert((root_meta.dev(), root_meta.ino()));
        let mut count = 0usize;
        self.collect_dir_rows(&root, 0, &mut count, &mut ancestors);
        if self.tree_cursor >= self.tree_rows.len() {
            self.tree_cursor = self.tree_rows.len().saturating_sub(1);
        }
    }

    fn collect_dir_rows(
        &mut self,
        dir: &Path,
        depth: usize,
        count: &mut usize,
        ancestors: &mut BTreeSet<(u64, u64)>,
    ) {
        if depth > MAX_TREE_DEPTH || *count >= MAX_TREE_NODES {
            self.tree_truncated = true;
            return;
        }
        let Ok(read_dir) = fs::read_dir(dir) else {
            if depth == 0 {
                self.dir_error = true;
            }
            return;
        };
        let mut items = Vec::new();
        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_noise_name(&name) {
                continue;
            }
            let path = entry.path();
            let is_dir = fs::metadata(&path).is_ok_and(|meta| meta.is_dir());
            items.push((name, path, is_dir));
        }
        items.sort_by(|a, b| (!a.2).cmp(&(!b.2)).then_with(|| a.0.cmp(&b.0)));
        if items.len() > MAX_DIR_CHILDREN {
            self.tree_truncated = true;
            items.truncate(MAX_DIR_CHILDREN);
        }
        for (name, path, is_dir) in items {
            if *count >= MAX_TREE_NODES {
                self.tree_truncated = true;
                break;
            }
            let is_expanded = is_dir && self.expanded_dirs.contains(&path);
            self.tree_rows.push(TreeRow {
                path: path.clone(),
                name,
                depth,
                is_dir,
                is_expanded,
            });
            *count += 1;
            if is_expanded
                && let Ok(meta) = fs::metadata(&path)
                && meta.is_dir()
            {
                let id = (meta.dev(), meta.ino());
                if ancestors.insert(id) {
                    self.collect_dir_rows(&path, depth + 1, count, ancestors);
                    ancestors.remove(&id);
                }
            }
        }
    }

    pub fn toggle_dir(&mut self, path: PathBuf) {
        if !self.is_path_within_root(&path) {
            return;
        }
        if !self.expanded_dirs.remove(&path) {
            self.expanded_dirs.insert(path);
        }
        self.rebuild_tree();
    }

    pub fn move_tree_cursor(&mut self, delta: isize) {
        if self.tree_rows.is_empty() {
            return;
        }
        let max = self.tree_rows.len() - 1;
        let next = (self.tree_cursor as isize + delta).clamp(0, max as isize) as usize;
        self.tree_cursor = next;
    }

    pub fn activate_tree_cursor(&mut self) -> bool {
        let Some(row) = self.tree_rows.get(self.tree_cursor).cloned() else {
            return false;
        };
        if row.is_dir {
            self.toggle_dir(row.path);
            true
        } else {
            self.open_file_from_tree(row.path);
            true
        }
    }

    pub fn open_file_from_tree(&mut self, path: PathBuf) {
        self.open_file_at(path, None);
    }

    pub fn open_file(&mut self, path: PathBuf) {
        self.open_file_at(path, None);
    }

    pub fn open_file_at(&mut self, path: PathBuf, target_line: Option<usize>) {
        if path.as_os_str().to_string_lossy().contains('\0')
            || (path.is_relative() && path.components().any(|c| matches!(c, Component::ParentDir)))
        {
            self.preview_error = Some("Invalid path".into());
            self.tab = InspectorTab::Preview;
            return;
        }
        let resolved = if path.is_relative() {
            if let Some(root) = &self.root {
                root.join(&path)
            } else {
                path
            }
        } else {
            path
        };

        let outside = self.root.is_some() && !self.is_path_within_root(&resolved);

        self.selected_file = Some(resolved.clone());
        self.tab = InspectorTab::Preview;
        self.mode = PreviewMode::Reading;
        self.preview_lines.clear();
        self.preview_line_spans.clear();
        self.preview_truncated = false;
        self.preview_binary = false;
        self.preview_non_utf8 = false;
        self.preview_read_only = false;
        self.preview_outside_workspace = outside;
        self.preview_error = None;
        self.editor = None;
        self.highlight_line = target_line;
        self.search_match_line = None;

        let file = match anulus_core::agent::open_regular_file_nonblocking(&resolved) {
            Ok(file) => file,
            Err(error) => {
                self.preview_error = Some(error.to_string());
                return;
            }
        };
        let writable = anulus_core::agent::is_path_writable(&resolved).unwrap_or(false);
        self.preview_read_only = !writable;

        let mut buf = Vec::new();
        if let Err(error) = file
            .take(MAX_INSPECTOR_FILE_BYTES + 1)
            .read_to_end(&mut buf)
        {
            self.preview_error = Some(error.to_string());
            return;
        }
        if buf.contains(&0) {
            self.preview_binary = true;
            return;
        }
        let truncated = buf.len() as u64 > MAX_INSPECTOR_FILE_BYTES;
        if truncated {
            let mut end = MAX_INSPECTOR_FILE_BYTES as usize;
            while end > 0 && (buf[end] & 0xC0) == 0x80 {
                end -= 1;
            }
            buf.truncate(end);
            self.preview_truncated = true;
        }
        match std::str::from_utf8(&buf) {
            Ok(content) => {
                let owned = content.to_owned();
                self.populate_preview(&resolved, &owned);
                if !truncated && !outside && writable {
                    self.editor = Some(SourceEditorState::from_content(&owned, buf, target_line));
                }
            }
            Err(_) => {
                self.preview_non_utf8 = true;
                let lossy = String::from_utf8_lossy(&buf).into_owned();
                self.populate_preview(&resolved, &lossy);
            }
        }
        if let Some(line) = target_line {
            let max_scroll = self.preview_lines.len().saturating_sub(1);
            self.preview_scroll = line.saturating_sub(4).min(max_scroll);
        } else {
            self.preview_scroll = 0;
        }
    }

    pub fn reload_open_file(&mut self) {
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let prev_mode = self.mode;
        let prev_scroll = self.preview_scroll;
        let prev_highlight = self.highlight_line;
        self.open_file_at(path, prev_highlight);
        self.preview_scroll = prev_scroll.min(self.preview_lines.len().saturating_sub(1));
        if prev_mode == PreviewMode::Source && self.editor.is_some() {
            self.mode = PreviewMode::Source;
        }
    }

    pub fn can_edit_source(&self) -> bool {
        self.selected_file.is_some()
            && !self.preview_binary
            && !self.preview_truncated
            && !self.preview_non_utf8
            && !self.preview_outside_workspace
            && !self.preview_read_only
            && self.editor.is_some()
    }

    pub fn try_toggle_source_mode(&mut self) -> Result<PreviewMode, SourceModeToggleError> {
        if self.selected_file.is_none() {
            return Err(SourceModeToggleError::NoFile);
        }
        if self.mode == PreviewMode::Source {
            if let (Some(path), Some(editor)) = (&self.selected_file, &self.editor) {
                let content = editor.content();
                let scroll = editor.scroll_y;
                let path_clone = path.clone();
                self.populate_preview(&path_clone, &content);
                self.preview_scroll = scroll.min(self.preview_lines.len().saturating_sub(1));
            }
            self.mode = PreviewMode::Reading;
            self.tab = InspectorTab::Preview;
            return Ok(PreviewMode::Reading);
        }
        if self.preview_binary {
            return Err(SourceModeToggleError::Binary);
        }
        if self.preview_truncated {
            return Err(SourceModeToggleError::Truncated);
        }
        if self.preview_non_utf8 {
            return Err(SourceModeToggleError::NonUtf8);
        }
        if self.preview_outside_workspace {
            return Err(SourceModeToggleError::OutsideWorkspace);
        }
        if self.preview_read_only {
            return Err(SourceModeToggleError::ReadOnly);
        }
        let Some(editor) = &mut self.editor else {
            return Err(SourceModeToggleError::NoFile);
        };
        editor.scroll_y = self.preview_scroll;
        editor.cursor_line = self
            .highlight_line
            .map(|l| l.saturating_sub(1))
            .unwrap_or(self.preview_scroll)
            .min(editor.lines.len().saturating_sub(1));
        self.mode = PreviewMode::Source;
        self.tab = InspectorTab::Preview;
        Ok(PreviewMode::Source)
    }

    pub fn toggle_source_mode(&mut self) -> bool {
        self.try_toggle_source_mode().is_ok()
    }

    pub fn save_editor(&mut self, force: bool) -> Option<SaveOutcome> {
        let path = self.selected_file.clone()?;
        if self.preview_outside_workspace {
            return Some(SaveOutcome::Error("external file is read-only".into()));
        }
        if self.preview_non_utf8 {
            return Some(SaveOutcome::Error("non-UTF-8 file is read-only".into()));
        }
        if self.preview_read_only {
            return Some(SaveOutcome::Error("file is read-only".into()));
        }
        let editor = self.editor.as_mut()?;
        let outcome = editor.save(&path, force);
        if outcome == SaveOutcome::Saved {
            let content = editor.content();
            self.populate_preview(&path, &content);
        }
        Some(outcome)
    }

    pub fn editor_dirty(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.dirty)
    }

    pub fn clear_preview(&mut self) {
        self.selected_file = None;
        self.preview_lines.clear();
        self.preview_line_spans.clear();
        self.preview_scroll = 0;
        self.highlight_line = None;
        self.preview_truncated = false;
        self.preview_binary = false;
        self.preview_non_utf8 = false;
        self.preview_read_only = false;
        self.preview_outside_workspace = false;
        self.preview_error = None;
        self.editor = None;
        self.mode = PreviewMode::Reading;
        self.tab = InspectorTab::Files;
        self.search_match_line = None;
    }

    pub fn search_preview(&mut self, needle: &str, forward: bool) -> Option<usize> {
        if needle.is_empty() || self.preview_lines.is_empty() {
            return None;
        }
        let query = needle.to_ascii_lowercase();
        let len = self.preview_lines.len();
        let start = self
            .search_match_line
            .map(|l| l.saturating_sub(1))
            .unwrap_or(self.preview_scroll);
        for step in 1..=len {
            let idx = if forward {
                (start + step) % len
            } else {
                (start + len - (step % len)) % len
            };
            if self.preview_lines[idx]
                .to_ascii_lowercase()
                .contains(&query)
            {
                let line_no = idx + 1;
                self.search_match_line = Some(line_no);
                self.highlight_line = Some(line_no);
                self.preview_scroll = idx.saturating_sub(3);
                return Some(line_no);
            }
        }
        None
    }

    /// Collect a bounded list of workspace files in forward BFS order for `Quick Jump`.
    pub fn collect_file_index(&mut self, max_files: usize) -> Vec<PathBuf> {
        let (files, truncated) = self.collect_file_index_with_status(max_files);
        self.file_index_truncated = truncated;
        files
    }

    pub fn collect_file_index_with_status(&self, max_files: usize) -> (Vec<PathBuf>, bool) {
        let Some(root) = &self.root else {
            return (Vec::new(), false);
        };
        let Ok(root_meta) = fs::metadata(root) else {
            return (Vec::new(), false);
        };
        let mut results = Vec::new();
        let mut truncated = false;
        let mut visited_dirs = BTreeSet::new();
        visited_dirs.insert((root_meta.dev(), root_meta.ino()));
        let mut queue = VecDeque::new();
        queue.push_back((root.clone(), 0usize));

        while let Some((dir, depth)) = queue.pop_front() {
            if results.len() >= max_files {
                truncated = true;
                break;
            }
            if depth > MAX_TREE_DEPTH {
                truncated = true;
                continue;
            }
            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };
            let mut dirs = Vec::new();
            let mut files = Vec::new();
            for entry in read_dir.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_noise_name(&name) {
                    continue;
                }
                let path = entry.path();
                if let Ok(meta) = fs::metadata(&path)
                    && meta.is_dir()
                {
                    dirs.push((name, path, (meta.dev(), meta.ino())));
                } else {
                    files.push((name, path));
                }
            }
            dirs.sort_by(|a, b| a.0.cmp(&b.0));
            files.sort_by(|a, b| a.0.cmp(&b.0));
            for (_, path) in files {
                if results.len() >= max_files {
                    truncated = true;
                    break;
                }
                results.push(path);
            }
            if results.len() >= max_files {
                if !dirs.is_empty() || !queue.is_empty() {
                    truncated = true;
                }
                break;
            }
            for (_, path, dev_ino) in dirs {
                if !self.is_path_within_root(&path) {
                    continue;
                }
                if visited_dirs.insert(dev_ino) {
                    if depth + 1 > MAX_TREE_DEPTH {
                        truncated = true;
                    } else {
                        queue.push_back((path, depth + 1));
                    }
                }
            }
        }
        (results, truncated)
    }

    fn populate_preview(&mut self, path: &Path, content: &str) {
        let mut lines: Vec<String> = content
            .strip_suffix("\r\n")
            .or_else(|| content.strip_suffix('\n'))
            .unwrap_or(content)
            .split('\n')
            .map(|chunk| chunk.strip_suffix('\r').unwrap_or(chunk).to_owned())
            .collect();
        let mut line_starts = Vec::with_capacity(lines.len() + 1);
        let mut char_cursor = 0usize;
        for chunk in content.split('\n') {
            let trimmed = chunk.strip_suffix('\r').unwrap_or(chunk);
            line_starts.push((char_cursor, char_cursor + trimmed.chars().count()));
            char_cursor += chunk.chars().count() + 1;
        }
        if lines.is_empty() {
            lines.push(String::new());
            line_starts.push((0, 0));
        }

        let mut per_line = vec![Vec::new(); lines.len()];
        let all_spans = spans_for_path(path, content);
        let mut line_idx = 0usize;
        for (kind, s, e) in all_spans {
            while line_idx + 1 < line_starts.len() && line_starts[line_idx].1 <= s {
                line_idx += 1;
            }
            let mut cur = line_idx;
            while cur < lines.len() && cur < line_starts.len() {
                let (ls, le) = line_starts[cur];
                if ls >= e {
                    break;
                }
                let local_s = s.saturating_sub(ls);
                let local_e = e.min(le).saturating_sub(ls);
                if local_e > local_s {
                    per_line[cur].push((kind, local_s, local_e));
                }
                cur += 1;
            }
        }
        self.preview_lines = lines;
        self.preview_line_spans = per_line;
    }

    fn is_path_within_root(&self, candidate: &Path) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        let Ok(canon_root) = root.canonicalize() else {
            return false;
        };
        let Ok(canon_target) = candidate.canonicalize() else {
            return false;
        };
        canon_target.starts_with(&canon_root)
    }
}

pub fn is_noise_name(name: &str) -> bool {
    NOISE_NAMES.contains(&name)
}
