//! Private, local storage for protocol session metadata and transcripts.

use crate::{
    ProtocolKind, Role,
    orchestrator::{HostError, RuntimeOutputFilter},
    paths::identifier,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, DirBuilder, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

type Result<T> = std::result::Result<T, HostError>;

const MAX_TRANSCRIPT: usize = 8 * 1024 * 1024;
const MAX_TRANSCRIPT_INPUT: usize = 32 * 1024 * 1024;
const MAX_OPENING_META: usize = 256 * 1024;
const FORMAT: u32 = 1;
const RETAINED_TEXT_BYTES: usize = 4096;

/// Bound an Anulus v1 transcript without changing JSON already within the limit.
pub fn trim_transcript_json(json: &str, max_bytes: usize) -> Result<(String, bool)> {
    if json.len() > MAX_TRANSCRIPT_INPUT {
        return Err(HostError::invalid("transcript exceeds 32 MiB input limit"));
    }
    if json.len() <= max_bytes {
        serde_json::from_str::<serde::de::IgnoredAny>(json)
            .map_err(|_| HostError::invalid("invalid transcript JSON"))?;
        return Ok((json.to_owned(), false));
    }
    use serde_json::Value;
    let too_large = || HostError::invalid("transcript cannot fit within the size limit");
    let mut root: Value =
        serde_json::from_str(json).map_err(|_| HostError::invalid("invalid transcript JSON"))?;
    let object = root.as_object_mut().ok_or_else(too_large)?;
    if object.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(too_large());
    }
    let mut entries = match object.insert("entries".into(), Value::Array(Vec::new())) {
        Some(Value::Array(entries)) => entries,
        _ => return Err(too_large()),
    };
    object.insert("truncated".into(), Value::Bool(true));
    let mut length = root.to_string().len();
    if length > max_bytes {
        return Err(too_large());
    }
    let mut sizes: Vec<_> = entries
        .iter()
        .map(|entry| entry.to_string().len())
        .collect();
    length += sizes.iter().sum::<usize>() + entries.len().saturating_sub(1);

    for field in ["tools", "thoughts"] {
        for (entry, size) in entries.iter_mut().zip(&mut sizes) {
            if length <= max_bytes {
                break;
            }
            if entry["kind"] != "assistant" {
                continue;
            }
            let Some(items) = entry.get_mut(field).and_then(Value::as_array_mut) else {
                continue;
            };
            for item in items {
                let target = if field == "tools" {
                    item.get_mut("output")
                } else {
                    Some(item)
                };
                let Some(Value::String(text)) = target else {
                    continue;
                };
                if text.len() <= RETAINED_TEXT_BYTES + '…'.len_utf8() {
                    continue;
                }
                let before = serde_json::to_string(text).map_err(operation)?.len();
                text.truncate(text.floor_char_boundary(RETAINED_TEXT_BYTES));
                text.push('…');
                let saved = before - serde_json::to_string(text).map_err(operation)?.len();
                *size -= saved;
                length -= saved;
                if length <= max_bytes {
                    break;
                }
            }
        }
    }
    let mut removed = 0;
    while length > max_bytes {
        length -= sizes[removed] + usize::from(removed + 1 < sizes.len());
        removed += 1;
    }
    entries.drain(..removed);
    root["entries"] = Value::Array(entries);
    let output = root.to_string();
    debug_assert_eq!(output.len(), length);
    Ok((output, true))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HistorySessionStatus {
    Running,
    Exited,
    Interrupted,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionHistoryEntry {
    pub format: u32,
    pub session_id: String,
    pub workspace: String,
    pub role: Role,
    pub engine: String,
    pub adapter: ProtocolKind,
    pub external_session_id: Option<String>,
    pub label: Option<String>,
    pub title: String,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief_version: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub status: HistorySessionStatus,
    pub has_transcript: bool,
}

/// Origin metadata for an `L2_INTERACTIVE` session opened via `anulus_open_session`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionOrigin {
    pub host_id: String,
    pub session_id: String,
}

/// Persisted handoff metadata for a session opened via `anulus_open_session`:
/// its `opened_by` origin and any unsubmitted `initial_draft` when `auto_submit = false`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionOpeningMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<SessionOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_draft: Option<String>,
}

pub(crate) struct HistoryStore {
    root: PathBuf,
    records: Mutex<BTreeMap<String, Record>>,
    startup_diagnostics: Mutex<BTreeMap<String, String>>,
    next_version: AtomicU64,
}

struct Record {
    entry: SessionHistoryEntry,
    needs_title: bool,
    transcript_version: u64,
    opening: Option<SessionOpeningMeta>,
}

impl HistoryStore {
    pub(crate) fn open(root: PathBuf) -> Result<Self> {
        Self::open_with_writer(root, write_meta)
    }

    fn open_with_writer(
        root: PathBuf,
        mut write_meta_fn: impl FnMut(&Path, &SessionHistoryEntry) -> Result<()>,
    ) -> Result<Self> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)
            .map_err(operation)?;
        let root = root.join("sessions");
        create_directory(&root)?;
        let mut records = BTreeMap::new();
        let mut startup_diagnostics = BTreeMap::new();
        for file in fs::read_dir(&root).map_err(operation)? {
            let file = file.map_err(operation)?;
            let Ok(id) = file.file_name().into_string() else {
                continue;
            };
            if !identifier(&id) || !file.file_type().map_err(operation)?.is_dir() {
                continue;
            }
            let directory = file.path();
            let meta = directory.join("meta.json");
            let Ok(source) = read_regular(&meta, MAX_TRANSCRIPT) else {
                continue;
            };
            let Ok(mut entry) = serde_json::from_str::<SessionHistoryEntry>(&source) else {
                continue;
            };
            if entry.format != FORMAT || entry.session_id != id {
                continue;
            }
            entry.has_transcript = regular_file(&directory.join("transcript.json"));
            if entry.status == HistorySessionStatus::Running {
                entry.status = HistorySessionStatus::Interrupted;
                if let Err(error) = write_meta_fn(&directory, &entry) {
                    startup_diagnostics.insert(
                        format!("history:{id}"),
                        format!("skipped history session {id}: {error}"),
                    );
                    continue;
                }
            }
            let opening = read_opening_meta(&directory);
            records.insert(
                id,
                Record {
                    entry,
                    needs_title: false,
                    transcript_version: 0,
                    opening,
                },
            );
        }
        Ok(Self {
            root,
            records: Mutex::new(records),
            startup_diagnostics: Mutex::new(startup_diagnostics),
            next_version: AtomicU64::new(0),
        })
    }

    pub(crate) fn take_startup_diagnostics(&self) -> BTreeMap<String, String> {
        std::mem::take(&mut *self.startup_diagnostics.lock().unwrap())
    }

    pub(crate) fn start(&self, mut entry: SessionHistoryEntry, resume: bool) -> Result<()> {
        let mut records = self.records.lock().unwrap();
        if resume {
            let record = records.get_mut(&entry.session_id).ok_or_else(unknown)?;
            if record.entry.status == HistorySessionStatus::Running {
                return Err(HostError::invalid("history session is already running"));
            }
            entry = record.entry.clone();
            entry.status = HistorySessionStatus::Running;
            touch(&mut entry);
            write_meta(&self.directory(&entry.session_id)?, &entry)?;
            record.entry = entry;
            return Ok(());
        }
        if records.contains_key(&entry.session_id) {
            return Err(HostError::invalid("session ID already exists"));
        }
        let directory = self.directory(&entry.session_id)?;
        DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(operation)?;
        entry.format = FORMAT;
        entry.created_at_ms = now();
        entry.updated_at_ms = entry.created_at_ms;
        let has_preset_title = !entry.title.trim().is_empty();
        entry.title = if has_preset_title {
            title(&entry.title)
        } else {
            title(entry.label.as_deref().unwrap_or(&entry.session_id))
        };
        if let Err(error) = write_meta(&directory, &entry) {
            let _ = fs::remove_dir(&directory);
            return Err(error);
        }
        records.insert(
            entry.session_id.clone(),
            Record {
                entry,
                needs_title: !has_preset_title,
                transcript_version: 0,
                opening: None,
            },
        );
        Ok(())
    }

    pub(crate) fn set_opening_meta(
        &self,
        id: &str,
        mut meta: SessionOpeningMeta,
        filter: &RuntimeOutputFilter,
    ) -> Result<()> {
        if let Some(origin) = meta.opened_by.as_mut() {
            origin.host_id = filter.text(std::mem::take(&mut origin.host_id));
            origin.session_id = filter.text(std::mem::take(&mut origin.session_id));
        }
        if let Some(draft) = meta.initial_draft.as_mut() {
            *draft = filter.text(std::mem::take(draft));
        }
        let directory = self.directory(id)?;
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(id).ok_or_else(unknown)?;
        write_opening_meta(&directory, &meta)?;
        record.opening = Some(meta);
        Ok(())
    }

    pub(crate) fn get_opening_meta(&self, id: &str) -> Option<SessionOpeningMeta> {
        self.records
            .lock()
            .unwrap()
            .get(id)
            .and_then(|record| record.opening.clone())
    }

    pub(crate) fn clear_initial_draft(&self, id: &str) -> Result<()> {
        let directory = self.directory(id)?;
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(id) else {
            return Ok(());
        };
        let Some(opening) = record.opening.as_mut() else {
            return Ok(());
        };
        if opening.initial_draft.take().is_some() {
            write_opening_meta(&directory, opening)?;
        }
        Ok(())
    }

    pub(crate) fn get(&self, id: &str) -> Result<SessionHistoryEntry> {
        self.records
            .lock()
            .unwrap()
            .get(id)
            .map(|record| record.entry.clone())
            .ok_or_else(unknown)
    }

    pub(crate) fn list(&self, workspace: Option<&str>) -> Vec<SessionHistoryEntry> {
        let mut seen = HashSet::new();
        let mut entries = self
            .records
            .lock()
            .unwrap()
            .values()
            .map(|record| &record.entry)
            .filter(|entry| workspace.is_none_or(|workspace| entry.workspace == workspace))
            .filter(|entry| entry.has_transcript || usable_id(entry).is_some())
            .cloned()
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| std::cmp::Reverse((entry.has_transcript, entry.updated_at_ms)));
        entries.retain(|entry| {
            usable_id(entry).is_none_or(|id| {
                seen.insert((
                    entry.workspace.clone(),
                    entry.adapter,
                    entry.engine.clone(),
                    id.to_owned(),
                ))
            })
        });
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at_ms));
        entries
    }

    pub(crate) fn ready(&self, id: &str, external_id: String, model: Option<String>) -> Result<()> {
        self.update(id, |entry, _| {
            entry.external_session_id = Some(external_id);
            if model.is_some() {
                entry.model = model;
            }
            true
        })
        .map(drop)
    }

    pub(crate) fn first_user_message(&self, id: &str, message: &str) -> Result<()> {
        self.update(id, |entry, needs_title| {
            if !*needs_title {
                return false;
            }
            let first_line = title(message);
            if !first_line.is_empty() {
                entry.title = first_line;
            }
            *needs_title = false;
            true
        })
        .map(drop)
    }

    pub(crate) fn turn_finished(&self, id: &str, model: Option<String>) -> Result<()> {
        self.update(id, |entry, _| {
            entry.model = model;
            true
        })
        .map(drop)
    }

    pub(crate) fn discard_start(&self, id: &str) -> Result<()> {
        let mut records = self.records.lock().unwrap();
        records.remove(id);
        let directory = self.directory(id)?;
        let _ = fs::remove_file(directory.join("opening.json"));
        fs::remove_file(directory.join("meta.json")).map_err(operation)?;
        fs::remove_dir(directory).map_err(operation)
    }

    pub(crate) fn exit(&self, id: &str, clean: bool) -> Result<()> {
        self.update(id, |entry, _| {
            entry.status = if clean {
                HistorySessionStatus::Exited
            } else {
                HistorySessionStatus::Failed
            };
            true
        })
        .map(drop)
    }

    pub(crate) fn update_title(&self, id: &str, new_title: &str) -> Result<SessionHistoryEntry> {
        self.update(id, |entry, needs_title| {
            entry.title = title(new_title);
            *needs_title = entry.title.is_empty();
            if *needs_title {
                entry.title = title(entry.label.as_deref().unwrap_or(&entry.session_id));
            }
            true
        })
    }

    pub(crate) fn save_transcript(
        &self,
        id: &str,
        json: &str,
        filter: &RuntimeOutputFilter,
    ) -> Result<()> {
        let version = self.next_version.fetch_add(1, Ordering::Relaxed) + 1;
        if json.len() > MAX_TRANSCRIPT {
            return Err(HostError::invalid("transcript exceeds 8 MiB"));
        }
        let filtered = filter.scrub_json(json)?;
        if filtered.len() > MAX_TRANSCRIPT {
            return Err(HostError::invalid("transcript exceeds 8 MiB"));
        }
        let incoming_turns = json_v1_turn_count(&filtered);
        self.write_transcript(id, &filtered, version, incoming_turns)
    }

    pub(crate) fn save_transcript_bounded(
        &self,
        id: &str,
        json: &str,
        filter: &RuntimeOutputFilter,
    ) -> Result<bool> {
        if json.len() > MAX_TRANSCRIPT_INPUT {
            return Err(HostError::invalid("transcript exceeds 32 MiB input limit"));
        }
        let version = self.next_version.fetch_add(1, Ordering::Relaxed) + 1;
        let filtered = filter.scrub_json(json)?;
        let incoming_turns = json_v1_turn_count(&filtered);
        if let Some(incoming) = incoming_turns
            && self.is_transcript_regression(id, incoming)?
        {
            return Ok(false);
        }
        let (transcript, truncated) = trim_transcript_json(&filtered, MAX_TRANSCRIPT)?;
        self.write_transcript(id, &transcript, version, incoming_turns)?;
        Ok(truncated)
    }

    fn is_transcript_regression(&self, id: &str, incoming_turns: usize) -> Result<bool> {
        let directory = self.directory(id)?;
        let records = self.records.lock().unwrap();
        let record = records.get(id).ok_or_else(unknown)?;
        Ok(record.entry.has_transcript
            && read_transcript_turn_count(&directory)
                .is_some_and(|disk_turns| disk_turns != usize::MAX && incoming_turns < disk_turns))
    }

    fn write_transcript(
        &self,
        id: &str,
        json: &str,
        version: u64,
        incoming_turns: Option<usize>,
    ) -> Result<()> {
        let directory = self.directory(id)?;
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(id).ok_or_else(unknown)?;
        if version <= record.transcript_version {
            return Ok(());
        }
        if let Some(incoming) = incoming_turns
            && record.entry.has_transcript
            && read_transcript_turn_count(&directory)
                .is_some_and(|disk_turns| disk_turns != usize::MAX && incoming < disk_turns)
        {
            return Ok(());
        }
        atomic_write(&directory.join("transcript.json"), json.as_bytes())?;
        record.transcript_version = version;
        record.entry.has_transcript = true;
        touch(&mut record.entry);
        write_meta(&directory, &record.entry)
    }

    pub(crate) fn load_transcript(&self, id: &str) -> Result<Option<String>> {
        let path = self.directory(id)?.join("transcript.json");
        if !self.get(id)?.has_transcript {
            return Ok(None);
        }
        read_regular(&path, MAX_TRANSCRIPT)
            .map(Some)
            .map_err(operation)
    }

    pub(crate) fn transcript_turn_count(&self, id: &str) -> Result<Option<usize>> {
        let Some(raw) = self.load_transcript(id)? else {
            return Ok(None);
        };
        Ok(Some(json_v1_turn_count(&raw).unwrap_or(usize::MAX)))
    }

    fn update(
        &self,
        id: &str,
        change: impl FnOnce(&mut SessionHistoryEntry, &mut bool) -> bool,
    ) -> Result<SessionHistoryEntry> {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(id).ok_or_else(unknown)?;
        let mut entry = record.entry.clone();
        let mut needs_title = record.needs_title;
        if change(&mut entry, &mut needs_title) {
            touch(&mut entry);
            write_meta(&self.directory(id)?, &entry)?;
            record.entry = entry;
            record.needs_title = needs_title;
        }
        Ok(record.entry.clone())
    }

    fn directory(&self, id: &str) -> Result<PathBuf> {
        if !identifier(id) {
            return Err(HostError::invalid("invalid history session ID"));
        }
        let directory = self.root.join(id);
        match fs::symlink_metadata(&directory) {
            Ok(meta) if meta.is_dir() => Ok(directory),
            Ok(_) => Err(HostError::invalid("invalid history session directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(directory),
            Err(error) => Err(operation(error)),
        }
    }
}

pub(crate) fn usable_id(entry: &SessionHistoryEntry) -> Option<&str> {
    entry
        .external_session_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
}

fn unknown() -> HostError {
    HostError::invalid("unknown history session")
}

fn operation(error: impl std::fmt::Display) -> HostError {
    HostError::operation(format!("session history: {error}"))
}

fn title(value: &str) -> String {
    value
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(120)
        .collect()
}

fn now() -> i64 {
    chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).timestamp_millis()
}

fn touch(entry: &mut SessionHistoryEntry) {
    entry.updated_at_ms = now().max(entry.updated_at_ms);
}

fn create_directory(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) =>
        {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(operation)
        }
        Err(error) => Err(operation(error)),
    }
}

fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

fn read_regular(path: &Path, limit: usize) -> io::Result<String> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid history file",
        ));
    }
    let mut source = String::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_string(&mut source)?;
    if source.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "history file exceeds size limit",
        ));
    }
    Ok(source)
}

fn write_meta(directory: &Path, entry: &SessionHistoryEntry) -> Result<()> {
    let bytes = serde_json::to_vec(entry).map_err(operation)?;
    atomic_write(&directory.join("meta.json"), &bytes)
}

fn read_opening_meta(directory: &Path) -> Option<SessionOpeningMeta> {
    let raw = read_regular(&directory.join("opening.json"), MAX_OPENING_META).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_opening_meta(directory: &Path, meta: &SessionOpeningMeta) -> Result<()> {
    let bytes = serde_json::to_vec(meta).map_err(operation)?;
    if bytes.len() > MAX_OPENING_META {
        return Err(HostError::invalid("session opening metadata exceeds limit"));
    }
    atomic_write(&directory.join("opening.json"), &bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let directory = path
        .parent()
        .expect("history file lives in a session directory");
    let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(operation)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(operation)?;
    staged.write_all(bytes).map_err(operation)?;
    staged.as_file().sync_all().map_err(operation)?;
    staged
        .persist(path)
        .map_err(|error| operation(error.error))?;
    Ok(())
}

fn json_v1_turn_count(raw: &str) -> Option<usize> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    if value.get("version").and_then(serde_json::Value::as_u64) != Some(u64::from(FORMAT)) {
        return None;
    }
    let entries = value.get("entries").and_then(serde_json::Value::as_array)?;
    Some(
        entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry.get("kind").and_then(serde_json::Value::as_str),
                    Some("user" | "governance")
                )
            })
            .count(),
    )
}

fn read_transcript_turn_count(directory: &Path) -> Option<usize> {
    let raw = read_regular(&directory.join("transcript.json"), MAX_TRANSCRIPT).ok()?;
    Some(json_v1_turn_count(&raw).unwrap_or(usize::MAX))
}

pub(crate) fn count_submitted_turns(history: &[crate::HostSessionEvent]) -> usize {
    history
        .iter()
        .filter(|event| matches!(event, crate::HostSessionEvent::TurnSubmitted { .. }))
        .count()
}

/// Encode session events (or replay entries if no live turns occurred) into the v1 transcript format.
/// Never serializes `UserInputRequested`/`UserInputResolved` form data or secrets.
pub(crate) fn encode_session_transcript(
    history: &[crate::HostSessionEvent],
    replay: &[anulus_agent::ReplayedEntry],
    clean_exit: bool,
) -> Option<String> {
    use crate::{HostSessionEvent, TurnOrigin};
    use anulus_agent::{AgentEvent, ApprovalDisposition, ReplayedEntryKind, TurnStatus};
    use serde_json::{Map, Value, json};

    struct DraftTool {
        item_id: u64,
        title: Option<String>,
        kind: Option<String>,
        status: Option<String>,
        output: Option<String>,
    }

    #[derive(Default)]
    struct DraftAssistant {
        text: String,
        thoughts: Vec<String>,
        tools: Vec<DraftTool>,
        approvals: Vec<(String, ApprovalDisposition)>,
        status: Option<TurnStatus>,
        model: Option<String>,
        usage: Option<anulus_agent::TurnUsage>,
    }

    impl DraftAssistant {
        fn has_content(&self) -> bool {
            !self.text.trim().is_empty()
                || !self.thoughts.is_empty()
                || !self.tools.is_empty()
                || !self.approvals.is_empty()
        }

        fn into_value(self, fallback_status: TurnStatus) -> Value {
            let mut obj = Map::new();
            obj.insert("kind".into(), Value::String("assistant".into()));
            obj.insert("text".into(), Value::String(self.text));
            obj.insert(
                "thoughts".into(),
                Value::Array(self.thoughts.into_iter().map(Value::String).collect()),
            );
            obj.insert(
                "tools".into(),
                Value::Array(
                    self.tools
                        .into_iter()
                        .map(|tool| {
                            json!({
                                "title": tool.title,
                                "kind": tool.kind,
                                "status": tool.status,
                                "output": tool.output,
                            })
                        })
                        .collect(),
                ),
            );
            obj.insert(
                "approvals".into(),
                Value::Array(
                    self.approvals
                        .into_iter()
                        .map(|(title, disposition)| {
                            json!({
                                "title": title,
                                "disposition": match disposition {
                                    ApprovalDisposition::Allowed => "allowed",
                                    ApprovalDisposition::Denied => "denied",
                                    ApprovalDisposition::Cancelled => "cancelled",
                                    ApprovalDisposition::Expired => "expired",
                                },
                            })
                        })
                        .collect(),
                ),
            );
            let status = self.status.unwrap_or(fallback_status);
            obj.insert(
                "status".into(),
                Value::String(
                    match status {
                        TurnStatus::Completed => "completed",
                        TurnStatus::Cancelled => "cancelled",
                        TurnStatus::Failed => "failed",
                    }
                    .into(),
                ),
            );
            if let Some(model) = self.model {
                obj.insert("model".into(), Value::String(model));
            }
            if let Some(usage) = self.usage {
                let mut u = Map::new();
                if let Some(v) = usage.input {
                    u.insert("input".into(), json!(v));
                }
                if let Some(v) = usage.output {
                    u.insert("output".into(), json!(v));
                }
                if let Some(v) = usage.total {
                    u.insert("total".into(), json!(v));
                }
                if let Some(cost) = usage.cost
                    && cost.amount.is_finite()
                {
                    u.insert(
                        "cost".into(),
                        json!({"amount": cost.amount, "currency": cost.currency}),
                    );
                }
                if !u.is_empty() {
                    obj.insert("usage".into(), Value::Object(u));
                }
            }
            Value::Object(obj)
        }
    }

    let fallback_status = if clean_exit {
        TurnStatus::Completed
    } else {
        TurnStatus::Failed
    };
    let mut entries: Vec<Value> = Vec::new();
    let mut current: Option<DraftAssistant> = None;
    let mut pending_approvals: BTreeMap<u64, String> = BTreeMap::new();
    let mut saw_live_turn = false;
    let flush = |entries: &mut Vec<Value>, slot: &mut Option<DraftAssistant>, status| {
        if let Some(assistant) = slot.take()
            && assistant.has_content()
        {
            entries.push(assistant.into_value(status));
        }
    };

    for event in history {
        match event {
            HostSessionEvent::TurnSubmitted { text, origin, .. } => {
                saw_live_turn = true;
                flush(&mut entries, &mut current, fallback_status);
                pending_approvals.clear();
                match origin {
                    TurnOrigin::User => entries.push(json!({"kind": "user", "text": text})),
                    TurnOrigin::Dispatch | TurnOrigin::Receipt | TurnOrigin::Reply => {
                        let origin_wire = match origin {
                            TurnOrigin::Dispatch => "dispatch",
                            TurnOrigin::Receipt => "receipt",
                            TurnOrigin::Reply => "reply",
                            TurnOrigin::User => "user",
                        };
                        entries.push(
                            json!({"kind": "governance", "origin": origin_wire, "text": text}),
                        );
                    }
                }
            }
            HostSessionEvent::Agent(AgentEvent::TurnStarted { .. }) => {
                flush(&mut entries, &mut current, fallback_status);
                current = Some(DraftAssistant::default());
            }
            HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) if !text.is_empty() => {
                current
                    .get_or_insert_with(DraftAssistant::default)
                    .text
                    .push_str(text);
            }
            HostSessionEvent::Agent(AgentEvent::ThoughtDelta { text, .. })
                if !text.trim().is_empty() =>
            {
                let slot = current.get_or_insert_with(DraftAssistant::default);
                if let Some(last) = slot.thoughts.last_mut() {
                    last.push_str(text);
                } else {
                    slot.thoughts.push(text.clone());
                }
            }
            HostSessionEvent::Agent(AgentEvent::ToolUpdated(update)) => {
                let slot = current.get_or_insert_with(DraftAssistant::default);
                let output = (!update.content.is_empty()).then(|| update.content.join("\n"));
                if let Some(existing) = slot
                    .tools
                    .iter_mut()
                    .find(|tool| tool.item_id == update.item.0)
                {
                    if update.title.is_some() {
                        existing.title.clone_from(&update.title);
                    }
                    if update.kind.is_some() {
                        existing.kind.clone_from(&update.kind);
                    }
                    if update.status.is_some() {
                        existing.status.clone_from(&update.status);
                    }
                    if output.is_some() {
                        existing.output = output;
                    }
                } else {
                    slot.tools.push(DraftTool {
                        item_id: update.item.0,
                        title: update.title.clone(),
                        kind: update.kind.clone(),
                        status: update.status.clone(),
                        output,
                    });
                }
            }
            HostSessionEvent::Agent(AgentEvent::ApprovalRequested(request)) => {
                pending_approvals.insert(
                    request.id.0,
                    request
                        .title
                        .clone()
                        .unwrap_or_else(|| "Approval request".into()),
                );
            }
            HostSessionEvent::Agent(AgentEvent::ApprovalResolved { id, disposition }) => {
                let title = pending_approvals
                    .remove(&id.0)
                    .unwrap_or_else(|| "Approval request".into());
                current
                    .get_or_insert_with(DraftAssistant::default)
                    .approvals
                    .push((title, *disposition));
            }
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                status,
                usage,
                resolved_model,
                ..
            }) => {
                let slot = current.get_or_insert_with(DraftAssistant::default);
                slot.status = Some(*status);
                if let Some(model) = resolved_model {
                    slot.model = Some(model.0.clone());
                }
                if usage.is_some() {
                    slot.usage.clone_from(usage);
                }
                flush(&mut entries, &mut current, *status);
            }
            _ => {}
        }
    }
    flush(&mut entries, &mut current, fallback_status);

    if entries.is_empty() && !saw_live_turn && !replay.is_empty() {
        for item in replay {
            match item.kind {
                ReplayedEntryKind::UserMessage => {
                    flush(&mut entries, &mut current, TurnStatus::Completed);
                    if let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty()) {
                        entries.push(json!({"kind": "user", "text": text}));
                    }
                }
                ReplayedEntryKind::AgentMessage => {
                    if let Some(text) = item.text.as_deref().filter(|t| !t.is_empty()) {
                        current
                            .get_or_insert_with(DraftAssistant::default)
                            .text
                            .push_str(text);
                    }
                }
                ReplayedEntryKind::AgentThought => {
                    if let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty()) {
                        current
                            .get_or_insert_with(DraftAssistant::default)
                            .thoughts
                            .push(text.to_owned());
                    }
                }
                ReplayedEntryKind::Tool => {
                    let output = (!item.content.is_empty()).then(|| item.content.join("\n"));
                    current
                        .get_or_insert_with(DraftAssistant::default)
                        .tools
                        .push(DraftTool {
                            item_id: 0,
                            title: item.title.clone(),
                            kind: item.tool_kind.clone(),
                            status: item.status.clone(),
                            output,
                        });
                }
            }
        }
        flush(&mut entries, &mut current, TurnStatus::Completed);
    }

    (!entries.is_empty()).then(|| json!({"version": FORMAT, "entries": entries}).to_string())
}

/// Lazily reconstruct lightweight session events from a persisted v1 transcript without caching them in memory.
pub(crate) fn decode_transcript_events(
    raw: &str,
    exit: Option<&crate::SessionExit>,
) -> Vec<crate::HostSessionEvent> {
    use crate::{HostSessionEvent, TurnOrigin};
    use anulus_agent::{AgentEvent, ExitOutcome, ItemId, ModelId, ToolUpdate, TurnId, TurnStatus};
    use serde_json::Value;

    let mut events = Vec::new();
    if let Ok(value) = serde_json::from_str::<Value>(raw)
        && value.get("version").and_then(Value::as_u64) == Some(u64::from(FORMAT))
        && let Some(entries) = value.get("entries").and_then(Value::as_array)
    {
        let mut turn_serial: u64 = 0;
        let mut item_serial: u64 = 0;
        for entry in entries {
            match entry.get("kind").and_then(Value::as_str) {
                Some("user") => {
                    if let Some(text) = entry.get("text").and_then(Value::as_str) {
                        turn_serial += 1;
                        events.push(HostSessionEvent::TurnSubmitted {
                            turn: TurnId(turn_serial),
                            text: text.to_owned(),
                            origin: TurnOrigin::User,
                        });
                    }
                }
                Some("governance") => {
                    if let Some(text) = entry.get("text").and_then(Value::as_str) {
                        turn_serial += 1;
                        let origin = match entry.get("origin").and_then(Value::as_str) {
                            Some("dispatch") => TurnOrigin::Dispatch,
                            Some("receipt") => TurnOrigin::Receipt,
                            Some("reply") => TurnOrigin::Reply,
                            _ => TurnOrigin::User,
                        };
                        events.push(HostSessionEvent::TurnSubmitted {
                            turn: TurnId(turn_serial),
                            text: text.to_owned(),
                            origin,
                        });
                    }
                }
                Some("assistant") => {
                    if turn_serial == 0 {
                        turn_serial = 1;
                    }
                    let turn = TurnId(turn_serial);
                    events.push(HostSessionEvent::Agent(AgentEvent::TurnStarted { turn }));
                    if let Some(thoughts) = entry.get("thoughts").and_then(Value::as_array) {
                        for thought in thoughts.iter().filter_map(Value::as_str) {
                            if !thought.is_empty() {
                                item_serial += 1;
                                events.push(HostSessionEvent::Agent(AgentEvent::ThoughtDelta {
                                    turn,
                                    item: ItemId(item_serial),
                                    text: thought.to_owned(),
                                }));
                            }
                        }
                    }
                    if let Some(tools) = entry.get("tools").and_then(Value::as_array) {
                        for tool in tools {
                            item_serial += 1;
                            let content = tool
                                .get("output")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                                .map(|text| vec![text.to_owned()])
                                .unwrap_or_default();
                            events.push(HostSessionEvent::Agent(AgentEvent::ToolUpdated(
                                ToolUpdate {
                                    turn,
                                    item: ItemId(item_serial),
                                    kind: tool
                                        .get("kind")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                    title: tool
                                        .get("title")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                    status: tool
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                    structured_content: Vec::new(),
                                    content,
                                    subagent: None,
                                },
                            )));
                        }
                    }
                    if let Some(text) = entry.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        item_serial += 1;
                        events.push(HostSessionEvent::Agent(AgentEvent::TextDelta {
                            turn,
                            item: ItemId(item_serial),
                            text: text.to_owned(),
                        }));
                    }
                    let status = match entry.get("status").and_then(Value::as_str) {
                        Some("cancelled") => TurnStatus::Cancelled,
                        Some("failed") => TurnStatus::Failed,
                        _ => TurnStatus::Completed,
                    };
                    let resolved_model = entry
                        .get("model")
                        .and_then(Value::as_str)
                        .map(|m| ModelId(m.to_owned()));
                    events.push(HostSessionEvent::Agent(AgentEvent::TurnFinished {
                        turn,
                        status,
                        usage: None,
                        resolved_model,
                    }));
                }
                _ => {}
            }
        }
    }
    if let Some(exit) = exit {
        events.push(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
            code: exit.exit_code,
            signal: exit.signal,
            requested: true,
            group_reaped: true,
        })));
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn entry(id: &str, workspace: &str, adapter: ProtocolKind) -> SessionHistoryEntry {
        SessionHistoryEntry {
            format: FORMAT,
            session_id: id.into(),
            workspace: workspace.into(),
            role: Role::L3,
            engine: "example".into(),
            adapter,
            external_session_id: None,
            label: Some("Local session".into()),
            title: String::new(),
            model: None,
            job_id: None,
            task_id: None,
            brief_version: None,
            created_at_ms: 0,
            updated_at_ms: 0,
            status: HistorySessionStatus::Running,
            has_transcript: false,
        }
    }

    #[test]
    fn history_loads_valid_records_and_repairs_unclean_shutdowns() {
        let root = tempfile::tempdir().unwrap();
        let store = HistoryStore::open(root.path().into()).unwrap();
        store
            .start(entry("one", "first", ProtocolKind::Acp), false)
            .unwrap();
        store.ready("one", "engine-one".into(), None).unwrap();
        let title = format!("{}\nsecond line", "界".repeat(150));
        store.first_user_message("one", &title).unwrap();
        store
            .first_user_message("one", "Ignore once a title exists")
            .unwrap();
        assert_eq!(store.get("one").unwrap().title, "界".repeat(120));
        assert_eq!(
            store
                .update_title("one", &title)
                .unwrap()
                .title
                .chars()
                .count(),
            120
        );

        let exact = format!("\"{}\"", "a".repeat(MAX_TRANSCRIPT - 2));
        store
            .save_transcript("one", &exact, &RuntimeOutputFilter::default())
            .unwrap();
        assert!(
            store
                .save_transcript("one", &format!("{exact} "), &RuntimeOutputFilter::default())
                .unwrap_err()
                .to_string()
                .contains("8 MiB")
        );
        assert!(
            store
                .save_transcript("one", "[}", &RuntimeOutputFilter::default())
                .unwrap_err()
                .to_string()
                .contains("invalid transcript JSON")
        );
        assert_eq!(
            store.load_transcript("one").unwrap().as_deref(),
            Some(exact.as_str())
        );
        let directory = root.path().join("sessions/one");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&directory), 0o700);
        for name in ["meta.json", "transcript.json"] {
            assert_eq!(mode(&directory.join(name)), 0o600);
        }
        let broken = root.path().join("sessions/broken");
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join("meta.json"), "invalid metadata").unwrap();
        drop(store);
        let store = HistoryStore::open(root.path().into()).unwrap();
        let entries = store.list(None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].status, HistorySessionStatus::Interrupted);
        let disk: SessionHistoryEntry =
            serde_json::from_slice(&fs::read(directory.join("meta.json")).unwrap()).unwrap();
        assert_eq!(disk, entries[0]);
        assert_eq!(
            store.load_transcript("one").unwrap().as_deref(),
            Some(exact.as_str())
        );
    }

    #[test]
    fn bounded_transcript_trims_tools_then_thoughts_then_oldest_entries() {
        use serde_json::{Value, json};
        let tool = "界".repeat(2000);
        let thought = "語".repeat(2000);
        let sample = json!({"version":1,"entries":[
            {"kind":"user","text":"oldest"},
            {"kind":"assistant","tools":[{"output":tool}],"thoughts":[thought]},
            {"kind":"user","text":"newest"}
        ]})
        .to_string();
        let (tool_trimmed, true) = trim_transcript_json(&sample, sample.len() - 1).unwrap() else {
            panic!("expected a trimmed tool");
        };
        let tool_only: Value = serde_json::from_str(&tool_trimmed).unwrap();
        assert_eq!(
            tool_only["entries"][1]["tools"][0]["output"],
            format!("{}…", "界".repeat(1365))
        );
        assert_eq!(tool_only["entries"][1]["thoughts"][0], thought);
        let (trimmed, true) = trim_transcript_json(&sample, tool_trimmed.len() - 1000).unwrap()
        else {
            panic!("expected a trimmed thought");
        };
        let both: Value = serde_json::from_str(&trimmed).unwrap();
        assert_eq!(
            both["entries"][1]["thoughts"][0],
            format!("{}…", "語".repeat(1365))
        );
        let (evicted, _) = trim_transcript_json(&sample, trimmed.len() - 1).unwrap();
        let evicted: Value = serde_json::from_str(&evicted).unwrap();
        assert_eq!(evicted["entries"].as_array().unwrap().len(), 2);
        assert_eq!(evicted["entries"][1]["text"], "newest");
        assert_eq!(evicted["truncated"], true);

        let root = tempfile::tempdir().unwrap();
        let store = HistoryStore::open(root.path().into()).unwrap();
        store
            .start(entry("one", "first", ProtocolKind::Acp), false)
            .unwrap();
        let filter = RuntimeOutputFilter::default();
        let exact = format!(r#""{}""#, "a".repeat(MAX_TRANSCRIPT - 2));
        assert!(
            !store
                .save_transcript_bounded("one", &exact, &filter)
                .unwrap()
        );
        assert_eq!(
            store.load_transcript("one").unwrap().as_deref(),
            Some(exact.as_str())
        );
        let large = json!({"version":1,"entries":[
            {"kind":"user","text":"x".repeat(MAX_TRANSCRIPT)}, {"kind":"user","text":"last"}
        ]})
        .to_string();
        assert!(
            store
                .save_transcript_bounded("one", &large, &filter)
                .unwrap()
        );
        let stored = store.load_transcript("one").unwrap().unwrap();
        assert!(stored.len() <= MAX_TRANSCRIPT);
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap()["entries"][0]["text"],
            "last"
        );
        let file = root.path().join("sessions/one/transcript.json");
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn trim_transcript_json_matches_exact_serialized_bytes_and_rejects_oversized_input() {
        use serde_json::{Value, json};

        let pretty = serde_json::to_string_pretty(&json!({
            "version": 1,
            "entries": [
                {"kind": "user", "text": "alpha"},
                {"kind": "user", "text": "beta"}
            ]
        }))
        .unwrap();
        let expected_two = json!({
            "version": 1,
            "entries": [
                {"kind": "user", "text": "alpha"},
                {"kind": "user", "text": "beta"}
            ],
            "truncated": true
        })
        .to_string();
        assert!(pretty.len() > expected_two.len());

        // Exact byte fit keeps both entries without over-evicting by 2 bytes.
        let (kept_both, truncated) = trim_transcript_json(&pretty, expected_two.len()).unwrap();
        assert!(truncated);
        assert_eq!(kept_both.len(), expected_two.len());
        let parsed: Value = serde_json::from_str(&kept_both).unwrap();
        assert_eq!(parsed["entries"].as_array().unwrap().len(), 2);

        // One byte smaller evicts only the oldest entry and keeps the newest entry intact.
        let (kept_one, truncated) = trim_transcript_json(&pretty, expected_two.len() - 1).unwrap();
        assert!(truncated);
        assert!(kept_one.len() < expected_two.len());
        let parsed: Value = serde_json::from_str(&kept_one).unwrap();
        assert_eq!(parsed["entries"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["entries"][0]["text"], "beta");

        // Oversized (> 32 MiB) malformed JSON is rejected immediately before parsing.
        let oversized = "{".repeat(MAX_TRANSCRIPT_INPUT + 1);
        let err = trim_transcript_json(&oversized, MAX_TRANSCRIPT).unwrap_err();
        assert!(err.to_string().contains("32 MiB"), "{err}");

        let root = tempfile::tempdir().unwrap();
        let store = HistoryStore::open(root.path().into()).unwrap();
        store
            .start(entry("huge", "first", ProtocolKind::Acp), false)
            .unwrap();
        let err = store
            .save_transcript_bounded("huge", &oversized, &RuntimeOutputFilter::default())
            .unwrap_err();
        assert!(err.to_string().contains("32 MiB"), "{err}");
    }

    #[test]
    fn history_deduplicates_only_within_the_same_workspace_engine_and_adapter() {
        let root = tempfile::tempdir().unwrap();
        let store = HistoryStore::open(root.path().into()).unwrap();
        for (id, workspace, engine, adapter) in [
            ("a", "first", "engine", ProtocolKind::Acp),
            ("b", "first", "other", ProtocolKind::Acp),
            ("c", "second", "engine", ProtocolKind::Acp),
            ("d", "first", "engine", ProtocolKind::Codex),
            ("e", "first", "engine", ProtocolKind::Acp),
        ] {
            let mut record = entry(id, workspace, adapter);
            record.engine = engine.into();
            store.start(record, false).unwrap();
            store.ready(id, "same-id".into(), None).unwrap();
        }
        assert_eq!(store.list(None).len(), 4);
        assert_eq!(store.list(Some("first")).len(), 3);
        assert_eq!(store.list(Some("second"))[0].session_id, "c");
    }

    #[test]
    fn late_older_transcript_cannot_overwrite_a_committed_version() {
        let root = tempfile::tempdir().unwrap();
        let store = HistoryStore::open(root.path().into()).unwrap();
        store
            .start(entry("one", "first", ProtocolKind::Acp), false)
            .unwrap();
        let older = store.next_version.fetch_add(1, Ordering::Relaxed) + 1;
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                store.write_transcript("one", "[1]", older, None).unwrap();
            });
            store
                .save_transcript("one", "[2]", &RuntimeOutputFilter::default())
                .unwrap();
            barrier.wait();
        });
        assert_eq!(
            store.load_transcript("one").unwrap().as_deref(),
            Some("[2]")
        );
    }

    #[test]
    fn monotonic_v1_guard_rejects_fewer_turns_without_overwriting_newer_disk_snapshot() {
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let store = HistoryStore::open(root.path().into()).unwrap();
        store
            .start(entry("mono", "first", ProtocolKind::Acp), false)
            .unwrap();
        let filter = RuntimeOutputFilter::default();

        let two_turns = json!({
            "version": 1,
            "entries": [
                {"kind": "user", "text": "first"},
                {"kind": "assistant", "text": "reply 1", "thoughts": [], "tools": [], "approvals": [], "status": "completed"},
                {"kind": "governance", "origin": "reply", "text": "second"},
                {"kind": "assistant", "text": "reply 2", "thoughts": [], "tools": [], "approvals": [], "status": "completed"}
            ]
        })
        .to_string();
        let one_turn = json!({
            "version": 1,
            "entries": [
                {"kind": "user", "text": "stale"},
                {"kind": "assistant", "text": "stale reply", "thoughts": [], "tools": [], "approvals": [], "status": "completed"}
            ]
        })
        .to_string();
        let three_turns = json!({
            "version": 1,
            "entries": [
                {"kind": "user", "text": "first"},
                {"kind": "user", "text": "second"},
                {"kind": "user", "text": "third"}
            ]
        })
        .to_string();

        assert!(
            !store
                .save_transcript_bounded("mono", &two_turns, &filter)
                .unwrap()
        );
        assert_eq!(store.transcript_turn_count("mono").unwrap(), Some(2));

        // Both save_transcript and save_transcript_bounded ignore strictly older snapshots.
        store.save_transcript("mono", &one_turn, &filter).unwrap();
        assert_eq!(
            store.load_transcript("mono").unwrap().as_deref(),
            Some(two_turns.as_str())
        );
        assert!(
            !store
                .save_transcript_bounded("mono", &one_turn, &filter)
                .unwrap()
        );
        assert_eq!(
            store.load_transcript("mono").unwrap().as_deref(),
            Some(two_turns.as_str())
        );

        // Advancing forward still succeeds.
        assert!(
            !store
                .save_transcript_bounded("mono", &three_turns, &filter)
                .unwrap()
        );
        assert_eq!(store.transcript_turn_count("mono").unwrap(), Some(3));
        assert_eq!(
            store.load_transcript("mono").unwrap().as_deref(),
            Some(three_turns.as_str())
        );
    }

    #[test]
    fn deduplication_prefers_transcripts_within_each_adapter_and_workspace() {
        let root = tempfile::tempdir().unwrap();
        let store = HistoryStore::open(root.path().into()).unwrap();
        for (id, workspace, kind) in [
            ("with-transcript", "first", ProtocolKind::Acp),
            ("newer", "first", ProtocolKind::Acp),
            ("codex", "first", ProtocolKind::Codex),
            ("another-workspace", "second", ProtocolKind::Acp),
        ] {
            store.start(entry(id, workspace, kind), false).unwrap();
            store.ready(id, "shared".into(), None).unwrap();
        }
        store
            .save_transcript("with-transcript", "[]", &RuntimeOutputFilter::default())
            .unwrap();
        store
            .start(entry("unusable", "first", ProtocolKind::Acp), false)
            .unwrap();
        store
            .update("newer", |entry, _| {
                entry.updated_at_ms += 1_000;
                true
            })
            .unwrap();
        store
            .update("codex", |entry, _| {
                entry.updated_at_ms += 2_000;
                true
            })
            .unwrap();
        let list = |workspace| {
            store
                .list(workspace)
                .into_iter()
                .map(|entry| entry.session_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            list(None),
            ["codex", "with-transcript", "another-workspace"]
        );
        assert_eq!(list(Some("first")), ["codex", "with-transcript"]);
        assert_eq!(list(Some("second")), ["another-workspace"]);
        assert!(list(Some("other")).is_empty());
    }

    #[test]
    fn open_skips_unwritable_running_session_with_diagnostic_without_blocking_startup() {
        let root = tempfile::tempdir().unwrap();
        let store = HistoryStore::open(root.path().into()).unwrap();
        for id in ["healthy", "readonly"] {
            store
                .start(entry(id, "first", ProtocolKind::Acp), false)
                .unwrap();
            store.ready(id, format!("ext-{id}"), None).unwrap();
        }
        drop(store);

        let ro_dir = root.path().join("sessions/readonly");
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o500)).unwrap();
        // Root containers with CAP_DAC_OVERRIDE can still create files inside 0o500 directories.
        let bypasses_dir_mode = tempfile::NamedTempFile::new_in(&ro_dir).is_ok();
        let reopened = if bypasses_dir_mode {
            None
        } else {
            Some(HistoryStore::open(root.path().into()))
        };
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o700)).unwrap();

        if let Some(reopened) = reopened {
            let reopened =
                reopened.expect("single unwritable session must not fail HistoryStore::open");
            let ids: Vec<_> = reopened
                .list(None)
                .into_iter()
                .map(|item| (item.session_id, item.status))
                .collect();
            assert_eq!(
                ids,
                vec![("healthy".into(), HistorySessionStatus::Interrupted)]
            );
            let diags = reopened.take_startup_diagnostics();
            assert!(
                diags.contains_key("history:readonly"),
                "expected startup diagnostic for unwritable session: {diags:?}"
            );
        }

        // Always verify the skip-and-diagnose contract via writer injection (including root).
        let injected_root = tempfile::tempdir().unwrap();
        let injected_store = HistoryStore::open(injected_root.path().into()).unwrap();
        for id in ["healthy", "readonly"] {
            injected_store
                .start(entry(id, "first", ProtocolKind::Acp), false)
                .unwrap();
            injected_store.ready(id, format!("ext-{id}"), None).unwrap();
        }
        drop(injected_store);

        let reopened = HistoryStore::open_with_writer(injected_root.path().into(), |dir, item| {
            if item.session_id == "readonly" {
                return Err(operation(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected write failure",
                )));
            }
            write_meta(dir, item)
        })
        .expect("single unwritable session must not fail HistoryStore::open_with_writer");
        let ids: Vec<_> = reopened
            .list(None)
            .into_iter()
            .map(|item| (item.session_id, item.status))
            .collect();
        assert_eq!(
            ids,
            vec![("healthy".into(), HistorySessionStatus::Interrupted)]
        );
        let diags = reopened.take_startup_diagnostics();
        assert!(
            diags.contains_key("history:readonly"),
            "expected startup diagnostic for unwritable session: {diags:?}"
        );
    }
}
