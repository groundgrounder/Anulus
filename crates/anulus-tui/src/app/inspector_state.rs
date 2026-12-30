//! Read-only directory listing and text preview state for the inspector slot.

use std::{fs, io::Read, path::PathBuf};

const MAX_INSPECTOR_FILE_BYTES: u64 = 128 * 1024;
const MAX_INSPECTOR_LINES: usize = 200;
const MAX_INSPECTOR_ENTRIES: usize = 200;

#[derive(Clone, Debug)]
pub struct InspectorEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Default)]
pub struct InspectorState {
    pub root: Option<PathBuf>,
    pub entries: Vec<InspectorEntry>,
    pub selected_file: Option<PathBuf>,
    pub preview_lines: Vec<String>,
    pub preview_truncated: bool,
    pub preview_binary: bool,
    pub dir_error: bool,
}

impl InspectorState {
    pub fn load_root(&mut self, root: PathBuf) {
        if self.root.as_ref() == Some(&root) && (!self.entries.is_empty() || self.dir_error) {
            return;
        }
        self.root = Some(root.clone());
        self.selected_file = None;
        self.preview_lines.clear();
        self.preview_truncated = false;
        self.preview_binary = false;
        self.entries.clear();
        self.dir_error = false;
        let Ok(read_dir) = fs::read_dir(&root) else {
            self.dir_error = true;
            return;
        };
        let mut items = Vec::new();
        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            let path = entry.path();
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            items.push(InspectorEntry { name, path, is_dir });
        }
        items.sort_by(|a, b| {
            (!a.is_dir)
                .cmp(&(!b.is_dir))
                .then_with(|| a.name.cmp(&b.name))
        });
        items.truncate(MAX_INSPECTOR_ENTRIES);
        self.entries = items;
    }

    pub fn open_file(&mut self, path: PathBuf) {
        self.selected_file = Some(path.clone());
        self.preview_lines.clear();
        self.preview_truncated = false;
        self.preview_binary = false;
        let Ok(file) = fs::File::open(&path) else {
            return;
        };
        let mut buf = Vec::new();
        if file
            .take(MAX_INSPECTOR_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .is_err()
        {
            return;
        }
        if buf.contains(&0) {
            self.preview_binary = true;
            return;
        }
        let byte_truncated = buf.len() as u64 > MAX_INSPECTOR_FILE_BYTES;
        if byte_truncated {
            buf.truncate(MAX_INSPECTOR_FILE_BYTES as usize);
        }
        let content = String::from_utf8_lossy(&buf);
        for (idx, line) in content.lines().enumerate() {
            if idx >= MAX_INSPECTOR_LINES {
                self.preview_truncated = true;
                break;
            }
            self.preview_lines.push(line.to_owned());
        }
        if byte_truncated {
            self.preview_truncated = true;
        }
    }

    pub fn clear_preview(&mut self) {
        self.selected_file = None;
        self.preview_lines.clear();
        self.preview_truncated = false;
        self.preview_binary = false;
    }
}
