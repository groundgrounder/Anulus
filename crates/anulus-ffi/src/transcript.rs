use crate::{
    ApprovalDispositionInfo, ReplayedEntryInfo, ReplayedEntryKindInfo, ReportedCostInfo,
    TurnOriginInfo, TurnStatusInfo, TurnUsageInfo, UsageScopeInfo,
};
use serde_json::{Map, Value, json};

const TRANSCRIPT_VERSION: u64 = 1;

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TranscriptToolInfo {
    pub title: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub output: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct TranscriptApprovalInfo {
    pub title: String,
    pub disposition: ApprovalDispositionInfo,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TranscriptAssistantInfo {
    pub text: String,
    pub thoughts: Vec<String>,
    pub tools: Vec<TranscriptToolInfo>,
    pub approvals: Vec<TranscriptApprovalInfo>,
    pub status: TurnStatusInfo,
    pub model: Option<String>,
    pub usage: Option<TurnUsageInfo>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum TranscriptEntryInfo {
    User {
        text: String,
    },
    Governance {
        origin: TurnOriginInfo,
        text: String,
    },
    Assistant {
        item: Box<TranscriptAssistantInfo>,
    },
}

#[uniffi::export]
pub fn encode_transcript_json(entries: Vec<TranscriptEntryInfo>) -> String {
    let encoded: Vec<Value> = entries.iter().map(encode_entry).collect();
    json!({
        "version": TRANSCRIPT_VERSION,
        "entries": encoded,
    })
    .to_string()
}

#[uniffi::export]
pub fn parse_transcript_json(raw: String) -> Vec<TranscriptEntryInfo> {
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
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

#[uniffi::export]
pub fn transcript_is_truncated(raw: String) -> bool {
    serde_json::from_str::<Value>(&raw).is_ok_and(|value| {
        value["version"].as_u64() == Some(TRANSCRIPT_VERSION)
            && value["entries"].is_array()
            && value["truncated"].as_bool() == Some(true)
    })
}

fn from_replayed_entries(replayed: &[ReplayedEntryInfo]) -> Vec<TranscriptEntryInfo> {
    let mut entries = Vec::new();
    let mut current: Option<TranscriptAssistantInfo> = None;

    let flush_current = |entries: &mut Vec<TranscriptEntryInfo>,
                         slot: &mut Option<TranscriptAssistantInfo>| {
        if let Some(assistant) = slot.take() {
            let has_content = !assistant.text.trim().is_empty()
                || !assistant.thoughts.is_empty()
                || !assistant.tools.is_empty()
                || !assistant.approvals.is_empty();
            if has_content {
                entries.push(TranscriptEntryInfo::Assistant {
                    item: Box::new(assistant),
                });
            }
        }
    };

    for item in replayed {
        match item.kind {
            ReplayedEntryKindInfo::UserMessage => {
                flush_current(&mut entries, &mut current);
                if let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty()) {
                    entries.push(TranscriptEntryInfo::User {
                        text: text.to_owned(),
                    });
                }
            }
            ReplayedEntryKindInfo::AgentMessage => {
                let Some(text) = item.text.as_deref().filter(|t| !t.is_empty()) else {
                    continue;
                };
                let slot = current.get_or_insert_with(empty_assistant);
                slot.text.push_str(text);
            }
            ReplayedEntryKindInfo::AgentThought => {
                let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty()) else {
                    continue;
                };
                let slot = current.get_or_insert_with(empty_assistant);
                slot.thoughts.push(text.to_owned());
            }
            ReplayedEntryKindInfo::Tool => {
                let slot = current.get_or_insert_with(empty_assistant);
                let output = if item.content.is_empty() {
                    None
                } else {
                    Some(item.content.join("\n"))
                };
                slot.tools.push(TranscriptToolInfo {
                    title: item.title.clone(),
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

fn empty_assistant() -> TranscriptAssistantInfo {
    TranscriptAssistantInfo {
        text: String::new(),
        thoughts: Vec::new(),
        tools: Vec::new(),
        approvals: Vec::new(),
        status: TurnStatusInfo::Completed,
        model: None,
        usage: None,
    }
}

fn encode_entry(entry: &TranscriptEntryInfo) -> Value {
    match entry {
        TranscriptEntryInfo::User { text } => json!({
            "kind": "user",
            "text": text,
        }),
        TranscriptEntryInfo::Governance { origin, text } => json!({
            "kind": "governance",
            "origin": encode_origin(*origin),
            "text": text,
        }),
        TranscriptEntryInfo::Assistant { item } => {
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

fn decode_entry(value: &Value) -> Option<TranscriptEntryInfo> {
    match value.get("kind")?.as_str()? {
        "user" => Some(TranscriptEntryInfo::User {
            text: value.get("text")?.as_str()?.to_owned(),
        }),
        "governance" => Some(TranscriptEntryInfo::Governance {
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
                        .map(|item| TranscriptToolInfo {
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
                            Some(TranscriptApprovalInfo {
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
                .map_or(TurnStatusInfo::Completed, decode_status);
            let model = value
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let usage = value.get("usage").and_then(decode_usage);
            Some(TranscriptEntryInfo::Assistant {
                item: Box::new(TranscriptAssistantInfo {
                    text,
                    thoughts,
                    tools,
                    approvals,
                    status,
                    model,
                    usage,
                }),
            })
        }
        _ => None,
    }
}

fn encode_origin(origin: TurnOriginInfo) -> &'static str {
    match origin {
        TurnOriginInfo::User => "user",
        TurnOriginInfo::Dispatch => "dispatch",
        TurnOriginInfo::Receipt => "receipt",
        TurnOriginInfo::Reply => "reply",
    }
}

fn decode_origin(raw: &str) -> TurnOriginInfo {
    match raw {
        "dispatch" => TurnOriginInfo::Dispatch,
        "receipt" => TurnOriginInfo::Receipt,
        "reply" => TurnOriginInfo::Reply,
        _ => TurnOriginInfo::User,
    }
}

fn encode_status(status: TurnStatusInfo) -> &'static str {
    match status {
        TurnStatusInfo::Completed => "completed",
        TurnStatusInfo::Cancelled => "cancelled",
        TurnStatusInfo::Failed => "failed",
    }
}

fn decode_status(raw: &str) -> TurnStatusInfo {
    match raw {
        "cancelled" => TurnStatusInfo::Cancelled,
        "failed" => TurnStatusInfo::Failed,
        _ => TurnStatusInfo::Completed,
    }
}

fn encode_disposition(disposition: ApprovalDispositionInfo) -> &'static str {
    match disposition {
        ApprovalDispositionInfo::Allowed => "allowed",
        ApprovalDispositionInfo::Denied => "denied",
        ApprovalDispositionInfo::Cancelled => "cancelled",
        ApprovalDispositionInfo::Expired => "expired",
    }
}

fn decode_disposition(raw: &str) -> ApprovalDispositionInfo {
    match raw {
        "allowed" => ApprovalDispositionInfo::Allowed,
        "denied" => ApprovalDispositionInfo::Denied,
        "cancelled" => ApprovalDispositionInfo::Cancelled,
        _ => ApprovalDispositionInfo::Expired,
    }
}

fn encode_usage(usage: &TurnUsageInfo) -> Value {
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

fn decode_usage(value: &Value) -> Option<TurnUsageInfo> {
    let obj = value.as_object()?;
    let cost = obj.get("cost").and_then(|c| {
        Some(ReportedCostInfo {
            amount: c.get("amount")?.as_f64()?,
            currency: c.get("currency")?.as_str()?.to_owned(),
            scope: UsageScopeInfo::Turn,
        })
    });
    Some(TurnUsageInfo {
        input: obj.get("input").and_then(Value::as_u64),
        output: obj.get("output").and_then(Value::as_u64),
        cache_read: None,
        cache_write: None,
        reasoning: None,
        total: obj.get("total").and_then(Value::as_u64),
        cost,
        scope: UsageScopeInfo::Turn,
    })
}

#[uniffi::export]
pub fn transcript_from_replayed_entries(entries: Vec<ReplayedEntryInfo>) -> String {
    encode_transcript_json(from_replayed_entries(&entries))
}
