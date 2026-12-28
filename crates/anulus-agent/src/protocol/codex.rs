use super::*;

pub(super) fn user_input(
    method: &str,
    params: &Value,
) -> Option<(user_input::UserInputRoute, user_input::InputForm)> {
    use user_input::{InputForm, MAX_FIELDS, MAX_OPTIONS, UserInputRoute, text};
    if method == "mcpServer/elicitation/request" {
        return (params["mode"] == "form")
            .then(|| user_input::form(params))?
            .map(|form| (UserInputRoute::Form, form));
    }
    let questions = params["questions"].as_array()?;
    if questions.is_empty() || questions.len() > MAX_FIELDS {
        return None;
    }
    let mut ids = std::collections::BTreeSet::new();
    let fields = questions
        .iter()
        .map(|question| {
            let id = text(&question["id"]).filter(|id| !id.is_empty())?;
            if !ids.insert(id.clone()) {
                return None;
            }
            let options = match question.get("options") {
                None | Some(Value::Null) => Vec::new(),
                Some(options) => {
                    let options = options.as_array()?;
                    if options.len() > MAX_OPTIONS {
                        return None;
                    }
                    options
                        .iter()
                        .map(|option| {
                            let label = text(&option["label"])?;
                            Some(UserInputOption {
                                value: label.clone(),
                                label,
                                description: text(&option["description"]),
                            })
                        })
                        .collect::<Option<_>>()?
                }
            };
            Some(UserInputField {
                id,
                header: text(&question["header"]),
                label: text(&question["question"])?,
                description: None,
                kind: if options.is_empty() {
                    UserInputFieldKind::Text
                } else {
                    UserInputFieldKind::SingleSelect
                },
                required: true,
                allow_other: question["isOther"] == true,
                is_secret: question["isSecret"] == true,
                options,
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            })
        })
        .collect::<Option<_>>()?;
    Some((
        UserInputRoute::CodexTool,
        InputForm {
            title: None,
            item: Some(text(&params["itemId"]).filter(|id| !id.is_empty())?),
            fields,
        },
    ))
}

pub(super) fn open(protocol: &Protocol, resume: Option<&EngineSessionId>) -> (&'static str, Value) {
    let mut config: Map<_, _> = protocol.codex_extra_config.clone().into_iter().collect();
    let mut mcp = config
        .remove("mcp_servers")
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for server in &protocol.mcp {
        let mut fields = mcp
            .remove(&server.name)
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        fields.insert("command".into(), json!(server.command));
        fields.insert("args".into(), json!(server.args));
        let mut env = fields
            .remove("env")
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        env.extend(server.env.clone());
        fields.insert("env".into(), Value::Object(env));
        if server.auto_approve {
            fields.insert("required".into(), json!(true));
            fields.insert("default_tools_approval_mode".into(), json!("approve"));
        }
        mcp.insert(server.name.clone(), Value::Object(fields));
    }
    config.insert("mcp_servers".into(), Value::Object(mcp));
    let pure_read_only =
        protocol.access_scope == AccessScope::ReadOnly && protocol.writable_roots.is_empty();
    let sandbox = if pure_read_only {
        "read-only"
    } else if protocol.access_scope == AccessScope::ReadOnly {
        match protocol.codex_sandbox.as_deref() {
            Some("read-only") => "read-only",
            _ => "workspace-write",
        }
    } else {
        protocol
            .codex_sandbox
            .as_deref()
            .unwrap_or("workspace-write")
    };
    if sandbox == "workspace-write" && !protocol.writable_roots.is_empty() {
        let mut workspace = config
            .remove("sandbox_workspace_write")
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        workspace.insert("writable_roots".into(), json!(protocol.writable_roots));
        config.insert("sandbox_workspace_write".into(), Value::Object(workspace));
    } else if pure_read_only
        || (sandbox != "workspace-write" && !protocol.writable_roots.is_empty())
    {
        config.remove("sandbox_workspace_write");
    }
    let mut params = json!({
        "cwd":protocol.cwd,
        "sandbox":sandbox,
        "approvalPolicy":protocol.codex_approval_policy,
        "config":config,
    });
    if let Some(model) = &protocol.model {
        params["model"] = json!(model);
    }
    match resume {
        Some(id) => {
            params["threadId"] = json!(id.0);
            ("thread/resume", params)
        }
        None => ("thread/start", params),
    }
}

pub(super) fn updates(method: &str, params: &Value) -> RuntimeResult<Vec<Update>> {
    let updates = match method {
        "item/agentMessage/delta"
        | "item/reasoning/textDelta"
        | "item/reasoning/summaryTextDelta" => {
            let thought = method != "item/agentMessage/delta";
            let (Some(item), Some(text)) = (string(&params["itemId"]), params["delta"].as_str())
            else {
                return Err(error("codex_delta"));
            };
            vec![Update::Text {
                item,
                text: text.into(),
                thought,
            }]
        }
        "item/started" => tool(&params["item"], Some("in_progress"))
            .into_iter()
            .collect(),
        "item/completed" => tool(&params["item"], Some("completed"))
            .into_iter()
            .collect(),
        "turn/plan/updated" => vec![Update::Plan {
            explanation: bounded_text(params["explanation"].as_str(), 2048),
            entries: super::bounded_plan_entries(&params["plan"], "step", "status"),
        }],
        "thread/tokenUsage/updated" => {
            let usage_update = &params["tokenUsage"];
            [("last", UsageScope::Turn), ("total", UsageScope::Session)]
                .into_iter()
                .filter_map(|(key, scope)| usage(&usage_update[key], scope).map(Update::Usage))
                .collect()
        }
        "turn/completed" => {
            let turn = &params["turn"];
            let status = match turn["status"].as_str() {
                Some("completed") => TurnStatus::Completed,
                Some("interrupted") => TurnStatus::Cancelled,
                Some("failed") => TurnStatus::Failed,
                _ => return Err(error("codex_turn_status")),
            };
            let failure = &turn["error"];
            let error = if status == TurnStatus::Failed {
                let info = if failure["codexErrorInfo"].is_null() {
                    &failure["codex_error_info"]
                } else {
                    &failure["codexErrorInfo"]
                };
                let detail = crate::wire::error_text(&failure["message"])
                    .or_else(|| crate::wire::error_text(&failure["additionalDetails"]))
                    .or_else(|| crate::wire::error_text(&failure["additional_details"]))
                    .or_else(|| crate::wire::error_text(info))
                    .or_else(|| crate::wire::error_text(failure))
                    .map(str::to_owned)
                    .or_else(|| (!info.is_null()).then(|| info.to_string()));
                detail.map(|detail| {
                    error(super::codex_error_stage(failure, "codex_turn")).with_detail(&detail)
                })
            } else {
                None
            };
            vec![Update::Finished(Finish {
                status,
                error,
                usage: None,
                model: model_id(&turn["model"]),
            })]
        }
        _ => vec![],
    };
    Ok(updates)
}

fn bounded_text(value: Option<&str>, limit: usize) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    let end = value.floor_char_boundary(value.len().min(limit));
    (end > 0).then(|| value[..end].to_owned())
}

fn usage(value: &Value, scope: UsageScope) -> Option<TurnUsage> {
    let cache_read = value["cachedInputTokens"].as_u64();
    let usage = TurnUsage {
        input: value["inputTokens"]
            .as_u64()
            .map(|input| input.saturating_sub(cache_read.unwrap_or(0))),
        output: value["outputTokens"].as_u64(),
        cache_read,
        cache_write: value["cacheWriteInputTokens"].as_u64(),
        reasoning: value["reasoningOutputTokens"].as_u64(),
        total: value["totalTokens"].as_u64(),
        cost: cost(&value["cost"], scope),
        scope,
    };
    (!usage.is_empty()).then_some(usage)
}

fn tool(value: &Value, default_status: Option<&str>) -> Option<Update> {
    let mut tool = tool_fields(value)?;
    if tool.status.is_none() {
        tool.status = default_status.map(str::to_owned);
    }
    Some(Update::Tool {
        item: string(&value["id"])?,
        tool,
    })
}

pub(crate) fn tool_fields(value: &Value) -> Option<ToolFields> {
    let kind = value["type"].as_str()?;
    let mut title = match kind {
        "commandExecution" => string(&value["command"]),
        "fileChange" => file_change_title(value),
        "mcpToolCall" | "dynamicToolCall" => string(&value["tool"]),
        "collabAgentToolCall" => None,
        "webSearch" => string(&value["query"]),
        _ => return None,
    };
    let content = [&value["result"]["content"], &value["contentItems"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|block| {
            matches!(block["type"].as_str(), Some("text" | "inputText"))
                .then(|| block["text"].as_str())
                .flatten()
        });
    let diffs = changes(value).filter_map(|change| change["diff"].as_str());
    let mut content = bounded_tool_text(
        value["aggregatedOutput"]
            .as_str()
            .into_iter()
            .chain(content)
            .chain(diffs),
    );
    let subagent = if kind == "collabAgentToolCall" {
        let (action_title, summaries, info) = super::subagent_tool_fields(value)?;
        content.extend(summaries);
        title = Some(action_title);
        Some(info)
    } else {
        None
    };
    Some(ToolFields {
        kind: Some(kind.into()),
        title,
        status: string(&value["status"]),
        content,
        subagent,
        structured: value["result"]
            .get("structuredContent")
            .filter(|value| !value.is_null())
            .map(|value| StructuredContent(value.to_string()))
            .into_iter()
            .collect(),
    })
}

fn changes(value: &Value) -> impl Iterator<Item = &Value> {
    value["changes"].as_array().into_iter().flatten()
}

fn file_change_title(value: &Value) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    let paths: Vec<_> = changes(value)
        .filter_map(|change| change["path"].as_str())
        .filter(|path| !path.trim().is_empty() && seen.insert(*path))
        .collect();
    match paths.as_slice() {
        [] => string(&value["path"]).or_else(|| string(&value["filePath"])),
        [first, second, _, _, ..] => Some(format!("{first}, {second} (+{})", paths.len() - 2)),
        _ => Some(paths.join(", ")),
    }
}

pub(super) fn approval(method: &str, params: &Value) -> Option<Approval> {
    if !matches!(
        method,
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
    ) {
        return None;
    }
    if params["availableDecisions"]
        .as_array()
        .is_some_and(|values| values.len() > MAX_APPROVAL_OPTIONS)
    {
        return None;
    }
    let mut choices = Vec::new();
    for (id, label, kind) in [
        ("accept", "Allow once", ApprovalOptionKind::AllowOnce),
        (
            "acceptForSession",
            "Allow for this session",
            ApprovalOptionKind::AllowAlways,
        ),
        ("decline", "Deny", ApprovalOptionKind::RejectOnce),
        ("cancel", "Cancel", ApprovalOptionKind::RejectOnce),
    ] {
        if params["availableDecisions"]
            .as_array()
            .is_none_or(|values| values.iter().any(|value| value == id))
        {
            choices.push(Choice::new(id, label, kind));
        }
    }
    let mut paths = PathCollector::new();
    match params.get("changes") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for change in items {
                paths.collect_keys(change, &["path"]);
            }
        }
        Some(_) => paths.fail_closed(),
    }
    paths.collect_keys(params, &["grantRoot", "path", "filePath"]);
    Some(Approval {
        route: ApprovalRoute::Codex,
        title: super::bounded_optional_text(params["reason"].as_str(), MAX_APPROVAL_TEXT).or_else(
            || super::bounded_optional_text(params["command"].as_str(), MAX_APPROVAL_TEXT),
        ),
        item: string(&params["itemId"]).filter(|id| id.len() <= MAX_APPROVAL_TEXT),
        tool_kind: (method == "item/fileChange/requestApproval").then(|| "edit".into()),
        paths: paths.finish(),
        choices,
    })
}
