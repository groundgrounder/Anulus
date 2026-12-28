pub(crate) mod acp;
pub(crate) mod codex;
pub(crate) mod controls;
pub(crate) mod user_input;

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
    ClearTool {
        item: String,
    },
    Plan {
        explanation: Option<String>,
        entries: Vec<PlanEntry>,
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
    pub subagent: Option<SubagentInfo>,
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
        let blocks = std::iter::once(input.text)
            .chain(input.extra_context)
            .map(|text| match self.adapter {
                Adapter::Acp => json!({"type":"text","text":text}),
                Adapter::Codex => json!({"type":"text","text":text,"text_elements":[]}),
            })
            .collect::<Vec<_>>();
        match self.adapter {
            Adapter::Acp => (
                "session/prompt",
                json!({
                    "sessionId":session.0,"prompt":blocks,
                }),
            ),
            Adapter::Codex => (
                "turn/start",
                json!({
                    "threadId":session.0,"input":blocks,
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

    pub fn user_input(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<(user_input::UserInputRoute, user_input::InputForm)> {
        match self.adapter {
            Adapter::Acp => acp::user_input(method, params),
            Adapter::Codex => codex::user_input(method, params),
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

pub(crate) fn acp_subagent_from_update(update: &Value) -> Option<SubagentInfo> {
    acp::subagent_from_update(update)
}

pub(crate) fn acp_subagent_title_from_update(update: &Value) -> Option<String> {
    acp::subagent_title_from_update(update)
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

pub(crate) const MAX_APPROVAL_TEXT: usize = 4096;
pub(crate) const MAX_APPROVAL_OPTIONS: usize = 64;
pub(crate) const MAX_APPROVAL_PATHS: usize = 256;
const MAX_PATH_DEPTH: usize = 16;
const MAX_PATH_NODES: usize = 2048;
const MAX_PATH_BYTES: usize = 4096;

pub(crate) struct PathCollector {
    paths: Vec<PathBuf>,
    visited: usize,
    failed_closed: bool,
}

impl PathCollector {
    pub(crate) fn new() -> Self {
        Self {
            paths: Vec::new(),
            visited: 0,
            failed_closed: false,
        }
    }

    pub(crate) fn fail_closed(&mut self) {
        if !self.failed_closed {
            self.failed_closed = true;
            self.paths.push(PathBuf::new());
        }
    }

    pub(crate) fn collect_keys(&mut self, value: &Value, keys: &[&str]) {
        if self.failed_closed {
            return;
        }
        self.visited += 1;
        if self.visited > MAX_PATH_NODES {
            self.fail_closed();
            return;
        }
        match value {
            Value::Null => {}
            Value::Object(map) => {
                for key in keys {
                    if let Some(entry) = map.get(*key) {
                        self.collect_value(entry, keys, 0);
                        if self.failed_closed {
                            return;
                        }
                    }
                }
            }
            _ => self.fail_closed(),
        }
    }

    pub(crate) fn collect_raw_input(&mut self, value: &Value, keys: &[&str]) {
        if self.failed_closed {
            return;
        }
        match value {
            Value::Null => {}
            Value::Object(_) => self.collect_keys(value, keys),
            Value::String(text) if text.trim().is_empty() => {}
            Value::String(text) => match serde_json::from_str::<Value>(text) {
                Ok(parsed @ Value::Object(_)) => self.collect_keys(&parsed, keys),
                Ok(_) | Err(_) => self.fail_closed(),
            },
            _ => self.fail_closed(),
        }
    }

    fn collect_value(&mut self, value: &Value, keys: &[&str], depth: usize) {
        if self.failed_closed {
            return;
        }
        self.visited += 1;
        if depth > MAX_PATH_DEPTH || self.visited > MAX_PATH_NODES {
            self.fail_closed();
            return;
        }
        match value {
            Value::Null => {}
            Value::String(path) if !path.trim().is_empty() && path.len() <= MAX_PATH_BYTES => {
                if self.paths.len() >= MAX_APPROVAL_PATHS {
                    self.fail_closed();
                    return;
                }
                self.paths.push(path.into());
            }
            Value::Array(values) => {
                for entry in values {
                    self.collect_value(entry, keys, depth + 1);
                    if self.failed_closed {
                        return;
                    }
                }
            }
            Value::Object(map) if keys.iter().any(|key| map.contains_key(*key)) => {
                for key in keys {
                    if let Some(entry) = map.get(*key) {
                        self.collect_value(entry, keys, depth + 1);
                        if self.failed_closed {
                            return;
                        }
                    }
                }
            }
            _ => self.fail_closed(),
        }
    }

    pub(crate) fn finish(self) -> Vec<PathBuf> {
        self.paths
    }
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

pub(crate) fn subagent_fields(
    action: &str,
    kind: Option<&str>,
    title: Option<&str>,
    input: &Value,
    output: &Value,
    status: Option<&str>,
    content: Vec<String>,
) -> (Option<String>, Option<SubagentInfo>, Vec<String>) {
    let title_lower = title.unwrap_or_default().to_ascii_lowercase();
    let name_lower = ["name", "tool", "toolName", "tool_name"]
        .iter()
        .filter_map(|key| input[*key].as_str())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if title_lower.contains("anulus_") || name_lower.contains("anulus_") {
        return (title.map(str::to_owned), None, content);
    }
    let field = |keys: &[&str], sources: &[&Value], limit| {
        sources.iter().find_map(|source| {
            keys.iter()
                .find_map(|key| bounded_optional_text(source[*key].as_str(), limit))
        })
    };
    let role = field(&["Role", "role"], &[input], 512);
    let agent_type = field(&["TypeName", "subagent_type", "agent_type"], &[input], 512);
    let prompt = field(&["Prompt", "prompt"], &[input], 2048);
    let recognized = kind.is_some_and(|value| value.eq_ignore_ascii_case("subagent"))
        || title_lower.contains("invoke_subagent")
        || title_lower.contains("subagent")
        || (role.is_some() && (agent_type.is_some() || prompt.is_some()));
    if !recognized {
        return (title.map(str::to_owned), None, content);
    }
    let agent_id = ["conversationId", "agentId", "id"]
        .iter()
        .find_map(|key| bounded_optional_text(output[*key].as_str(), 256))
        .or_else(|| {
            output
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .and_then(|value| {
                    ["conversationId", "agentId", "id"]
                        .iter()
                        .find_map(|key| bounded_optional_text(value[*key].as_str(), 256))
                })
        })
        .or_else(|| {
            ["conversationId", "agentId", "id"]
                .iter()
                .find_map(|key| bounded_optional_text(input[*key].as_str(), 256))
        });
    let readable_title = if title.is_none_or(|value| {
        value.eq_ignore_ascii_case("Run invoke_subagent")
            || value.eq_ignore_ascii_case("invoke_subagent")
    }) {
        role.as_deref()
            .or(agent_type.as_deref())
            .map(|value| format!("Subagent · {value}"))
    } else {
        title.map(str::to_owned)
    };
    let content = if content.iter().all(|text| text.trim().is_empty()) {
        output
            .as_str()
            .or_else(|| output["text"].as_str())
            .and_then(|text| bounded_optional_text(Some(text), 4096))
            .map_or(content, |text| vec![text])
    } else {
        content
    };
    (
        readable_title,
        Some(SubagentInfo {
            action: input["action"]
                .as_str()
                .and_then(|value| bounded_optional_text(Some(value), 64))
                .unwrap_or_else(|| action.to_owned()),
            role,
            agent_type,
            agent_id,
            prompt,
            agent_status: status.and_then(|value| bounded_optional_text(Some(value), 256)),
        }),
        content,
    )
}

pub(crate) fn subagent_tool_fields(value: &Value) -> Option<(String, Vec<String>, SubagentInfo)> {
    let tool = value["tool"].as_str()?;
    let action = match tool {
        "spawnAgent" => "spawn".to_owned(),
        "wait" => "wait".to_owned(),
        "sendInput" => "send".to_owned(),
        "closeAgent" => "close".to_owned(),
        other => bounded_optional_text(Some(other), 64).unwrap_or_else(|| "run".into()),
    };
    let prompt = value["prompt"].as_str().or_else(|| value["input"].as_str());
    let input = serde_json::json!({"prompt":prompt});
    let mut summaries = Vec::new();
    if let Some(states) = value["agentsStates"].as_object() {
        for (agent, state) in states.iter().take(16) {
            let status = state["status"].as_str().unwrap_or("unknown");
            let message = state["message"].as_str().unwrap_or_default();
            summaries.push(if message.is_empty() {
                format!("{agent}: {status}")
            } else {
                format!("{agent}: {status} · {message}")
            });
        }
    }
    let output = serde_json::json!({
        "agentId":value["receiverThreadIds"].as_array().and_then(|ids| ids.first()).and_then(Value::as_str),
        "text":summaries.join("\n")
    });
    let (_, info, _) = subagent_fields(
        &action,
        Some("subagent"),
        Some("invoke_subagent"),
        &input,
        &output,
        value["status"].as_str(),
        Vec::new(),
    );
    let mut info = info?;
    info.agent_id = info.agent_id.or_else(|| {
        value["receiverThreadIds"]
            .as_array()
            .and_then(|ids| ids.first())
            .and_then(Value::as_str)
            .and_then(|id| bounded_optional_text(Some(id), 256))
    });
    info.agent_status = info.agent_status.or_else(|| {
        value["agentsStates"]
            .as_object()
            .and_then(|states| states.values().next())
            .and_then(|state| state["status"].as_str())
            .and_then(|status| bounded_optional_text(Some(status), 256))
    });
    let mut title = match tool {
        "spawnAgent" => "Subagent spawn",
        "wait" => "Subagent wait",
        "sendInput" => "Subagent send",
        "closeAgent" => "Subagent close",
        _ => "Subagent",
    }
    .to_owned();
    let mut remaining = 80 - title.len() - 3;
    let mut separator = " · ";
    if let Some(prompt) = prompt {
        for word in prompt.split_whitespace() {
            let length = word.chars().take(remaining + 1).count();
            if length > remaining || word.chars().any(char::is_control) {
                break;
            }
            title.push_str(separator);
            title.push_str(word);
            separator = " ";
            remaining = remaining.saturating_sub(length + 1);
        }
    }
    Some((
        title,
        bounded_tool_text(summaries.iter().map(String::as_str)),
        info,
    ))
}

pub(crate) fn bounded_optional_text(value: Option<&str>, limit: usize) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    let end = value.floor_char_boundary(value.len().min(limit));
    (end > 0).then(|| value[..end].to_owned())
}

pub(crate) fn bounded_plan_entries(
    value: &Value,
    text_key: &str,
    status_key: &str,
) -> Vec<PlanEntry> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .filter_map(|entry| {
            let content = [text_key, "content", "title", "step"]
                .iter()
                .find_map(|key| bounded_optional_text(entry[*key].as_str(), 2048))?;
            let status = entry[status_key].as_str()?.trim();
            let status = if status.eq_ignore_ascii_case("in_progress")
                || status.eq_ignore_ascii_case("inprogress")
            {
                PlanEntryStatus::InProgress
            } else if status.eq_ignore_ascii_case("completed")
                || status.eq_ignore_ascii_case("done")
            {
                PlanEntryStatus::Completed
            } else if status.eq_ignore_ascii_case("skipped") {
                PlanEntryStatus::Skipped
            } else if status.eq_ignore_ascii_case("failed") {
                PlanEntryStatus::Failed
            } else if status.eq_ignore_ascii_case("pending") {
                PlanEntryStatus::Pending
            } else {
                return None;
            };
            Some(PlanEntry { content, status })
        })
        .collect()
}

pub(crate) fn codex_error_stage(error: &Value, fallback: &'static str) -> &'static str {
    const KINDS: [&str; 5] = [
        "responsestreamdisconnected",
        "httpconnectionfailed",
        "connectionfailed",
        "streamdisconnected",
        "networkerror",
    ];
    const TEXT: [&str; 10] = [
        "connection reset",
        "timed out",
        "dns",
        "proxy",
        "network",
        "websocket",
        "failed to connect",
        "connection refused",
        "broken pipe",
        "stream disconnected",
    ];
    fn has_kind(text: &str) -> bool {
        let normalized: String = text
            .chars()
            .filter(|character| {
                *character != '_' && *character != '-' && !character.is_whitespace()
            })
            .flat_map(char::to_lowercase)
            .collect();
        KINDS.iter().any(|needle| normalized.contains(needle))
    }
    let info_network = ["codexErrorInfo", "codex_error_info"].iter().any(|key| {
        let info = &error[*key];
        info.as_str().is_some_and(has_kind)
            || info.as_object().is_some_and(|object| {
                object.keys().any(|key| has_kind(key))
                    || object.values().filter_map(Value::as_str).any(has_kind)
            })
    });
    let detail_network = ["additionalDetails", "additional_details", "message"]
        .iter()
        .any(|key| {
            error[*key].as_str().is_some_and(|text| {
                let text = text.to_ascii_lowercase();
                TEXT.iter().any(|needle| text.contains(needle))
            })
        })
        || error.as_str().is_some_and(|text| {
            let text = text.to_ascii_lowercase();
            TEXT.iter().any(|needle| text.contains(needle))
        });
    if info_network || detail_network {
        "codex_network"
    } else {
        fallback
    }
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
