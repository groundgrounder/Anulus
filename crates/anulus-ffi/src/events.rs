use crate::{
    ApprovalDispositionInfo, ApprovalOptionKindInfo, CapabilitiesInfo, QueuedUserTurnInfo,
    SessionControlsInfo, SubagentInfo, TurnOriginInfo, TurnStatusInfo, TurnUsageInfo,
    UserInputDispositionInfo, UserInputRequestInfo,
};
use anulus_core::{
    HostSessionEvent,
    agent::{Adapter, AgentEvent, ModelId},
    orchestrator::RuntimeOutputFilter,
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

const BATCH_WINDOW: Duration = Duration::from_millis(32);
const CLOSE_INTERVAL: Duration = Duration::from_millis(4);
const MAX_BATCH_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum SessionAdapterInfo {
    Acp,
    Codex,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SessionIdentityInfo {
    pub adapter: SessionAdapterInfo,
    pub engine_session_id: String,
    pub session_confirmed_model: Option<String>,
    pub turn_confirmed_model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ToolUpdateInfo {
    pub turn_id: u64,
    pub item_id: u64,
    pub kind: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub structured_content: Vec<String>,
    pub content: Vec<String>,
    pub subagent: Option<SubagentInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PlanEntryInfo {
    pub content: String,
    pub status: PlanEntryStatusInfo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PlanEntryStatusInfo {
    Pending,
    InProgress,
    Completed,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ApprovalOptionInfo {
    pub kind: ApprovalOptionKindInfo,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ApprovalRequestInfo {
    pub id: u64,
    pub turn_id: u64,
    pub item_id: Option<u64>,
    pub title: Option<String>,
    pub options: Vec<ApprovalOptionInfo>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum HostSessionEventInfo {
    QueueUpdated {
        items: Vec<QueuedUserTurnInfo>,
    },
    TurnSubmitted {
        turn_id: u64,
        text: String,
        origin: TurnOriginInfo,
    },
    Ready {
        identity: SessionIdentityInfo,
        capabilities: CapabilitiesInfo,
    },
    ControlsUpdated {
        controls: SessionControlsInfo,
    },
    TurnStarted {
        turn_id: u64,
    },
    TextDelta {
        turn_id: u64,
        item_id: u64,
        text: String,
    },
    ThoughtDelta {
        turn_id: u64,
        item_id: u64,
        text: String,
    },
    ToolUpdated {
        update: ToolUpdateInfo,
    },
    PlanUpdated {
        turn_id: u64,
        explanation: Option<String>,
        entries: Vec<PlanEntryInfo>,
    },
    ApprovalRequested {
        request: ApprovalRequestInfo,
    },
    ApprovalResolved {
        id: u64,
        disposition: ApprovalDispositionInfo,
    },
    UsageUpdated {
        turn_id: Option<u64>,
        usage: TurnUsageInfo,
    },
    TurnFinished {
        turn_id: u64,
        status: TurnStatusInfo,
        usage: Option<TurnUsageInfo>,
        resolved_model: Option<String>,
    },
    Error {
        code: String,
        stage: String,
        protocol_code: Option<i64>,
        detail: Option<String>,
    },
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
        requested: bool,
        group_reaped: bool,
    },
    UserInputRequested {
        request: UserInputRequestInfo,
    },
    UserInputResolved {
        id: u64,
        disposition: UserInputDispositionInfo,
    },
}

impl HostSessionEventInfo {
    fn from_core(event: HostSessionEvent, filter: &RuntimeOutputFilter) -> Self {
        let optional = |value: Option<String>| value.map(|value| filter.text(value));
        let model = |value: Option<ModelId>| optional(value.map(|model| model.0));
        match event {
            HostSessionEvent::QueueUpdated(items) => Self::QueueUpdated {
                items: items
                    .into_iter()
                    .map(|item| QueuedUserTurnInfo::from_core(item, filter))
                    .collect(),
            },
            HostSessionEvent::TurnSubmitted { turn, text, origin } => Self::TurnSubmitted {
                turn_id: turn.0,
                text: filter.text(text),
                origin: origin.into(),
            },
            HostSessionEvent::Agent(event) => match event {
                AgentEvent::Ready {
                    identity,
                    capabilities,
                } => Self::Ready {
                    identity: SessionIdentityInfo {
                        adapter: match identity.adapter {
                            Adapter::Acp => SessionAdapterInfo::Acp,
                            Adapter::Codex => SessionAdapterInfo::Codex,
                        },
                        engine_session_id: filter.text(identity.engine_session_id.0),
                        session_confirmed_model: model(identity.model.session_confirmed),
                        turn_confirmed_model: model(identity.model.turn_confirmed),
                    },
                    capabilities: capabilities.into(),
                },
                AgentEvent::ControlsUpdated(controls) => Self::ControlsUpdated {
                    controls: SessionControlsInfo::from_core(controls, filter),
                },
                AgentEvent::TurnStarted { turn } => Self::TurnStarted { turn_id: turn.0 },
                AgentEvent::TextDelta { turn, item, text } => Self::TextDelta {
                    turn_id: turn.0,
                    item_id: item.0,
                    text,
                },
                AgentEvent::ThoughtDelta { turn, item, text } => Self::ThoughtDelta {
                    turn_id: turn.0,
                    item_id: item.0,
                    text,
                },
                AgentEvent::ToolUpdated(update) => Self::ToolUpdated {
                    update: ToolUpdateInfo {
                        turn_id: update.turn.0,
                        item_id: update.item.0,
                        kind: optional(update.kind),
                        title: optional(update.title),
                        status: optional(update.status),
                        content: update
                            .content
                            .into_iter()
                            .map(|text| filter.text(text))
                            .collect(),
                        structured_content: update
                            .structured_content
                            .into_iter()
                            .map(|data| filter.scrub_json_lossy(data.0))
                            .collect(),
                        subagent: update
                            .subagent
                            .map(|info| SubagentInfo::from_core(info, filter)),
                    },
                },
                AgentEvent::PlanUpdated {
                    turn,
                    explanation,
                    entries,
                } => Self::PlanUpdated {
                    turn_id: turn.0,
                    explanation: optional(explanation),
                    entries: entries
                        .into_iter()
                        .map(|entry| PlanEntryInfo {
                            content: filter.text(entry.content),
                            status: match entry.status {
                                anulus_core::agent::PlanEntryStatus::Pending => {
                                    PlanEntryStatusInfo::Pending
                                }
                                anulus_core::agent::PlanEntryStatus::InProgress => {
                                    PlanEntryStatusInfo::InProgress
                                }
                                anulus_core::agent::PlanEntryStatus::Completed => {
                                    PlanEntryStatusInfo::Completed
                                }
                                anulus_core::agent::PlanEntryStatus::Skipped => {
                                    PlanEntryStatusInfo::Skipped
                                }
                                anulus_core::agent::PlanEntryStatus::Failed => {
                                    PlanEntryStatusInfo::Failed
                                }
                            },
                        })
                        .collect(),
                },
                AgentEvent::ApprovalRequested(request) => Self::ApprovalRequested {
                    request: ApprovalRequestInfo {
                        id: request.id.0,
                        turn_id: request.turn.0,
                        item_id: request.item.map(|item| item.0),
                        title: optional(request.title),
                        options: request
                            .options
                            .into_iter()
                            .map(|option| ApprovalOptionInfo {
                                kind: option.kind.into(),
                                label: filter.text(option.label),
                            })
                            .collect(),
                    },
                },
                AgentEvent::ApprovalResolved { id, disposition } => Self::ApprovalResolved {
                    id: id.0,
                    disposition: disposition.into(),
                },
                AgentEvent::UserInputRequested(request) => Self::UserInputRequested {
                    request: UserInputRequestInfo::from_core(request, filter),
                },
                AgentEvent::UserInputResolved { id, disposition } => Self::UserInputResolved {
                    id: id.0,
                    disposition: disposition.into(),
                },
                AgentEvent::UsageUpdated { turn, usage } => Self::UsageUpdated {
                    turn_id: turn.map(|turn| turn.0),
                    usage: TurnUsageInfo::from_core(usage, filter),
                },
                AgentEvent::TurnFinished {
                    turn,
                    status,
                    usage,
                    resolved_model,
                } => Self::TurnFinished {
                    turn_id: turn.0,
                    status: status.into(),
                    usage: usage.map(|usage| TurnUsageInfo::from_core(usage, filter)),
                    resolved_model: model(resolved_model),
                },
                AgentEvent::Error(mut error) => {
                    filter.redact_error(&mut error);
                    Self::Error {
                        code: format!("{:?}", error.code),
                        stage: error.stage.into(),
                        protocol_code: error.protocol_code,
                        detail: optional(error.detail),
                    }
                }
                AgentEvent::Exited(exit) => Self::Exited {
                    code: exit.code,
                    signal: exit.signal,
                    requested: exit.requested,
                    group_reaped: exit.group_reaped,
                },
            },
        }
    }

    fn delta(&mut self) -> Option<(DeltaKey, &mut String)> {
        match self {
            Self::TextDelta {
                turn_id,
                item_id,
                text,
            } => Some((DeltaKey::Text(*turn_id, *item_id), text)),
            Self::ThoughtDelta {
                turn_id,
                item_id,
                text,
            } => Some((DeltaKey::Thought(*turn_id, *item_id), text)),
            _ => None,
        }
    }

    fn approx_bytes(&self) -> usize {
        let opt = |v: &Option<String>| v.as_ref().map_or(0, String::len);
        match self {
            Self::TextDelta { text, .. } | Self::ThoughtDelta { text, .. } => text.len(),
            Self::QueueUpdated { items } => items.iter().map(|i| i.text.len() + 16).sum(),
            Self::TurnSubmitted { text, .. } => text.len() + 16,
            Self::ToolUpdated { update } => {
                opt(&update.title)
                    + update
                        .content
                        .iter()
                        .chain(&update.structured_content)
                        .map(String::len)
                        .sum::<usize>()
                    + update
                        .subagent
                        .as_ref()
                        .and_then(|s| s.prompt.as_ref())
                        .map_or(0, String::len)
                    + 64
            }
            Self::PlanUpdated {
                explanation,
                entries,
                ..
            } => opt(explanation) + entries.iter().map(|e| e.content.len() + 8).sum::<usize>() + 16,
            Self::ApprovalRequested { request } => {
                opt(&request.title)
                    + request
                        .options
                        .iter()
                        .map(|o| o.label.len() + 8)
                        .sum::<usize>()
                    + 32
            }
            Self::UserInputRequested { request } => {
                opt(&request.title)
                    + request
                        .fields
                        .iter()
                        .map(|f| {
                            f.id.len() + f.label.len() + opt(&f.description) + f.options.len() * 32
                        })
                        .sum::<usize>()
                    + 32
            }
            Self::ControlsUpdated { controls } => {
                (controls.models.len() + controls.thought_levels.len()) * 96 + 64
            }
            Self::Error {
                code,
                stage,
                detail,
                ..
            } => code.len() + stage.len() + opt(detail) + 24,
            _ => 64,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeltaKey {
    Text(u64, u64),
    Thought(u64, u64),
}

impl DeltaKey {
    fn event(self, text: String) -> HostSessionEventInfo {
        match self {
            Self::Text(turn_id, item_id) => HostSessionEventInfo::TextDelta {
                turn_id,
                item_id,
                text,
            },
            Self::Thought(turn_id, item_id) => HostSessionEventInfo::ThoughtDelta {
                turn_id,
                item_id,
                text,
            },
        }
    }
}

#[derive(Default)]
struct EventBuffer {
    ready: VecDeque<HostSessionEventInfo>,
    partial: Option<(DeltaKey, String)>,
}

impl EventBuffer {
    fn handle(&mut self, event: HostSessionEvent, filter: &RuntimeOutputFilter) {
        let mut event = HostSessionEventInfo::from_core(event, filter);
        if let Some((key, text)) = event.delta() {
            if self
                .partial
                .as_ref()
                .is_some_and(|(previous, _)| *previous != key)
            {
                self.flush(filter);
            }
            let (_, pending) = self.partial.get_or_insert_with(|| (key, String::new()));
            pending.push_str(text);
            let safe = filter.take_text(pending, false);
            if !safe.is_empty() {
                self.ready.push_back(key.event(safe));
            }
        } else {
            self.flush(filter);
            self.ready.push_back(event);
        }
    }

    fn flush(&mut self, filter: &RuntimeOutputFilter) {
        if let Some((key, text)) = self.partial.take()
            && !text.is_empty()
        {
            self.ready.push_back(key.event(filter.text(text)));
        }
    }

    fn take_batch(&mut self, batch: &mut Vec<HostSessionEventInfo>, batch_bytes: &mut usize) {
        while *batch_bytes < MAX_BATCH_BYTES {
            let Some(mut event) = self.ready.pop_front() else {
                break;
            };
            if let Some((key, text)) = event.delta() {
                let remaining = MAX_BATCH_BYTES - *batch_bytes;
                let mut end = text.len().min(remaining);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                if end == 0 {
                    self.ready.push_front(event);
                    // The next scalar belongs in a fresh batch.
                    *batch_bytes = MAX_BATCH_BYTES;
                    break;
                }
                if end < text.len() {
                    self.ready.push_front(key.event(text.split_off(end)));
                }
                *batch_bytes += end;
                if let Some((previous_key, previous)) =
                    batch.last_mut().and_then(HostSessionEventInfo::delta)
                    && key == previous_key
                {
                    previous.push_str(text);
                    continue;
                }
            } else {
                let size = event.approx_bytes();
                if !batch.is_empty() && *batch_bytes + size > MAX_BATCH_BYTES {
                    self.ready.push_front(event);
                    *batch_bytes = MAX_BATCH_BYTES;
                    break;
                }
                *batch_bytes = (*batch_bytes + size).min(MAX_BATCH_BYTES);
            }
            batch.push(event);
        }
    }
}

struct Subscription {
    receiver: Receiver<HostSessionEvent>,
    initial: Vec<HostSessionEventInfo>,
    buffer: EventBuffer,
    disconnected: bool,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionEventBatch {
    pub events: Vec<HostSessionEventInfo>,
    pub disconnected: bool,
}

#[derive(uniffi::Object)]
pub struct SessionEventStream {
    subscription: Mutex<Option<Subscription>>,
    closed: AtomicBool,
    filter: Arc<RuntimeOutputFilter>,
}

impl SessionEventStream {
    pub(crate) fn new(
        initial: Vec<HostSessionEvent>,
        receiver: Receiver<HostSessionEvent>,
        filter: Arc<RuntimeOutputFilter>,
    ) -> Self {
        let mut buffer = EventBuffer::default();
        for event in initial {
            buffer.handle(event, &filter);
        }
        let initial = buffer.ready.drain(..).collect();
        Self {
            subscription: Mutex::new(Some(Subscription {
                receiver,
                initial,
                buffer,
                disconnected: false,
            })),
            closed: AtomicBool::new(false),
            filter,
        }
    }
}

#[uniffi::export]
impl SessionEventStream {
    pub fn initial_events(&self) -> Vec<HostSessionEventInfo> {
        self.subscription
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .map(|state| std::mem::take(&mut state.initial))
            .unwrap_or_default()
    }

    pub fn poll_events(&self, timeout_ms: u32) -> SessionEventBatch {
        let disconnected = || SessionEventBatch {
            events: Vec::new(),
            disconnected: true,
        };
        if self.closed.load(Ordering::Acquire) {
            return disconnected();
        }
        let mut subscription = self.subscription.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = subscription.as_mut() else {
            return disconnected();
        };
        let mut events = Vec::new();
        let mut batch_bytes = 0;
        let initial_deadline = Instant::now() + Duration::from_millis(timeout_ms.into());
        let mut batch_deadline = None;
        loop {
            if self.closed.load(Ordering::Acquire) {
                return disconnected();
            }
            state.buffer.take_batch(&mut events, &mut batch_bytes);
            if batch_bytes >= MAX_BATCH_BYTES || state.disconnected {
                break;
            }
            if !events.is_empty() && batch_deadline.is_none() {
                batch_deadline = Some(Instant::now() + BATCH_WINDOW);
            }
            let now = Instant::now();
            if batch_deadline.is_some_and(|deadline| now >= deadline) {
                break;
            }
            let remaining = batch_deadline
                .unwrap_or(initial_deadline)
                .saturating_duration_since(now);
            match state.receiver.recv_timeout(remaining.min(CLOSE_INTERVAL)) {
                Ok(event) => state.buffer.handle(event, &self.filter),
                Err(RecvTimeoutError::Disconnected) => {
                    state.buffer.flush(&self.filter);
                    state.disconnected = true;
                }
                Err(RecvTimeoutError::Timeout) if remaining.is_zero() => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        SessionEventBatch {
            events,
            disconnected: state.disconnected && state.buffer.ready.is_empty(),
        }
    }

    pub fn close_stream(&self) {
        self.closed.store(true, Ordering::Release);
        self.subscription
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anulus_core::agent::{ItemId, TurnId};
    use std::sync::mpsc;

    fn delta(turn: u64, item: u64, text: impl Into<String>) -> HostSessionEvent {
        HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(turn),
            item: ItemId(item),
            text: text.into(),
        })
    }

    #[test]
    fn batches_only_adjacent_matching_deltas_and_preserves_utf8_at_limit() {
        let (sender, receiver) = mpsc::channel();
        let stream = SessionEventStream::new(
            Vec::new(),
            receiver,
            Arc::new(RuntimeOutputFilter::default()),
        );
        sender.send(delta(1, 2, "A")).unwrap();
        sender.send(delta(1, 2, "B")).unwrap();
        sender.send(delta(1, 3, "C")).unwrap();
        sender.send(delta(1, 2, "D")).unwrap();
        sender
            .send(delta(2, 3, "é".repeat(MAX_BATCH_BYTES / 2)))
            .unwrap();
        drop(sender);

        let first = stream.poll_events(100);
        assert!(!first.disconnected);
        assert!(matches!(first.events.as_slice(), [
            HostSessionEventInfo::TextDelta { turn_id: 1, item_id: 2, text: ab },
            HostSessionEventInfo::TextDelta { turn_id: 1, item_id: 3, text: c },
            HostSessionEventInfo::TextDelta { turn_id: 1, item_id: 2, text: d },
            HostSessionEventInfo::TextDelta { turn_id: 2, item_id: 3, text: wide },
        ] if ab == "AB" && c == "C" && d == "D" && wide.len() == MAX_BATCH_BYTES - 4));
        let last = stream.poll_events(100);
        assert_eq!(last.events, [DeltaKey::Text(2, 3).event("éé".into())]);
        assert!(last.disconnected);
    }

    #[test]
    fn bounds_non_delta_event_batches_and_recovers_from_poisoned_lock() {
        let (sender, receiver) = mpsc::channel();
        let stream = Arc::new(SessionEventStream::new(
            Vec::new(),
            receiver,
            Arc::new(RuntimeOutputFilter::default()),
        ));
        for idx in 0..3 {
            sender
                .send(HostSessionEvent::TurnSubmitted {
                    turn: TurnId(idx),
                    text: "x".repeat(40 * 1024),
                    origin: anulus_core::TurnOrigin::User,
                })
                .unwrap();
        }
        drop(sender);

        // Two 40 KiB non-delta events exceed MAX_BATCH_BYTES (64 KiB), so each arrives in its own batch.
        let b1 = stream.poll_events(100);
        assert_eq!(b1.events.len(), 1);
        assert!(!b1.disconnected);
        let b2 = stream.poll_events(100);
        assert_eq!(b2.events.len(), 1);
        let b3 = stream.poll_events(100);
        assert_eq!(b3.events.len(), 1);
        assert!(b3.disconnected);

        // Simulate a poisoned mutex and ensure stream methods recover instead of panicking.
        let poisoned = stream.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoned.subscription.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        assert!(stream.initial_events().is_empty());
        assert!(stream.poll_events(10).disconnected);
        stream.close_stream();
    }
}
