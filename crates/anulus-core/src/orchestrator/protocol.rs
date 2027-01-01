use crate::{
    Role,
    config::ProxyOverride,
    guardrails::{DispatchKind, OutcomeStatus},
    ledger::{AccessMode, EventKind, ReasonCode, Tier},
    routing::StackCandidate,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dispatch {
    pub role: Role,
    pub task_id: String,
    pub brief_version: String,
    #[serde(default)]
    pub tier: Tier,
    pub brief_path: Option<PathBuf>,
    pub report_path: Option<PathBuf>,
    pub execution_cwd: PathBuf,
    pub target_workspace: Option<String>,
    pub access_mode: Option<AccessMode>,
    pub profile: Option<String>,
    pub stack_override: Option<Vec<StackCandidate>>,
    pub model_override: Option<String>,
    pub kind: Option<DispatchKind>,
    pub auto_verify: Option<bool>,
    pub verify_profile: Option<String>,
    pub batch_id: Option<String>,
    #[serde(default)]
    pub notify_mode: NotifyMode,
    #[serde(default)]
    pub proxy_override: ProxyOverride,
    pub parent_job_id: Option<String>,
    pub summary: Option<String>,
    #[serde(default)]
    pub target_host: Option<String>,
    #[serde(default)]
    pub verify_host: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum NotifyMode {
    #[default]
    Each,
    OnBatchComplete,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reply {
    pub job_id: String,
    #[serde(default)]
    pub action: ReplyAction,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub whitelist_additions: Vec<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReplyAction {
    #[default]
    Resume,
    Abort,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Outcome {
    pub job_id: String,
    pub status: OutcomeStatus,
    pub reason_code: ReasonCode,
    pub report_path: Option<PathBuf>,
    pub artifact_version: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub details: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub task_id: String,
    pub event: EventKind,
    pub report_path: Option<PathBuf>,
    pub artifact_version: Option<String>,
    pub summary: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Status {
    pub workspace: Option<String>,
    pub job_id: Option<String>,
    pub batch_id: Option<String>,
    pub task_id: Option<String>,
    pub host: Option<String>,
    pub events_limit: Option<usize>,
    pub stats: bool,
    pub group_by: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HandoffKind {
    BugReport,
    DeliveryRequest,
}

impl HandoffKind {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::BugReport => "bug_report",
            Self::DeliveryRequest => "delivery_request",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Handoff {
    pub target_workspace: String,
    pub handoff_path: PathBuf,
    pub kind: HandoffKind,
    pub summary: Option<String>,
}

const fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OpenSession {
    pub target_workspace: String,
    pub initial_prompt: String,
    pub title: Option<String>,
    pub profile: Option<String>,
    pub target_host: Option<String>,
    #[serde(default = "default_true")]
    pub auto_submit: bool,
}
