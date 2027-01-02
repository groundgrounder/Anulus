use crate::{PermissionModeInfo, ProtocolKindInfo, settings::mapped_enum};
use anulus_core::{
    AccessMode, BatchOverview, BriefVersion, EngineCatalogEntry, FederationOverview,
    HistorySessionStatus, HostOverview, PeerConnectionStatus, PeerTransport, PendingDispatch,
    ProtocolSessionOverview, QueuedUserTurn, Role, SessionExit, SessionHistoryEntry,
    SessionOverview, TaskOverview, TurnOrigin, UndeliveredReceipt, WorkspaceOverview,
    agent::{
        ApprovalDisposition, ApprovalOptionKind, Capabilities, ModelOption, PermissionMode,
        ReplayedEntry, ReplayedEntryKind, SessionControls, SessionState,
        SubagentInfo as AgentSubagentInfo, ThoughtLevelOption, TurnStatus, TurnUsage, UsageScope,
        UserInputAnswer, UserInputDisposition, UserInputFieldKind, UserInputRequest,
    },
    daemon::{
        HostHello, PairedClientInfo as CorePairedClientInfo, PairingBundle, RemoteDirEntry,
        RemoteDirListing, RemoteEntryKind, RemoteFileContent,
    },
    engines::Observability,
    guardrails::WorkspaceLock,
    ledger::{DerivedTaskState, TaskStatus},
    orchestrator::RuntimeOutputFilter,
};
use std::collections::HashMap;

mapped_enum!(RoleInfo, Role, L1, L2Interactive, L2Handoff, L3, Verify);
mapped_enum!(AccessModeInfo, AccessMode, Write, ReadOnly);
mapped_enum!(
    HistorySessionStatusInfo,
    HistorySessionStatus,
    Running,
    Exited,
    Interrupted,
    Failed
);
mapped_enum!(TurnOriginInfo, TurnOrigin, User, Dispatch, Receipt, Reply);
mapped_enum!(
    TaskStatusInfo,
    TaskStatus,
    Pending,
    Running,
    PendingVerification,
    Rework,
    NeedsHuman,
    Blocked,
    Completed
);
mapped_enum!(
    SessionStateInfo,
    SessionState,
    Starting,
    Handshaking,
    Opening,
    Ready,
    Running,
    AwaitingApproval,
    Cancelling,
    Closing,
    Exited
);
mapped_enum!(
    ReplayedEntryKindInfo,
    ReplayedEntryKind,
    UserMessage,
    AgentMessage,
    AgentThought,
    Tool
);
mapped_enum!(TurnStatusInfo, TurnStatus, Completed, Cancelled, Failed);
mapped_enum!(UsageScopeInfo, UsageScope, Turn, Session, Unspecified);
mapped_enum!(
    ApprovalDispositionInfo,
    ApprovalDisposition,
    Allowed,
    Denied,
    Cancelled,
    Expired
);
mapped_enum!(
    ApprovalOptionKindInfo,
    ApprovalOptionKind,
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways
);

mapped_enum!(
    UserInputFieldKindInfo,
    UserInputFieldKind,
    SingleSelect,
    MultiSelect,
    Boolean,
    Text,
    Integer,
    Number
);
mapped_enum!(
    UserInputDispositionInfo,
    UserInputDisposition,
    Submitted,
    Declined,
    Cancelled
);

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct UserInputOptionInfo {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct UserInputFieldInfo {
    pub id: String,
    pub header: Option<String>,
    pub label: String,
    pub description: Option<String>,
    pub kind: UserInputFieldKindInfo,
    pub required: bool,
    pub allow_other: bool,
    pub is_secret: bool,
    pub options: Vec<UserInputOptionInfo>,
    pub default_values: Vec<String>,
    pub default_bool: Option<bool>,
    pub min_items: Option<u64>,
    pub max_items: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct UserInputRequestInfo {
    pub id: u64,
    pub turn_id: u64,
    pub item_id: Option<u64>,
    pub title: Option<String>,
    pub fields: Vec<UserInputFieldInfo>,
}

impl UserInputRequestInfo {
    pub(crate) fn from_core(mut request: UserInputRequest, filter: &RuntimeOutputFilter) -> Self {
        filter.scrub_user_input_request(&mut request);
        Self {
            id: request.id.0,
            turn_id: request.turn.0,
            item_id: request.item.map(|item| item.0),
            title: request.title,
            fields: request
                .fields
                .into_iter()
                .map(|field| UserInputFieldInfo {
                    id: field.id,
                    header: field.header,
                    label: field.label,
                    description: field.description,
                    kind: field.kind.into(),
                    required: field.required,
                    allow_other: field.allow_other,
                    is_secret: field.is_secret,
                    options: field
                        .options
                        .into_iter()
                        .map(|o| UserInputOptionInfo {
                            value: o.value,
                            label: o.label,
                            description: o.description,
                        })
                        .collect(),
                    default_values: field.default_values,
                    default_bool: field.default_bool,
                    min_items: field.min_items.map(|v| v as u64),
                    max_items: field.max_items.map(|v| v as u64),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Eq, PartialEq, uniffi::Record)]
pub struct UserInputAnswerInput {
    pub field_id: String,
    pub values: Vec<String>,
    pub bool_value: Option<bool>,
}

impl From<UserInputAnswerInput> for UserInputAnswer {
    fn from(answer: UserInputAnswerInput) -> Self {
        Self {
            field_id: answer.field_id,
            values: answer.values,
            bool_value: answer.bool_value,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionExitInfo {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
}

impl From<SessionExit> for SessionExitInfo {
    fn from(value: SessionExit) -> Self {
        Self {
            exit_code: value.exit_code,
            signal: value.signal,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct QueuedUserTurnInfo {
    pub id: u64,
    pub text: String,
}

impl QueuedUserTurnInfo {
    pub(crate) fn from_core(value: QueuedUserTurn, filter: &RuntimeOutputFilter) -> Self {
        Self {
            id: value.id,
            text: filter.text(value.text),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ProtocolSessionOverviewInfo {
    pub protocol: ProtocolKindInfo,
    pub state: SessionStateInfo,
    pub pending_approvals: Vec<u64>,
    pub pending_inbox_count: u64,
    pub queued_user_turns: Vec<QueuedUserTurnInfo>,
    pub permission_mode: PermissionModeInfo,
    pub access_mode: AccessModeInfo,
    pub permission_locked: bool,
    pub can_switch_permission_live: bool,
    pub controls: SessionControlsInfo,
    pub active_turn: Option<u64>,
    pub capabilities: Option<CapabilitiesInfo>,
    pub engine_session_id: Option<String>,
    pub exit: Option<SessionExitInfo>,
}

impl From<ProtocolSessionOverview> for ProtocolSessionOverviewInfo {
    fn from(value: ProtocolSessionOverview) -> Self {
        Self {
            protocol: value.protocol.into(),
            state: value.state.into(),
            pending_approvals: value.pending_approvals,
            pending_inbox_count: value.pending_inbox_count as u64,
            queued_user_turns: value
                .queued_user_turns
                .into_iter()
                .map(|item| QueuedUserTurnInfo {
                    id: item.id,
                    text: item.text,
                })
                .collect(),
            permission_mode: permission_mode(value.permission_mode),
            access_mode: value.access_mode.into(),
            permission_locked: value.permission_locked,
            can_switch_permission_live: value.can_switch_permission_live,
            controls: value.controls.into(),
            active_turn: value.active_turn,
            capabilities: value.capabilities.map(Into::into),
            engine_session_id: value.engine_session_id,
            exit: value.exit.map(Into::into),
        }
    }
}

impl ProtocolSessionOverviewInfo {
    pub(crate) fn from_core(
        mut value: ProtocolSessionOverview,
        filter: &RuntimeOutputFilter,
    ) -> Self {
        for item in &mut value.queued_user_turns {
            item.text = filter.text(std::mem::take(&mut item.text));
        }
        filter.scrub_controls(&mut value.controls);
        value.engine_session_id = value.engine_session_id.map(|item| filter.text(item));
        value.into()
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct BatchOverviewInfo {
    pub batch_id: String,
    pub parent_session_id: String,
    pub workspace: String,
    pub task_id: String,
    pub completed: u64,
    pub total: u64,
}

impl From<BatchOverview> for BatchOverviewInfo {
    fn from(value: BatchOverview) -> Self {
        Self {
            batch_id: value.batch_id,
            parent_session_id: value.parent_session_id,
            workspace: value.workspace,
            task_id: value.task_id,
            completed: value.completed as u64,
            total: value.total as u64,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct UndeliveredReceiptInfo {
    pub receipt_id: String,
    pub workspace: String,
    pub caller_session_id: String,
    pub job_id: String,
    pub batch_id: Option<String>,
    pub role: RoleInfo,
    pub task_id: String,
    pub brief_version: Option<String>,
    pub status: String,
    pub reason_code: String,
    pub engine: String,
    pub model: Option<String>,
    pub report_path: Option<String>,
    pub artifact_version: Option<String>,
    pub execution_cwd: String,
    pub summary: String,
    pub envelope: String,
    pub created_at: String,
}

impl From<UndeliveredReceipt> for UndeliveredReceiptInfo {
    fn from(receipt: UndeliveredReceipt) -> Self {
        Self {
            receipt_id: receipt.receipt_id,
            workspace: receipt.workspace,
            caller_session_id: receipt.caller_session_id,
            job_id: receipt.job_id,
            batch_id: receipt.batch_id,
            role: receipt.role.into(),
            task_id: receipt.task_id,
            brief_version: receipt.brief_version.map(|version| version.to_string()),
            status: receipt.status,
            reason_code: receipt.reason_code.as_str().into(),
            engine: receipt.engine,
            model: receipt.model,
            report_path: receipt
                .report_path
                .map(|path| path.to_string_lossy().into_owned()),
            artifact_version: receipt.artifact_version,
            execution_cwd: receipt.execution_cwd.to_string_lossy().into_owned(),
            summary: receipt.summary,
            envelope: receipt.envelope,
            created_at: receipt.created_at.to_rfc3339(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct HostOverviewInfo {
    pub workspaces: Vec<WorkspaceOverviewInfo>,
    pub tasks: Vec<TaskOverviewInfo>,
    pub sessions: Vec<SessionOverviewInfo>,
    pub pending_dispatches: Vec<PendingDispatchInfo>,
    pub batches: Vec<BatchOverviewInfo>,
    pub locks: Vec<WorkspaceLockInfo>,
    pub undelivered_receipts: Vec<UndeliveredReceiptInfo>,
    pub diagnostics: HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct HostOverviewUpdateInfo {
    pub revision: u64,
    pub overview: Option<HostOverviewInfo>,
}

impl HostOverviewInfo {
    pub(crate) fn from_core(mut value: HostOverview, filter: &RuntimeOutputFilter) -> Self {
        filter.scrub_overview(&mut value);
        Self {
            workspaces: value.workspaces.into_iter().map(Into::into).collect(),
            tasks: value.tasks.into_iter().map(Into::into).collect(),
            sessions: value.sessions.into_iter().map(Into::into).collect(),
            pending_dispatches: value
                .pending_dispatches
                .into_iter()
                .map(Into::into)
                .collect(),
            batches: value.batches.into_iter().map(Into::into).collect(),
            locks: value.locks.into_iter().map(Into::into).collect(),
            undelivered_receipts: value
                .undelivered_receipts
                .into_iter()
                .map(Into::into)
                .collect(),
            diagnostics: value.diagnostics.into_iter().collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PendingDispatchInfo {
    pub job_id: String,
    pub task_id: String,
    pub target: String,
    pub role: RoleInfo,
    pub parent_session_id: String,
}

impl From<PendingDispatch> for PendingDispatchInfo {
    fn from(value: PendingDispatch) -> Self {
        Self {
            job_id: value.job_id,
            task_id: value.task_id,
            target: value.target,
            role: value.role.into(),
            parent_session_id: value.parent_session_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionOverviewInfo {
    pub session_id: String,
    pub label: Option<String>,
    pub title: Option<String>,
    pub brief_version: Option<String>,
    pub role: RoleInfo,
    pub workspace: String,
    pub cwd: String,
    pub engine: String,
    pub model: Option<String>,
    pub requested_model: Option<String>,
    pub job_id: Option<String>,
    pub task_id: Option<String>,
    pub governance_workspace: Option<String>,
    pub parent_session_id: Option<String>,
    pub parent_job_id: Option<String>,
    pub handoff_origin: Option<String>,
    pub batch_id: Option<String>,
    pub waiting_reply: bool,
    pub protocol: ProtocolSessionOverviewInfo,
}

impl From<SessionOverview> for SessionOverviewInfo {
    fn from(value: SessionOverview) -> Self {
        Self {
            session_id: value.session_id,
            label: value.label,
            title: value.title,
            brief_version: value.brief_version,
            role: value.role.into(),
            workspace: value.workspace,
            cwd: value.cwd.to_string_lossy().into_owned(),
            engine: value.engine,
            model: value.model,
            requested_model: value.requested_model,
            job_id: value.job_id,
            task_id: value.task_id,
            governance_workspace: value.governance_workspace,
            parent_session_id: value.parent_session_id,
            parent_job_id: value.parent_job_id,
            handoff_origin: value.handoff_origin,
            batch_id: value.batch_id,
            waiting_reply: value.waiting_reply,
            protocol: value.protocol.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TaskOverviewInfo {
    pub workspace: String,
    pub task_id: String,
    pub title: String,
    pub derived: DerivedTaskStateInfo,
    pub project: Option<String>,
    pub plan_path: Option<String>,
    pub plan_line: Option<u32>,
}

impl From<TaskOverview> for TaskOverviewInfo {
    fn from(value: TaskOverview) -> Self {
        Self {
            workspace: value.workspace,
            task_id: value.task_id,
            title: value.title,
            derived: value.derived.into(),
            project: value.project,
            plan_path: value.plan_path,
            plan_line: value.plan_line,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct WorkspaceOverviewInfo {
    pub id: String,
    pub path: String,
    pub role: RoleInfo,
    pub parent: Option<String>,
}

impl From<WorkspaceOverview> for WorkspaceOverviewInfo {
    fn from(value: WorkspaceOverview) -> Self {
        Self {
            id: value.id,
            path: value.path.to_string_lossy().into_owned(),
            role: value.role.into(),
            parent: value.parent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct WorkspaceLockInfo {
    pub path: String,
    pub job_id: String,
    pub role: RoleInfo,
    pub access_mode: AccessModeInfo,
}

impl From<WorkspaceLock> for WorkspaceLockInfo {
    fn from(value: WorkspaceLock) -> Self {
        Self {
            path: value.path.to_string_lossy().into_owned(),
            job_id: value.job_id,
            role: value.role.into(),
            access_mode: value.access_mode.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct DerivedTaskStateInfo {
    pub status: TaskStatusInfo,
    pub awaiting_approval: bool,
    pub current_brief_version: Option<u64>,
    pub next_brief_version: Option<u64>,
    pub pending_verify_version: Option<u64>,
}

impl From<DerivedTaskState> for DerivedTaskStateInfo {
    fn from(value: DerivedTaskState) -> Self {
        Self {
            status: value.status.into(),
            awaiting_approval: value.awaiting_approval,
            current_brief_version: value.current_brief_version.map(brief_version),
            next_brief_version: value.next_brief_version.map(brief_version),
            pending_verify_version: value.pending_verify_version.map(brief_version),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionHistoryEntryInfo {
    pub format: u32,
    pub session_id: String,
    pub workspace: String,
    pub role: RoleInfo,
    pub engine: String,
    pub adapter: ProtocolKindInfo,
    pub external_session_id: Option<String>,
    pub label: Option<String>,
    pub title: String,
    pub model: Option<String>,
    #[uniffi(default = None)]
    pub job_id: Option<String>,
    #[uniffi(default = None)]
    pub task_id: Option<String>,
    #[uniffi(default = None)]
    pub brief_version: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub status: HistorySessionStatusInfo,
    pub has_transcript: bool,
}

impl SessionHistoryEntryInfo {
    pub(crate) fn from_core(value: SessionHistoryEntry, filter: &RuntimeOutputFilter) -> Self {
        Self {
            format: value.format,
            session_id: value.session_id,
            workspace: value.workspace,
            role: value.role.into(),
            engine: value.engine,
            adapter: value.adapter.into(),
            external_session_id: value.external_session_id.map(|item| filter.text(item)),
            label: value.label.map(|item| filter.text(item)),
            title: filter.text(value.title),
            model: value.model.map(|item| filter.text(item)),
            job_id: value.job_id.map(|item| filter.text(item)),
            task_id: value.task_id.map(|item| filter.text(item)),
            brief_version: value.brief_version.map(|item| filter.text(item)),
            created_at_ms: value.created_at_ms,
            updated_at_ms: value.updated_at_ms,
            status: value.status.into(),
            has_transcript: value.has_transcript,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CapabilitiesInfo {
    pub load_session: bool,
    pub resume_session: bool,
    pub close_session: bool,
    pub mcp_stdio: bool,
    pub mcp_http: bool,
    pub mcp_sse: bool,
    pub interactive_approval: bool,
    pub read_only: bool,
}

impl From<Capabilities> for CapabilitiesInfo {
    fn from(value: Capabilities) -> Self {
        Self {
            load_session: value.load_session,
            resume_session: value.resume_session,
            close_session: value.close_session,
            mcp_stdio: value.mcp_stdio,
            mcp_http: value.mcp_http,
            mcp_sse: value.mcp_sse,
            interactive_approval: value.interactive_approval,
            read_only: value.read_only,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionControlsInfo {
    pub models: Vec<ModelOptionInfo>,
    pub thought_levels: Vec<ThoughtLevelOptionInfo>,
    pub current_model_id: Option<String>,
    pub current_thought_level_id: Option<String>,
    pub model_config_id: Option<String>,
    pub thought_level_config_id: Option<String>,
}

impl From<SessionControls> for SessionControlsInfo {
    fn from(value: SessionControls) -> Self {
        Self {
            models: value.models.into_iter().map(Into::into).collect(),
            thought_levels: value.thought_levels.into_iter().map(Into::into).collect(),
            current_model_id: value.current_model_id,
            current_thought_level_id: value.current_thought_level_id,
            model_config_id: value.model_config_id,
            thought_level_config_id: value.thought_level_config_id,
        }
    }
}

impl SessionControlsInfo {
    pub(crate) fn from_core(mut value: SessionControls, filter: &RuntimeOutputFilter) -> Self {
        filter.scrub_controls(&mut value);
        value.into()
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ModelOptionInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub thought_levels: Vec<ThoughtLevelOptionInfo>,
    pub default_thought_level_id: Option<String>,
}

impl From<ModelOption> for ModelOptionInfo {
    fn from(value: ModelOption) -> Self {
        Self {
            id: value.id,
            name: value.name,
            description: value.description,
            thought_levels: value.thought_levels.into_iter().map(Into::into).collect(),
            default_thought_level_id: value.default_thought_level_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ThoughtLevelOptionInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

impl From<ThoughtLevelOption> for ThoughtLevelOptionInfo {
    fn from(value: ThoughtLevelOption) -> Self {
        Self {
            id: value.id,
            name: value.name,
            description: value.description,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct EngineCatalogEntryInfo {
    pub engine: String,
    pub models: Vec<ModelOptionInfo>,
    pub thought_levels: Vec<ThoughtLevelOptionInfo>,
    pub updated_at_ms: i64,
}

impl EngineCatalogEntryInfo {
    pub(crate) fn from_core(value: EngineCatalogEntry, filter: &RuntimeOutputFilter) -> Self {
        let mut controls = SessionControls {
            models: value.models,
            thought_levels: value.thought_levels,
            ..SessionControls::default()
        };
        filter.scrub_controls(&mut controls);
        Self {
            engine: filter.text(value.engine),
            models: controls.models.into_iter().map(Into::into).collect(),
            thought_levels: controls
                .thought_levels
                .into_iter()
                .map(Into::into)
                .collect(),
            updated_at_ms: value.updated_at_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ReplayedEntryInfo {
    pub kind: ReplayedEntryKindInfo,
    pub id: String,
    pub text: Option<String>,
    pub tool_kind: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub content: Vec<String>,
    pub subagent: Option<SubagentInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SubagentInfo {
    pub action: String,
    pub role: Option<String>,
    pub agent_type: Option<String>,
    pub agent_id: Option<String>,
    pub prompt: Option<String>,
    pub agent_status: Option<String>,
}

impl SubagentInfo {
    pub(crate) fn from_core(info: AgentSubagentInfo, filter: &RuntimeOutputFilter) -> Self {
        Self {
            action: filter.text(info.action),
            role: info.role.map(|item| filter.text(item)),
            agent_type: info.agent_type.map(|item| filter.text(item)),
            agent_id: info.agent_id.map(|item| filter.text(item)),
            prompt: info.prompt.map(|item| filter.text(item)),
            agent_status: info.agent_status.map(|item| filter.text(item)),
        }
    }
}

impl ReplayedEntryInfo {
    pub(crate) fn from_core(value: ReplayedEntry, filter: &RuntimeOutputFilter) -> Self {
        Self {
            kind: value.kind.into(),
            id: filter.text(value.id),
            text: value.text.map(|item| filter.text(item)),
            tool_kind: value.tool_kind.map(|item| filter.text(item)),
            title: value.title.map(|item| filter.text(item)),
            status: value.status.map(|item| filter.text(item)),
            content: value
                .content
                .into_iter()
                .map(|item| filter.text(item))
                .collect(),
            subagent: value
                .subagent
                .map(|info| SubagentInfo::from_core(info, filter)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ObservabilityInfo {
    pub model: Option<String>,
    pub engine_session_id: Option<String>,
    pub usage: Option<LedgerUsageInfo>,
}

impl ObservabilityInfo {
    pub(crate) fn from_core(value: Observability, filter: &RuntimeOutputFilter) -> Self {
        Self {
            model: value.model.map(|item| filter.text(item)),
            engine_session_id: value.engine_session_id.map(|item| filter.text(item)),
            usage: value.usage.map(|item| item.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TurnUsageInfo {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub reasoning: Option<u64>,
    pub total: Option<u64>,
    pub cost: Option<ReportedCostInfo>,
    pub scope: UsageScopeInfo,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ReportedCostInfo {
    pub amount: f64,
    pub currency: String,
    pub scope: UsageScopeInfo,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct LedgerUsageInfo {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_estimated: bool,
}

impl From<anulus_core::Usage> for LedgerUsageInfo {
    fn from(value: anulus_core::Usage) -> Self {
        Self {
            input_tokens: value.input_tokens,
            output_tokens: value.output_tokens,
            cache_read_tokens: value.cache_read_tokens,
            cache_write_tokens: value.cache_write_tokens,
            reasoning_tokens: value.reasoning_tokens,
            cost_usd: value.cost_usd,
            cost_estimated: value.cost_estimated,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct HostHelloInfo {
    pub protocol_version: u32,
    pub app_version: String,
    pub host_id: String,
    pub os: String,
    pub arch: String,
    pub capabilities: Vec<String>,
    pub workspaces: Vec<String>,
    pub repos: Vec<String>,
}

impl From<HostHello> for HostHelloInfo {
    fn from(value: HostHello) -> Self {
        Self {
            protocol_version: value.protocol_version,
            app_version: value.app_version,
            host_id: value.host_id,
            os: value.os,
            arch: value.arch,
            capabilities: value.capabilities,
            workspaces: value.workspaces,
            repos: value.repos,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PeerEntryInfo {
    pub peer_id: String,
    pub transport: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PeerConnectionStatusInfo {
    pub peer_id: String,
    pub transport: String,
    pub target: String,
    pub online: bool,
    pub active_sessions: u64,
    pub last_error: Option<String>,
}

impl PeerConnectionStatusInfo {
    pub(crate) fn from_core(value: PeerConnectionStatus, filter: &RuntimeOutputFilter) -> Self {
        let transport = match value.transport {
            PeerTransport::Ssh => "ssh",
            PeerTransport::Tls => "tls",
        };
        Self {
            peer_id: value.peer_id,
            transport: transport.to_owned(),
            target: value.target,
            online: value.online,
            active_sessions: value.active_sessions as u64,
            last_error: value.last_error.map(|err| filter.text(err)),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct FederationOverviewInfo {
    pub peers: Vec<PeerConnectionStatusInfo>,
    pub session_peers: HashMap<String, String>,
    pub remote_only_workspaces: HashMap<String, String>,
    pub workspace_online_peers: HashMap<String, Vec<String>>,
}

impl FederationOverviewInfo {
    pub(crate) fn from_core(value: FederationOverview, filter: &RuntimeOutputFilter) -> Self {
        Self {
            peers: value
                .peers
                .into_iter()
                .map(|peer| PeerConnectionStatusInfo::from_core(peer, filter))
                .collect(),
            session_peers: value.session_peers.into_iter().collect(),
            remote_only_workspaces: value.remote_only_workspaces.into_iter().collect(),
            workspace_online_peers: value.workspace_online_peers.into_iter().collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PeerSessionRefInfo {
    pub peer_id: String,
    pub raw_session_id: String,
}

mapped_enum!(
    RemoteEntryKindInfo,
    RemoteEntryKind,
    File,
    Directory,
    Symlink,
    Other
);

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RemoteDirEntryInfo {
    pub name: String,
    pub rel_path: String,
    pub kind: RemoteEntryKindInfo,
    pub size_bytes: u64,
    pub read_only: bool,
}

impl From<RemoteDirEntry> for RemoteDirEntryInfo {
    fn from(value: RemoteDirEntry) -> Self {
        Self {
            name: value.name,
            rel_path: value.rel_path,
            kind: value.kind.into(),
            size_bytes: value.size_bytes,
            read_only: value.read_only,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RemoteDirListingInfo {
    pub session_id: String,
    pub rel_path: String,
    pub entries: Vec<RemoteDirEntryInfo>,
    pub truncated: bool,
}

impl From<RemoteDirListing> for RemoteDirListingInfo {
    fn from(value: RemoteDirListing) -> Self {
        Self {
            session_id: value.session_id,
            rel_path: value.rel_path,
            entries: value.entries.into_iter().map(Into::into).collect(),
            truncated: value.truncated,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RemoteFileContentInfo {
    pub session_id: String,
    pub rel_path: String,
    pub content: Option<String>,
    pub is_binary: bool,
    pub truncated: bool,
    pub total_bytes: u64,
}

impl RemoteFileContentInfo {
    pub(crate) fn from_core(value: RemoteFileContent, filter: &RuntimeOutputFilter) -> Self {
        Self {
            session_id: value.session_id,
            rel_path: value.rel_path,
            content: value.content.map(|text| filter.text(text)),
            is_binary: value.is_binary,
            truncated: value.truncated,
            total_bytes: value.total_bytes,
        }
    }
}

#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingBundleInfo {
    pub host_id: String,
    pub address: String,
    pub cert_fingerprint: String,
    pub client_id: String,
    pub token: String,
}

impl std::fmt::Debug for PairingBundleInfo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PairingBundleInfo")
            .field("host_id", &self.host_id)
            .field("address", &self.address)
            .field("cert_fingerprint", &self.cert_fingerprint)
            .field("client_id", &self.client_id)
            .field("token", &"[redacted]")
            .finish()
    }
}

impl From<PairingBundle> for PairingBundleInfo {
    fn from(value: PairingBundle) -> Self {
        Self {
            host_id: value.host_id,
            address: value.listen,
            cert_fingerprint: value.cert_sha256,
            client_id: value.client_id,
            token: value.token,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PairedClientInfo {
    pub client_id: String,
    pub label: String,
    pub created_at: String,
    pub revoked: bool,
}

impl From<CorePairedClientInfo> for PairedClientInfo {
    fn from(value: CorePairedClientInfo) -> Self {
        Self {
            client_id: value.client_id,
            label: value.label,
            created_at: value.created_at,
            revoked: value.revoked,
        }
    }
}

pub(crate) fn brief_version(value: BriefVersion) -> u64 {
    value.to_string()[1..]
        .parse()
        .expect("canonical nonzero brief version")
}

pub(crate) fn permission_mode(value: PermissionMode) -> PermissionModeInfo {
    match value {
        PermissionMode::Interactive => PermissionModeInfo::Interactive,
        PermissionMode::AutoApprove => PermissionModeInfo::AutoApprove,
    }
}

impl TurnUsageInfo {
    pub(crate) fn from_core(value: TurnUsage, filter: &RuntimeOutputFilter) -> Self {
        Self {
            input: value.input,
            output: value.output,
            cache_read: value.cache_read,
            cache_write: value.cache_write,
            reasoning: value.reasoning,
            total: value.total,
            cost: value.cost.map(|cost| ReportedCostInfo {
                amount: cost.amount,
                currency: filter.text(cost.currency),
                scope: cost.scope.into(),
            }),
            scope: value.scope.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ProxyOverrideInput, RuntimeSettingsInfo, RuntimeSettingsUpdateInput, SessionRequestInput,
        StackCandidateInput,
    };
    use anulus_core::{
        agent::{
            ItemId, ModelOption, SessionControls, ThoughtLevelOption, TurnId, UserInputField,
            UserInputFieldKind, UserInputId, UserInputOption, UserInputRequest,
        },
        orchestrator::SessionRequest,
    };

    #[test]
    fn session_controls_and_user_input_scrub_all_ids_and_secret_fields() {
        let secret = "top-secret-credential-987654";
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("ws")).unwrap();
        std::fs::create_dir(root.join("skills")).unwrap();
        let config = anulus_core::Config::parse(
            &format!(
                "[level1]\nid = 'root'\npath = 'ws'\n[engines.e]\nprogram = '/bin/sh'\nprotocol = 'acp'\n[engines.e.protocol_env]\nDEMO_API_KEY = '{secret}'\n"
            ),
            &root,
            &root,
        )
        .unwrap();
        let host = anulus_core::AnulusHost::new(
            config,
            anulus_core::orchestrator::HostOptions::new(
                "test-host",
                "/bin/false".into(),
                root.join("skills"),
            ),
        )
        .unwrap();
        let filter = host.runtime_output_filter();
        let controls = SessionControls {
            models: vec![ModelOption {
                id: format!("model-{secret}"),
                name: format!("Name {secret}"),
                description: Some(format!("Desc {secret}")),
                thought_levels: vec![ThoughtLevelOption {
                    id: format!("nested-level-{secret}"),
                    name: format!("Nested {secret}"),
                    description: Some(format!("Nested desc {secret}")),
                }],
                default_thought_level_id: Some(format!("default-level-{secret}")),
            }],
            thought_levels: vec![ThoughtLevelOption {
                id: format!("top-level-{secret}"),
                name: format!("Top {secret}"),
                description: Some(format!("Top desc {secret}")),
            }],
            current_model_id: Some(format!("cur-model-{secret}")),
            current_thought_level_id: Some(format!("cur-level-{secret}")),
            model_config_id: Some(format!("model-cfg-{secret}")),
            thought_level_config_id: Some(format!("level-cfg-{secret}")),
        };
        let scrubbed = SessionControlsInfo::from_core(controls, &filter);
        let debug = format!("{scrubbed:?}");
        assert!(
            !debug.contains(secret),
            "leaked secret in controls: {debug}"
        );
        assert_eq!(
            scrubbed.current_model_id.as_deref(),
            Some("cur-model-[redacted]")
        );
        assert_eq!(
            scrubbed.current_thought_level_id.as_deref(),
            Some("cur-level-[redacted]")
        );
        assert_eq!(
            scrubbed.model_config_id.as_deref(),
            Some("model-cfg-[redacted]")
        );
        assert_eq!(
            scrubbed.thought_level_config_id.as_deref(),
            Some("level-cfg-[redacted]")
        );
        assert_eq!(scrubbed.models[0].id, "model-[redacted]");
        assert_eq!(
            scrubbed.models[0].default_thought_level_id.as_deref(),
            Some("default-level-[redacted]")
        );
        assert_eq!(
            scrubbed.models[0].thought_levels[0].id,
            "nested-level-[redacted]"
        );
        assert_eq!(scrubbed.thought_levels[0].id, "top-level-[redacted]");

        let input = UserInputRequest {
            id: UserInputId(1),
            turn: TurnId(2),
            item: Some(ItemId(3)),
            title: Some(format!("Enter {secret}")),
            fields: vec![UserInputField {
                id: format!("field-{secret}"),
                header: Some(format!("Header {secret}")),
                label: format!("Label {secret}"),
                description: Some(format!("Desc {secret}")),
                kind: UserInputFieldKind::Text,
                required: true,
                allow_other: false,
                is_secret: true,
                options: vec![UserInputOption {
                    value: format!("val-{secret}"),
                    label: format!("Opt {secret}"),
                    description: Some(format!("OptDesc {secret}")),
                }],
                default_values: vec![secret.into()],
                default_bool: Some(true),
                min_items: None,
                max_items: None,
            }],
        };
        let scrubbed_input = UserInputRequestInfo::from_core(input, &filter);
        let input_debug = format!("{scrubbed_input:?}");
        assert!(
            !input_debug.contains(secret),
            "leaked secret in user input: {input_debug}"
        );
        assert!(scrubbed_input.fields[0].default_values.is_empty());
        assert_eq!(scrubbed_input.fields[0].default_bool, None);
    }

    #[test]
    fn runtime_settings_debug_redacts_proxy_toml_and_stack_candidate_keeps_thought_level() {
        let proxy_secret = "http://user:proxy-pass-999@127.0.0.1:8080";
        let info = RuntimeSettingsInfo {
            confirm_before_dispatch: true,
            skip_auto_verify: false,
            strict_direct: false,
            proxy_toml: format!("[profiles.p.env]\nHTTP_PROXY = '{proxy_secret}'"),
            external_editor: None,
        };
        let update = RuntimeSettingsUpdateInput {
            confirm_before_dispatch: true,
            skip_auto_verify: false,
            strict_direct: false,
            proxy_toml: info.proxy_toml.clone(),
            external_editor: None,
        };
        for rendered in [format!("{info:?}"), format!("{update:?}")] {
            assert!(!rendered.contains(proxy_secret), "{rendered}");
            assert!(rendered.contains("[redacted]"), "{rendered}");
        }

        let req = SessionRequest::from(SessionRequestInput {
            role: RoleInfo::L2Interactive,
            workspace: "ws".into(),
            profile: "general".into(),
            stack_override: vec![StackCandidateInput {
                engine: "eng".into(),
                model: Some("m1".into()),
                model_family: Some("fam".into()),
                thought_level: Some("xhigh".into()),
            }],
            model_override: None,
            proxy_override: ProxyOverrideInput::FollowRules,
            label: None,
            permission_mode: None,
        });
        assert_eq!(
            req.stack_override[0].thought_level.as_deref(),
            Some("xhigh")
        );
    }
}
