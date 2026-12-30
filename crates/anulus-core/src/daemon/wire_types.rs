//! Wire-safe serialization helpers for shared daemon RPC and streaming payloads.

use crate::{
    HomeMode, ProtocolPermissionMode, Role,
    config::{EngineConfig, ProxyConfig, ProxyOverride},
    guardrails::{BriefVersion, ErrorCode, GuardrailError, WorkspaceLock},
    ledger::{AccessMode, DerivedTaskState, EventKind, ReasonCode, TaskStatus, Timestamp, Usage},
    orchestrator::{HostError, SessionRequest},
    routing::StackCandidate,
    stats::{
        AttributedQuality, CostTotals, FamilyStats, GroupStats, Metrics, ModelStats, Run,
        StatsReport, TokenTotals,
    },
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct EndpointInfo {
    pub version: u32,
    pub socket_path: PathBuf,
    pub token: String,
    pub pid: u32,
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
}

impl std::fmt::Debug for EndpointInfo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EndpointInfo")
            .field("version", &self.version)
            .field("socket_path", &self.socket_path)
            .field("token", &"[redacted]")
            .field("pid", &self.pid)
            .field("config_path", &self.config_path)
            .field("data_dir", &self.data_dir)
            .finish()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DaemonStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub active_sessions: usize,
    pub running_work: bool,
    pub connected_clients: usize,
    pub socket_path: Option<PathBuf>,
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireError {
    Guardrail {
        error_code: ErrorCode,
        message: String,
        next_brief_version: Option<BriefVersion>,
    },
    Invalid {
        message: String,
    },
    Operation {
        message: String,
    },
    Unauthorized,
}

impl From<&HostError> for WireError {
    fn from(error: &HostError) -> Self {
        match error {
            HostError::Guardrail(guard) => Self::Guardrail {
                error_code: guard.error_code,
                message: guard.message.clone(),
                next_brief_version: guard.next_brief_version,
            },
            HostError::Invalid(message) => Self::Invalid {
                message: message.clone(),
            },
            HostError::Operation(message) => Self::Operation {
                message: message.clone(),
            },
        }
    }
}

impl From<WireError> for HostError {
    fn from(error: WireError) -> Self {
        match error {
            WireError::Guardrail {
                error_code,
                message,
                next_brief_version,
            } => {
                let mut err = GuardrailError::new(error_code, message);
                err.next_brief_version = next_brief_version;
                Self::Guardrail(err)
            }
            WireError::Invalid { message } => Self::Invalid(message),
            WireError::Operation { message } => Self::Operation(message),
            WireError::Unauthorized => Self::Operation("unauthorized daemon request".into()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WireSessionRequest {
    pub role: Role,
    pub workspace: String,
    pub profile: String,
    pub stack_override: Vec<StackCandidate>,
    pub model_override: Option<String>,
    pub proxy_override: ProxyOverride,
    pub label: Option<String>,
    pub permission_mode: Option<ProtocolPermissionMode>,
}

impl From<SessionRequest> for WireSessionRequest {
    fn from(request: SessionRequest) -> Self {
        Self {
            role: request.role,
            workspace: request.workspace,
            profile: request.profile,
            stack_override: request.stack_override,
            model_override: request.model_override,
            proxy_override: request.proxy_override,
            label: request.label,
            permission_mode: request.permission_mode,
        }
    }
}

impl From<WireSessionRequest> for SessionRequest {
    fn from(request: WireSessionRequest) -> Self {
        Self {
            role: request.role,
            workspace: request.workspace,
            profile: request.profile,
            stack_override: request.stack_override,
            model_override: request.model_override,
            proxy_override: request.proxy_override,
            label: request.label,
            permission_mode: request.permission_mode,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProbeSnapshotData {
    pub proxy: ProxyConfig,
    pub home_dir: PathBuf,
    pub home_mode: HomeMode,
    pub engines: BTreeMap<String, EngineConfig>,
    pub path_env: Option<String>,
    pub inherited_proxy_env: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum WireTaskStatus {
    #[serde(rename = "待执行")]
    Pending,
    #[serde(rename = "执行中")]
    Running,
    #[serde(rename = "待验收")]
    PendingVerification,
    #[serde(rename = "返工")]
    Rework,
    #[serde(rename = "待人工签收")]
    NeedsHuman,
    #[serde(rename = "受阻")]
    Blocked,
    #[serde(rename = "已完成")]
    Completed,
}

impl From<TaskStatus> for WireTaskStatus {
    fn from(value: TaskStatus) -> Self {
        match value {
            TaskStatus::Pending => Self::Pending,
            TaskStatus::Running => Self::Running,
            TaskStatus::PendingVerification => Self::PendingVerification,
            TaskStatus::Rework => Self::Rework,
            TaskStatus::NeedsHuman => Self::NeedsHuman,
            TaskStatus::Blocked => Self::Blocked,
            TaskStatus::Completed => Self::Completed,
        }
    }
}

impl From<WireTaskStatus> for TaskStatus {
    fn from(value: WireTaskStatus) -> Self {
        match value {
            WireTaskStatus::Pending => Self::Pending,
            WireTaskStatus::Running => Self::Running,
            WireTaskStatus::PendingVerification => Self::PendingVerification,
            WireTaskStatus::Rework => Self::Rework,
            WireTaskStatus::NeedsHuman => Self::NeedsHuman,
            WireTaskStatus::Blocked => Self::Blocked,
            WireTaskStatus::Completed => Self::Completed,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WireDerivedTaskState {
    pub status: WireTaskStatus,
    pub awaiting_approval: bool,
    pub current_brief_version: Option<BriefVersion>,
    pub next_brief_version: Option<BriefVersion>,
    pub pending_verify_version: Option<BriefVersion>,
}

pub mod derived_task_state {
    use super::*;

    pub fn serialize<S: Serializer>(
        value: &DerivedTaskState,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        WireDerivedTaskState {
            status: value.status.into(),
            awaiting_approval: value.awaiting_approval,
            current_brief_version: value.current_brief_version,
            next_brief_version: value.next_brief_version,
            pending_verify_version: value.pending_verify_version,
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<DerivedTaskState, D::Error> {
        let wire = WireDerivedTaskState::deserialize(deserializer)?;
        Ok(DerivedTaskState {
            status: wire.status.into(),
            awaiting_approval: wire.awaiting_approval,
            current_brief_version: wire.current_brief_version,
            next_brief_version: wire.next_brief_version,
            pending_verify_version: wire.pending_verify_version,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WireWorkspaceLock {
    pub path: PathBuf,
    pub job_id: String,
    pub role: Role,
    pub access_mode: AccessMode,
}

pub mod workspace_locks {
    use super::*;

    pub fn serialize<S: Serializer>(
        values: &[WorkspaceLock],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let wire: Vec<WireWorkspaceLock> = values
            .iter()
            .map(|lock| WireWorkspaceLock {
                path: lock.path.clone(),
                job_id: lock.job_id.clone(),
                role: lock.role,
                access_mode: lock.access_mode,
            })
            .collect();
        wire.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<WorkspaceLock>, D::Error> {
        let wire: Vec<WireWorkspaceLock> = Vec::deserialize(deserializer)?;
        Ok(wire
            .into_iter()
            .map(|lock| WorkspaceLock {
                path: lock.path,
                job_id: lock.job_id,
                role: lock.role,
                access_mode: lock.access_mode,
            })
            .collect())
    }
}

fn deserialize_timestamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Timestamp, D::Error> {
    let value = String::deserialize(deserializer)?;
    Timestamp::parse_from_rfc3339(&value).map_err(serde::de::Error::custom)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WireStatsReport {
    pub overall: WireMetrics,
    pub by_model_family: Vec<WireFamilyStats>,
    pub by_model: Vec<WireModelStats>,
    pub by_engine: Vec<WireGroupStats>,
    pub by_profile: Vec<WireGroupStats>,
    pub by_workspace: Vec<WireGroupStats>,
    pub runs: Vec<WireRun>,
    pub l3_attributed_quality: Vec<WireAttributedQuality>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WireAttributedQuality {
    pub model_family: String,
    pub model: Option<String>,
    pub verify_passed: usize,
    pub verify_rework: usize,
    pub tech_bug: usize,
    pub rework_rate: f64,
    pub tech_bug_rework_rate: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WireFamilyStats {
    pub name: String,
    #[serde(flatten)]
    pub metrics: WireMetrics,
    pub models: Vec<WireModelStats>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WireModelStats {
    pub name: Option<String>,
    #[serde(flatten)]
    pub metrics: WireMetrics,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WireGroupStats {
    pub name: Option<String>,
    #[serde(flatten)]
    pub metrics: WireMetrics,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct WireMetrics {
    pub total_runs: usize,
    pub deliveries: usize,
    pub verify_passed: usize,
    pub verify_rework: usize,
    pub rework_rate: Option<f64>,
    pub tech_bug_rework_rate: Option<f64>,
    pub reason_codes: BTreeMap<ReasonCode, usize>,
    pub failures: usize,
    pub env_issues: usize,
    pub mean_duration_sec: Option<f64>,
    pub median_duration_sec: Option<f64>,
    pub p90_duration_sec: Option<u64>,
    pub tokens: WireTokenTotals,
    pub cache_hit_rate: Option<f64>,
    pub cost: WireCostTotals,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct WireTokenTotals {
    pub input: u128,
    pub output: u128,
    pub cache_read: u128,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write: u128,
    pub reasoning: u128,
}

fn is_zero(value: &u128) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct WireCostTotals {
    pub actual_usd: f64,
    pub estimated_usd: f64,
    pub actual_samples: usize,
    pub estimated_samples: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WireRun {
    pub workspace: String,
    pub host: String,
    pub task_id: String,
    pub job_id: Option<String>,
    pub brief_version: Option<BriefVersion>,
    pub event_id: String,
    #[serde(deserialize_with = "deserialize_timestamp")]
    pub ts: Timestamp,
    pub latest_event: EventKind,
    pub role: Role,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub model_family: Option<String>,
    pub profile: Option<String>,
    pub duration_sec: Option<u64>,
    pub reason_code: Option<ReasonCode>,
    pub usage: Option<Usage>,
    pub summary: Option<String>,
}

impl From<Metrics> for WireMetrics {
    fn from(m: Metrics) -> Self {
        Self {
            total_runs: m.total_runs,
            deliveries: m.deliveries,
            verify_passed: m.verify_passed,
            verify_rework: m.verify_rework,
            rework_rate: m.rework_rate,
            tech_bug_rework_rate: m.tech_bug_rework_rate,
            reason_codes: m.reason_codes,
            failures: m.failures,
            env_issues: m.env_issues,
            mean_duration_sec: m.mean_duration_sec,
            median_duration_sec: m.median_duration_sec,
            p90_duration_sec: m.p90_duration_sec,
            tokens: WireTokenTotals {
                input: m.tokens.input,
                output: m.tokens.output,
                cache_read: m.tokens.cache_read,
                cache_write: m.tokens.cache_write,
                reasoning: m.tokens.reasoning,
            },
            cache_hit_rate: m.cache_hit_rate,
            cost: WireCostTotals {
                actual_usd: m.cost.actual_usd,
                estimated_usd: m.cost.estimated_usd,
                actual_samples: m.cost.actual_samples,
                estimated_samples: m.cost.estimated_samples,
            },
        }
    }
}

impl From<WireMetrics> for Metrics {
    fn from(m: WireMetrics) -> Self {
        Self {
            total_runs: m.total_runs,
            deliveries: m.deliveries,
            verify_passed: m.verify_passed,
            verify_rework: m.verify_rework,
            rework_rate: m.rework_rate,
            tech_bug_rework_rate: m.tech_bug_rework_rate,
            reason_codes: m.reason_codes,
            failures: m.failures,
            env_issues: m.env_issues,
            mean_duration_sec: m.mean_duration_sec,
            median_duration_sec: m.median_duration_sec,
            p90_duration_sec: m.p90_duration_sec,
            tokens: TokenTotals {
                input: m.tokens.input,
                output: m.tokens.output,
                cache_read: m.tokens.cache_read,
                cache_write: m.tokens.cache_write,
                reasoning: m.tokens.reasoning,
            },
            cache_hit_rate: m.cache_hit_rate,
            cost: CostTotals {
                actual_usd: m.cost.actual_usd,
                estimated_usd: m.cost.estimated_usd,
                actual_samples: m.cost.actual_samples,
                estimated_samples: m.cost.estimated_samples,
            },
        }
    }
}

impl From<ModelStats> for WireModelStats {
    fn from(m: ModelStats) -> Self {
        Self {
            name: m.name,
            metrics: m.metrics.into(),
        }
    }
}

impl From<WireModelStats> for ModelStats {
    fn from(m: WireModelStats) -> Self {
        Self {
            name: m.name,
            metrics: m.metrics.into(),
        }
    }
}

impl From<StatsReport> for WireStatsReport {
    fn from(report: StatsReport) -> Self {
        Self {
            overall: report.overall.into(),
            by_model_family: report
                .by_model_family
                .into_iter()
                .map(|f| WireFamilyStats {
                    name: f.name,
                    metrics: f.metrics.into(),
                    models: f.models.into_iter().map(Into::into).collect(),
                })
                .collect(),
            by_model: report.by_model.into_iter().map(Into::into).collect(),
            by_engine: report
                .by_engine
                .into_iter()
                .map(|g| WireGroupStats {
                    name: g.name,
                    metrics: g.metrics.into(),
                })
                .collect(),
            by_profile: report
                .by_profile
                .into_iter()
                .map(|g| WireGroupStats {
                    name: g.name,
                    metrics: g.metrics.into(),
                })
                .collect(),
            by_workspace: report
                .by_workspace
                .into_iter()
                .map(|g| WireGroupStats {
                    name: g.name,
                    metrics: g.metrics.into(),
                })
                .collect(),
            runs: report
                .runs
                .into_iter()
                .map(|r| WireRun {
                    workspace: r.workspace,
                    host: r.host,
                    task_id: r.task_id,
                    job_id: r.job_id,
                    brief_version: r.brief_version,
                    event_id: r.event_id,
                    ts: r.ts,
                    latest_event: r.latest_event,
                    role: r.role,
                    engine: r.engine,
                    model: r.model,
                    model_family: r.model_family,
                    profile: r.profile,
                    duration_sec: r.duration_sec,
                    reason_code: r.reason_code,
                    usage: r.usage,
                    summary: r.summary,
                })
                .collect(),
            l3_attributed_quality: report
                .l3_attributed_quality
                .into_iter()
                .map(|q| WireAttributedQuality {
                    model_family: q.model_family,
                    model: q.model,
                    verify_passed: q.verify_passed,
                    verify_rework: q.verify_rework,
                    tech_bug: q.tech_bug,
                    rework_rate: q.rework_rate,
                    tech_bug_rework_rate: q.tech_bug_rework_rate,
                })
                .collect(),
        }
    }
}

impl From<WireStatsReport> for StatsReport {
    fn from(report: WireStatsReport) -> Self {
        Self {
            overall: report.overall.into(),
            by_model_family: report
                .by_model_family
                .into_iter()
                .map(|f| FamilyStats {
                    name: f.name,
                    metrics: f.metrics.into(),
                    models: f.models.into_iter().map(Into::into).collect(),
                })
                .collect(),
            by_model: report.by_model.into_iter().map(Into::into).collect(),
            by_engine: report
                .by_engine
                .into_iter()
                .map(|g| GroupStats {
                    name: g.name,
                    metrics: g.metrics.into(),
                })
                .collect(),
            by_profile: report
                .by_profile
                .into_iter()
                .map(|g| GroupStats {
                    name: g.name,
                    metrics: g.metrics.into(),
                })
                .collect(),
            by_workspace: report
                .by_workspace
                .into_iter()
                .map(|g| GroupStats {
                    name: g.name,
                    metrics: g.metrics.into(),
                })
                .collect(),
            runs: report
                .runs
                .into_iter()
                .map(|r| Run {
                    workspace: r.workspace,
                    host: r.host,
                    task_id: r.task_id,
                    job_id: r.job_id,
                    brief_version: r.brief_version,
                    event_id: r.event_id,
                    ts: r.ts,
                    latest_event: r.latest_event,
                    role: r.role,
                    engine: r.engine,
                    model: r.model,
                    model_family: r.model_family,
                    profile: r.profile,
                    duration_sec: r.duration_sec,
                    reason_code: r.reason_code,
                    usage: r.usage,
                    summary: r.summary,
                })
                .collect(),
            l3_attributed_quality: report
                .l3_attributed_quality
                .into_iter()
                .map(|q| AttributedQuality {
                    model_family: q.model_family,
                    model: q.model,
                    verify_passed: q.verify_passed,
                    verify_rework: q.verify_rework,
                    tech_bug: q.tech_bug,
                    rework_rate: q.rework_rate,
                    tech_bug_rework_rate: q.tech_bug_rework_rate,
                })
                .collect(),
        }
    }
}
