use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Adapter {
    Acp,
    Codex,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum HomeMode {
    Native,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessScope {
    #[default]
    Write,
    ReadOnly,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Interactive,
    AutoApprove,
}

#[derive(Clone)]
pub struct ProxyEndpoint {
    url: OsString,
}

impl ProxyEndpoint {
    pub fn new(url: impl Into<OsString>) -> Self {
        Self { url: url.into() }
    }

    pub(crate) fn url(&self) -> &OsString {
        &self.url
    }
}

#[derive(Clone)]
pub enum ProxyPolicy {
    Follow,
    ForceProxy(ProxyEndpoint),
    ForceDirect,
}

#[derive(Clone)]
pub enum McpServer {
    Stdio {
        name: String,
        command: PathBuf,
        args: Vec<OsString>,
        env: BTreeMap<OsString, OsString>,
        auto_approve: bool,
    },
}

#[derive(Clone)]
pub struct SessionConfig {
    pub adapter: Adapter,
    pub command: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env: BTreeMap<OsString, Option<OsString>>,
    pub proxy: ProxyPolicy,
    pub home_mode: HomeMode,
    pub permission_mode: PermissionMode,
    pub access_scope: AccessScope,
    pub writable_roots: Vec<PathBuf>,
    pub mcp: Vec<McpServer>,
    pub model: Option<String>,
    pub thought_level: Option<String>,
    pub codex_sandbox: Option<String>,
    pub codex_approval_policy: Option<String>,
    pub codex_extra_config: BTreeMap<String, serde_json::Value>,
}

impl SessionConfig {
    pub fn effective_codex_approval_policy(&self) -> &str {
        let policy = self
            .codex_approval_policy
            .as_deref()
            .unwrap_or("on-request");
        if self.access_scope == AccessScope::ReadOnly {
            if self.writable_roots.is_empty() {
                return match self.permission_mode {
                    PermissionMode::AutoApprove => "never",
                    PermissionMode::Interactive if policy == "never" => "on-request",
                    PermissionMode::Interactive => policy,
                };
            }
            if matches!(policy, "never" | "on-failure") {
                return "on-request";
            }
        }
        policy
    }
}

#[derive(
    Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct EngineSessionId(pub String);

#[derive(
    Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct ModelId(pub String);

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub thought_levels: Vec<ThoughtLevelOption>,
    pub default_thought_level_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ThoughtLevelOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionControls {
    pub models: Vec<ModelOption>,
    pub thought_levels: Vec<ThoughtLevelOption>,
    pub current_model_id: Option<String>,
    pub current_thought_level_id: Option<String>,
    pub model_config_id: Option<String>,
    pub thought_level_config_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ReplayedEntryKind {
    UserMessage,
    AgentMessage,
    AgentThought,
    Tool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReplayedEntry {
    pub kind: ReplayedEntryKind,
    pub id: String,
    pub text: Option<String>,
    pub tool_kind: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub content: Vec<String>,
    #[serde(default)]
    pub subagent: Option<SubagentInfo>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SubagentInfo {
    pub action: String,
    pub role: Option<String>,
    pub agent_type: Option<String>,
    pub agent_id: Option<String>,
    pub prompt: Option<String>,
    pub agent_status: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum PlanEntryStatus {
    Pending,
    InProgress,
    Completed,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlanEntry {
    pub content: String,
    pub status: PlanEntryStatus,
}

#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct TurnId(pub u64);

#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct ItemId(pub u64);

#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct ApprovalId(pub u64);

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelProvenance {
    pub session_confirmed: Option<ModelId>,
    pub turn_confirmed: Option<ModelId>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionIdentity {
    pub adapter: Adapter,
    pub engine_session_id: EngineSessionId,
    pub model: ModelProvenance,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Capabilities {
    pub load_session: bool,
    pub resume_session: bool,
    pub close_session: bool,
    pub mcp_stdio: bool,
    pub mcp_http: bool,
    pub mcp_sse: bool,
    pub interactive_approval: bool,
    pub read_only: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentServerInfo {
    pub name: Option<String>,
    pub version: Option<String>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProbeOutcome {
    pub adapter: Adapter,
    pub server: AgentServerInfo,
    pub capabilities: Capabilities,
    pub auth_methods: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Starting,
    Handshaking,
    Opening,
    Ready,
    Running,
    AwaitingApproval,
    Cancelling,
    Closing,
    Exited,
}

#[derive(Clone)]
pub struct TurnInput {
    pub text: String,
    pub extra_context: Option<String>,
}

impl From<&str> for TurnInput {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            extra_context: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum TurnStatus {
    Completed,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum UsageScope {
    Turn,
    Session,
    Unspecified,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReportedCost {
    pub amount: f64,
    pub currency: String,
    pub scope: UsageScope,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TurnUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub reasoning: Option<u64>,
    pub total: Option<u64>,
    pub cost: Option<ReportedCost>,
    pub scope: UsageScope,
}

impl TurnUsage {
    pub(crate) fn empty(scope: UsageScope) -> Self {
        Self {
            input: None,
            output: None,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            total: None,
            cost: None,
            scope,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::empty(self.scope)
    }

    pub(crate) fn merge(&mut self, update: Self) {
        self.input = update.input.or(self.input);
        self.output = update.output.or(self.output);
        self.cache_read = update.cache_read.or(self.cache_read);
        self.cache_write = update.cache_write.or(self.cache_write);
        self.reasoning = update.reasoning.or(self.reasoning);
        self.total = update.total.or(self.total);
        self.cost = update.cost.or(self.cost.take());
    }
}

/// The JSON payload of a structured tool result, independent of a JSON library.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StructuredContent(pub String);

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolUpdate {
    pub turn: TurnId,
    pub item: ItemId,
    pub kind: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub structured_content: Vec<StructuredContent>,
    pub content: Vec<String>,
    pub subagent: Option<SubagentInfo>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ApprovalOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalOption {
    pub kind: ApprovalOptionKind,
    pub label: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalRequest {
    pub id: ApprovalId,
    pub turn: TurnId,
    pub item: Option<ItemId>,
    pub title: Option<String>,
    pub options: Vec<ApprovalOption>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ApprovalDecision {
    AllowOnce,
    AllowAlways,
    Deny,
    Select(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ApprovalDisposition {
    Allowed,
    Denied,
    Cancelled,
    Expired,
}

#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct UserInputId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum UserInputFieldKind {
    SingleSelect,
    MultiSelect,
    Boolean,
    Text,
    Integer,
    Number,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UserInputOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UserInputField {
    pub id: String,
    pub header: Option<String>,
    pub label: String,
    pub description: Option<String>,
    pub kind: UserInputFieldKind,
    pub required: bool,
    pub allow_other: bool,
    pub is_secret: bool,
    pub options: Vec<UserInputOption>,
    pub default_values: Vec<String>,
    pub default_bool: Option<bool>,
    pub min_items: Option<usize>,
    pub max_items: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UserInputRequest {
    pub id: UserInputId,
    pub turn: TurnId,
    pub item: Option<ItemId>,
    pub title: Option<String>,
    pub fields: Vec<UserInputField>,
}

#[derive(Clone, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UserInputAnswer {
    pub field_id: String,
    pub values: Vec<String>,
    pub bool_value: Option<bool>,
}

impl std::fmt::Debug for UserInputAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserInputAnswer").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum UserInputResponse {
    Submit(Vec<UserInputAnswer>),
    Decline,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum UserInputDisposition {
    Submitted,
    Declined,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExitOutcome {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub requested: bool,
    pub group_reaped: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum AgentEvent {
    Ready {
        identity: SessionIdentity,
        capabilities: Capabilities,
    },
    ControlsUpdated(SessionControls),
    TurnStarted {
        turn: TurnId,
    },
    TextDelta {
        turn: TurnId,
        item: ItemId,
        text: String,
    },
    ThoughtDelta {
        turn: TurnId,
        item: ItemId,
        text: String,
    },
    ToolUpdated(ToolUpdate),
    PlanUpdated {
        turn: TurnId,
        explanation: Option<String>,
        entries: Vec<PlanEntry>,
    },
    ApprovalRequested(ApprovalRequest),
    ApprovalResolved {
        id: ApprovalId,
        disposition: ApprovalDisposition,
    },
    UserInputRequested(UserInputRequest),
    UserInputResolved {
        id: UserInputId,
        disposition: UserInputDisposition,
    },
    UsageUpdated {
        turn: Option<TurnId>,
        usage: TurnUsage,
    },
    TurnFinished {
        turn: TurnId,
        status: TurnStatus,
        usage: Option<TurnUsage>,
        resolved_model: Option<ModelId>,
    },
    Error(RuntimeError),
    Exited(ExitOutcome),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ErrorCode {
    UnsupportedCapability,
    InvalidFrame,
    ProtocolError,
    Timeout,
    TransportClosed,
    TurnBusy,
    ApprovalExpired,
    ResumeUnavailable,
    SpawnFailed,
    InvalidConfig,
    InvalidInput,
    QueueFull,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RuntimeError {
    pub code: ErrorCode,
    pub stage: &'static str,
    pub protocol_code: Option<i64>,
    pub detail: Option<String>,
}

impl<'de> serde::Deserialize<'de> for RuntimeError {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        struct RawRuntimeError {
            code: ErrorCode,
            stage: String,
            protocol_code: Option<i64>,
            detail: Option<String>,
        }
        let raw = RawRuntimeError::deserialize(deserializer)?;
        let stage = match raw.stage.as_str() {
            "user_input" => "user_input",
            "session_environment" => "session_environment",
            "session_history" => "session_history",
            "write" => "write",
            "frame" => "frame",
            "frame_size" => "frame_size",
            "mcp" => "mcp",
            "protocol_text" => "protocol_text",
            "resume_id" => "resume_id",
            "session_worker" => "session_worker",
            "command" => "command",
            "auth_required" => "auth_required",
            "events" => "events",
            "submit" => "submit",
            "prompt" => "prompt",
            "cancel_turn" => "cancel_turn",
            "approval_option" => "approval_option",
            "approval_history" => "approval_history",
            "text" => "text",
            "items" => "items",
            "decision" => "decision",
            "process" => "process",
            "initialize" => "initialize",
            "session/new" => "session/new",
            "session/load" => "session/load",
            "session/resume" => "session/resume",
            "session/prompt" => "session/prompt",
            "session/cancel" => "session/cancel",
            "session/close" => "session/close",
            "session/set_model" => "session/set_model",
            "session/set_config_option" => "session/set_config_option",
            "session/set_mode" => "session/set_mode",
            "thread/start" => "thread/start",
            "thread/resume" => "thread/resume",
            "turn/start" => "turn/start",
            "turn/interrupt" => "turn/interrupt",
            "model" => "model",
            "thought_level" => "thought_level",
            "permission_mode" => "permission_mode",
            "handshake" => "handshake",
            "opening" => "opening",
            "first_response" => "first_response",
            "turn" => "turn",
            "turn_idle" => "turn_idle",
            "cancel" => "cancel",
            _ => "remote",
        };
        Ok(Self {
            code: raw.code,
            stage,
            protocol_code: raw.protocol_code,
            detail: raw.detail,
        })
    }
}

impl RuntimeError {
    pub fn new(code: ErrorCode, stage: &'static str) -> Self {
        Self {
            code,
            stage,
            protocol_code: None,
            detail: None,
        }
    }

    pub(crate) fn protocol(
        code: ErrorCode,
        stage: &'static str,
        protocol_code: Option<i64>,
    ) -> Self {
        Self {
            code,
            stage,
            protocol_code,
            detail: None,
        }
    }

    pub fn with_detail(mut self, detail: &str) -> Self {
        const LIMIT: usize = 512;
        let mut text = String::new();
        let mut space = false;
        for ch in detail.chars() {
            if ch.is_whitespace() || ch.is_control() {
                space = !text.is_empty();
                continue;
            }
            if text.len() + usize::from(space) + ch.len_utf8() > LIMIT {
                break;
            }
            if space {
                text.push(' ');
                space = false;
            }
            text.push(ch);
        }
        self.detail = (!text.is_empty()).then_some(text);
        self
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} ({})", self.code, self.stage)?;
        if let Some(code) = self.protocol_code {
            write!(f, " [{code}]")?;
        }
        if let Some(detail) = self.detail.as_deref().filter(|detail| !detail.is_empty()) {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for RuntimeError {}
pub type RuntimeResult<T> = Result<T, RuntimeError>;

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub handshake: Duration,
    pub opening: Duration,
    pub first_response: Duration,
    pub turn: Option<Duration>,
    pub turn_idle: Option<Duration>,
    pub approval: Option<Duration>,
    pub cancel: Duration,
    pub protocol_close: Duration,
    pub exit_grace: Duration,
    pub term_grace: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(15),
            opening: Duration::from_secs(45),
            first_response: Duration::from_secs(300),
            turn: None,
            turn_idle: None,
            approval: None,
            cancel: Duration::from_secs(5),
            protocol_close: Duration::from_secs(2),
            exit_grace: Duration::from_millis(300),
            term_grace: Duration::from_millis(500),
        }
    }
}
