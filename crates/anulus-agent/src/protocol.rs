mod acp;
pub(crate) mod codex;
pub(crate) mod controls;

use crate::*;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub(crate) struct Protocol {
    pub adapter: Adapter,
    pub mode: PermissionMode,
    access_scope: AccessScope,
    writable_roots: Vec<PathBuf>,
    cwd: String,
    mcp: Vec<Mcp>,
    approval_roots: Vec<PathBuf>,
    pub model: Option<String>,
    pub thought_level: Option<String>,
    codex_sandbox: Option<String>,
    codex_approval_policy: String,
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
}

#[derive(Default)]
pub(crate) struct ToolFields {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub structured: Vec<StructuredContent>,
    pub content: Vec<String>,
}

pub(crate) struct Finish {
    pub status: TurnStatus,
    pub error: Option<RuntimeError>,
    pub usage: Option<TurnUsage>,
    pub model: Option<ModelId>,
}

pub(crate) struct Approval {
    pub route: ApprovalRoute,
    pub title: Option<String>,
    pub item: Option<String>,
    pub tool_kind: Option<String>,
    pub paths: Vec<PathBuf>,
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
            access_scope: config.access_scope,
            writable_roots: config.writable_roots.clone(),
            cwd: utf8(config.cwd.as_os_str())?,
            approval_roots: config
                .writable_roots
                .iter()
                .filter(|root| !root.as_os_str().is_empty())
                .filter_map(|root| canonical_target(&config.cwd.join(root)))
                .collect(),
            mcp,
            model: config.model.clone(),
            thought_level: config.thought_level.clone(),
            codex_sandbox: config.codex_sandbox.clone(),
            codex_approval_policy: config.effective_codex_approval_policy().into(),
            codex_extra_config: config.codex_extra_config.clone(),
        })
    }

    pub fn permits_approval(&self, approval: &Approval) -> bool {
        if self.access_scope == AccessScope::Write
            || !approval.tool_kind.as_deref().is_some_and(|kind| {
                ["edit", "delete", "move"]
                    .iter()
                    .any(|write| kind.trim().eq_ignore_ascii_case(write))
            })
        {
            return true;
        }
        let cwd = Path::new(&self.cwd);
        !approval.paths.is_empty()
            && approval.paths.iter().all(|path| {
                !path.as_os_str().is_empty()
                    && canonical_target(&cwd.join(path)).is_some_and(|path| {
                        self.approval_roots
                            .iter()
                            .any(|root| path.starts_with(root))
                    })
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
            Adapter::Acp => (string(&result["sessionId"]), None),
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

fn path_fields(value: &Value, keys: &[&str]) -> Vec<PathBuf> {
    fn collect(value: &Value, keys: &[&str], paths: &mut Vec<PathBuf>) {
        match value {
            Value::Null => {}
            Value::String(path) if !path.trim().is_empty() => paths.push(path.into()),
            Value::Array(values) => {
                for value in values {
                    collect(value, keys, paths);
                }
            }
            Value::Object(map) if keys.iter().any(|key| map.contains_key(*key)) => {
                for key in keys {
                    if let Some(value) = map.get(*key) {
                        collect(value, keys, paths);
                    }
                }
            }
            _ => paths.push(PathBuf::new()),
        }
    }
    let mut paths = Vec::new();
    for key in keys {
        collect(&value[*key], keys, &mut paths);
    }
    paths
}

fn canonical_target(path: &Path) -> Option<PathBuf> {
    use std::io::ErrorKind;
    let mut ancestor = path;
    let mut tail = Vec::new();
    loop {
        match ancestor.symlink_metadata() {
            Ok(_) => {
                let mut resolved = ancestor.canonicalize().ok()?;
                if !tail.is_empty() && !resolved.is_dir() {
                    return None;
                }
                for part in tail.into_iter().rev() {
                    resolved.push(part);
                }
                return Some(resolved);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // A parent component has no file name, so a missing tail cannot
                // hide traversal through a directory that does not exist.
                tail.push(ancestor.file_name()?);
                ancestor = ancestor.parent()?;
            }
            Err(_) => return None,
        }
    }
}

fn bounded_tool_text<'a>(texts: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut remaining = 1024 * 1024;
    texts
        .filter(|text| !text.is_empty())
        .take(256)
        .map_while(|text| {
            let end = text.floor_char_boundary(text.len().min(remaining));
            remaining -= end;
            (end != 0).then(|| text[..end].to_owned())
        })
        .collect()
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
