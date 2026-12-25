//! Read-only planning data and the append-only, per-host execution ledger.

mod headers;
mod state;

pub(crate) use headers::validate_report_artifact;
pub use headers::{HeaderKind, LightHeader, ensure_light_header};
pub use state::{ActiveJob, DerivedTaskState, TaskStatus, derive_task_state};

use crate::{
    Config, Role,
    bus::random_hex,
    guardrails::BriefVersion,
    paths::{identifier, resolve_artifact},
    routing::classify_model_family,
};
use chrono::{DateTime, FixedOffset, Utc};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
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
    InteractiveTurn,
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

impl Event {
    pub fn new(host: String, task_id: String, role: Role, event: EventKind) -> io::Result<Self> {
        Ok(Self {
            ts: DateTime::<Utc>::from(SystemTime::now()).fixed_offset(),
            event_id: format!("evt_{}", random_hex::<16>()?),
            host,
            task_id,
            job_id: None,
            batch_id: None,
            parent_job_id: None,
            session_id: None,
            engine_session_id: None,
            role,
            access_mode: None,
            brief_version: None,
            event,
            engine: None,
            model: None,
            model_family: None,
            profile: None,
            artifact_version: None,
            report_path: None,
            reason_code: None,
            duration_sec: None,
            exit_code: None,
            signal: None,
            usage: None,
            summary: None,
        })
    }
}

impl EventKind {
    pub const fn default_record_role(self) -> Role {
        match self {
            Self::VerifyStarted | Self::VerifyPassed | Self::VerifyRework | Self::NeedsHuman => {
                Role::Verify
            }
            Self::HandoffDelivered | Self::HandoffEscalated => Role::L2Handoff,
            Self::Delivered | Self::GapBlocked | Self::ExternalBlocked | Self::Failed => Role::L3,
            _ => Role::L2Interactive,
        }
    }
}

pub fn sanitize_host(host: &str) -> String {
    let host: String = host
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || "._-".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if identifier(&host) {
        host
    } else {
        "localhost".into()
    }
}

/// Append a manually supplied event to the governance workspace's CLI shard.
pub fn append_cli_event(
    config: &Config,
    workspace: &str,
    event: &mut Event,
) -> Result<PathBuf, LedgerError> {
    let project = config.project(workspace).map_err(|err| {
        io_at(Path::new("runs"))(io::Error::new(io::ErrorKind::InvalidInput, err))
    })?;
    let invalid =
        |message| io_at(&project.path)(io::Error::new(io::ErrorKind::InvalidInput, message));
    if !identifier(&event.task_id) {
        return Err(invalid("invalid task ID"));
    }
    if event.event == EventKind::InteractiveTurn {
        return Err(invalid(
            "interactive turns can only be recorded by the host",
        ));
    }
    if event
        .usage
        .as_ref()
        .and_then(|usage| usage.cost_usd)
        .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
    {
        return Err(invalid("cost must be finite and nonnegative"));
    }
    event.host = sanitize_host(&event.host);
    let path = resolve_artifact(
        &project.path,
        &Path::new("runs").join(format!("{}.cli.jsonl", event.host)),
    )
    .map_err(io_at(&project.path))?;
    let default_family = event
        .engine
        .as_deref()
        .and_then(|name| config.engines.get(name))
        .and_then(|engine| engine.default_family.as_deref());
    if event.model_family.is_none() && (event.model.is_some() || default_family.is_some()) {
        event.model_family = Some(classify_model_family(
            event.model.as_deref(),
            None,
            default_family,
            &config.family_rules,
        ));
    }
    append_event(&path, event)?;
    Ok(path)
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
    /// 1-based line number of this task entry in the source `plan.yaml`.
    #[serde(default)]
    pub line: Option<u32>,
}

/// A discovered `plan.yaml` file within a governance workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredPlan {
    /// Relative subproject prefix (`None` for the workspace root `plan.yaml`).
    pub project: Option<String>,
    /// POSIX-style path relative to the workspace root (e.g. `"alpha/plan.yaml"`).
    pub plan_path: String,
    /// Absolute path to the `plan.yaml` file.
    pub path: PathBuf,
}

const NON_PROJECT_DIRS: &[&str] = &[
    "prompts",
    "reports",
    "handoffs",
    "runs",
    "evidence",
    "codex",
    "archive",
    "node_modules",
    "target",
    "build",
    "dist",
    "vendor",
];

const MAX_PLAN_DISCOVERY_DEPTH: usize = 2;

/// Discover root `plan.yaml` and subproject `plan.yaml` files up to depth 2.
/// Never follows directory symlinks and skips hidden or non-project directories.
pub fn discover_plans(root: &Path) -> io::Result<Vec<DiscoveredPlan>> {
    discover_plans_with_watched_dirs(root).map(|(plans, _)| plans)
}

/// Discover root `plan.yaml` and subproject `plan.yaml` files up to depth 2,
/// returning both the sorted plans and the mtimes of `root` and every scanned
/// level-1 subdirectory so callers can validate directory caches cheaply.
#[allow(clippy::type_complexity)]
pub fn discover_plans_with_watched_dirs(
    root: &Path,
) -> io::Result<(Vec<DiscoveredPlan>, Vec<(PathBuf, SystemTime)>)> {
    let mut plans = Vec::new();
    let mut watched_dirs = Vec::new();
    let root_plan = root.join("plan.yaml");
    if is_regular_non_symlink(&root_plan) {
        plans.push(DiscoveredPlan {
            project: None,
            plan_path: "plan.yaml".into(),
            path: root_plan,
        });
    }
    let root_mtime = fs::metadata(root).and_then(|meta| meta.modified()).ok();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((plans, watched_dirs)),
        Err(error) => return Err(error),
    };
    if let Some(mtime) = root_mtime {
        watched_dirs.push((root.to_path_buf(), mtime));
    }
    scan_plan_entries(entries, None, 1, &mut plans, &mut watched_dirs);
    plans.sort_by(|a, b| {
        a.project
            .cmp(&b.project)
            .then_with(|| a.plan_path.cmp(&b.plan_path))
    });
    Ok((plans, watched_dirs))
}

fn scan_plan_entries(
    entries: fs::ReadDir,
    prefix: Option<&str>,
    depth: usize,
    plans: &mut Vec<DiscoveredPlan>,
    watched_dirs: &mut Vec<(PathBuf, SystemTime)>,
) {
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.starts_with('.') || NON_PROJECT_DIRS.contains(&name.to_ascii_lowercase().as_str()) {
            continue;
        }
        let project = match prefix {
            Some(parent) => format!("{parent}/{name}"),
            None => name.to_owned(),
        };
        let dir = entry.path();
        let candidate = dir.join("plan.yaml");
        if is_regular_non_symlink(&candidate) {
            plans.push(DiscoveredPlan {
                plan_path: format!("{project}/plan.yaml"),
                project: Some(project.clone()),
                path: candidate,
            });
        }
        if depth < MAX_PLAN_DISCOVERY_DEPTH {
            let mtime = fs::metadata(&dir).and_then(|meta| meta.modified()).ok();
            if let Ok(children) = fs::read_dir(&dir) {
                if let Some(mtime) = mtime {
                    watched_dirs.push((dir.clone(), mtime));
                }
                scan_plan_entries(children, Some(&project), depth + 1, plans, watched_dirs);
            }
        }
    }
}

fn is_regular_non_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_file())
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
        let root: Option<YamlNode> = match serde_saphyr::from_str(source) {
            Ok(parsed) => parsed,
            Err(original_error) => {
                if is_mapping_value_parse_error(&original_error)
                    && let Some(repaired) = repair_bare_colon_scalars(source)
                {
                    serde_saphyr::from_str(&repaired).map_err(|_| original_error)?
                } else {
                    return Err(original_error);
                }
            }
        };
        let Some(YamlNode::Map(entries)) = root else {
            return Ok(Self {
                meta: BTreeMap::new(),
                tasks: Vec::new(),
                open_questions: Vec::new(),
                issues: Vec::new(),
                decision_log: Vec::new(),
            });
        };
        let mut meta = BTreeMap::new();
        let mut open_questions = Vec::new();
        let mut issues = Vec::new();
        let mut decision_log = Vec::new();
        let mut id_lines = index_task_id_lines(source);
        let mut tasks = Vec::new();

        for (key, value) in &entries {
            match key.as_deref() {
                Some("meta") => {
                    if let YamlNode::Map(fields) = value {
                        for (mk, mv) in fields {
                            if let Some(mk) = mk {
                                meta.insert(mk.clone(), mv.to_json());
                            }
                        }
                    }
                }
                Some("open_questions") => {
                    if let YamlNode::Seq(items) = value {
                        open_questions = items.iter().map(YamlNode::to_json).collect();
                    }
                }
                Some("issues") => {
                    if let YamlNode::Seq(items) = value {
                        issues = items.iter().map(YamlNode::to_json).collect();
                    }
                }
                Some("decision_log") => {
                    if let YamlNode::Seq(items) = value {
                        decision_log = items.iter().map(YamlNode::to_json).collect();
                    }
                }
                Some(name) if is_task_list_key(name) => {
                    collect_task_field(value, &mut id_lines, &mut tasks);
                }
                _ => collect_nested_tasks(value, &mut id_lines, &mut tasks),
            }
        }
        Ok(Self {
            meta,
            tasks,
            open_questions,
            issues,
            decision_log,
        })
    }

    pub fn load(path: &Path) -> Result<Self, LedgerError> {
        let input = fs::read_to_string(path).map_err(io_at(path))?;
        Self::parse(&input).map_err(|error| LedgerError::Plan {
            path: path.to_owned(),
            message: error.to_string(),
        })
    }
}

fn is_task_list_key(key: &str) -> bool {
    if key == "tasks" {
        return true;
    }
    let Some(prefix) = key.strip_suffix("_tasks") else {
        return false;
    };
    !prefix.is_empty()
        && prefix.split('_').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn collect_task_field(
    value: &YamlNode,
    id_lines: &mut BTreeMap<String, VecDeque<u32>>,
    tasks: &mut Vec<PlanTask>,
) {
    match value {
        YamlNode::Seq(items) => {
            for item in items {
                if let YamlNode::Map(fields) = item
                    && let Some(task) = parse_tolerant_task(fields, id_lines)
                {
                    tasks.push(task);
                }
            }
        }
        YamlNode::Map(_) => collect_nested_tasks(value, id_lines, tasks),
        _ => {}
    }
}

fn collect_nested_tasks(
    node: &YamlNode,
    id_lines: &mut BTreeMap<String, VecDeque<u32>>,
    tasks: &mut Vec<PlanTask>,
) {
    match node {
        YamlNode::Map(entries) => {
            for (key, value) in entries {
                if let Some(name) = key.as_deref()
                    && is_task_list_key(name)
                {
                    collect_task_field(value, id_lines, tasks);
                } else {
                    collect_nested_tasks(value, id_lines, tasks);
                }
            }
        }
        YamlNode::Seq(items) => {
            for item in items {
                collect_nested_tasks(item, id_lines, tasks);
            }
        }
        _ => {}
    }
}

fn parse_tolerant_task(
    fields: &[(Option<String>, YamlNode)],
    id_lines: &mut BTreeMap<String, VecDeque<u32>>,
) -> Option<PlanTask> {
    let find = |name: &str| {
        fields
            .iter()
            .rev()
            .find_map(|(k, v)| (k.as_deref() == Some(name)).then_some(v))
    };
    let string_at = |name: &str| non_empty_string(find(name));
    let id = string_at("id")?;
    let title = string_at("title")
        .or_else(|| string_at("name"))
        .or_else(|| string_at("stage"))
        .unwrap_or_else(|| id.clone());
    let tier = match string_at("tier")
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("轻量" | "light") => Tier::Light,
        Some("严格" | "strict") => Tier::Strict,
        _ => Tier::Standard,
    };
    let notes = match find("notes") {
        Some(YamlNode::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Some(YamlNode::Seq(items)) => {
            let joined = items
                .iter()
                .filter_map(|item| match item {
                    YamlNode::String(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    };
    let path_at = |name: &str| match find(name) {
        Some(YamlNode::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        }
        Some(YamlNode::Map(entries)) => entries
            .iter()
            .rev()
            .find_map(|(k, v)| (k.as_deref() == Some("path")).then_some(v))
            .and_then(|v| match v {
                YamlNode::String(s) => {
                    let trimmed = s.trim();
                    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
                }
                _ => None,
            }),
        _ => None,
    };
    let brief_version = string_at("brief_version").and_then(|raw| raw.parse::<BriefVersion>().ok());
    let depends_on = match find("depends_on") {
        Some(YamlNode::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![trimmed.to_owned()]
            }
        }
        Some(YamlNode::Seq(items)) => items
            .iter()
            .filter_map(|item| match item {
                YamlNode::String(s) => {
                    let trimmed = s.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let line = id_lines.get_mut(&id).and_then(VecDeque::pop_front);
    Some(PlanTask {
        id,
        title,
        phase: string_at("phase"),
        tier,
        disposition: string_at("disposition"),
        due: string_at("due"),
        depends_on,
        notes,
        status: string_at("status"),
        brief_version,
        received_at: string_at("received_at"),
        started_at: string_at("started_at"),
        delivered_at: string_at("delivered_at"),
        acceptance_date: string_at("acceptance_date"),
        report: path_at("report"),
        acceptance_record: path_at("acceptance_record"),
        executor: string_at("executor"),
        line,
    })
}

fn non_empty_string(node: Option<&YamlNode>) -> Option<String> {
    match node {
        Some(YamlNode::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
enum YamlNode {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
    Seq(Vec<YamlNode>),
    Map(Vec<(Option<String>, YamlNode)>),
}

impl YamlNode {
    fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Null => serde_json::Value::Null,
            Self::Bool(v) => serde_json::Value::Bool(*v),
            Self::Int(v) => serde_json::Value::Number((*v).into()),
            Self::UInt(v) => serde_json::Value::Number((*v).into()),
            Self::Float(v) => serde_json::Number::from_f64(*v)
                .map_or(serde_json::Value::Null, serde_json::Value::Number),
            Self::String(v) => serde_json::Value::String(v.clone()),
            Self::Seq(items) => serde_json::Value::Array(items.iter().map(Self::to_json).collect()),
            Self::Map(entries) => {
                let mut map = serde_json::Map::new();
                for (key, value) in entries {
                    if let Some(key) = key {
                        map.insert(key.clone(), value.to_json());
                    }
                }
                serde_json::Value::Object(map)
            }
        }
    }
}

impl<'de> Deserialize<'de> for YamlNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;
        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = YamlNode;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any YAML value")
            }

            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(YamlNode::Bool(v))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(YamlNode::Int(v))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(YamlNode::UInt(v))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(YamlNode::Float(v))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(YamlNode::String(v.to_owned()))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(YamlNode::String(v))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(YamlNode::Null)
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(YamlNode::Null)
            }

            fn visit_some<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                YamlNode::deserialize(deserializer)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(YamlNode::Seq(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some((key, value)) = map.next_entry::<YamlNode, YamlNode>()? {
                    let key_str = match key {
                        YamlNode::String(s) => Some(s),
                        YamlNode::Int(n) => Some(n.to_string()),
                        YamlNode::UInt(n) => Some(n.to_string()),
                        YamlNode::Float(f) => Some(f.to_string()),
                        YamlNode::Bool(b) => Some(b.to_string()),
                        YamlNode::Null | YamlNode::Seq(_) | YamlNode::Map(_) => None,
                    };
                    entries.push((key_str, value));
                }
                Ok(YamlNode::Map(entries))
            }
        }
        deserializer.deserialize_any(NodeVisitor)
    }
}

/// Build an ordered map of task `id` values to 1-based source line numbers.
/// Skips top-level non-task metadata sections and YAML literal/folded block bodies.
fn index_task_id_lines(source: &str) -> BTreeMap<String, VecDeque<u32>> {
    let mut index: BTreeMap<String, VecDeque<u32>> = BTreeMap::new();
    let mut in_ignored_section = false;
    let mut block_scalar_indent: Option<usize> = None;

    for (line_idx, raw_line) in source.lines().enumerate() {
        let line = if line_idx == 0 {
            raw_line.strip_prefix('\u{feff}').unwrap_or(raw_line)
        } else {
            raw_line
        };
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        let trimmed = strip_yaml_inline_comment(&line[indent..]).trim_end();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(parent_indent) = block_scalar_indent {
            if indent > parent_indent {
                continue;
            }
            block_scalar_indent = None;
        }
        if indent == 0
            && !trimmed.starts_with(['-', '{', '['])
            && let Some((key, rest)) = split_yaml_key_value(trimmed)
        {
            in_ignored_section = matches!(
                key.as_str(),
                "meta" | "open_questions" | "issues" | "decision_log"
            );
            if starts_block_scalar(rest) {
                block_scalar_indent = Some(indent);
            }
            continue;
        }
        if in_ignored_section {
            continue;
        }
        let Ok(line_no) = u32::try_from(line_idx + 1) else {
            continue;
        };
        let mut content = trimmed;
        let mut content_offset = indent;
        while let Some(after_dash) = content.strip_prefix('-') {
            if after_dash.is_empty() || after_dash.starts_with(char::is_whitespace) {
                let ws_len = after_dash
                    .bytes()
                    .take_while(|b| b.is_ascii_whitespace())
                    .count();
                content_offset += 1 + ws_len;
                content = &after_dash[ws_len..];
            } else {
                break;
            }
        }
        if let Some((key, rest)) = split_yaml_key_value(content) {
            if key == "id"
                && !starts_block_scalar(rest)
                && let Some(id) = parse_yaml_scalar(rest, false)
                && !id.is_empty()
            {
                index.entry(id).or_default().push_back(line_no);
            } else if starts_block_scalar(rest) {
                block_scalar_indent = Some(content_offset);
            }
        }
        if content.contains('{') {
            extract_flow_id_values(content, line_no, &mut index);
        }
    }
    index
}

fn is_mapping_value_parse_error(error: &serde_saphyr::Error) -> bool {
    let msg = error.to_string().to_ascii_lowercase();
    msg.contains("mapping values are not allowed")
        || msg.contains("mapping value is not allowed")
        || msg.contains("unexpected colon")
        || msg.contains("scalar")
}

/// Conservatively double-quote unquoted plain `key: value` scalars containing bare `: ` / `:\t`
/// or a trailing `:`, preserving line count, indentation, keys, comments, and line endings.
/// Returns `None` if no line qualifies for repair.
fn repair_bare_colon_scalars(source: &str) -> Option<String> {
    let mut out = String::with_capacity(source.len() + 64);
    let mut changed = false;
    let mut block_scalar_indent: Option<usize> = None;

    for (line_idx, raw_segment) in source.split_inclusive('\n').enumerate() {
        let (body, ending) = match raw_segment.strip_suffix("\r\n") {
            Some(b) => (b, "\r\n"),
            None => match raw_segment.strip_suffix('\n') {
                Some(b) => (b, "\n"),
                None => (raw_segment, ""),
            },
        };
        let (bom, line) = if line_idx == 0 {
            match body.strip_prefix('\u{feff}') {
                Some(rest) => ("\u{feff}", rest),
                None => ("", body),
            }
        } else {
            ("", body)
        };
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        let after_indent = &line[indent..];
        let without_comment = strip_yaml_inline_comment(after_indent);
        let content_end = without_comment.trim_end().len();
        let trimmed = &without_comment[..content_end];

        if trimmed.is_empty() {
            out.push_str(raw_segment);
            continue;
        }
        if let Some(parent_indent) = block_scalar_indent {
            if indent > parent_indent {
                out.push_str(raw_segment);
                continue;
            }
            block_scalar_indent = None;
        }
        if trimmed.starts_with('#') {
            out.push_str(raw_segment);
            continue;
        }

        // Advance past list item markers (`- `) to locate the mapping key on the line.
        let mut content_offset = indent;
        let mut cursor = trimmed;
        while let Some(after_dash) = cursor.strip_prefix('-') {
            if after_dash.is_empty() || after_dash.starts_with(char::is_whitespace) {
                let ws_len = after_dash
                    .bytes()
                    .take_while(|b| b.is_ascii_whitespace())
                    .count();
                content_offset += 1 + ws_len;
                cursor = &after_dash[ws_len..];
            } else {
                break;
            }
        }

        let Some((_key, value_part)) = split_yaml_key_value(cursor) else {
            out.push_str(raw_segment);
            continue;
        };
        if starts_block_scalar(value_part) {
            block_scalar_indent = Some(content_offset);
            out.push_str(raw_segment);
            continue;
        }
        if !should_quote_plain_scalar(value_part) {
            out.push_str(raw_segment);
            continue;
        }

        // Compute exact byte span of `value_part` within `line`.
        let value_start = content_offset + (cursor.len() - value_part.len());
        let value_end = indent + content_end;
        if value_start >= value_end || &line[value_start..value_end] != value_part {
            out.push_str(raw_segment);
            continue;
        }
        let escaped = escape_yaml_double_quoted(value_part);
        out.push_str(bom);
        out.push_str(&line[..value_start]);
        out.push('"');
        out.push_str(&escaped);
        out.push('"');
        out.push_str(&line[value_end..]);
        out.push_str(ending);
        changed = true;
    }

    if changed { Some(out) } else { None }
}

fn should_quote_plain_scalar(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    if value.starts_with([
        '[', '{', '|', '>', '&', '*', '!', '%', '@', '`', '?', '\'', '"',
    ]) {
        return false;
    }
    if value == "-" || value.starts_with("- ") || value.starts_with("-\t") {
        return false;
    }
    value.contains(": ") || value.contains(":\t") || value.ends_with(':')
}

fn escape_yaml_double_quoted(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\t' => escaped.push_str("\\t"),
            c if c.is_control() => escaped.push_str(&format!("\\x{:02x}", c as u32)),
            c => escaped.push(c),
        }
    }
    escaped
}

fn starts_block_scalar(rest: &str) -> bool {
    let r = rest.trim_start();
    let Some(suffix) = r.strip_prefix('|').or_else(|| r.strip_prefix('>')) else {
        return false;
    };
    let mut saw_chomp = false;
    let mut saw_indent = false;
    for b in suffix.bytes() {
        match b {
            b'+' | b'-' if !saw_chomp => saw_chomp = true,
            b'1'..=b'9' if !saw_indent => saw_indent = true,
            _ => return false,
        }
    }
    true
}

fn strip_yaml_inline_comment(input: &str) -> &str {
    let bytes = input.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(b'\'') => {
                if b == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    quote = None;
                }
            }
            Some(b'"') => {
                if b == b'\\' {
                    if let Some(ch) = input[i + 1..].chars().next() {
                        i += 1 + ch.len_utf8();
                        continue;
                    }
                    break;
                }
                if b == b'"' {
                    quote = None;
                }
            }
            None => match b {
                b'\'' | b'"' => quote = Some(b),
                b'#' if i == 0 || bytes[i - 1].is_ascii_whitespace() => {
                    return &input[..i];
                }
                _ => {}
            },
            Some(_) => {}
        }
        i += 1;
    }
    input
}

fn split_yaml_key_value(input: &str) -> Option<(String, &str)> {
    let bytes = input.as_bytes();
    let (key, after_key) = match bytes.first()? {
        b'\'' => {
            let mut i = 1;
            let mut out = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        out.push('\'');
                        i += 2;
                        continue;
                    }
                    return input[i + 1..]
                        .strip_prefix(':')
                        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                        .map(|rest| (out, rest.trim_start()));
                }
                let ch = input[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
            return None;
        }
        b'"' => {
            let (out, end) = decode_double_quoted(input)?;
            let rest = input[end..].strip_prefix(':')?;
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                return None;
            }
            (out, rest.trim_start())
        }
        _ => {
            let mut colon = None;
            for (i, ch) in input.char_indices() {
                if ch == ':' {
                    let next = input.as_bytes().get(i + 1);
                    if next.is_none_or(|b| b.is_ascii_whitespace()) {
                        colon = Some(i);
                        break;
                    }
                } else if ch == '{' || ch == '}' || ch == ',' {
                    return None;
                }
            }
            let pos = colon?;
            let key = input[..pos].trim().to_owned();
            (key, input[pos + 1..].trim_start())
        }
    };
    (!key.is_empty()).then_some((key, after_key))
}

fn extract_flow_id_values(input: &str, line_no: u32, index: &mut BTreeMap<String, VecDeque<u32>>) {
    let mut rest = input;
    while let Some(pos) = rest.find('{') {
        let mut inner = &rest[pos + 1..];
        let mut depth = 1usize;
        let mut quote: Option<u8> = None;
        let mut end = inner.len();
        let bytes = inner.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            match quote {
                Some(b'\'') if b == b'\'' => {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    quote = None;
                }
                Some(b'"') if b == b'\\' => {
                    if let Some(ch) = inner[i + 1..].chars().next() {
                        i += 1 + ch.len_utf8();
                        continue;
                    }
                    break;
                }
                Some(b'"') if b == b'"' => quote = None,
                None if b == b'\'' || b == b'"' => quote = Some(b),
                None if b == b'{' => depth += 1,
                None if b == b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        let body = &inner[..end];
        let mut seg_start = 0;
        let mut seg_quote: Option<u8> = None;
        let mut seg_depth = 0usize;
        let bbytes = body.as_bytes();
        let mut j = 0;
        while j <= bbytes.len() {
            let at_end = j == bbytes.len();
            let b = bbytes.get(j).copied().unwrap_or(b',');
            match seg_quote {
                Some(b'\'') if !at_end && b == b'\'' => {
                    if bbytes.get(j + 1) == Some(&b'\'') {
                        j += 2;
                        continue;
                    }
                    seg_quote = None;
                }
                Some(b'"') if !at_end && b == b'\\' => {
                    if let Some(ch) = body[j + 1..].chars().next() {
                        j += 1 + ch.len_utf8();
                        continue;
                    }
                    break;
                }
                Some(b'"') if !at_end && b == b'"' => seg_quote = None,
                None if !at_end && (b == b'\'' || b == b'"') => seg_quote = Some(b),
                None if !at_end && (b == b'{' || b == b'[') => seg_depth += 1,
                None if !at_end && (b == b'}' || b == b']') => {
                    seg_depth = seg_depth.saturating_sub(1)
                }
                None if at_end || (b == b',' && seg_depth == 0) => {
                    let segment = body[seg_start..j].trim();
                    if let Some((key, val)) = split_yaml_key_value(segment)
                        && key == "id"
                        && let Some(id) = parse_yaml_scalar(val, true)
                        && !id.is_empty()
                    {
                        index.entry(id).or_default().push_back(line_no);
                    }
                    seg_start = j + 1;
                }
                _ => {}
            }
            j += 1;
        }
        inner = &inner[end.min(inner.len())..];
        rest = inner;
    }
}

fn parse_yaml_scalar(raw: &str, flow: bool) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('\'') {
        let mut out = String::new();
        let bytes = s.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                return Some(out.trim().to_owned());
            }
            let ch = s[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
        return None;
    }
    if s.starts_with('"') {
        let (out, _) = decode_double_quoted(s)?;
        return Some(out.trim().to_owned());
    }
    let unquoted = if flow {
        s.split([',', '}']).next().unwrap_or(s).trim()
    } else {
        s
    };
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

fn decode_double_quoted(input: &str) -> Option<(String, usize)> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let escaped = input[i + 1..].chars().next()?;
            match escaped {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
            i += 1 + escaped.len_utf8();
            continue;
        }
        if bytes[i] == b'"' {
            return Some((out, i + 1));
        }
        let ch = input[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    None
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
    if let Err(error) = file.write_all(&line).and_then(|()| file.sync_data()) {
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
                if kind.is_file() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_double_quoted_handles_multibyte_escape_without_panicking() {
        assert_eq!(decode_double_quoted("\"\\中\""), Some(("中".into(), 6)));
        assert_eq!(
            decode_double_quoted("\"前\\中后\""),
            Some(("前中后".into(), 12))
        );
        assert_eq!(strip_yaml_inline_comment("\"\\中\" # note"), "\"\\中\" ");
    }
}
