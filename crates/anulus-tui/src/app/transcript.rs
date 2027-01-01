//! Conversation transcript blocks and multi-question user input form state.

use crate::i18n::{Key, TuiLanguage, fmt1, text};
use anulus_core::{
    HostSessionEvent, Role, SessionExit, TurnOrigin,
    agent::{
        AgentEvent, ApprovalDisposition, ApprovalId, ApprovalRequest, ItemId, PermissionMode,
        PlanEntry, SessionControls, SubagentInfo, TurnId, TurnStatus, TurnUsage, UserInputAnswer,
        UserInputField, UserInputFieldKind, UserInputId, UserInputRequest,
    },
    orchestrator::QueuedUserTurn,
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_USER_INPUT_TEXT_BYTES: usize = 4096;

#[derive(Clone, Debug)]
pub struct ThoughtBlock {
    pub item_id: ItemId,
    pub text: String,
    pub expanded: bool,
}

#[derive(Clone, Debug)]
pub struct ToolBlock {
    pub item_id: ItemId,
    pub kind: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub output: Option<String>,
    pub subagent: Option<SubagentInfo>,
}

#[derive(Clone, Debug)]
pub struct ApprovalRecord {
    pub title: String,
    pub disposition: ApprovalDisposition,
}

#[derive(Clone, Debug)]
pub enum TurnBlock {
    User {
        origin: TurnOrigin,
        text: String,
    },
    Assistant {
        turn: TurnId,
        thoughts: Vec<ThoughtBlock>,
        tools: Vec<ToolBlock>,
        text: String,
        approvals: Vec<ApprovalRecord>,
        status: Option<TurnStatus>,
        model: Option<String>,
        usage: Option<Box<TurnUsage>>,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

#[derive(Clone, Debug)]
pub enum FieldDraft {
    SingleSelect {
        selected: Option<usize>,
        using_other: bool,
        other_text: String,
    },
    MultiSelect {
        selected: BTreeSet<usize>,
    },
    Boolean {
        value: Option<bool>,
    },
    Text {
        value: String,
    },
    Number {
        value: String,
    },
}

#[derive(Clone, Debug)]
pub enum SubmitAttempt {
    Ready(Vec<UserInputAnswer>),
    NeedsOptionalConfirm,
    Invalid,
}

#[derive(Clone, Debug)]
pub struct UserInputFormState {
    pub request: UserInputRequest,
    pub field_cursor: usize,
    pub option_cursor: usize,
    pub field_scroll: usize,
    pub option_scroll: usize,
    pub text_cursors: Vec<usize>,
    pub other_cursors: Vec<usize>,
    pub drafts: Vec<FieldDraft>,
    pub error: Option<String>,
    pub confirm_blank_optional: bool,
}

impl UserInputFormState {
    pub fn new(request: UserInputRequest) -> Self {
        let drafts: Vec<FieldDraft> = request.fields.iter().map(initial_draft).collect();
        let text_cursors = drafts
            .iter()
            .map(|d| match d {
                FieldDraft::Text { value } | FieldDraft::Number { value } => value.chars().count(),
                _ => 0,
            })
            .collect();
        let other_cursors = drafts
            .iter()
            .map(|d| match d {
                FieldDraft::SingleSelect { other_text, .. } => other_text.chars().count(),
                _ => 0,
            })
            .collect();
        Self {
            request,
            field_cursor: 0,
            option_cursor: 0,
            field_scroll: 0,
            option_scroll: 0,
            text_cursors,
            other_cursors,
            drafts,
            error: None,
            confirm_blank_optional: false,
        }
    }

    pub fn focus_field(&mut self, idx: usize) {
        let len = self.focus_count();
        self.field_cursor = idx.min(len.saturating_sub(1));
        self.option_cursor = 0;
        self.option_scroll = 0;
        self.sync_cursor_to_end(self.field_cursor);
    }

    pub fn sync_cursor_to_end(&mut self, idx: usize) {
        if let Some(draft) = self.drafts.get(idx) {
            match draft {
                FieldDraft::Text { value } | FieldDraft::Number { value } => {
                    if let Some(c) = self.text_cursors.get_mut(idx) {
                        *c = value.chars().count();
                    }
                }
                FieldDraft::SingleSelect { other_text, .. } => {
                    if let Some(c) = self.other_cursors.get_mut(idx) {
                        *c = other_text.chars().count();
                    }
                }
                _ => {}
            }
        }
    }

    pub fn text_cursor(&self, idx: usize) -> usize {
        let len = match self.drafts.get(idx) {
            Some(FieldDraft::Text { value }) | Some(FieldDraft::Number { value }) => {
                value.chars().count()
            }
            _ => 0,
        };
        self.text_cursors.get(idx).copied().unwrap_or(len).min(len)
    }

    pub fn other_cursor(&self, idx: usize) -> usize {
        let len = match self.drafts.get(idx) {
            Some(FieldDraft::SingleSelect { other_text, .. }) => other_text.chars().count(),
            _ => 0,
        };
        self.other_cursors.get(idx).copied().unwrap_or(len).min(len)
    }

    pub fn clear_confirm(&mut self) {
        self.confirm_blank_optional = false;
        self.error = None;
    }

    pub fn active_field(&self) -> Option<&UserInputField> {
        self.request.fields.get(self.field_cursor)
    }

    pub fn focus_count(&self) -> usize {
        self.request.fields.len() + 2
    }

    pub fn is_submit_focused(&self) -> bool {
        self.field_cursor == self.request.fields.len()
    }

    pub fn is_skip_focused(&self) -> bool {
        self.field_cursor == self.request.fields.len() + 1
    }

    pub fn next_field(&mut self) {
        let len = self.focus_count();
        self.field_cursor = (self.field_cursor + 1) % len;
        self.option_cursor = 0;
        self.option_scroll = 0;
    }

    pub fn prev_field(&mut self) {
        let len = self.focus_count();
        self.field_cursor = (self.field_cursor + len - 1) % len;
        self.option_cursor = 0;
        self.option_scroll = 0;
    }

    pub fn is_blank_optional(&self, idx: usize) -> bool {
        let (Some(field), Some(draft)) = (self.request.fields.get(idx), self.drafts.get(idx))
        else {
            return false;
        };
        if field.required {
            return false;
        }
        match draft {
            FieldDraft::SingleSelect {
                selected,
                using_other,
                other_text,
            } => selected.is_none() && (!*using_other || other_text.trim().is_empty()),
            FieldDraft::MultiSelect { selected } => selected.is_empty(),
            FieldDraft::Boolean { value } => value.is_none(),
            FieldDraft::Text { value } | FieldDraft::Number { value } => value.is_empty(),
        }
    }

    pub fn try_submit(&mut self, lang: TuiLanguage) -> SubmitAttempt {
        let mut answers = Vec::new();
        let mut has_blank_optional = false;

        for (idx, field) in self.request.fields.iter().enumerate() {
            let draft = &self.drafts[idx];
            if self.is_blank_optional(idx) {
                has_blank_optional = true;
                continue;
            }
            match build_answer(lang, field, draft) {
                Ok(Some(answer)) => answers.push(answer),
                Ok(None) => {
                    if !field.required {
                        has_blank_optional = true;
                    } else {
                        self.field_cursor = idx;
                        self.error = Some(text(lang, Key::UserInputErrRequired).into());
                        return SubmitAttempt::Invalid;
                    }
                }
                Err(message) => {
                    self.field_cursor = idx;
                    self.error = Some(message);
                    return SubmitAttempt::Invalid;
                }
            }
        }

        if has_blank_optional && !self.confirm_blank_optional {
            self.confirm_blank_optional = true;
            self.error = None;
            return SubmitAttempt::NeedsOptionalConfirm;
        }

        self.confirm_blank_optional = false;
        self.error = None;
        SubmitAttempt::Ready(answers)
    }
}

fn initial_draft(field: &UserInputField) -> FieldDraft {
    match field.kind {
        UserInputFieldKind::SingleSelect => {
            if let Some(first) = field.default_values.first() {
                if let Some(pos) = field.options.iter().position(|opt| opt.value == *first) {
                    FieldDraft::SingleSelect {
                        selected: Some(pos),
                        using_other: false,
                        other_text: String::new(),
                    }
                } else if field.allow_other {
                    FieldDraft::SingleSelect {
                        selected: None,
                        using_other: true,
                        other_text: first.clone(),
                    }
                } else {
                    FieldDraft::SingleSelect {
                        selected: None,
                        using_other: false,
                        other_text: String::new(),
                    }
                }
            } else {
                FieldDraft::SingleSelect {
                    selected: None,
                    using_other: false,
                    other_text: String::new(),
                }
            }
        }
        UserInputFieldKind::MultiSelect => {
            let selected = field
                .default_values
                .iter()
                .filter_map(|val| field.options.iter().position(|opt| opt.value == *val))
                .collect();
            FieldDraft::MultiSelect { selected }
        }
        UserInputFieldKind::Boolean => FieldDraft::Boolean {
            value: field.default_bool,
        },
        UserInputFieldKind::Text => FieldDraft::Text {
            value: field.default_values.first().cloned().unwrap_or_default(),
        },
        UserInputFieldKind::Integer | UserInputFieldKind::Number => FieldDraft::Number {
            value: field.default_values.first().cloned().unwrap_or_default(),
        },
    }
}

fn build_answer(
    lang: TuiLanguage,
    field: &UserInputField,
    draft: &FieldDraft,
) -> Result<Option<UserInputAnswer>, String> {
    let mut answer = UserInputAnswer {
        field_id: field.id.clone(),
        values: Vec::new(),
        bool_value: None,
    };
    match (field.kind, draft) {
        (
            UserInputFieldKind::SingleSelect,
            FieldDraft::SingleSelect {
                selected,
                using_other,
                other_text,
            },
        ) => {
            if *using_other && field.allow_other {
                if other_text.len() > MAX_USER_INPUT_TEXT_BYTES {
                    return Err(text(lang, Key::UserInputErrTextLimit).into());
                }
                if field.required && other_text.trim().is_empty() {
                    return Err(text(lang, Key::UserInputErrOtherBlank).into());
                }
                answer.values.push(other_text.clone());
            } else if let Some(idx) = selected {
                if let Some(opt) = field.options.get(*idx) {
                    answer.values.push(opt.value.clone());
                } else {
                    return Err(text(lang, Key::UserInputErrRequired).into());
                }
            } else if field.required {
                return Err(text(lang, Key::UserInputErrRequired).into());
            } else {
                return Ok(None);
            }
        }
        (UserInputFieldKind::MultiSelect, FieldDraft::MultiSelect { selected }) => {
            let count = selected.len();
            if count == 0 && !field.required && field.min_items.unwrap_or(0) == 0 {
                return Ok(None);
            }
            if count == 0 && field.required && field.min_items.unwrap_or(0) == 0 {
                return Err(text(lang, Key::UserInputErrRequired).into());
            }
            if let Some(min) = field.min_items
                && count < min
            {
                return Err(fmt1(lang, Key::UserInputErrMinPrefix, &min.to_string()));
            }
            if let Some(max) = field.max_items
                && count > max
            {
                return Err(fmt1(lang, Key::UserInputErrMaxPrefix, &max.to_string()));
            }
            for &idx in selected {
                if let Some(opt) = field.options.get(idx) {
                    answer.values.push(opt.value.clone());
                }
            }
        }
        (UserInputFieldKind::Boolean, FieldDraft::Boolean { value }) => {
            if let Some(v) = value {
                answer.bool_value = Some(*v);
            } else if field.required {
                return Err(text(lang, Key::UserInputErrRequired).into());
            } else {
                return Ok(None);
            }
        }
        (UserInputFieldKind::Text, FieldDraft::Text { value }) => {
            if value.is_empty() && !field.required {
                return Ok(None);
            }
            if value.is_empty() && field.required {
                return Err(text(lang, Key::UserInputErrRequired).into());
            }
            if value.len() > MAX_USER_INPUT_TEXT_BYTES {
                return Err(text(lang, Key::UserInputErrTextLimit).into());
            }
            answer.values.push(value.clone());
        }
        (UserInputFieldKind::Integer, FieldDraft::Number { value }) => {
            let trimmed = value.trim();
            if trimmed.is_empty() && !field.required {
                return Ok(None);
            }
            if trimmed.parse::<i64>().is_err() {
                return Err(text(lang, Key::UserInputErrInteger).into());
            }
            answer.values.push(trimmed.to_owned());
        }
        (UserInputFieldKind::Number, FieldDraft::Number { value }) => {
            let trimmed = value.trim();
            if trimmed.is_empty() && !field.required {
                return Ok(None);
            }
            if !trimmed.parse::<f64>().is_ok_and(f64::is_finite) {
                return Err(text(lang, Key::UserInputErrNumber).into());
            }
            answer.values.push(trimmed.to_owned());
        }
        _ => return Err(text(lang, Key::UserInputErrRequired).into()),
    }
    Ok(Some(answer))
}

#[derive(Clone, Debug, Default)]
pub struct SessionTranscript {
    pub turns: Vec<TurnBlock>,
    pub plan: Vec<PlanEntry>,
    pub plan_explanation: Option<String>,
    pub queued_turns: Vec<QueuedUserTurn>,
    pub pending_approvals: BTreeMap<ApprovalId, ApprovalRequest>,
    pub pending_user_inputs: BTreeMap<UserInputId, UserInputFormState>,
    pub controls: SessionControls,
    pub active_turn: Option<TurnId>,
    pub permission_mode: PermissionMode,
    pub permission_locked: bool,
    pub can_switch_permission_live: bool,
    pub exit: Option<SessionExit>,
    pub scroll_from_bottom: usize,
    approval_titles: BTreeMap<ApprovalId, String>,
}

impl SessionTranscript {
    fn ensure_assistant(&mut self, turn: TurnId) -> &mut TurnBlock {
        let matches_last = matches!(
            self.turns.last(),
            Some(TurnBlock::Assistant { turn: last, .. }) if *last == turn
        );
        if !matches_last {
            self.turns.push(TurnBlock::Assistant {
                turn,
                thoughts: Vec::new(),
                tools: Vec::new(),
                text: String::new(),
                approvals: Vec::new(),
                status: None,
                model: None,
                usage: None,
            });
        }
        self.turns.last_mut().expect("assistant block exists")
    }

    pub fn apply_event(&mut self, event: HostSessionEvent) {
        match event {
            HostSessionEvent::QueueUpdated(turns) => self.queued_turns = turns,
            HostSessionEvent::TurnSubmitted { text, origin, .. } => {
                self.turns.push(TurnBlock::User { origin, text });
            }
            HostSessionEvent::Agent(agent) => self.apply_agent_event(agent),
        }
    }

    fn apply_agent_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Ready { .. } => {}
            AgentEvent::ControlsUpdated(controls) => self.controls = controls,
            AgentEvent::TurnStarted { turn } => {
                self.active_turn = Some(turn);
                self.ensure_assistant(turn);
            }
            AgentEvent::ThoughtDelta { turn, item, text } => {
                if let TurnBlock::Assistant { thoughts, .. } = self.ensure_assistant(turn) {
                    if let Some(existing) = thoughts.iter_mut().find(|b| b.item_id == item) {
                        existing.text.push_str(&text);
                    } else {
                        thoughts.push(ThoughtBlock {
                            item_id: item,
                            text,
                            expanded: false,
                        });
                    }
                }
            }
            AgentEvent::TextDelta { turn, text, .. } => {
                if let TurnBlock::Assistant { text: body, .. } = self.ensure_assistant(turn) {
                    body.push_str(&text);
                }
            }
            AgentEvent::ToolUpdated(update) => {
                let output = (!update.content.is_empty()).then(|| update.content.join("\n"));
                if let TurnBlock::Assistant { tools, .. } = self.ensure_assistant(update.turn) {
                    if let Some(existing) = tools.iter_mut().find(|t| t.item_id == update.item) {
                        if update.kind.is_some() {
                            existing.kind = update.kind;
                        }
                        if update.title.is_some() {
                            existing.title = update.title;
                        }
                        if update.status.is_some() {
                            existing.status = update.status;
                        }
                        if output.is_some() {
                            existing.output = output;
                        }
                        if update.subagent.is_some() {
                            existing.subagent = update.subagent;
                        }
                    } else {
                        tools.push(ToolBlock {
                            item_id: update.item,
                            kind: update.kind,
                            title: update.title,
                            status: update.status,
                            output,
                            subagent: update.subagent,
                        });
                    }
                }
            }
            AgentEvent::PlanUpdated {
                explanation,
                entries,
                ..
            } => {
                self.plan_explanation = explanation;
                self.plan = entries;
            }
            AgentEvent::ApprovalRequested(request) => {
                if let Some(title) = &request.title {
                    self.approval_titles.insert(request.id, title.clone());
                }
                self.pending_approvals.insert(request.id, request);
            }
            AgentEvent::ApprovalResolved { id, disposition } => {
                let title = self
                    .pending_approvals
                    .remove(&id)
                    .and_then(|req| req.title)
                    .or_else(|| self.approval_titles.remove(&id))
                    .unwrap_or_default();
                let turn = self.active_turn.unwrap_or(TurnId(0));
                if let TurnBlock::Assistant { approvals, .. } = self.ensure_assistant(turn) {
                    approvals.push(ApprovalRecord { title, disposition });
                }
            }
            AgentEvent::UserInputRequested(request) => {
                let id = request.id;
                self.pending_user_inputs
                    .entry(id)
                    .or_insert_with(|| UserInputFormState::new(request));
            }
            AgentEvent::UserInputResolved { id, .. } => {
                self.pending_user_inputs.remove(&id);
            }
            AgentEvent::UsageUpdated { turn, usage } => {
                if let Some(turn_id) = turn.or(self.active_turn)
                    && let TurnBlock::Assistant { usage: slot, .. } = self.ensure_assistant(turn_id)
                {
                    *slot = Some(Box::new(usage));
                }
            }
            AgentEvent::TurnFinished {
                turn,
                status,
                usage,
                resolved_model,
            } => {
                if self.active_turn == Some(turn) {
                    self.active_turn = None;
                }
                if let TurnBlock::Assistant {
                    status: st,
                    usage: u,
                    model,
                    ..
                } = self.ensure_assistant(turn)
                {
                    *st = Some(status);
                    if let Some(u_val) = usage {
                        *u = Some(Box::new(u_val));
                    }
                    if let Some(resolved) = resolved_model {
                        *model = Some(resolved.0);
                    }
                }
            }
            AgentEvent::Error(error) => {
                self.turns.push(TurnBlock::Notice {
                    text: error.to_string(),
                    is_error: true,
                });
            }
            AgentEvent::Exited(outcome) => {
                self.active_turn = None;
                self.exit = Some(SessionExit {
                    exit_code: outcome.code,
                    signal: outcome.signal,
                });
            }
        }
    }

    pub fn toggle_thought(&mut self, turn_idx: usize, thought_idx: usize) {
        if let Some(TurnBlock::Assistant { thoughts, .. }) = self.turns.get_mut(turn_idx)
            && let Some(thought) = thoughts.get_mut(thought_idx)
        {
            thought.expanded = !thought.expanded;
        }
    }
}

#[derive(Clone, Debug)]
pub struct HistoryPreview {
    pub session_id: String,
    pub workspace: String,
    pub role: Role,
    pub title: String,
    pub engine: String,
    pub model: Option<String>,
    pub transcript: SessionTranscript,
    pub truncated: bool,
}
