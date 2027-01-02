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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_listen_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_cert_sha256: Option<String>,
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
            .field("host_id", &self.host_id)
            .field("tls_listen_addr", &self.tls_listen_addr)
            .field("tls_cert_sha256", &self.tls_cert_sha256)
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
    #[serde(default)]
    pub active_streams: usize,
    pub socket_path: Option<PathBuf>,
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_listen_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_cert_sha256: Option<String>,
}

/// Capability handshake payload returned by `RpcRequest::Hello`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HostHello {
    pub protocol_version: u32,
    pub app_version: String,
    pub host_id: String,
    pub os: String,
    pub arch: String,
    pub capabilities: Vec<String>,
    pub workspaces: Vec<String>,
    pub repos: Vec<String>,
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

mod wire_u128 {
    use serde::{
        Deserializer, Serializer,
        de::{self, Visitor},
    };
    use std::fmt;

    pub fn serialize<S: Serializer>(value: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        if let Ok(small) = u64::try_from(*value) {
            serializer.serialize_u64(small)
        } else {
            serializer.serialize_str(&value.to_string())
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u128, D::Error> {
        struct WireU128Visitor;

        impl Visitor<'_> for WireU128Visitor {
            type Value = u128;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter
                    .write_str("a non-negative integer or decimal digit string fitting in u128")
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(u128::from(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                u128::try_from(value)
                    .map_err(|_| E::custom("token count must be a non-negative integer"))
            }

            fn visit_u128<E: de::Error>(self, value: u128) -> Result<Self::Value, E> {
                Ok(value)
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(E::custom(
                        "token count string must contain only ASCII digits",
                    ));
                }
                value.parse::<u128>().map_err(E::custom)
            }
        }

        deserializer.deserialize_any(WireU128Visitor)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct WireTokenTotals {
    #[serde(with = "wire_u128")]
    pub input: u128,
    #[serde(with = "wire_u128")]
    pub output: u128,
    #[serde(with = "wire_u128")]
    pub cache_read: u128,
    #[serde(default, skip_serializing_if = "is_zero", with = "wire_u128")]
    pub cache_write: u128,
    #[serde(with = "wire_u128")]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::protocol::RpcResponse;
    use serde_json::json;

    fn sample_metrics(tokens: WireTokenTotals) -> WireMetrics {
        WireMetrics {
            total_runs: 2,
            deliveries: 1,
            verify_passed: 1,
            verify_rework: 0,
            rework_rate: Some(0.0),
            tech_bug_rework_rate: Some(0.0),
            reason_codes: BTreeMap::from([(ReasonCode::Ok, 1)]),
            failures: 0,
            env_issues: 0,
            mean_duration_sec: Some(12.5),
            median_duration_sec: Some(12.5),
            p90_duration_sec: Some(20),
            tokens,
            cache_hit_rate: Some(0.25),
            cost: WireCostTotals {
                actual_usd: 0.42,
                estimated_usd: 0.18,
                actual_samples: 1,
                estimated_samples: 1,
            },
        }
    }

    #[test]
    fn stats_report_roundtrips_full_wire_structure() {
        let tokens = WireTokenTotals {
            input: 1_200,
            output: 300,
            cache_read: 400,
            cache_write: 55,
            reasoning: 90,
        };
        let metrics = sample_metrics(tokens);
        let ts = Timestamp::parse_from_rfc3339("2027-01-01T00:00:00+00:00").unwrap();
        let report = WireStatsReport {
            overall: metrics.clone(),
            by_model_family: vec![WireFamilyStats {
                name: "alpha".into(),
                metrics: metrics.clone(),
                models: vec![WireModelStats {
                    name: Some("alpha-1".into()),
                    metrics: metrics.clone(),
                }],
            }],
            by_model: vec![WireModelStats {
                name: Some("alpha-1".into()),
                metrics: metrics.clone(),
            }],
            by_engine: vec![WireGroupStats {
                name: Some("example".into()),
                metrics: metrics.clone(),
            }],
            by_profile: vec![WireGroupStats {
                name: Some("general".into()),
                metrics: metrics.clone(),
            }],
            by_workspace: vec![WireGroupStats {
                name: Some("area".into()),
                metrics,
            }],
            runs: vec![WireRun {
                workspace: "area".into(),
                host: "host-a".into(),
                task_id: "TASK-1".into(),
                job_id: Some("job_1".into()),
                brief_version: Some(BriefVersion::FIRST),
                event_id: "evt_1".into(),
                ts,
                latest_event: EventKind::Delivered,
                role: Role::L3,
                engine: Some("example".into()),
                model: Some("alpha-1".into()),
                model_family: Some("alpha".into()),
                profile: Some("general".into()),
                duration_sec: Some(15),
                reason_code: Some(ReasonCode::Ok),
                usage: Some(Usage {
                    input_tokens: Some(1_200),
                    output_tokens: Some(300),
                    cache_read_tokens: Some(400),
                    cache_write_tokens: Some(55),
                    reasoning_tokens: Some(90),
                    cost_usd: Some(0.42),
                    cost_estimated: false,
                }),
                summary: Some("ok".into()),
            }],
            l3_attributed_quality: vec![WireAttributedQuality {
                model_family: "alpha".into(),
                model: Some("alpha-1".into()),
                verify_passed: 1,
                verify_rework: 0,
                tech_bug: 0,
                rework_rate: 0.0,
                tech_bug_rework_rate: 0.0,
            }],
        };

        let encoded = serde_json::to_vec(&RpcResponse::StatsReport {
            value: report.clone(),
        })
        .unwrap();
        let decoded: RpcResponse = serde_json::from_slice(&encoded).unwrap();
        match decoded {
            RpcResponse::StatsReport { value } => assert_eq!(value, report),
            other => panic!("expected stats_report response, got {other:?}"),
        }
    }

    #[test]
    fn legacy_integer_tokens_and_missing_cache_write_default_to_zero() {
        let legacy = json!({
            "input": 42,
            "output": 17,
            "cache_read": 9,
            "reasoning": 3
        });
        let decoded: WireTokenTotals = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            decoded,
            WireTokenTotals {
                input: 42,
                output: 17,
                cache_read: 9,
                cache_write: 0,
                reasoning: 3,
            }
        );
        let encoded = serde_json::to_value(&decoded).unwrap();
        assert_eq!(
            encoded,
            json!({
                "input": 42,
                "output": 17,
                "cache_read": 9,
                "reasoning": 3
            })
        );
    }

    #[test]
    fn tokens_above_u64_max_roundtrip_as_decimal_strings() {
        let over_u64 = u128::from(u64::MAX) + 1;
        let tokens = WireTokenTotals {
            input: u128::from(u64::MAX),
            output: over_u64,
            cache_read: u128::MAX,
            cache_write: over_u64 + 99,
            reasoning: 0,
        };
        let encoded = serde_json::to_value(&tokens).unwrap();
        assert_eq!(encoded["input"], json!(u64::MAX));
        assert_eq!(encoded["output"], json!(over_u64.to_string()));
        assert_eq!(encoded["cache_read"], json!(u128::MAX.to_string()));
        assert_eq!(encoded["cache_write"], json!((over_u64 + 99).to_string()));
        assert_eq!(encoded["reasoning"], json!(0));

        let decoded: WireTokenTotals = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, tokens);

        let wrapped = RpcResponse::StatsReport {
            value: WireStatsReport {
                overall: sample_metrics(tokens.clone()),
                by_model_family: Vec::new(),
                by_model: vec![WireModelStats {
                    name: Some("alpha-1".into()),
                    metrics: sample_metrics(tokens.clone()),
                }],
                by_engine: Vec::new(),
                by_profile: Vec::new(),
                by_workspace: Vec::new(),
                runs: Vec::new(),
                l3_attributed_quality: Vec::new(),
            },
        };
        let raw = serde_json::to_string(&wrapped).unwrap();
        match serde_json::from_str::<RpcResponse>(&raw).unwrap() {
            RpcResponse::StatsReport { value } => {
                assert_eq!(value.overall.tokens, tokens);
                assert_eq!(value.by_model[0].metrics.tokens, tokens);
            }
            other => panic!("expected stats_report response, got {other:?}"),
        }
    }

    #[test]
    fn negative_and_invalid_string_tokens_fail_deserialization() {
        let overflow = format!("{}0", u128::MAX);
        for bad in [
            json!(-1),
            json!(""),
            json!("+12"),
            json!("-12"),
            json!("12a"),
            json!(" 12"),
            json!(overflow),
        ] {
            let direct = json!({
                "input": bad.clone(),
                "output": 0,
                "cache_read": 0,
                "reasoning": 0
            });
            assert!(
                serde_json::from_value::<WireTokenTotals>(direct).is_err(),
                "expected direct rejection for {bad}"
            );

            let flattened = json!({
                "type": "stats_report",
                "value": {
                    "overall": sample_metrics(WireTokenTotals::default()),
                    "by_model_family": [],
                    "by_model": [{
                        "name": "m",
                        "total_runs": 0,
                        "deliveries": 0,
                        "verify_passed": 0,
                        "verify_rework": 0,
                        "rework_rate": null,
                        "tech_bug_rework_rate": null,
                        "reason_codes": {},
                        "failures": 0,
                        "env_issues": 0,
                        "mean_duration_sec": null,
                        "median_duration_sec": null,
                        "p90_duration_sec": null,
                        "tokens": {
                            "input": bad.clone(),
                            "output": 0,
                            "cache_read": 0,
                            "reasoning": 0
                        },
                        "cache_hit_rate": null,
                        "cost": {
                            "actual_usd": 0.0,
                            "estimated_usd": 0.0,
                            "actual_samples": 0,
                            "estimated_samples": 0
                        }
                    }],
                    "by_engine": [],
                    "by_profile": [],
                    "by_workspace": [],
                    "runs": [],
                    "l3_attributed_quality": []
                }
            });
            assert!(
                serde_json::from_str::<RpcResponse>(&flattened.to_string()).is_err(),
                "expected flattened rejection for {bad}"
            );
        }
    }
}
