use anulus_core::{
    TurnOrigin,
    agent::{
        ApprovalDisposition, ReplayedEntry, ReplayedEntryKind, ReportedCost, TurnStatus, TurnUsage,
        UsageScope,
    },
};
use serde_json::{Map, Value, json};

const TRANSCRIPT_VERSION: u64 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptTool {
    pub title: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub output: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranscriptApproval {
    pub title: String,
    pub disposition: ApprovalDisposition,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptAssistant {
    pub text: String,
    pub thoughts: Vec<String>,
    pub tools: Vec<TranscriptTool>,
    pub approvals: Vec<TranscriptApproval>,
    pub status: TurnStatus,
    pub model: Option<String>,
    pub usage: Option<TurnUsage>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptEntry {
    User { text: String },
    Governance { origin: TurnOrigin, text: String },
    Assistant(Box<TranscriptAssistant>),
}

pub fn serialize_transcript(entries: &[TranscriptEntry]) -> String {
    let encoded: Vec<Value> = entries.iter().map(encode_entry).collect();
    json!({
        "version": TRANSCRIPT_VERSION,
        "entries": encoded,
    })
    .to_string()
}

pub fn deserialize_transcript(raw: &str) -> Vec<TranscriptEntry> {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    if value.get("version").and_then(Value::as_u64) != Some(TRANSCRIPT_VERSION) {
        return Vec::new();
    }
    value
        .get("entries")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(decode_entry).collect())
        .unwrap_or_default()
}

pub fn from_replayed_entries(replayed: &[ReplayedEntry]) -> Vec<TranscriptEntry> {
    let mut entries = Vec::new();
    let mut current: Option<TranscriptAssistant> = None;

    let flush_current = |entries: &mut Vec<TranscriptEntry>,
                         slot: &mut Option<TranscriptAssistant>| {
        if let Some(assistant) = slot.take() {
            let has_content = !assistant.text.trim().is_empty()
                || !assistant.thoughts.is_empty()
                || !assistant.tools.is_empty()
                || !assistant.approvals.is_empty();
            if has_content {
                entries.push(TranscriptEntry::Assistant(Box::new(assistant)));
            }
        }
    };

    for item in replayed {
        match item.kind {
            ReplayedEntryKind::UserMessage => {
                flush_current(&mut entries, &mut current);
                if let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty()) {
                    entries.push(TranscriptEntry::User {
                        text: text.to_owned(),
                    });
                }
            }
            ReplayedEntryKind::AgentMessage => {
                let Some(text) = item.text.as_deref().filter(|t| !t.is_empty()) else {
                    continue;
                };
                let slot = current.get_or_insert_with(empty_assistant);
                slot.text.push_str(text);
            }
            ReplayedEntryKind::AgentThought => {
                let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty()) else {
                    continue;
                };
                let slot = current.get_or_insert_with(empty_assistant);
                slot.thoughts.push(text.to_owned());
            }
            ReplayedEntryKind::Tool => {
                let slot = current.get_or_insert_with(empty_assistant);
                let output = if item.content.is_empty() {
                    None
                } else {
                    Some(item.content.join("\n"))
                };
                slot.tools.push(TranscriptTool {
                    title: item
                        .subagent
                        .as_ref()
                        .and_then(|info| info.role.as_deref().or(info.agent_type.as_deref()))
                        .map(|name| format!("Subagent · {name}"))
                        .or_else(|| item.title.clone()),
                    kind: item.tool_kind.clone(),
                    status: item.status.clone(),
                    output,
                });
            }
        }
    }
    flush_current(&mut entries, &mut current);
    entries
}

fn empty_assistant() -> TranscriptAssistant {
    TranscriptAssistant {
        text: String::new(),
        thoughts: Vec::new(),
        tools: Vec::new(),
        approvals: Vec::new(),
        status: TurnStatus::Completed,
        model: None,
        usage: None,
    }
}

fn encode_entry(entry: &TranscriptEntry) -> Value {
    match entry {
        TranscriptEntry::User { text } => json!({
            "kind": "user",
            "text": text,
        }),
        TranscriptEntry::Governance { origin, text } => json!({
            "kind": "governance",
            "origin": encode_origin(*origin),
            "text": text,
        }),
        TranscriptEntry::Assistant(item) => {
            let mut obj = Map::new();
            obj.insert("kind".into(), Value::String("assistant".into()));
            obj.insert("text".into(), Value::String(item.text.clone()));
            obj.insert(
                "thoughts".into(),
                Value::Array(
                    item.thoughts
                        .iter()
                        .map(|t| Value::String(t.clone()))
                        .collect(),
                ),
            );
            obj.insert(
                "tools".into(),
                Value::Array(
                    item.tools
                        .iter()
                        .map(|tool| {
                            json!({
                                "title": tool.title,
                                "kind": tool.kind,
                                "status": tool.status,
                                "output": tool.output,
                            })
                        })
                        .collect(),
                ),
            );
            obj.insert(
                "approvals".into(),
                Value::Array(
                    item.approvals
                        .iter()
                        .map(|appr| {
                            json!({
                                "title": appr.title,
                                "disposition": encode_disposition(appr.disposition),
                            })
                        })
                        .collect(),
                ),
            );
            obj.insert(
                "status".into(),
                Value::String(encode_status(item.status).into()),
            );
            if let Some(model) = &item.model {
                obj.insert("model".into(), Value::String(model.clone()));
            }
            if let Some(usage) = &item.usage {
                obj.insert("usage".into(), encode_usage(usage));
            }
            Value::Object(obj)
        }
    }
}

fn decode_entry(value: &Value) -> Option<TranscriptEntry> {
    match value.get("kind")?.as_str()? {
        "user" => Some(TranscriptEntry::User {
            text: value.get("text")?.as_str()?.to_owned(),
        }),
        "governance" => Some(TranscriptEntry::Governance {
            origin: decode_origin(value.get("origin")?.as_str()?),
            text: value.get("text")?.as_str()?.to_owned(),
        }),
        "assistant" => {
            let text = value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let thoughts = value
                .get("thoughts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let tools = value
                .get("tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|item| TranscriptTool {
                            title: item.get("title").and_then(Value::as_str).map(str::to_owned),
                            kind: item.get("kind").and_then(Value::as_str).map(str::to_owned),
                            status: item
                                .get("status")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            output: item
                                .get("output")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let approvals = value
                .get("approvals")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            Some(TranscriptApproval {
                                title: item.get("title")?.as_str()?.to_owned(),
                                disposition: decode_disposition(item.get("disposition")?.as_str()?),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let status = value
                .get("status")
                .and_then(Value::as_str)
                .map_or(TurnStatus::Completed, decode_status);
            let model = value
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let usage = value.get("usage").and_then(decode_usage);
            Some(TranscriptEntry::Assistant(Box::new(TranscriptAssistant {
                text,
                thoughts,
                tools,
                approvals,
                status,
                model,
                usage,
            })))
        }
        _ => None,
    }
}

fn encode_origin(origin: TurnOrigin) -> &'static str {
    match origin {
        TurnOrigin::User => "user",
        TurnOrigin::Dispatch => "dispatch",
        TurnOrigin::Receipt => "receipt",
        TurnOrigin::Reply => "reply",
    }
}

fn decode_origin(raw: &str) -> TurnOrigin {
    match raw {
        "dispatch" => TurnOrigin::Dispatch,
        "receipt" => TurnOrigin::Receipt,
        "reply" => TurnOrigin::Reply,
        _ => TurnOrigin::User,
    }
}

fn encode_status(status: TurnStatus) -> &'static str {
    match status {
        TurnStatus::Completed => "completed",
        TurnStatus::Cancelled => "cancelled",
        TurnStatus::Failed => "failed",
    }
}

fn decode_status(raw: &str) -> TurnStatus {
    match raw {
        "cancelled" => TurnStatus::Cancelled,
        "failed" => TurnStatus::Failed,
        _ => TurnStatus::Completed,
    }
}

fn encode_disposition(disposition: ApprovalDisposition) -> &'static str {
    match disposition {
        ApprovalDisposition::Allowed => "allowed",
        ApprovalDisposition::Denied => "denied",
        ApprovalDisposition::Cancelled => "cancelled",
        ApprovalDisposition::Expired => "expired",
    }
}

fn decode_disposition(raw: &str) -> ApprovalDisposition {
    match raw {
        "allowed" => ApprovalDisposition::Allowed,
        "denied" => ApprovalDisposition::Denied,
        "cancelled" => ApprovalDisposition::Cancelled,
        _ => ApprovalDisposition::Expired,
    }
}

fn encode_usage(usage: &TurnUsage) -> Value {
    let mut obj = Map::new();
    if let Some(v) = usage.input {
        obj.insert("input".into(), json!(v));
    }
    if let Some(v) = usage.output {
        obj.insert("output".into(), json!(v));
    }
    if let Some(v) = usage.total {
        obj.insert("total".into(), json!(v));
    }
    if let Some(cost) = &usage.cost
        && cost.amount.is_finite()
    {
        obj.insert(
            "cost".into(),
            json!({
                "amount": cost.amount,
                "currency": cost.currency,
            }),
        );
    }
    Value::Object(obj)
}

fn decode_usage(value: &Value) -> Option<TurnUsage> {
    let obj = value.as_object()?;
    let cost = obj.get("cost").and_then(|c| {
        Some(ReportedCost {
            amount: c.get("amount")?.as_f64()?,
            currency: c.get("currency")?.as_str()?.to_owned(),
            scope: UsageScope::Turn,
        })
    });
    Some(TurnUsage {
        input: obj.get("input").and_then(Value::as_u64),
        output: obj.get("output").and_then(Value::as_u64),
        cache_read: None,
        cache_write: None,
        reasoning: None,
        total: obj.get("total").and_then(Value::as_u64),
        cost,
        scope: UsageScope::Turn,
    })
}
