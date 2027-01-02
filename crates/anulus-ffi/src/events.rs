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
    future::Future,
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{Receiver, TryRecvError},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

const BATCH_WINDOW: Duration = Duration::from_millis(8);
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
    receiver: Option<Receiver<HostSessionEvent>>,
    closer: Option<Arc<dyn Fn() + Send + Sync>>,
    initial: Vec<HostSessionEventInfo>,
    buffer: EventBuffer,
    disconnected: bool,
    closed: bool,
    cancel_epoch: u64,
    wakers: Vec<Waker>,
}

impl Subscription {
    fn drain_available(&mut self, filter: &RuntimeOutputFilter) {
        let Some(receiver) = self.receiver.as_ref() else {
            self.disconnected = true;
            return;
        };
        loop {
            match receiver.try_recv() {
                Ok(event) => self.buffer.handle(event, filter),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.buffer.flush(filter);
                    self.disconnected = true;
                    break;
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionEventBatch {
    pub events: Vec<HostSessionEventInfo>,
    pub disconnected: bool,
}

#[derive(uniffi::Object)]
pub struct SessionEventStream {
    subscription: Mutex<Subscription>,
    condvar: Condvar,
    filter: Arc<RuntimeOutputFilter>,
}

impl SessionEventStream {
    #[cfg(test)]
    pub(crate) fn new(
        initial: Vec<HostSessionEvent>,
        receiver: Receiver<HostSessionEvent>,
        filter: Arc<RuntimeOutputFilter>,
    ) -> Self {
        Self::new_with_closer(initial, receiver, filter, None)
    }

    pub(crate) fn new_with_closer(
        initial: Vec<HostSessionEvent>,
        receiver: Receiver<HostSessionEvent>,
        filter: Arc<RuntimeOutputFilter>,
        closer: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let mut buffer = EventBuffer::default();
        for event in initial {
            buffer.handle(event, &filter);
        }
        let mut disconnected = false;
        let mut extra_events = Vec::new();
        loop {
            match receiver.try_recv() {
                Ok(event) => extra_events.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        // When the subscribed session is already closed/exited and no live events are pending,
        // flush any trailing secret-prefix buffer into the initial snapshot so initial_events()
        // is complete and strictly ordered with subsequent polls.
        if disconnected && extra_events.is_empty() {
            buffer.flush(&filter);
        }
        let initial = buffer.ready.drain(..).collect();
        for event in extra_events {
            buffer.handle(event, &filter);
        }
        if disconnected {
            buffer.flush(&filter);
        }
        Self {
            subscription: Mutex::new(Subscription {
                receiver: if disconnected { None } else { Some(receiver) },
                closer,
                initial,
                buffer,
                disconnected,
                closed: false,
                cancel_epoch: 0,
                wakers: Vec::new(),
            }),
            condvar: Condvar::new(),
            filter,
        }
    }

    pub(crate) fn notify(&self) {
        let wakers = {
            let mut state = self.subscription.lock().unwrap_or_else(|e| e.into_inner());
            self.condvar.notify_all();
            std::mem::take(&mut state.wakers)
        };
        for waker in wakers {
            waker.wake();
        }
    }

    fn poll_next_batch(&self, start_epoch: u64, cx: &mut Context<'_>) -> Poll<SessionEventBatch> {
        let mut state = self.subscription.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed || state.cancel_epoch != start_epoch {
            return Poll::Ready(SessionEventBatch {
                events: Vec::new(),
                disconnected: true,
            });
        }
        state.drain_available(&self.filter);
        let mut events = Vec::new();
        let mut batch_bytes = 0;
        state.buffer.take_batch(&mut events, &mut batch_bytes);
        if !events.is_empty() {
            return Poll::Ready(SessionEventBatch {
                events,
                disconnected: state.disconnected && state.buffer.ready.is_empty(),
            });
        }
        if state.disconnected {
            return Poll::Ready(SessionEventBatch {
                events: Vec::new(),
                disconnected: true,
            });
        }
        let new_waker = cx.waker();
        if !state.wakers.iter().any(|waker| waker.will_wake(new_waker)) {
            state.wakers.push(new_waker.clone());
        }
        Poll::Pending
    }
}

impl Drop for SessionEventStream {
    fn drop(&mut self) {
        self.close_stream();
    }
}

struct NextEventsFuture<'a> {
    stream: &'a SessionEventStream,
    start_epoch: u64,
}

impl Future for NextEventsFuture<'_> {
    type Output = SessionEventBatch;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.stream.poll_next_batch(self.start_epoch, cx)
    }
}

#[uniffi::export]
impl SessionEventStream {
    pub fn initial_events(&self) -> Vec<HostSessionEventInfo> {
        let mut state = self.subscription.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Vec::new();
        }
        std::mem::take(&mut state.initial)
    }

    pub async fn next_events(&self) -> SessionEventBatch {
        let start_epoch = self
            .subscription
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel_epoch;
        NextEventsFuture {
            stream: self,
            start_epoch,
        }
        .await
    }

    /// Wake any pending `next_events` / `poll_events` waiters without closing or destroying the
    /// subscription. Subsequent `next_events` / `poll_events` calls continue consuming the stream.
    pub fn cancel_wait(&self) {
        let wakers = {
            let mut state = self.subscription.lock().unwrap_or_else(|e| e.into_inner());
            state.cancel_epoch = state.cancel_epoch.wrapping_add(1);
            self.condvar.notify_all();
            std::mem::take(&mut state.wakers)
        };
        for waker in wakers {
            waker.wake();
        }
    }

    pub fn poll_events(&self, timeout_ms: u32) -> SessionEventBatch {
        let mut state = self.subscription.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return SessionEventBatch {
                events: Vec::new(),
                disconnected: true,
            };
        }
        let start_epoch = state.cancel_epoch;
        let mut events = Vec::new();
        let mut batch_bytes = 0;
        let initial_deadline = Instant::now() + Duration::from_millis(timeout_ms.into());
        let mut batch_deadline = None;
        loop {
            if state.closed {
                return SessionEventBatch {
                    events: Vec::new(),
                    disconnected: true,
                };
            }
            if state.cancel_epoch != start_epoch {
                return SessionEventBatch {
                    events,
                    disconnected: true,
                };
            }
            state.drain_available(&self.filter);
            state.buffer.take_batch(&mut events, &mut batch_bytes);
            if batch_bytes >= MAX_BATCH_BYTES || state.disconnected {
                break;
            }
            if !events.is_empty() && batch_deadline.is_none() {
                batch_deadline = Some(Instant::now() + BATCH_WINDOW);
            }
            let now = Instant::now();
            let target = batch_deadline.unwrap_or(initial_deadline);
            let remaining = target.saturating_duration_since(now);
            if remaining.is_zero() {
                break;
            }
            let (next, _) = self
                .condvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
        }
        SessionEventBatch {
            events,
            disconnected: state.disconnected && state.buffer.ready.is_empty(),
        }
    }

    pub fn close_stream(&self) {
        let (wakers, closer) = {
            let mut state = self.subscription.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            state.receiver = None;
            state.disconnected = true;
            state.initial.clear();
            state.buffer.ready.clear();
            state.buffer.partial = None;
            self.condvar.notify_all();
            (std::mem::take(&mut state.wakers), state.closer.take())
        };
        for waker in wakers {
            waker.wake();
        }
        if let Some(close) = closer {
            close();
        }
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

    #[test]
    fn next_events_handles_32_concurrent_pending_futures_without_blocking_threads() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{RawWaker, RawWakerVTable};

        fn noop_waker(counter: Arc<AtomicUsize>) -> Waker {
            unsafe fn clone(ptr: *const ()) -> RawWaker {
                let arc = unsafe { Arc::from_raw(ptr as *const AtomicUsize) };
                let cloned = arc.clone();
                std::mem::forget(arc);
                RawWaker::new(Arc::into_raw(cloned) as *const (), &VTABLE)
            }
            unsafe fn wake(ptr: *const ()) {
                let arc = unsafe { Arc::from_raw(ptr as *const AtomicUsize) };
                arc.fetch_add(1, Ordering::Release);
            }
            unsafe fn wake_by_ref(ptr: *const ()) {
                let arc = unsafe { &*(ptr as *const AtomicUsize) };
                arc.fetch_add(1, Ordering::Release);
            }
            unsafe fn drop_waker(ptr: *const ()) {
                unsafe { drop(Arc::from_raw(ptr as *const AtomicUsize)) };
            }
            static VTABLE: RawWakerVTable =
                RawWakerVTable::new(clone, wake, wake_by_ref, drop_waker);
            let raw = RawWaker::new(Arc::into_raw(counter) as *const (), &VTABLE);
            unsafe { Waker::from_raw(raw) }
        }

        let count = 32;
        let mut senders = Vec::with_capacity(count);
        let mut streams = Vec::with_capacity(count);
        let mut wakes = Vec::with_capacity(count);
        let mut futs = Vec::with_capacity(count);
        for _ in 0..count {
            let (tx, rx) = mpsc::channel();
            senders.push(tx);
            streams.push(Arc::new(SessionEventStream::new(
                Vec::new(),
                rx,
                Arc::new(RuntimeOutputFilter::default()),
            )));
            wakes.push(Arc::new(AtomicUsize::new(0)));
        }
        for stream in &streams {
            futs.push(Box::pin(stream.next_events()));
        }

        // Poll all 32 futures on the single current thread — every one returns Poll::Pending without blocking.
        let poll_start = Instant::now();
        for (fut, wake_counter) in futs.iter_mut().zip(&wakes) {
            let waker = noop_waker(wake_counter.clone());
            let mut cx = Context::from_waker(&waker);
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
        }
        assert!(poll_start.elapsed() < Duration::from_millis(50));

        // 1. Push an event to stream 0 and confirm wake + batch delivery in < 50ms.
        let event_start = Instant::now();
        senders[0].send(delta(1, 1, "hello-async")).unwrap();
        streams[0].notify();
        assert!(wakes[0].load(Ordering::Acquire) >= 1);
        let waker0 = noop_waker(wakes[0].clone());
        let mut cx0 = Context::from_waker(&waker0);
        match futs[0].as_mut().poll(&mut cx0) {
            Poll::Ready(batch) => {
                assert!(!batch.disconnected);
                assert!(matches!(
                    batch.events.as_slice(),
                    [HostSessionEventInfo::TextDelta { text, .. }] if text == "hello-async"
                ));
            }
            Poll::Pending => panic!("expected Ready batch after notify"),
        }
        assert!(event_start.elapsed() < Duration::from_millis(50));

        // 2. cancel_wait() wakes immediately with disconnected: true while preserving receiver until close_stream().
        let cancel_start = Instant::now();
        streams[1].cancel_wait();
        assert!(wakes[1].load(Ordering::Acquire) >= 1);
        assert!(streams[1].subscription.lock().unwrap().receiver.is_some());
        let waker1 = noop_waker(wakes[1].clone());
        let mut cx1 = Context::from_waker(&waker1);
        assert!(matches!(
            futs[1].as_mut().poll(&mut cx1),
            Poll::Ready(SessionEventBatch { disconnected: true, events }) if events.is_empty()
        ));
        assert!(cancel_start.elapsed() < Duration::from_millis(50));

        // 3. close_stream() wakes remaining 30 futures immediately with disconnected: true and clears receiver.
        let close_start = Instant::now();
        for stream in &streams[2..] {
            stream.close_stream();
        }
        for ((fut, wake_counter), stream) in
            futs[2..].iter_mut().zip(&wakes[2..]).zip(&streams[2..])
        {
            assert!(wake_counter.load(Ordering::Acquire) >= 1);
            assert!(stream.subscription.lock().unwrap().receiver.is_none());
            let waker = noop_waker(wake_counter.clone());
            let mut cx = Context::from_waker(&waker);
            assert!(matches!(
                fut.as_mut().poll(&mut cx),
                Poll::Ready(SessionEventBatch { disconnected: true, events }) if events.is_empty()
            ));
        }
        assert!(close_start.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn cancel_wait_only_wakes_current_waiter_and_subsequent_calls_continue_consuming() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::task::{RawWaker, RawWakerVTable};

        fn flag_waker(flag: Arc<AtomicBool>) -> Waker {
            unsafe fn clone(ptr: *const ()) -> RawWaker {
                let arc = unsafe { Arc::from_raw(ptr as *const AtomicBool) };
                let cloned = arc.clone();
                std::mem::forget(arc);
                RawWaker::new(Arc::into_raw(cloned) as *const (), &VTABLE)
            }
            unsafe fn wake(ptr: *const ()) {
                let arc = unsafe { Arc::from_raw(ptr as *const AtomicBool) };
                arc.store(true, Ordering::Release);
            }
            unsafe fn wake_by_ref(ptr: *const ()) {
                let arc = unsafe { &*(ptr as *const AtomicBool) };
                arc.store(true, Ordering::Release);
            }
            unsafe fn drop_waker(ptr: *const ()) {
                unsafe { drop(Arc::from_raw(ptr as *const AtomicBool)) };
            }
            static VTABLE: RawWakerVTable =
                RawWakerVTable::new(clone, wake, wake_by_ref, drop_waker);
            let raw = RawWaker::new(Arc::into_raw(flag) as *const (), &VTABLE);
            unsafe { Waker::from_raw(raw) }
        }

        let (sender, receiver) = mpsc::channel();
        let closed_callback = Arc::new(AtomicBool::new(false));
        let close_flag = closed_callback.clone();
        let stream = Arc::new(SessionEventStream::new_with_closer(
            Vec::new(),
            receiver,
            Arc::new(RuntimeOutputFilter::default()),
            Some(Arc::new(move || {
                close_flag.store(true, Ordering::Release);
            })),
        ));

        // 1. First next_events() is Pending, then woken by cancel_wait().
        let woken1 = Arc::new(AtomicBool::new(false));
        let waker1 = flag_waker(woken1.clone());
        let mut cx1 = Context::from_waker(&waker1);
        let mut fut1 = Box::pin(stream.next_events());
        assert!(matches!(fut1.as_mut().poll(&mut cx1), Poll::Pending));
        stream.cancel_wait();
        assert!(woken1.load(Ordering::Acquire));
        assert!(matches!(
            fut1.as_mut().poll(&mut cx1),
            Poll::Ready(SessionEventBatch {
                disconnected: true,
                events
            }) if events.is_empty()
        ));
        assert!(
            !closed_callback.load(Ordering::Acquire),
            "cancel_wait must not close underlying stream"
        );

        // 2. Subsequent next_events() continues consuming new events normally!
        let woken2 = Arc::new(AtomicBool::new(false));
        let waker2 = flag_waker(woken2.clone());
        let mut cx2 = Context::from_waker(&waker2);
        let mut fut2 = Box::pin(stream.next_events());
        assert!(matches!(fut2.as_mut().poll(&mut cx2), Poll::Pending));
        sender.send(delta(1, 1, "after-cancel-async")).unwrap();
        stream.notify();
        assert!(woken2.load(Ordering::Acquire));
        match fut2.as_mut().poll(&mut cx2) {
            Poll::Ready(batch) => {
                assert!(!batch.disconnected);
                assert!(matches!(
                    batch.events.as_slice(),
                    [HostSessionEventInfo::TextDelta { text, .. }] if text == "after-cancel-async"
                ));
            }
            Poll::Pending => panic!("expected Ready batch on subsequent next_events"),
        }

        // 3. Same for blocking poll_events(): cancel_wait wakes it, then subsequent poll_events still reads!
        let poll_stream = stream.clone();
        let waiter = std::thread::spawn(move || poll_stream.poll_events(5_000));
        std::thread::sleep(Duration::from_millis(20));
        stream.cancel_wait();
        let cancelled = waiter.join().unwrap();
        assert!(cancelled.disconnected);
        sender.send(delta(1, 2, "after-cancel-poll")).unwrap();
        stream.notify();
        let resumed = stream.poll_events(200);
        assert!(!resumed.disconnected);
        assert!(matches!(
            resumed.events.as_slice(),
            [HostSessionEventInfo::TextDelta { text, .. }] if text == "after-cancel-poll"
        ));

        // 4. close_stream() invokes the underlying stream closer and permanently closes.
        stream.close_stream();
        assert!(closed_callback.load(Ordering::Acquire));
        assert!(stream.poll_events(10).disconnected);
    }

    #[test]
    fn exited_session_initial_events_flushes_secret_prefix_without_truncation_or_reordering() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("root")).unwrap();
        std::fs::create_dir_all(root.join("skills")).unwrap();
        let config = anulus_core::Config::parse(
            r#"
[level1]
id = "root"
path = "root"

[engines.example]
program = "/usr/bin/false"
protocol = "acp"
protocol_env = { EXAMPLE_API_TOKEN = "super_secret_token_42" }

[profiles]
general = [{ engine = "example" }]
"#,
            root,
            root,
        )
        .unwrap();
        let host = anulus_core::AnulusHost::new(
            config,
            anulus_core::orchestrator::HostOptions::new(
                "ffi-test",
                std::path::PathBuf::from("/usr/bin/false"),
                root.join("skills"),
            ),
        )
        .unwrap();
        let filter = host.runtime_output_filter();
        // Verify the filter genuinely withholds the prefix "super_sec" while streaming.
        let mut probe = "final output ends with super_sec".to_owned();
        assert_eq!(
            filter.take_text(&mut probe, false),
            "final output ends with "
        );
        assert_eq!(probe, "super_sec");

        let (sender, receiver) = mpsc::channel();
        // Simulate an already-closed/exited session snapshot whose last delta ends with a prefix
        // of a remembered secret ("super_sec").
        drop(sender);
        let stream = SessionEventStream::new(
            vec![delta(1, 1, "final output ends with super_sec")],
            receiver,
            filter,
        );

        // Even if poll_events() is called BEFORE initial_events(), it must NOT steal the flushed
        // trailing prefix out of order.
        let polled = stream.poll_events(0);
        assert!(polled.disconnected);
        assert!(polled.events.is_empty());

        let initial = stream.initial_events();
        let combined: String = initial
            .into_iter()
            .filter_map(|ev| match ev {
                HostSessionEventInfo::TextDelta { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(combined, "final output ends with super_sec");
    }
}
