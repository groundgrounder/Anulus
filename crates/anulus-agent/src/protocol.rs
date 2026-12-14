mod acp;
mod codex;

use crate::*;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::ffi::OsStr;

pub(crate) struct Protocol {
    pub adapter: Adapter,
    pub mode: PermissionMode,
    cwd: String,
    mcp: Vec<Mcp>,
    pub model: Option<String>,
    codex_sandbox: Option<String>,
    codex_approval_policy: Option<String>,
    codex_extra_config: BTreeMap<String, Value>,
}

struct Mcp {
    name: String,
    command: String,
    args: Vec<String>,
    env: Map<String, Value>,
    auto_approve: bool,
}

pub(crate) enum Update {
    Text {
        item: String,
        text: String,
        thought: bool,
    },
    Tool {
        item: String,
        tool: ToolFields,
    },
    Usage(TurnUsage),
    Finished(Finish),
    Model(ModelId),
}

#[derive(Default)]
pub(crate) struct ToolFields {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub structured: Vec<StructuredContent>,
}

pub(crate) struct Finish {
    pub status: TurnStatus,
    pub usage: Option<TurnUsage>,
    pub model: Option<ModelId>,
}

pub(crate) struct Approval {
    pub route: ApprovalRoute,
    pub title: Option<String>,
    pub item: Option<String>,
    pub choices: Vec<Choice>,
}

pub(crate) struct Choice {
    pub id: String,
    pub option: ApprovalOption,
}

#[derive(Clone, Copy)]
pub(crate) enum ApprovalRoute {
    AcpPermission,
    AcpForm,
    Codex,
}

impl ApprovalRoute {
    pub fn result(self, choice: Option<&Choice>) -> Value {
        match self {
            Self::AcpPermission => json!({
                "outcome": match choice {
                    Some(choice) => json!({"outcome":"selected","optionId":choice.id}),
                    None => json!({"outcome":"cancelled"}),
                }
            }),
            Self::AcpForm => match choice {
                Some(choice) if allowed(choice) => json!({
                    "action":"accept","content":{"value":choice.id}
                }),
                _ => json!({"action":"decline"}),
            },
            Self::Codex => {
                json!({"decision":choice.map_or("decline", |choice| choice.id.as_str())})
            }
        }
    }
}

pub(crate) fn allowed(choice: &Choice) -> bool {
    matches!(
        choice.option.kind,
        ApprovalOptionKind::AllowOnce | ApprovalOptionKind::AllowAlways
    )
}

impl Choice {
    pub fn new(id: &str, label: &str, kind: ApprovalOptionKind) -> Self {
        Self {
            id: id.into(),
            option: ApprovalOption {
                kind,
                label: label.into(),
            },
        }
    }
}

impl Protocol {
    pub fn new(config: &SessionConfig) -> RuntimeResult<Self> {
        if config.adapter == Adapter::Acp && config.permission_mode == PermissionMode::ReadOnly {
            // ACP does not declare a portable sandbox or promise to ask approval
            // before mutations. Denying requests alone cannot enforce read-only.
            return Err(RuntimeError::new(
                ErrorCode::UnsupportedCapability,
                "acp_read_only",
            ));
        }
        let mut names = std::collections::BTreeSet::new();
        let mut mcp = Vec::with_capacity(config.mcp.len());
        for server in &config.mcp {
            let McpServer::Stdio {
                name,
                command,
                args,
                env,
                auto_approve,
            } = server;
            if name.trim().is_empty() || !names.insert(name) || command.as_os_str().is_empty() {
                return Err(RuntimeError::new(ErrorCode::InvalidConfig, "mcp"));
            }
            let args = args
                .iter()
                .map(|arg| utf8(arg))
                .collect::<RuntimeResult<_>>()?;
            let env = env
                .iter()
                .map(|(key, value)| Ok((utf8(key)?, json!(utf8(value)?))))
                .collect::<RuntimeResult<_>>()?;
            mcp.push(Mcp {
                name: name.clone(),
                command: utf8(command.as_os_str())?,
                args,
                env,
                auto_approve: *auto_approve,
            });
        }
        Ok(Self {
            adapter: config.adapter,
            mode: config.permission_mode,
            cwd: utf8(config.cwd.as_os_str())?,
            mcp,
            model: config.model.clone(),
            codex_sandbox: config.codex_sandbox.clone(),
            codex_approval_policy: config.codex_approval_policy.clone(),
            codex_extra_config: config.codex_extra_config.clone(),
        })
    }

    pub fn initialize(&self) -> Value {
        let client = json!({"name":"anulus-agent","version":env!("CARGO_PKG_VERSION")});
        match self.adapter {
            Adapter::Acp => json!({
                "protocolVersion":1, "clientInfo":client,
                "clientCapabilities":{
                    "fs":{"readTextFile":false,"writeTextFile":false},
                    "terminal":false,"elicitation":{"form":{}}
                }
            }),
            Adapter::Codex => json!({"clientInfo":client,"capabilities":{"experimentalApi":true}}),
        }
    }

    pub fn capabilities(&self, result: &Value) -> RuntimeResult<Capabilities> {
        match self.adapter {
            Adapter::Acp => acp::capabilities(result),
            Adapter::Codex => {
                if !result.is_object() {
                    return Err(error("initialize"));
                }
                Ok(Capabilities {
                    resume_session: true,
                    mcp_stdio: true,
                    interactive_approval: true,
                    read_only: true,
                    ..Capabilities::default()
                })
            }
        }
    }

    pub fn open(
        &self,
        resume: Option<&EngineSessionId>,
        caps: &Capabilities,
    ) -> RuntimeResult<(&'static str, Value)> {
        match self.adapter {
            Adapter::Acp => acp::open(self, resume, caps),
            Adapter::Codex => Ok(codex::open(self, resume)),
        }
    }

    pub fn identity(
        &self,
        result: &Value,
        resume: Option<&EngineSessionId>,
    ) -> RuntimeResult<SessionIdentity> {
        let (id, model) = match self.adapter {
            Adapter::Acp => (string(&result["sessionId"]), acp::model(result)),
            Adapter::Codex => (string(&result["thread"]["id"]), model_id(&result["model"])),
        };
        let id = id
            .map(EngineSessionId)
            .or_else(|| {
                (self.adapter == Adapter::Acp
                    && result.is_object()
                    && result.get("sessionId").is_none())
                .then(|| resume.cloned())
                .flatten()
            })
            .ok_or_else(|| error("session_identity"))?;
        if resume.is_some_and(|resume| resume != &id) {
            return Err(RuntimeError::new(
                ErrorCode::ResumeUnavailable,
                "session_identity",
            ));
        }
        Ok(SessionIdentity {
            adapter: self.adapter,
            engine_session_id: id,
            model: ModelProvenance {
                session_confirmed: model,
                turn_confirmed: None,
            },
        })
    }

    pub fn prompt(&self, session: &EngineSessionId, input: TurnInput) -> (&'static str, Value) {
        match self.adapter {
            Adapter::Acp => (
                "session/prompt",
                json!({
                    "sessionId":session.0,"prompt":[{"type":"text","text":input.text}],
                }),
            ),
            Adapter::Codex => (
                "turn/start",
                json!({
                    "threadId":session.0,"input":[{"type":"text","text":input.text,"text_elements":[]}],
                }),
            ),
        }
    }

    pub fn approval(&self, method: &str, params: &Value) -> Option<Approval> {
        match self.adapter {
            Adapter::Acp => acp::approval(method, params),
            Adapter::Codex => codex::approval(method, params),
        }
    }

    pub fn session_of<'a>(&self, params: &'a Value) -> Option<&'a str> {
        match self.adapter {
            Adapter::Acp => params["sessionId"].as_str(),
            Adapter::Codex => params["threadId"].as_str(),
        }
    }
}

pub(crate) fn acp_updates(params: &Value) -> Vec<Update> {
    acp::updates(params)
}
pub(crate) fn acp_finished(result: &Value) -> RuntimeResult<Finish> {
    acp::finished(result)
}

pub(crate) fn acp_model(result: &Value) -> Option<ModelId> {
    acp::model(result).or_else(|| model_id(&result["currentModelId"]))
}

pub(crate) fn acp_model_config_id(result: &Value) -> Option<String> {
    acp::model_config_id(result)
}
pub(crate) fn codex_updates(method: &str, params: &Value) -> RuntimeResult<Vec<Update>> {
    codex::updates(method, params)
}

pub(crate) fn error(stage: &'static str) -> RuntimeError {
    RuntimeError::new(ErrorCode::ProtocolError, stage)
}

fn utf8(value: &OsStr) -> RuntimeResult<String> {
    value
        .to_str()
        .filter(|text| !text.contains('\0'))
        .map(str::to_owned)
        .ok_or_else(|| RuntimeError::new(ErrorCode::InvalidConfig, "protocol_text"))
}

fn string(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

fn model_id(value: &Value) -> Option<ModelId> {
    string(value).map(ModelId)
}

fn usage_scope(value: &Value, default: UsageScope) -> UsageScope {
    match value.as_str() {
        Some("turn") => UsageScope::Turn,
        Some("session") | Some("thread") => UsageScope::Session,
        Some(_) => UsageScope::Unspecified,
        None => default,
    }
}

fn cost(value: &Value, default: UsageScope) -> Option<ReportedCost> {
    Some(ReportedCost {
        amount: value["amount"].as_f64()?,
        currency: string(&value["currency"])?,
        scope: usage_scope(&value["scope"], default),
    })
}
