use anulus_core::{
    TurnOrigin,
    agent::{
        ApprovalDisposition, ReplayedEntry, ReplayedEntryKind, ReportedCost, SubagentInfo,
        TurnStatus, TurnUsage, UsageScope,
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
    pub subagent: Option<SubagentInfo>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranscriptApproval {
    pub title: String,
    pub disposition: ApprovalDisposition,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptBlock {
    Thought { text: String },
    Tool(TranscriptTool),
    Approval(TranscriptApproval),
    Text { item_id: Option<u64>, text: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptAssistant {
    pub text: String,
    pub thoughts: Vec<String>,
    pub tools: Vec<TranscriptTool>,
    pub approvals: Vec<TranscriptApproval>,
    pub blocks: Vec<TranscriptBlock>,
    pub status: TurnStatus,
    pub model: Option<String>,
    pub usage: Option<TurnUsage>,
}

impl TranscriptAssistant {
    pub fn effective_blocks(&self) -> Vec<TranscriptBlock> {
        if !self.blocks.is_empty() {
            return self.blocks.clone();
        }
        let mut out = Vec::new();
        for thought in &self.thoughts {
            if !thought.trim().is_empty() {
                out.push(TranscriptBlock::Thought {
                    text: thought.clone(),
                });
            }
        }
        for tool in &self.tools {
            out.push(TranscriptBlock::Tool(tool.clone()));
        }
        for appr in &self.approvals {
            out.push(TranscriptBlock::Approval(appr.clone()));
        }
        if !self.text.is_empty() {
            out.push(TranscriptBlock::Text {
                item_id: None,
                text: self.text.clone(),
            });
        }
        out
    }

    pub fn has_content(&self) -> bool {
        !self.blocks.is_empty()
            || !self.text.trim().is_empty()
            || !self.thoughts.is_empty()
            || !self.tools.is_empty()
            || !self.approvals.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptEntry {
    User { text: String },
    Governance { origin: TurnOrigin, text: String },
    Assistant(Box<TranscriptAssistant>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParsedTranscript {
    pub entries: Vec<TranscriptEntry>,
    pub truncated: bool,
}

pub fn parse_transcript(raw: &str) -> ParsedTranscript {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return ParsedTranscript::default();
    };
    if value.get("version").and_then(Value::as_u64) != Some(TRANSCRIPT_VERSION) {
        return ParsedTranscript::default();
    }
    let Some(items) = value.get("entries").and_then(Value::as_array) else {
        return ParsedTranscript::default();
    };
    let truncated = value.get("truncated").and_then(Value::as_bool) == Some(true);
    ParsedTranscript {
        entries: decode_entries(items),
        truncated,
    }
}

#[cfg(test)]
pub fn transcript_is_truncated(raw: &str) -> bool {
    parse_transcript(raw).truncated
}

pub fn serialize_transcript(entries: &[TranscriptEntry]) -> String {
    let mut encoded = Vec::with_capacity(entries.len());
    for (turn_idx, entry) in entries.iter().enumerate() {
        encode_entry(entry, turn_idx, &mut encoded);
    }
    json!({
        "version": TRANSCRIPT_VERSION,
        "entries": encoded,
    })
    .to_string()
}

#[cfg(test)]
pub fn deserialize_transcript(raw: &str) -> Vec<TranscriptEntry> {
    parse_transcript(raw).entries
}

fn decode_entries(items: &[Value]) -> Vec<TranscriptEntry> {
    let mut out = Vec::new();
    let mut current_turn_key: Option<String> = None;

    for raw_entry in items {
        let Some(kind) = raw_entry.get("kind").and_then(Value::as_str) else {
            continue;
        };
        match kind {
            "user" => {
                current_turn_key = None;
                if let Some(text) = raw_entry.get("text").and_then(Value::as_str) {
                    out.push(TranscriptEntry::User {
                        text: text.to_owned(),
                    });
                }
            }
            "governance" => {
                current_turn_key = None;
                if let (Some(origin), Some(text)) = (
                    raw_entry.get("origin").and_then(Value::as_str),
                    raw_entry.get("text").and_then(Value::as_str),
                ) {
                    out.push(TranscriptEntry::Governance {
                        origin: decode_origin(origin),
                        text: text.to_owned(),
                    });
                }
            }
            "assistant" => {
                let meta = raw_entry
                    .get("turnBlock")
                    .or_else(|| raw_entry.get("macosBlock"))
                    .and_then(decode_block_meta);
                let parsed = decode_assistant_entry(raw_entry, meta.as_ref());
                if let Some(meta) = meta {
                    let extends = current_turn_key.as_deref() == Some(meta.turn.as_str())
                        && matches!(out.last(), Some(TranscriptEntry::Assistant(_)));
                    if extends && let Some(TranscriptEntry::Assistant(prev)) = out.last_mut() {
                        merge_assistant_segment(prev, parsed);
                    } else {
                        out.push(TranscriptEntry::Assistant(Box::new(parsed)));
                    }
                    current_turn_key = Some(meta.turn);
                } else {
                    current_turn_key = None;
                    out.push(TranscriptEntry::Assistant(Box::new(parsed)));
                }
            }
            _ => {}
        }
    }
    out
}

pub fn from_replayed_entries(replayed: &[ReplayedEntry]) -> Vec<TranscriptEntry> {
    let mut entries = Vec::new();
    let mut current: Option<TranscriptAssistant> = None;

    let flush_current = |entries: &mut Vec<TranscriptEntry>,
                         slot: &mut Option<TranscriptAssistant>| {
        if let Some(mut assistant) = slot.take()
            && assistant.has_content()
        {
            sync_flat_fields_from_blocks(&mut assistant);
            entries.push(TranscriptEntry::Assistant(Box::new(assistant)));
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
                if let Some(TranscriptBlock::Text {
                    text: existing,
                    item_id: None,
                }) = slot.blocks.last_mut()
                {
                    existing.push_str(text);
                } else {
                    slot.blocks.push(TranscriptBlock::Text {
                        item_id: None,
                        text: text.to_owned(),
                    });
                }
            }
            ReplayedEntryKind::AgentThought => {
                let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty()) else {
                    continue;
                };
                let slot = current.get_or_insert_with(empty_assistant);
                slot.blocks.push(TranscriptBlock::Thought {
                    text: text.to_owned(),
                });
            }
            ReplayedEntryKind::Tool => {
                let slot = current.get_or_insert_with(empty_assistant);
                let output = if item.content.is_empty() {
                    None
                } else {
                    Some(item.content.join("\n"))
                };
                slot.blocks.push(TranscriptBlock::Tool(TranscriptTool {
                    title: item.title.clone(),
                    kind: item.tool_kind.clone(),
                    status: item.status.clone(),
                    output,
                    subagent: item.subagent.clone(),
                }));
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
        blocks: Vec::new(),
        status: TurnStatus::Completed,
        model: None,
        usage: None,
    }
}

pub fn sync_flat_fields_from_blocks(assistant: &mut TranscriptAssistant) {
    if assistant.blocks.is_empty() {
        return;
    }
    let mut text_parts = Vec::new();
    let mut thoughts = Vec::new();
    let mut tools = Vec::new();
    let mut approvals = Vec::new();
    for block in &assistant.blocks {
        match block {
            TranscriptBlock::Thought { text } => {
                if !text.trim().is_empty() {
                    thoughts.push(text.clone());
                }
            }
            TranscriptBlock::Tool(tool) => tools.push(tool.clone()),
            TranscriptBlock::Approval(appr) => approvals.push(appr.clone()),
            TranscriptBlock::Text { text, .. } => {
                if !text.is_empty() {
                    text_parts.push(text.as_str());
                }
            }
        }
    }
    assistant.text = text_parts.join("\n\n");
    assistant.thoughts = thoughts;
    assistant.tools = tools;
    assistant.approvals = approvals;
}

struct BlockMeta {
    turn: String,
    text_item: Option<u64>,
    subagent: Option<SubagentInfo>,
}

fn decode_block_meta(value: &Value) -> Option<BlockMeta> {
    let obj = value.as_object()?;
    let turn = obj.get("turn")?.as_str()?.trim();
    if turn.is_empty() {
        return None;
    }
    let text_item = obj.get("textItem").and_then(Value::as_u64);
    let subagent = obj.get("subagent").and_then(decode_subagent);
    Some(BlockMeta {
        turn: turn.to_owned(),
        text_item,
        subagent,
    })
}

fn encode_subagent(info: &SubagentInfo) -> Value {
    let mut obj = Map::new();
    obj.insert("action".into(), Value::String(info.action.clone()));
    if let Some(role) = &info.role {
        obj.insert("role".into(), Value::String(role.clone()));
    }
    if let Some(agent_type) = &info.agent_type {
        obj.insert("agentType".into(), Value::String(agent_type.clone()));
    }
    if let Some(agent_id) = &info.agent_id {
        obj.insert("agentId".into(), Value::String(agent_id.clone()));
    }
    if let Some(prompt) = &info.prompt {
        obj.insert("prompt".into(), Value::String(prompt.clone()));
    }
    if let Some(agent_status) = &info.agent_status {
        obj.insert("agentStatus".into(), Value::String(agent_status.clone()));
    }
    Value::Object(obj)
}

fn decode_subagent(value: &Value) -> Option<SubagentInfo> {
    let obj = value.as_object()?;
    let action = obj.get("action").and_then(Value::as_str)?.to_owned();
    let str_opt = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| obj.get(*key).and_then(Value::as_str))
            .map(str::to_owned)
    };
    Some(SubagentInfo {
        action,
        role: str_opt(&["role"]),
        agent_type: str_opt(&["agentType", "agent_type"]),
        agent_id: str_opt(&["agentId", "agent_id"]),
        prompt: str_opt(&["prompt"]),
        agent_status: str_opt(&["agentStatus", "agent_status"]),
    })
}

fn encode_tool(tool: &TranscriptTool) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "title".into(),
        tool.title
            .as_ref()
            .map_or(Value::Null, |v| Value::String(v.clone())),
    );
    obj.insert(
        "kind".into(),
        tool.kind
            .as_ref()
            .map_or(Value::Null, |v| Value::String(v.clone())),
    );
    obj.insert(
        "status".into(),
        tool.status
            .as_ref()
            .map_or(Value::Null, |v| Value::String(v.clone())),
    );
    obj.insert(
        "output".into(),
        tool.output
            .as_ref()
            .map_or(Value::Null, |v| Value::String(v.clone())),
    );
    if let Some(subagent) = &tool.subagent {
        obj.insert("subagent".into(), encode_subagent(subagent));
    }
    Value::Object(obj)
}

fn decode_tool(item: &Value, fallback_subagent: Option<&SubagentInfo>) -> TranscriptTool {
    let subagent = item
        .get("subagent")
        .and_then(decode_subagent)
        .or_else(|| fallback_subagent.cloned());
    TranscriptTool {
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
        subagent,
    }
}

fn encode_entry(entry: &TranscriptEntry, turn_idx: usize, out: &mut Vec<Value>) {
    match entry {
        TranscriptEntry::User { text } => out.push(json!({
            "kind": "user",
            "text": text,
        })),
        TranscriptEntry::Governance { origin, text } => out.push(json!({
            "kind": "governance",
            "origin": encode_origin(*origin),
            "text": text,
        })),
        TranscriptEntry::Assistant(item) => {
            if item.blocks.is_empty() {
                out.push(encode_flat_assistant(item, None));
                return;
            }
            let turn_key = format!("turn-{turn_idx}");
            let count = item.blocks.len();
            for (idx, block) in item.blocks.iter().enumerate() {
                let is_last = idx + 1 == count;
                let mut meta = Map::new();
                meta.insert("turn".into(), Value::String(turn_key.clone()));
                let mut segment = empty_assistant();
                segment.status = item.status;
                if is_last {
                    segment.model = item.model.clone();
                    segment.usage = item.usage.clone();
                }
                match block {
                    TranscriptBlock::Thought { text } => {
                        segment.thoughts.push(text.clone());
                    }
                    TranscriptBlock::Tool(tool) => {
                        if let Some(subagent) = &tool.subagent {
                            meta.insert("subagent".into(), encode_subagent(subagent));
                        }
                        segment.tools.push(tool.clone());
                    }
                    TranscriptBlock::Approval(appr) => {
                        segment.approvals.push(appr.clone());
                    }
                    TranscriptBlock::Text { item_id, text } => {
                        if let Some(id) = item_id {
                            meta.insert("textItem".into(), json!(id));
                        }
                        segment.text = text.clone();
                    }
                }
                out.push(encode_flat_assistant(&segment, Some(Value::Object(meta))));
            }
        }
    }
}

fn encode_flat_assistant(item: &TranscriptAssistant, turn_block: Option<Value>) -> Value {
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
        Value::Array(item.tools.iter().map(encode_tool).collect()),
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
    if let Some(meta) = turn_block {
        obj.insert("turnBlock".into(), meta);
    }
    Value::Object(obj)
}

fn decode_assistant_entry(value: &Value, meta: Option<&BlockMeta>) -> TranscriptAssistant {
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
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let meta_subagent = meta.and_then(|m| m.subagent.as_ref());
    let tools = value
        .get("tools")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| decode_tool(item, meta_subagent))
                .collect::<Vec<_>>()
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
                .collect::<Vec<_>>()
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

    let mut blocks = Vec::new();
    if let Some(raw_blocks) = value.get("blocks").and_then(Value::as_array) {
        for raw_block in raw_blocks {
            if let Some(block) = decode_explicit_block(raw_block) {
                blocks.push(block);
            }
        }
    } else if let Some(meta) = meta {
        for thought in &thoughts {
            blocks.push(TranscriptBlock::Thought {
                text: thought.clone(),
            });
        }
        for tool in &tools {
            blocks.push(TranscriptBlock::Tool(tool.clone()));
        }
        for appr in &approvals {
            blocks.push(TranscriptBlock::Approval(appr.clone()));
        }
        if !text.is_empty() {
            blocks.push(TranscriptBlock::Text {
                item_id: meta.text_item,
                text: text.clone(),
            });
        }
    }

    let mut assistant = TranscriptAssistant {
        text,
        thoughts,
        tools,
        approvals,
        blocks,
        status,
        model,
        usage,
    };
    if !assistant.blocks.is_empty() {
        sync_flat_fields_from_blocks(&mut assistant);
    }
    assistant
}

fn decode_explicit_block(value: &Value) -> Option<TranscriptBlock> {
    match value.get("kind")?.as_str()? {
        "thought" => Some(TranscriptBlock::Thought {
            text: value.get("text")?.as_str()?.to_owned(),
        }),
        "tool" => Some(TranscriptBlock::Tool(decode_tool(value, None))),
        "approval" => Some(TranscriptBlock::Approval(TranscriptApproval {
            title: value.get("title")?.as_str()?.to_owned(),
            disposition: decode_disposition(value.get("disposition")?.as_str()?),
        })),
        "text" => Some(TranscriptBlock::Text {
            item_id: value
                .get("itemId")
                .or_else(|| value.get("item_id"))
                .and_then(Value::as_u64),
            text: value.get("text")?.as_str()?.to_owned(),
        }),
        _ => None,
    }
}

fn merge_assistant_segment(target: &mut TranscriptAssistant, next: TranscriptAssistant) {
    target.blocks.extend(next.blocks);
    target.status = next.status;
    if next.model.is_some() {
        target.model = next.model;
    }
    if next.usage.is_some() {
        target.usage = next.usage;
    }
    sync_flat_fields_from_blocks(target);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_transcript_handles_normal_truncated_bad_version_and_corrupt_json() {
        let entries = vec![
            TranscriptEntry::User {
                text: "hello".into(),
            },
            TranscriptEntry::Governance {
                origin: TurnOrigin::Dispatch,
                text: "dispatched".into(),
            },
        ];
        let normal_json = serialize_transcript(&entries);
        let normal = parse_transcript(&normal_json);
        assert!(!normal.truncated);
        assert_eq!(normal.entries, entries);
        assert!(!transcript_is_truncated(&normal_json));
        assert_eq!(deserialize_transcript(&normal_json), entries);

        let mut truncated_value: Value = serde_json::from_str(&normal_json).unwrap();
        truncated_value["truncated"] = Value::Bool(true);
        let truncated_json = truncated_value.to_string();
        let truncated = parse_transcript(&truncated_json);
        assert!(truncated.truncated);
        assert_eq!(truncated.entries, entries);
        assert!(transcript_is_truncated(&truncated_json));
        assert_eq!(deserialize_transcript(&truncated_json), entries);

        let bad_version = json!({
            "version": 999,
            "truncated": true,
            "entries": [{ "kind": "user", "text": "ignored" }],
        })
        .to_string();
        let parsed_bad = parse_transcript(&bad_version);
        assert!(!parsed_bad.truncated);
        assert!(parsed_bad.entries.is_empty());
        assert!(!transcript_is_truncated(&bad_version));

        let missing_entries = json!({
            "version": TRANSCRIPT_VERSION,
            "truncated": true,
        })
        .to_string();
        assert_eq!(
            parse_transcript(&missing_entries),
            ParsedTranscript::default()
        );

        let corrupt = parse_transcript("{not valid json");
        assert!(!corrupt.truncated);
        assert!(corrupt.entries.is_empty());
        assert!(!transcript_is_truncated("{not valid json"));
        assert!(deserialize_transcript("{not valid json").is_empty());
    }
}
