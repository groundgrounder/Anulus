//! Read-only planning data and the append-only, per-host execution ledger.

mod headers;
mod state;

pub use headers::{HeaderKind, LightHeader, ensure_light_header};
pub use state::{ActiveJob, DerivedTaskState, TaskStatus, derive_task_state};

use crate::{Role, guardrails::BriefVersion};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub type Timestamp = DateTime<FixedOffset>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Dispatched,
    Replied,
    Aborted,
    Delivered,
    GapBlocked,
    ExternalBlocked,
    VerifyStarted,
    VerifyPassed,
    VerifyRework,
    NeedsHuman,
    HumanSignedOff,
    LightDone,
    ManualOverride,
    HandoffStarted,
    HandoffDelivered,
    HandoffEscalated,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    Ok,
    TechBug,
    SpecGap,
    WhitelistGap,
    EnvIssue,
    HumanGate,
    ExternalDep,
    ScopeConflict,
}

impl ReasonCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::TechBug => "tech_bug",
            Self::SpecGap => "spec_gap",
            Self::WhitelistGap => "whitelist_gap",
            Self::EnvIssue => "env_issue",
            Self::HumanGate => "human_gate",
            Self::ExternalDep => "external_dep",
            Self::ScopeConflict => "scope_conflict",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    Write,
    ReadOnly,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_estimated: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Event {
    #[serde(deserialize_with = "deserialize_timestamp")]
    pub ts: Timestamp,
    pub event_id: String,
    pub host: String,
    pub task_id: String,
    pub job_id: Option<String>,
    pub batch_id: Option<String>,
    pub parent_job_id: Option<String>,
    pub session_id: Option<String>,
    pub engine_session_id: Option<String>,
    pub role: Role,
    pub access_mode: Option<AccessMode>,
    pub brief_version: Option<BriefVersion>,
    pub event: EventKind,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub model_family: Option<String>,
    pub profile: Option<String>,
    pub artifact_version: Option<String>,
    pub report_path: Option<PathBuf>,
    pub reason_code: Option<ReasonCode>,
    pub duration_sec: Option<u64>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub usage: Option<Usage>,
    pub summary: Option<String>,
}

fn deserialize_timestamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Timestamp, D::Error> {
    let value = String::deserialize(deserializer)?;
    Timestamp::parse_from_rfc3339(&value).map_err(serde::de::Error::custom)
}

#[derive(Clone, Debug, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_list")]
    pub tasks: Vec<PlanTask>,
    #[serde(default, deserialize_with = "deserialize_list")]
    pub open_questions: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_list")]
    pub issues: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_list")]
    pub decision_log: Vec<serde_json::Value>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
pub enum Tier {
    #[serde(rename = "轻量", alias = "light")]
    Light,
    #[default]
    #[serde(rename = "标准", alias = "standard")]
    Standard,
    #[serde(rename = "严格", alias = "strict")]
    Strict,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct PlanTask {
    pub id: String,
    pub title: String,
    pub phase: Option<String>,
    #[serde(default)]
    pub tier: Tier,
    pub disposition: Option<String>,
    pub due: Option<String>,
    #[serde(default, deserialize_with = "deserialize_dependencies")]
    pub depends_on: Vec<String>,
    pub notes: Option<String>,
    /// Legacy fields retained for offline reading.
    pub status: Option<String>,
    pub brief_version: Option<BriefVersion>,
    pub received_at: Option<String>,
    pub started_at: Option<String>,
    pub delivered_at: Option<String>,
    pub acceptance_date: Option<String>,
    pub report: Option<PathBuf>,
    pub acceptance_record: Option<PathBuf>,
    pub executor: Option<String>,
}

impl PlanTask {
    pub fn disposition(&self) -> &str {
        self.disposition.as_deref().unwrap_or("继续")
    }
}

fn deserialize_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_dependencies<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Dependencies {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Option::<Dependencies>::deserialize(deserializer)? {
        Some(Dependencies::One(task)) => vec![task],
        Some(Dependencies::Many(tasks)) => tasks,
        None => Vec::new(),
    })
}

#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path}: {message}")]
    Plan { path: PathBuf, message: String },
    #[error("{path}:{line}: {source}")]
    JsonLine {
        path: PathBuf,
        line: usize,
        #[source]
        source: serde_json::Error,
    },
    #[error("cannot encode ledger event: {0}")]
    Encode(#[from] serde_json::Error),
}

fn io_at(path: &Path) -> impl FnOnce(io::Error) -> LedgerError + '_ {
    move |source| LedgerError::Io {
        path: path.to_owned(),
        source,
    }
}

impl Plan {
    pub fn parse(source: &str) -> Result<Self, serde_saphyr::Error> {
        serde_saphyr::from_str(source)
    }

    pub fn load(path: &Path) -> Result<Self, LedgerError> {
        let input = fs::read_to_string(path).map_err(io_at(path))?;
        Self::parse(&input).map_err(|error| LedgerError::Plan {
            path: path.to_owned(),
            message: error.to_string(),
        })
    }
}

/// Planning workspace is supplied by the source directory. The event itself
/// keeps the protocol wire format independent of local path layout.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScopedEvent {
    pub workspace: String,
    #[serde(flatten)]
    pub event: Event,
}

#[derive(Clone, Copy, Debug)]
pub struct LedgerFile<'a> {
    pub workspace: &'a str,
    pub path: &'a Path,
}

#[derive(Clone, Copy, Debug)]
pub struct LedgerDirectory<'a> {
    pub workspace: &'a str,
    pub directory: &'a Path,
}

/// Serialize first, then append the complete line on an O_APPEND descriptor.
/// Shared/exclusive file locks coordinate this reader and concurrent writers.
pub fn append_event(path: &Path, event: &Event) -> Result<(), LedgerError> {
    let mut line = serde_json::to_vec(event)?;
    line.push(b'\n');
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(io_at(parent))?;
    }
    let mut file = File::options()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .map_err(io_at(path))?;
    file.lock().map_err(io_at(path))?;
    let length = file.metadata().map_err(io_at(path))?.len();
    if length > 0 {
        file.seek(SeekFrom::End(-1)).map_err(io_at(path))?;
        let mut last = [0];
        file.read_exact(&mut last).map_err(io_at(path))?;
        if last != [b'\n'] {
            return Err(io_at(path)(io::Error::new(
                io::ErrorKind::InvalidData,
                "existing ledger is missing its final newline",
            )));
        }
    }
    if let Err(error) = file.write_all(&line).and_then(|()| file.flush()) {
        // Restore the previous end after a short/failed write when the file
        // system still permits truncation. The lock excludes other appenders.
        if let Err(rollback) = file.set_len(length) {
            return Err(io_at(path)(io::Error::new(
                error.kind(),
                format!("append failed: {error}; rollback failed: {rollback}"),
            )));
        }
        return Err(io_at(path)(error));
    }
    Ok(())
}

pub fn read_workspace_ledgers(
    sources: &[LedgerDirectory<'_>],
) -> Result<Vec<ScopedEvent>, LedgerError> {
    let mut discovered = Vec::new();
    for source in sources {
        let entries = match fs::read_dir(source.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io_at(source.directory)(error)),
        };
        for entry in entries {
            let entry = entry.map_err(io_at(source.directory))?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "jsonl")
            {
                let kind = entry.file_type().map_err(io_at(&path))?;
                if kind.is_file() || (kind.is_symlink() && path.is_file()) {
                    discovered.push((source.workspace, path));
                }
            }
        }
    }
    let files: Vec<_> = discovered
        .iter()
        .map(|(workspace, path)| LedgerFile { workspace, path })
        .collect();
    read_ledgers(&files)
}

/// Sort by UTC instant, then event ID. For duplicated IDs the first row in
/// lexicographic (workspace, file, line) order is kept.
pub fn read_ledgers(sources: &[LedgerFile<'_>]) -> Result<Vec<ScopedEvent>, LedgerError> {
    let mut sources = sources.to_vec();
    sources.sort_unstable_by_key(|source| (source.workspace, source.path));
    let mut seen = BTreeSet::new();
    let mut events = Vec::new();
    for source in sources {
        let file = File::open(source.path).map_err(io_at(source.path))?;
        file.lock_shared().map_err(io_at(source.path))?;
        for (line_index, line) in BufReader::new(file).split(b'\n').enumerate() {
            let line = line.map_err(io_at(source.path))?;
            let event: Event =
                serde_json::from_slice(&line).map_err(|error| LedgerError::JsonLine {
                    path: source.path.to_owned(),
                    line: line_index + 1,
                    source: error,
                })?;
            if seen.insert(event.event_id.clone()) {
                events.push(ScopedEvent {
                    workspace: source.workspace.into(),
                    event,
                });
            }
        }
    }
    events.sort_by(|a, b| event_order(&a.event, &b.event));
    Ok(events)
}

pub(crate) fn event_order(a: &Event, b: &Event) -> std::cmp::Ordering {
    a.ts.cmp(&b.ts).then_with(|| a.event_id.cmp(&b.event_id))
}
