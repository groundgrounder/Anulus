use super::*;
use std::borrow::Cow;

pub(super) fn capabilities(result: &Value) -> RuntimeResult<Capabilities> {
    if result["protocolVersion"].as_u64() != Some(1) {
        return Err(RuntimeError::new(
            ErrorCode::UnsupportedCapability,
            "acp_version",
        ));
    }
    let agent = &result["agentCapabilities"];
    let session = &agent["sessionCapabilities"];
    let mcp = &agent["mcpCapabilities"];
    let supported = |value: &Value| value.is_object() || value.as_bool() == Some(true);
    Ok(Capabilities {
        load_session: supported(&agent["loadSession"]),
        resume_session: supported(&session["resume"]),
        close_session: supported(&session["close"]),
        mcp_stdio: true,
        mcp_http: supported(&mcp["http"]),
        mcp_sse: supported(&mcp["sse"]),
        interactive_approval: true,
        read_only: false,
    })
}

pub(super) fn open(
    protocol: &Protocol,
    resume: Option<&EngineSessionId>,
    caps: &Capabilities,
) -> RuntimeResult<(&'static str, Value)> {
    let mcp: Vec<_> = protocol.mcp.iter().map(|server| json!({
        "name":server.name,"command":server.command,"args":server.args,
        "env":server.env.iter().map(|(name,value)| json!({"name":name,"value":value})).collect::<Vec<_>>()
    })).collect();
    let mut params = json!({"cwd":protocol.cwd,"mcpServers":mcp});
    let method = match resume {
        None => "session/new",
        Some(id) => {
            params["sessionId"] = json!(id.0);
            if caps.load_session {
                "session/load"
            } else if caps.resume_session {
                "session/resume"
            } else {
                return Err(RuntimeError::new(
                    ErrorCode::ResumeUnavailable,
                    "acp_resume",
                ));
            }
        }
    };
    Ok((method, params))
}

pub(super) fn updates(params: &Value) -> Vec<Update> {
    let update = &params["update"];
    match update["sessionUpdate"].as_str() {
        Some(kind @ ("agent_message_chunk" | "agent_thought_chunk")) => {
            let thought = kind == "agent_thought_chunk";
            let item = string(&update["itemId"]).unwrap_or_else(|| kind.into());
            text_chunks(&update["content"])
                .map(|text| Update::Text {
                    item: item.clone(),
                    text: text.into(),
                    thought,
                })
                .collect()
        }
        Some("tool_call" | "tool_call_update") => string(&update["toolCallId"])
            .map(|item| match step_tool_outcome(update) {
                StepToolOutcome::Tool => vec![tool_update(item, update)],
                StepToolOutcome::Silent => vec![Update::ClearTool { item }],
                StepToolOutcome::Plan {
                    explanation,
                    entries,
                } => vec![
                    Update::ClearTool { item },
                    Update::Plan {
                        explanation,
                        entries,
                    },
                ],
            })
            .unwrap_or_default(),
        Some("usage_update") => {
            let scope = usage_scope(&update["scope"], UsageScope::Unspecified);
            usage(update, scope)
                .map(Update::Usage)
                .into_iter()
                .collect()
        }
        Some("plan") => vec![Update::Plan {
            explanation: bounded_optional_text(update["explanation"].as_str(), 2048),
            entries: first_array(update, &["entries", "steps", "plan"])
                .map(|entries| super::bounded_plan_entries(entries, "content", "status"))
                .unwrap_or_default(),
        }],
        _ => vec![],
    }
}

pub(crate) enum StepToolOutcome {
    Tool,
    Silent,
    Plan {
        explanation: Option<String>,
        entries: Vec<PlanEntry>,
    },
}

fn tool_update(item: String, update: &Value) -> Update {
    let raw = &update["rawOutput"];
    let mut structured = Vec::new();
    capture(raw, &mut structured);
    capture(&raw["details"], &mut structured);
    if let Some(commands) = raw["details"]["toolCommands"].as_array() {
        for command in commands {
            capture(command, &mut structured);
            capture(&command["inner"], &mut structured);
        }
    }
    let raw_input = subagent_input(update);
    let (title, subagent, content) = subagent_fields(
        "run",
        update["kind"].as_str(),
        update["title"].as_str(),
        &raw_input,
        &update["rawOutput"],
        update["status"].as_str(),
        tool_content(&update["content"], usize::MAX, usize::MAX),
    );
    Update::Tool {
        item,
        tool: ToolFields {
            kind: string(&update["kind"]),
            title,
            status: string(&update["status"]),
            structured,
            content,
            subagent,
        },
    }
}

pub(crate) fn step_tool_outcome(update: &Value) -> StepToolOutcome {
    let parsed;
    let raw = &update["rawInput"];
    let input = match raw {
        Value::Object(_) => raw,
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(value) => {
                parsed = value;
                &parsed
            }
            Err(_) => raw,
        },
        _ => raw,
    };
    let title_matches = update["title"].as_str().is_some_and(step_tool_name);
    if !title_matches && !raw_input_names_step_tool(input) {
        return StepToolOutcome::Tool;
    }
    if tool_failed(update) {
        return StepToolOutcome::Tool;
    }
    let Some(list) = first_array(input, &["steps", "plan", "todos", "entries"]) else {
        return StepToolOutcome::Silent;
    };
    let entries = super::bounded_plan_entries(list, "content", "status");
    if entries.is_empty() {
        return if list.as_array().is_some_and(Vec::is_empty) {
            StepToolOutcome::Plan {
                explanation: None,
                entries,
            }
        } else {
            StepToolOutcome::Silent
        };
    }
    StepToolOutcome::Plan {
        explanation: bounded_optional_text(input["explanation"].as_str(), 2048),
        entries,
    }
}

fn step_tool_name(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let name = name.strip_prefix("run ").unwrap_or(&name).trim();
    matches!(
        name,
        "update_steps" | "update_plan" | "todowrite" | "todo_write"
    )
}

fn raw_input_names_step_tool(input: &Value) -> bool {
    ["name", "tool", "toolName", "tool_name"]
        .iter()
        .filter_map(|key| input.get(*key).and_then(Value::as_str))
        .any(step_tool_name)
}

fn tool_failed(update: &Value) -> bool {
    let status = update["status"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if status.contains("fail") || status.contains("error") {
        return true;
    }
    let output = &update["rawOutput"];
    !output["error"].is_null() || output["isError"].as_bool() == Some(true)
}

fn first_array<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| value.get(*key).filter(|value| value.is_array()))
}

pub(super) fn subagent_from_update(update: &Value) -> Option<SubagentInfo> {
    let raw_input = subagent_input(update);
    subagent_fields(
        "run",
        update["kind"].as_str(),
        update["title"].as_str(),
        &raw_input,
        &update["rawOutput"],
        update["status"].as_str(),
        Vec::new(),
    )
    .1
}

pub(super) fn subagent_title_from_update(update: &Value) -> Option<String> {
    let raw_input = subagent_input(update);
    subagent_fields(
        "run",
        update["kind"].as_str(),
        update["title"].as_str(),
        &raw_input,
        &update["rawOutput"],
        update["status"].as_str(),
        Vec::new(),
    )
    .0
}

fn subagent_input(update: &Value) -> Value {
    let mut input = update["rawInput"].clone();
    if !input.is_object() {
        input = Value::Object(serde_json::Map::new());
    }
    for key in ["name", "tool", "toolName", "tool_name", "action"] {
        if let Some(value) = update.get(key).filter(|value| value.is_string()) {
            input[key] = value.clone();
        }
    }
    input
}

fn capture(value: &Value, out: &mut Vec<StructuredContent>) {
    if let Some(content) = value
        .get("structuredContent")
        .filter(|content| !content.is_null())
    {
        out.push(StructuredContent(content.to_string()));
    }
}

fn usage(value: &Value, scope: UsageScope) -> Option<TurnUsage> {
    let fields = value.get("usage").unwrap_or(value);
    let reported_cost = cost(value.get("cost").unwrap_or(&fields["cost"]), scope);
    let usage = TurnUsage {
        input: fields["inputTokens"].as_u64(),
        output: fields["outputTokens"].as_u64(),
        cache_read: fields["cachedReadTokens"].as_u64(),
        cache_write: fields["cachedWriteTokens"].as_u64(),
        reasoning: fields["thoughtTokens"].as_u64(),
        total: fields["totalTokens"].as_u64(),
        cost: reported_cost,
        scope,
    };
    (!usage.is_empty()).then_some(usage)
}

pub(super) fn finished(result: &Value) -> RuntimeResult<Finish> {
    let status = match result["stopReason"].as_str() {
        Some("end_turn" | "max_tokens" | "max_turn_requests" | "refusal") => TurnStatus::Completed,
        Some("cancelled") => TurnStatus::Cancelled,
        _ => return Err(error("acp_stop_reason")),
    };
    Ok(Finish {
        status,
        error: None,
        usage: usage(
            &result["usage"],
            usage_scope(&result["usage"]["scope"], UsageScope::Turn),
        ),
        model: model_id(&result["modelId"]).or_else(|| model_id(&result["model"])),
    })
}

pub(crate) fn is_permission_choice(params: &Value) -> bool {
    if params["toolCall"]["rawInput"]["questions"]
        .as_array()
        .is_some_and(|questions| !questions.is_empty())
    {
        return true;
    }
    params["options"].as_array().is_some_and(|options| {
        options
            .iter()
            .filter(|option| option["kind"].as_str() == Some("allow_once"))
            .count()
            >= 2
    })
}

pub(super) fn approval(method: &str, params: &Value) -> Option<Approval> {
    if method != "session/request_permission" || is_permission_choice(params) {
        return None;
    }
    let tool = &params["toolCall"];
    let options = params["options"].as_array()?;
    if options.len() > MAX_APPROVAL_OPTIONS {
        return None;
    }
    let choices = options
        .iter()
        .filter_map(|option| {
            let id = option["optionId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= MAX_APPROVAL_TEXT)?;
            let kind = match option["kind"].as_str()? {
                "allow_once" => ApprovalOptionKind::AllowOnce,
                "allow_always" => ApprovalOptionKind::AllowAlways,
                "reject_once" => ApprovalOptionKind::RejectOnce,
                "reject_always" => ApprovalOptionKind::RejectAlways,
                _ => return None,
            };
            let label = super::bounded_optional_text(option["name"].as_str(), MAX_APPROVAL_TEXT)
                .unwrap_or_else(|| id.to_owned());
            Some(Choice::new(id, &label, kind))
        })
        .collect();
    let mut paths = PathCollector::new();
    match tool.get("locations") {
        None | Some(Value::Null) => {}
        Some(Value::Array(locations)) => {
            for location in locations {
                paths.collect_keys(location, &["path"]);
            }
        }
        Some(_) => paths.fail_closed(),
    }
    paths.collect_raw_input(
        &tool["rawInput"],
        &[
            "path",
            "file_path",
            "filePath",
            "target_file",
            "TargetFile",
            "AbsolutePath",
            "destination",
            "source",
            "files",
            "paths",
        ],
    );
    Some(Approval {
        route: ApprovalRoute::AcpPermission,
        title: super::bounded_optional_text(tool["title"].as_str(), MAX_APPROVAL_TEXT),
        item: string(&tool["toolCallId"]).filter(|id| id.len() <= MAX_APPROVAL_TEXT),
        tool_kind: super::bounded_optional_text(tool["kind"].as_str(), 128),
        paths: paths.finish(),
        choices,
    })
}

pub(super) fn user_input(
    method: &str,
    params: &Value,
) -> Option<(user_input::UserInputRoute, user_input::InputForm)> {
    match method {
        "elicitation/create" => {
            if params.get("mode").is_some_and(|mode| mode != "form") {
                return None;
            }
            user_input::form(params).map(|form| (user_input::UserInputRoute::Form, form))
        }
        "session/request_permission" if is_permission_choice(params) => permission_choice(params),
        _ => None,
    }
}

fn permission_choice(
    params: &Value,
) -> Option<(user_input::UserInputRoute, user_input::InputForm)> {
    use std::collections::BTreeSet;
    use user_input::{InputForm, MAX_OPTIONS, UserInputRoute, text};

    let options = params["options"].as_array()?;
    if options.len() > MAX_OPTIONS {
        return None;
    }
    let mut reject_once_id: Option<String> = None;
    let mut reject_always_id: Option<String> = None;
    let mut choices = Vec::new();
    let mut seen_ids = BTreeSet::new();

    for option in options {
        let id = option["optionId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= MAX_APPROVAL_TEXT)
            .map(str::to_owned)?;
        match option["kind"].as_str() {
            Some("reject_once") => {
                reject_once_id.get_or_insert(id);
            }
            Some("reject_always") => {
                reject_always_id.get_or_insert(id);
            }
            _ => {
                if !seen_ids.insert(id.clone()) {
                    continue;
                }
                let label =
                    super::bounded_optional_text(option["name"].as_str(), MAX_APPROVAL_TEXT)
                        .unwrap_or_else(|| id.clone());
                choices.push(UserInputOption {
                    value: id,
                    label,
                    description: text(&option["description"]),
                });
            }
        }
    }

    if choices.is_empty() {
        return None;
    }

    let tool = &params["toolCall"];
    let first_question = tool["rawInput"]["questions"]
        .as_array()
        .and_then(|arr| arr.first());
    let title = super::bounded_optional_text(tool["title"].as_str(), MAX_APPROVAL_TEXT);
    let field_header = first_question
        .and_then(|q| super::bounded_optional_text(q["header"].as_str(), MAX_APPROVAL_TEXT));
    let field_label = first_question
        .and_then(|q| super::bounded_optional_text(q["question"].as_str(), MAX_APPROVAL_TEXT))
        .or_else(|| title.clone())
        .unwrap_or_default();
    let field_id = first_question
        .and_then(|q| super::bounded_optional_text(q["id"].as_str(), MAX_APPROVAL_TEXT))
        .unwrap_or_else(|| "choice".into());

    let field = UserInputField {
        id: field_id,
        header: field_header,
        label: field_label,
        description: None,
        kind: UserInputFieldKind::SingleSelect,
        required: true,
        allow_other: false,
        is_secret: false,
        options: choices,
        default_values: Vec::new(),
        default_bool: None,
        min_items: None,
        max_items: None,
    };

    Some((
        UserInputRoute::AcpPermissionChoice {
            reject_option_id: reject_once_id.or(reject_always_id),
        },
        InputForm {
            title,
            item: string(&tool["toolCallId"]).filter(|id| id.len() <= MAX_APPROVAL_TEXT),
            fields: vec![field],
        },
    ))
}

pub(crate) fn text_chunks(content: &Value) -> impl Iterator<Item = &str> {
    blocks(content).iter().filter_map(acp_text)
}

fn blocks(content: &Value) -> &[Value] {
    content
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(content))
}

fn acp_text(block: &Value) -> Option<&str> {
    if block.get("type").is_none() || matches!(block["type"].as_str(), Some("text" | "inputText")) {
        block["text"].as_str()
    } else {
        None
    }
}

pub(crate) fn tool_content(content: &Value, max_blocks: usize, max_bytes: usize) -> Vec<String> {
    const MAX_BLOCKS: usize = 256;
    const MAX_BYTES: usize = 1024 * 1024;
    let mut remaining = max_bytes.min(MAX_BYTES);
    blocks(content)
        .iter()
        .filter_map(tool_block)
        .filter(|text| !text.is_empty())
        .take(max_blocks.min(MAX_BLOCKS))
        .map_while(|text| {
            let end = text.floor_char_boundary(text.len().min(remaining));
            remaining -= end;
            (end != 0).then(|| text[..end].to_owned())
        })
        .collect()
}

fn tool_block(block: &Value) -> Option<Cow<'_, str>> {
    let text = match block["type"].as_str() {
        Some("diff") => {
            const MAX_FIELD_BYTES: usize = 16 * 1024;
            let mut excerpt = String::new();
            for (field, prefix) in [("path", ""), ("oldText", "- "), ("newText", "+ ")] {
                if let Some(text) = block[field].as_str() {
                    if !excerpt.is_empty() {
                        excerpt.push('\n');
                    }
                    excerpt.push_str(prefix);
                    let end = text.floor_char_boundary(text.len().min(MAX_FIELD_BYTES));
                    excerpt.push_str(&text[..end]);
                }
            }
            return Some(Cow::Owned(excerpt));
        }
        Some("terminal") => block["text"]
            .as_str()
            .or_else(|| block["content"]["text"].as_str())
            .or_else(|| block["terminalId"].as_str()),
        Some("content") | None => acp_text(&block["content"]).or_else(|| acp_text(block)),
        _ => acp_text(block),
    };
    text.map(Cow::Borrowed)
}
