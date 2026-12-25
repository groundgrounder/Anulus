use super::{MAX_ITEMS, MAX_TEXT};
use crate::{ReplayedEntry, ReplayedEntryKind, protocol::acp};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Replay {
    pub entries: Vec<ReplayedEntry>,
    tools: HashMap<String, usize>,
    bytes: usize,
    tool_blocks: usize,
    text_open: bool,
}

impl Replay {
    pub fn capture(&mut self, update: &Value) {
        let kind = match update["sessionUpdate"].as_str() {
            Some("user_message_chunk") => ReplayedEntryKind::UserMessage,
            Some("agent_message_chunk") => ReplayedEntryKind::AgentMessage,
            Some("agent_thought_chunk") => ReplayedEntryKind::AgentThought,
            Some("tool_call" | "tool_call_update") => {
                self.tool(update);
                return;
            }
            _ => return,
        };
        for text in acp::text_chunks(&update["content"]) {
            self.message(kind, text);
        }
    }

    pub fn capture_codex(&mut self, turns: &Value) {
        let mut seen = HashSet::new();
        for turn in turns.as_array().into_iter().flatten() {
            for item in turn["items"].as_array().into_iter().flatten() {
                if self.entries.len() == MAX_ITEMS || self.bytes >= MAX_TEXT {
                    return;
                }
                let kind = match item["type"].as_str() {
                    Some("userMessage") => ReplayedEntryKind::UserMessage,
                    Some("agentMessage") => ReplayedEntryKind::AgentMessage,
                    Some("reasoning") => ReplayedEntryKind::AgentThought,
                    Some(
                        "commandExecution"
                        | "fileChange"
                        | "mcpToolCall"
                        | "dynamicToolCall"
                        | "webSearch"
                        | "collabAgentToolCall",
                    ) => ReplayedEntryKind::Tool,
                    _ => continue,
                };
                if let Some(id) = item["id"].as_str()
                    && !seen.insert((turn["id"].as_str(), id))
                {
                    continue;
                }
                self.text_open = false;
                match kind {
                    ReplayedEntryKind::UserMessage => {
                        for text in item["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(text_content)
                        {
                            self.message(kind, text);
                        }
                    }
                    ReplayedEntryKind::AgentMessage => {
                        if let Some(text) = item["text"].as_str() {
                            self.message(kind, text);
                        }
                    }
                    ReplayedEntryKind::AgentThought => {
                        let texts = item["summary"]
                            .as_array()
                            .filter(|parts| !parts.is_empty())
                            .or_else(|| item["content"].as_array());
                        for text in texts.into_iter().flatten().filter_map(Value::as_str) {
                            if self.text_open {
                                self.message(kind, "\n");
                            }
                            self.message(kind, text);
                        }
                    }
                    ReplayedEntryKind::Tool => self.codex_tool(item),
                }
            }
        }
    }

    fn codex_tool(&mut self, item: &Value) {
        let Some(tool) = crate::protocol::codex::tool_fields(item) else {
            return;
        };
        let id = item["id"].as_str().filter(|id| !id.is_empty());
        let id = id.map_or_else(|| format!("tool-{}", self.entries.len()), str::to_owned);
        let mut bytes = self.bytes;
        if bytes + id.len() >= MAX_TEXT {
            return;
        }
        bytes += id.len();
        let mut entry = ReplayedEntry {
            kind: ReplayedEntryKind::Tool,
            id,
            text: None,
            tool_kind: bounded_field(tool.kind.as_deref(), &mut bytes),
            title: bounded_field(tool.title.as_deref(), &mut bytes),
            status: bounded_field(tool.status.as_deref(), &mut bytes),
            content: vec![],
            subagent: tool.subagent,
        };
        for text in tool.content {
            if self.tool_blocks == MAX_ITEMS || bytes == MAX_TEXT {
                break;
            }
            if let Some(text) = bounded_field(Some(&text), &mut bytes) {
                entry.content.push(text);
                self.tool_blocks += 1;
            }
        }
        self.entries.push(entry);
        self.bytes = bytes;
    }

    fn message(&mut self, kind: ReplayedEntryKind, text: &str) {
        if self.text_open
            && let Some(last) = self.entries.last_mut()
            && last.kind == kind
            && let Some(body) = last.text.as_mut()
        {
            append(body, text, &mut self.bytes);
            return;
        }
        if self.entries.len() >= MAX_ITEMS {
            return;
        }
        let id = format!("message-{}", self.entries.len());
        if self.bytes + id.len() >= MAX_TEXT {
            return;
        }
        let mut body = String::new();
        let mut bytes = self.bytes + id.len();
        append(&mut body, text, &mut bytes);
        if !body.is_empty() {
            self.bytes = bytes;
            self.text_open = true;
            self.entries.push(ReplayedEntry {
                kind,
                id,
                text: Some(body),
                tool_kind: None,
                title: None,
                status: None,
                content: vec![],
                subagent: None,
            });
        }
    }

    fn tool(&mut self, update: &Value) {
        let Some(id) = update["toolCallId"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        match acp::step_tool_outcome(update) {
            acp::StepToolOutcome::Plan { .. } | acp::StepToolOutcome::Silent => {
                if let Some(index) = self.tools.remove(id) {
                    let removed = self.entries.remove(index);
                    self.bytes = self.bytes.saturating_sub(entry_bytes(&removed) + id.len());
                    self.tool_blocks = self.tool_blocks.saturating_sub(removed.content.len());
                    for slot in self.tools.values_mut() {
                        if *slot > index {
                            *slot -= 1;
                        }
                    }
                }
                return;
            }
            acp::StepToolOutcome::Tool => {}
        }
        self.text_open = false;
        let index = match self.tools.get(id) {
            Some(index) => *index,
            None => {
                let id_bytes = id.len() * 2;
                if self.entries.len() >= MAX_ITEMS || self.bytes + id_bytes > MAX_TEXT {
                    return;
                }
                let index = self.entries.len();
                self.tools.insert(id.to_owned(), index);
                self.bytes += id_bytes;
                self.entries.push(ReplayedEntry {
                    kind: ReplayedEntryKind::Tool,
                    id: id.to_owned(),
                    text: None,
                    tool_kind: None,
                    title: None,
                    status: None,
                    content: vec![],
                    subagent: None,
                });
                index
            }
        };
        let entry = &mut self.entries[index];
        for (field, target) in [
            ("kind", &mut entry.tool_kind),
            ("title", &mut entry.title),
            ("status", &mut entry.status),
        ] {
            if let Some(value) = update[field].as_str() {
                self.bytes -= target.as_ref().map_or(0, String::len);
                let mut bounded = String::new();
                append(&mut bounded, value, &mut self.bytes);
                *target = (!bounded.is_empty()).then_some(bounded);
            }
        }
        if let Some(subagent) = crate::protocol::acp_subagent_from_update(update) {
            if let Some(title) = crate::protocol::acp_subagent_title_from_update(update) {
                self.bytes -= entry.title.as_ref().map_or(0, String::len);
                let mut bounded = String::new();
                append(&mut bounded, &title, &mut self.bytes);
                entry.title = (!bounded.is_empty()).then_some(bounded);
            }
            entry.subagent = Some(subagent);
        }
        let content = &update["content"];
        if content.is_array() || content.is_object() {
            self.bytes -= entry.content.iter().map(String::len).sum::<usize>();
            self.tool_blocks -= entry.content.len();
            entry.content =
                acp::tool_content(content, MAX_ITEMS - self.tool_blocks, MAX_TEXT - self.bytes);
            self.bytes += entry.content.iter().map(String::len).sum::<usize>();
            self.tool_blocks += entry.content.len();
        }
    }
}

fn text_content(content: &Value) -> Option<&str> {
    if matches!(content["type"].as_str(), Some("text" | "inputText")) {
        content["text"].as_str()
    } else {
        None
    }
}

fn append(target: &mut String, text: &str, bytes: &mut usize) {
    let end = text.floor_char_boundary(text.len().min(MAX_TEXT - *bytes));
    target.push_str(&text[..end]);
    *bytes += end;
}

fn bounded_field(value: Option<&str>, bytes: &mut usize) -> Option<String> {
    let mut field = String::new();
    append(&mut field, value?, bytes);
    (!field.is_empty()).then_some(field)
}

fn entry_bytes(entry: &ReplayedEntry) -> usize {
    entry.id.len()
        + entry.text.as_ref().map_or(0, String::len)
        + entry.tool_kind.as_ref().map_or(0, String::len)
        + entry.title.as_ref().map_or(0, String::len)
        + entry.status.as_ref().map_or(0, String::len)
        + entry.content.iter().map(String::len).sum::<usize>()
}
