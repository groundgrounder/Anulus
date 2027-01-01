//! Sandboxed read-only remote directory listing and file reading scoped to a session cwd.

use crate::{orchestrator::HostError, paths::OPEN_NOFOLLOW_NONBLOCK};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

pub const MAX_REMOTE_DIR_ENTRIES: usize = 1000;
pub const MAX_REMOTE_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SCAN_ENTRIES: usize = MAX_REMOTE_DIR_ENTRIES * 4;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteEntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteDirEntry {
    pub name: String,
    pub rel_path: String,
    pub kind: RemoteEntryKind,
    pub size_bytes: u64,
    pub read_only: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteDirListing {
    pub session_id: String,
    pub rel_path: String,
    pub entries: Vec<RemoteDirEntry>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteFileContent {
    pub session_id: String,
    pub rel_path: String,
    pub content: Option<String>,
    pub is_binary: bool,
    pub truncated: bool,
    pub total_bytes: u64,
}

fn resolve_sandbox_path(root: &Path, rel_path: &str) -> Result<(PathBuf, String), HostError> {
    if rel_path.contains('\0') {
        return Err(HostError::invalid("path must not contain NUL bytes"));
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|error| HostError::invalid(format!("session root unavailable: {error}")))?;
    if !canonical_root.is_dir() {
        return Err(HostError::invalid("session root is not a directory"));
    }
    let trimmed = rel_path.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok((canonical_root, ".".to_owned()));
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return Err(HostError::invalid(
            "remote file path must be relative to the session workspace",
        ));
    }
    let mut current = canonical_root.clone();
    let mut normalized_parts = Vec::new();
    for component in candidate.components() {
        match component {
            Component::CurDir => continue,
            Component::ParentDir => {
                return Err(HostError::invalid(
                    "parent path traversal ('..') is forbidden",
                ));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(HostError::invalid(
                    "remote file path must be relative to the session workspace",
                ));
            }
            Component::Normal(segment) => {
                current.push(segment);
                let meta = fs::symlink_metadata(&current)
                    .map_err(|error| HostError::invalid(format!("path unavailable: {error}")))?;
                if meta.file_type().is_symlink() {
                    let resolved = current.canonicalize().map_err(|error| {
                        HostError::invalid(format!("symbolic link cannot be resolved: {error}"))
                    })?;
                    if !resolved.starts_with(&canonical_root) {
                        return Err(HostError::invalid(
                            "symbolic link escapes the session workspace",
                        ));
                    }
                    current = resolved;
                } else if !current.starts_with(&canonical_root) {
                    return Err(HostError::invalid("path escapes the session workspace"));
                }
                normalized_parts.push(segment.to_string_lossy().into_owned());
            }
        }
    }
    let normalized = if normalized_parts.is_empty() {
        ".".to_owned()
    } else {
        normalized_parts.join("/")
    };
    Ok((current, normalized))
}

pub(crate) fn list_dir(
    session_id: &str,
    root: &Path,
    rel_path: &str,
    max_entries: usize,
) -> Result<RemoteDirListing, HostError> {
    let limit = max_entries.min(MAX_REMOTE_DIR_ENTRIES);
    let (target, normalized_rel) = resolve_sandbox_path(root, rel_path)?;
    let meta = fs::symlink_metadata(&target)
        .map_err(|error| HostError::invalid(format!("directory unavailable: {error}")))?;
    if !meta.is_dir() {
        return Err(HostError::invalid("target path is not a directory"));
    }
    let read_dir = fs::read_dir(&target).map_err(HostError::operation)?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for (seen, item) in read_dir.enumerate() {
        if seen >= MAX_SCAN_ENTRIES {
            truncated = true;
            break;
        }
        let item = item.map_err(HostError::operation)?;
        let entry_path = item.path();
        let entry_meta = match fs::symlink_metadata(&entry_path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        let ft = entry_meta.file_type();
        let (kind, read_only) = if ft.is_symlink() {
            (RemoteEntryKind::Symlink, true)
        } else if ft.is_dir() {
            (
                RemoteEntryKind::Directory,
                (entry_meta.permissions().mode() & 0o222) == 0,
            )
        } else if ft.is_file() {
            (
                RemoteEntryKind::File,
                (entry_meta.permissions().mode() & 0o222) == 0,
            )
        } else {
            (RemoteEntryKind::Other, true)
        };
        let name = item.file_name().to_string_lossy().into_owned();
        let child_rel = if normalized_rel == "." {
            name.clone()
        } else {
            format!("{normalized_rel}/{name}")
        };
        entries.push(RemoteDirEntry {
            name,
            rel_path: child_rel,
            kind,
            size_bytes: entry_meta.len(),
            read_only,
        });
    }
    entries.sort_by(|a, b| {
        let dir_order = |kind: RemoteEntryKind| match kind {
            RemoteEntryKind::Directory => 0u8,
            _ => 1u8,
        };
        dir_order(a.kind)
            .cmp(&dir_order(b.kind))
            .then_with(|| a.name.cmp(&b.name))
    });
    if entries.len() > limit {
        entries.truncate(limit);
        truncated = true;
    }
    Ok(RemoteDirListing {
        session_id: session_id.to_owned(),
        rel_path: normalized_rel,
        entries,
        truncated,
    })
}

pub(crate) fn read_file(
    session_id: &str,
    root: &Path,
    rel_path: &str,
    max_bytes: usize,
) -> Result<RemoteFileContent, HostError> {
    let limit = max_bytes.min(MAX_REMOTE_FILE_BYTES);
    let (target, normalized_rel) = resolve_sandbox_path(root, rel_path)?;
    if normalized_rel == "." {
        return Err(HostError::invalid("target path is a directory"));
    }
    let meta = fs::symlink_metadata(&target)
        .map_err(|error| HostError::invalid(format!("file unavailable: {error}")))?;
    if !meta.is_file() {
        return Err(HostError::invalid("target path is not a regular file"));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(&target)
        .map_err(|error| HostError::invalid(format!("cannot open file: {error}")))?;
    let opened_meta = file
        .metadata()
        .map_err(|error| HostError::invalid(format!("cannot stat file: {error}")))?;
    if !opened_meta.is_file() {
        return Err(HostError::invalid("target path is not a regular file"));
    }
    let total_bytes = opened_meta.len();
    let mut buf = Vec::new();
    file.take(limit.saturating_add(1) as u64)
        .read_to_end(&mut buf)
        .map_err(HostError::operation)?;
    let truncated = if buf.len() > limit {
        buf.truncate(limit);
        true
    } else {
        total_bytes > buf.len() as u64
    };
    if buf.contains(&0) {
        return Ok(RemoteFileContent {
            session_id: session_id.to_owned(),
            rel_path: normalized_rel,
            content: None,
            is_binary: true,
            truncated: false,
            total_bytes,
        });
    }
    match std::str::from_utf8(&buf) {
        Ok(text) => Ok(RemoteFileContent {
            session_id: session_id.to_owned(),
            rel_path: normalized_rel,
            content: Some(text.to_owned()),
            is_binary: false,
            truncated,
            total_bytes,
        }),
        Err(error) if truncated && error.error_len().is_none() => {
            let valid = std::str::from_utf8(&buf[..error.valid_up_to()]).unwrap_or_default();
            Ok(RemoteFileContent {
                session_id: session_id.to_owned(),
                rel_path: normalized_rel,
                content: Some(valid.to_owned()),
                is_binary: false,
                truncated: true,
                total_bytes,
            })
        }
        Err(_) => Ok(RemoteFileContent {
            session_id: session_id.to_owned(),
            rel_path: normalized_rel,
            content: None,
            is_binary: true,
            truncated: false,
            total_bytes,
        }),
    }
}
