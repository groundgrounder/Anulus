use anulus_agent::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum Handshake {
    Acp {
        load: bool,
        resume: bool,
        close: bool,
        reject_resume: bool,
    },
    Codex,
    Silent,
}

const ACP: Handshake = Handshake::Acp {
    load: true,
    resume: true,
    close: true,
    reject_resume: false,
};

type SendHook = Box<dyn FnMut(&str, &Value) + Send>;

struct Mock {
    inbound: mpsc::Receiver<TransportEvent>,
    inject: mpsc::Sender<TransportEvent>,
    outbound: mpsc::Sender<Value>,
    polling: Option<mpsc::Sender<()>>,
    opening: Option<(&'static str, Value, Vec<Value>)>,
    fail_cancel_once: bool,
    on_send: Option<SendHook>,
    handshake: Handshake,
    shutdown_timeouts: Arc<Mutex<Option<Timeouts>>>,
}

struct Peer {
    inbound: mpsc::Sender<TransportEvent>,
    outbound: mpsc::Receiver<Value>,
    polling: mpsc::Receiver<()>,
    shutdown_timeouts: Arc<Mutex<Option<Timeouts>>>,
}

fn mock(handshake: Handshake) -> (Mock, Peer) {
    let (inject, inbound) = mpsc::channel();
    let (outbound, output) = mpsc::channel();
    let (polling, polls) = mpsc::channel();
    let shutdown_timeouts = Arc::new(Mutex::new(None));
    (
        Mock {
            inbound,
            inject: inject.clone(),
            outbound,
            polling: Some(polling),
            opening: None,
            fail_cancel_once: false,
            on_send: None,
            handshake,
            shutdown_timeouts: shutdown_timeouts.clone(),
        },
        Peer {
            inbound: inject,
            outbound: output,
            polling: polls,
            shutdown_timeouts,
        },
    )
}

impl Transport for Mock {
    fn send(&mut self, line: Vec<u8>) -> RuntimeResult<()> {
        let frame: Value = serde_json::from_slice(&line).unwrap();
        let method = frame["method"].as_str().unwrap_or_default();
        if matches!(method, "session/cancel" | "turn/interrupt") && self.fail_cancel_once {
            self.fail_cancel_once = false;
            return Err(RuntimeError::new(ErrorCode::QueueFull, "write"));
        }
        let _ = self.outbound.send(frame.clone());
        if let Some(on_send) = self.on_send.as_mut() {
            on_send(method, &frame);
        }
        if self
            .opening
            .as_ref()
            .is_some_and(|(name, _, _)| *name == method)
        {
            let (_, result, frames) = self.opening.take().unwrap();
            for frame in frames {
                self.inject
                    .send(TransportEvent::Bytes(line_bytes(frame)))
                    .unwrap();
            }
            let mut reply = json!({"id":frame["id"],"result":result});
            if matches!(self.handshake, Handshake::Acp { .. }) {
                reply["jsonrpc"] = json!("2.0");
            }
            self.inject
                .send(TransportEvent::Bytes(line_bytes(reply)))
                .unwrap();
            return Ok(());
        }
        let reply = match (self.handshake, method) {
            (
                Handshake::Acp {
                    load,
                    resume,
                    close,
                    ..
                },
                "initialize",
            ) => {
                let mut capabilities = json!({});
                if resume {
                    capabilities["resume"] = json!({});
                }
                if close {
                    capabilities["close"] = json!({});
                }
                Some(json!({"result":{"protocolVersion":1,"agentCapabilities":{
                    "loadSession":load,"sessionCapabilities":capabilities,"mcpCapabilities":{"http":true}
                }}}))
            }
            (Handshake::Acp { .. }, "session/new") => Some(json!({"result":{
                "sessionId":"acp-engine","models":{"currentModelId":"selected-model"}
            }})),
            (
                Handshake::Acp {
                    reject_resume: true,
                    ..
                },
                "session/load" | "session/resume",
            ) => Some(json!({"error":{"code":-32601,"message":"unsupported"}})),
            (Handshake::Acp { .. }, "session/load" | "session/resume") => Some(json!({"result":{
                "configOptions":[{"category":"model","currentValue":"resumed-model","name":"Display name"}]
            }})),
            (Handshake::Acp { .. }, "session/close") => Some(json!({"result":{}})),
            (Handshake::Codex, "initialize") => Some(json!({"result":{"platformFamily":"unix"}})),
            (Handshake::Codex, "thread/start" | "thread/resume") => Some(json!({"result":{
                "thread":{"id":"codex-engine"},"model":"confirmed-model"
            }})),
            _ => None,
        };
        if let Some(mut reply) = reply {
            reply["id"] = frame["id"].clone();
            if matches!(self.handshake, Handshake::Acp { .. }) {
                reply["jsonrpc"] = json!("2.0");
            }
            let _ = self.inject.send(TransportEvent::Bytes(line_bytes(reply)));
        }
        Ok(())
    }

    fn receive(&mut self, timeout: Duration) -> RuntimeResult<Option<TransportEvent>> {
        if let Some(polling) = self.polling.take() {
            let _ = polling.send(());
        }
        match self.inbound.recv_timeout(timeout) {
            Ok(event) => Ok(Some(event)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Some(TransportEvent::Eof)),
        }
    }

    fn shutdown(&mut self, timeouts: &Timeouts) -> RuntimeResult<ExitOutcome> {
        *self.shutdown_timeouts.lock().unwrap() = Some(*timeouts);
        Ok(ExitOutcome {
            code: Some(0),
            group_reaped: true,
            ..ExitOutcome::default()
        })
    }
}

impl Peer {
    fn frame(&self, frame: Value) {
        self.bytes(line_bytes(frame));
    }

    fn bytes(&self, bytes: impl Into<Vec<u8>>) {
        self.inbound
            .send(TransportEvent::Bytes(bytes.into()))
            .unwrap();
    }

    fn call(&self, method: &str) -> Value {
        loop {
            let frame = self.outbound.recv_timeout(WAIT).unwrap();
            if method != "model/list" && frame["method"] == "model/list" {
                continue;
            }
            assert_eq!(frame["method"], method, "{frame}");
            return frame;
        }
    }

    fn init(&self, adapter: Adapter, opening: &str) -> Value {
        let frame = self.call("initialize");
        if adapter == Adapter::Acp {
            assert_eq!(frame["params"]["protocolVersion"], 1);
            assert_eq!(
                frame["params"]["clientCapabilities"],
                json!({
                    "fs":{"readTextFile":false,"writeTextFile":false},
                    "terminal":false,"elicitation":{"form":{}}
                })
            );
            assert_eq!(frame["jsonrpc"], "2.0");
        } else {
            assert_eq!(frame["params"]["capabilities"]["experimentalApi"], true);
            assert!(frame.get("jsonrpc").is_none());
            self.call("initialized");
        }
        self.call(opening)
    }

    fn approval(&self, id: Value, item: &str) {
        self.frame(json!({
            "jsonrpc":"2.0","method":"session/request_permission","id":id,"params":{
                "sessionId":"acp-engine","toolCall":{"toolCallId":item,"title":"Example"},
                "options":[
                    {"optionId":"approve-example","kind":"allow_once","name":"Allow"},
                    {"optionId":"deny-example","kind":"reject_once","name":"Deny"}
                ]
            }
        }));
    }

    fn update(&self, session: &str, update: Value) {
        self.frame(json!({
            "jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":update}
        }));
    }

    fn text(&self, text: &str) {
        self.update(
            "acp-engine",
            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}),
        );
    }

    fn acp_finish(&self, prompt: &Value, reason: &str, usage: Option<Value>) {
        self.frame(
            json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":reason,"usage":usage}}),
        );
    }

    fn codex_ack(&self, prompt: &Value, external: &str) {
        self.frame(
            json!({"id":prompt["id"],"result":{"turn":{"id":external,"status":"inProgress"}}}),
        );
    }

    fn codex_finish(&self, external: &str, status: &str) {
        self.frame(json!({"method":"turn/completed","params":{
            "threadId":"codex-engine","turn":{"id":external,"status":status}
        }}));
    }

    fn close_acp(&self, session: &SessionHandle) {
        session.close().unwrap();
        self.call("session/close");
        assert!(
            matches!(next(session), AgentEvent::Exited(exit) if exit.requested && exit.group_reaped)
        );
        assert!(session.events().recv_timeout(WAIT).is_err());
    }
}

fn line_bytes(value: Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    bytes
}

fn runtime(mocks: impl IntoIterator<Item = Mock>) -> AgentRuntime {
    let mut mocks = mocks.into_iter().collect::<VecDeque<_>>();
    AgentRuntime::with_transport_factory(move |_: &SessionConfig| {
        Ok(Box::new(mocks.pop_front().unwrap()) as Box<dyn Transport>)
    })
}

fn config(adapter: Adapter) -> SessionConfig {
    SessionConfig {
        adapter,
        command: "user-configurable".into(),
        args: vec!["--literal".into()],
        cwd: std::env::temp_dir(),
        env: BTreeMap::new(),
        proxy: ProxyPolicy::Follow,
        home_mode: HomeMode::Native,
        permission_mode: PermissionMode::Interactive,
        access_scope: AccessScope::Write,
        writable_roots: Vec::new(),
        mcp: vec![],
        model: None,
        thought_level: None,
        codex_sandbox: None,
        codex_approval_policy: None,
        codex_extra_config: BTreeMap::new(),
    }
}

fn next(session: &SessionHandle) -> AgentEvent {
    session.events().recv_timeout(WAIT).unwrap()
}

fn started(session: &SessionHandle, text: &str) -> TurnId {
    let turn = session.submit(text.into()).unwrap();
    assert_eq!(next(session), AgentEvent::TurnStarted { turn });
    turn
}

fn ready(session: &SessionHandle) -> (SessionIdentity, Capabilities) {
    let AgentEvent::Ready {
        identity,
        capabilities,
    } = next(session)
    else {
        panic!("expected Ready");
    };
    assert_eq!(session.state(), SessionState::Ready);
    assert_eq!(session.identity(), identity);
    (identity, capabilities)
}

fn acp() -> (SessionHandle, Peer) {
    let (mock, peer) = mock(ACP);
    let session = runtime([mock]).start(config(Adapter::Acp)).unwrap();
    peer.init(Adapter::Acp, "session/new");
    let (identity, caps) = ready(&session);
    assert_eq!(identity.engine_session_id.0, "acp-engine");
    assert!(caps.load_session && caps.close_session && caps.mcp_http && !caps.mcp_sse);
    (session, peer)
}

fn codex() -> (SessionHandle, Peer) {
    let (mock, peer) = mock(Handshake::Codex);
    let session = runtime([mock]).start(config(Adapter::Codex)).unwrap();
    let opening = peer.init(Adapter::Codex, "thread/start");
    assert_eq!(opening["params"]["sandbox"], "workspace-write");
    assert_eq!(opening["params"]["approvalPolicy"], "on-request");
    ready(&session);
    (session, peer)
}

#[test]
fn extra_context_is_a_second_protocol_text_block() {
    for (start, method, field) in [
        (
            acp as fn() -> (SessionHandle, Peer),
            "session/prompt",
            "prompt",
        ),
        (codex, "turn/start", "input"),
    ] {
        let (session, peer) = start();
        session
            .submit(TurnInput {
                text: "Exact user text\n".into(),
                extra_context: Some("Separate host context".into()),
            })
            .unwrap();
        let prompt = peer.call(method);
        let blocks = prompt["params"][field].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "Exact user text\n");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "Separate host context");
    }
}

fn finished(session: &SessionHandle, turn: TurnId, status: TurnStatus) -> Option<TurnUsage> {
    match next(session) {
        AgentEvent::TurnFinished {
            turn: actual,
            status: actual_status,
            usage,
            ..
        } => {
            assert_eq!((actual, actual_status), (turn, status));
            assert_eq!(session.state(), SessionState::Ready);
            usage
        }
        event => panic!("expected terminal event, got {event:?}"),
    }
}

fn approval(session: &SessionHandle, turn: TurnId) -> ApprovalRequest {
    let AgentEvent::ApprovalRequested(request) = next(session) else {
        panic!("expected approval");
    };
    assert_eq!(request.turn, turn);
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    request
}

#[test]
fn split_utf8_bad_json_and_oversize_frames_recover_at_newline() {
    let (session, peer) = acp();
    let turn = started(&session, "hello");
    let prompt = peer.call("session/prompt");
    peer.bytes(b"not json\n");
    peer.frame(json!({"method":"missing ACP version"}));
    peer.bytes(vec![b'x'; 1024 * 1024 + 9]);
    peer.bytes(b"tail\n");
    let mut bytes = line_bytes(json!({
        "jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-engine","update":{
            "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"梨"}
        }}
    }));
    bytes.insert(bytes.len() - 1, b'\r');
    let between_utf8 = bytes.iter().position(|byte| !byte.is_ascii()).unwrap() + 1;
    peer.bytes(&bytes[..between_utf8]);
    peer.bytes(&bytes[between_utf8..]);
    for _ in 0..3 {
        assert!(
            matches!(next(&session), AgentEvent::Error(error) if error.code == ErrorCode::InvalidFrame)
        );
    }
    assert!(matches!(next(&session), AgentEvent::TextDelta { text, .. } if text == "梨"));
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[derive(Clone)]
struct ManualClock {
    base: Instant,
    elapsed: Arc<Mutex<Duration>>,
}

impl ManualClock {
    fn new() -> Self {
        Self {
            base: Instant::now(),
            elapsed: Arc::new(Mutex::new(Duration::ZERO)),
        }
    }
    fn advance(&self) {
        self.advance_by(120);
    }

    fn advance_by(&self, seconds: u64) {
        *self.elapsed.lock().unwrap() += Duration::from_secs(seconds);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        self.base + *self.elapsed.lock().unwrap()
    }
}

#[test]
fn silent_handshake_and_first_turn_frame_expire_by_manual_clock() {
    let (engine, peer) = mock(Handshake::Silent);
    let clock = ManualClock::new();
    let runtime = runtime([engine]).with_clock(clock.clone());
    let join = std::thread::spawn(move || runtime.start(config(Adapter::Acp)));
    peer.call("initialize");
    peer.polling.recv_timeout(WAIT).unwrap();
    clock.advance();
    let error = join.join().unwrap().err().unwrap();
    assert_eq!(
        (error.code, error.stage),
        (ErrorCode::Timeout, "initialize")
    );

    assert_eq!(Timeouts::default().first_response, Duration::from_secs(300));
    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    let session = self::runtime([engine])
        .with_clock(clock.clone())
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let turn = started(&session, "no response");
    peer.call("session/prompt");
    clock.advance_by(299);
    assert!(
        peer.outbound
            .recv_timeout(Duration::from_millis(30))
            .is_err()
    );
    clock.advance_by(1);
    peer.call("session/cancel");
    clock.advance_by(4);
    assert!(
        session
            .events()
            .recv_timeout(Duration::from_millis(30))
            .is_err()
    );
    clock.advance_by(1);
    expect_turn_timeout(&session, turn, "first_response");
    assert!(matches!(next(&session), AgentEvent::Exited(outcome) if !outcome.requested));
}

#[test]
fn cancel_and_interrupt_timestamp_before_transport_send() {
    for adapter in [Adapter::Acp, Adapter::Codex] {
        let codex = adapter == Adapter::Codex;
        let (mut engine, peer) = mock(if codex { Handshake::Codex } else { ACP });
        let clock = ManualClock::new();
        let hook_clock = clock.clone();
        engine.on_send = Some(Box::new(move |method, _| {
            if matches!(method, "session/cancel" | "turn/interrupt") {
                hook_clock.advance_by(4);
            }
        }));
        let session = runtime([engine])
            .with_clock(clock.clone())
            .with_timeouts(Timeouts {
                turn: Some(Duration::from_secs(10)),
                cancel: Duration::from_secs(5),
                ..Timeouts::default()
            })
            .start(config(adapter))
            .unwrap();
        peer.init(adapter, if codex { "thread/start" } else { "session/new" });
        ready(&session);
        let turn = started(&session, "cancel after timeout");
        let prompt = peer.call(if codex {
            "turn/start"
        } else {
            "session/prompt"
        });
        if codex {
            peer.codex_ack(&prompt, "cancel-before-send");
            peer.frame(json!({"id":214,"method":"fixture/ping","params":{}}));
            assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], 214);
        }
        clock.advance_by(10);
        peer.call(if codex {
            "turn/interrupt"
        } else {
            "session/cancel"
        });
        assert!(
            session
                .events()
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );
        clock.advance_by(1);
        expect_turn_timeout(&session, turn, "turn");
        assert!(matches!(next(&session), AgentEvent::Exited(outcome) if !outcome.requested));
    }
}

#[test]
fn acp_rpc_errors_preserve_and_bound_remote_details() {
    let (session, peer) = acp();
    let cases = [
        (
            json!({"code":429,"message":"Quota exhausted","data":{"message":"ignored"}}),
            "Quota exhausted".to_owned(),
        ),
        (
            json!({"code":429,"data":{"message":"Retry later"}}),
            "Retry later".to_owned(),
        ),
        (
            json!({"code":429,"data":"Capacity unavailable"}),
            "Capacity unavailable".to_owned(),
        ),
        (
            json!({"code":429,"message":format!("  quota\r\n\t\u{7}{}", "界".repeat(500))}),
            format!("quota {}", "界".repeat(168)),
        ),
    ];
    for (remote, expected) in cases {
        let turn = started(&session, "Fail");
        let prompt = peer.call("session/prompt");
        peer.frame(json!({"jsonrpc":"2.0","id":prompt["id"],"error":remote}));
        let AgentEvent::Error(error) = next(&session) else {
            panic!("expected ACP error before turn completion");
        };
        assert_eq!(error.protocol_code, Some(429));
        assert_eq!(error.detail.as_deref(), Some(expected.as_str()));
        assert!(expected.len() <= 512);
        assert!(!expected.chars().any(char::is_control));
        assert_eq!(
            error.to_string(),
            format!("ProtocolError (prompt) [429]: {expected}")
        );
        finished(&session, turn, TurnStatus::Failed);
    }
    peer.close_acp(&session);
}

#[test]
fn codex_errors_preserve_notification_and_failed_turn_details() {
    let (session, peer) = codex();
    for (number, remote) in [
        (1, json!({"message":"Usage limit reached"})),
        (2, json!({"codexErrorInfo":"usageLimitExceeded"})),
        (3, json!("Provider unavailable")),
    ] {
        let turn = started(&session, "Fail");
        let prompt = peer.call("turn/start");
        let id = number.to_string();
        peer.codex_ack(&prompt, &id);
        for (params, expected) in [
            (
                json!({"error":{"message":"Retrying after HTTP 429"}}),
                "Retrying after HTTP 429",
            ),
            (
                json!({"message":"Retry budget exhausted"}),
                "Retry budget exhausted",
            ),
        ] {
            let mut params = params;
            params["threadId"] = json!("codex-engine");
            params["turnId"] = json!(id);
            peer.frame(json!({"method":"error","params":params}));
            assert!(matches!(next(&session), AgentEvent::Error(error)
                if error.stage == "codex_notification" && error.detail.as_deref() == Some(expected)));
        }
        peer.frame(json!({"method":"turn/completed","params":{
            "threadId":"codex-engine","turn":{"id":id,"status":"failed","error":remote}
        }}));
        assert!(matches!(next(&session), AgentEvent::TurnFinished {
            turn: actual, status: TurnStatus::Failed, ..
        } if actual == turn));
    }
    session.close().unwrap();
}

#[test]
fn codex_network_failures_are_classified_and_duplicate_errors_are_suppressed() {
    let (session, peer) = codex();
    let turn = started(&session, "Fail");
    let prompt = peer.call("turn/start");
    peer.codex_ack(&prompt, "network-turn");
    peer.frame(json!({"method":"error","params":{
        "threadId":"codex-engine","turnId":"network-turn","willRetry":false,
        "error":{"codex_error_info":{"type":"ResponseStreamDisconnected"},"message":"upstream failed"}
    }}));
    assert!(matches!(next(&session), AgentEvent::Error(error)
        if error.stage == "codex_network" && error.detail.as_deref() == Some("upstream failed")));
    peer.frame(json!({"method":"turn/completed","params":{
        "threadId":"codex-engine","turn":{"id":"network-turn","status":"failed",
        "error":{"message":"failed to connect to provider"}}
    }}));
    assert!(matches!(next(&session), AgentEvent::TurnFinished {
        turn: actual, status: TurnStatus::Failed, ..
    } if actual == turn));
    session.close().unwrap();
}

#[test]
fn codex_failed_turn_reports_its_own_classified_error() {
    let (session, peer) = codex();
    for (id, remote, stage, detail) in [
        (
            "typed-network",
            json!({"codexErrorInfo":{"type":"ResponseStreamDisconnected"},"message":"upstream failed"}),
            "codex_network",
            "upstream failed",
        ),
        (
            "message-network",
            json!({"message":"connection reset"}),
            "codex_network",
            "connection reset",
        ),
        (
            "details-network",
            json!({"additionalDetails":"DNS lookup timed out"}),
            "codex_network",
            "DNS lookup timed out",
        ),
        (
            "details-classification",
            json!({"message":"request failed","additional_details":"proxy unreachable"}),
            "codex_network",
            "request failed",
        ),
        (
            "other",
            json!({"message":"Usage limit reached"}),
            "codex_turn",
            "Usage limit reached",
        ),
    ] {
        let turn = started(&session, "Fail");
        let prompt = peer.call("turn/start");
        peer.codex_ack(&prompt, id);
        peer.frame(json!({"method":"turn/completed","params":{
            "threadId":"codex-engine","turn":{"id":id,"status":"failed","error":remote}
        }}));
        assert!(matches!(next(&session), AgentEvent::Error(error)
            if error.stage == stage && error.detail.as_deref() == Some(detail)));
        finished(&session, turn, TurnStatus::Failed);
    }
    session.close().unwrap();
}

#[test]
fn codex_retry_notice_is_silent_and_refreshes_turn_activity() {
    let (engine, peer) = mock(Handshake::Codex);
    let clock = ManualClock::new();
    let session = runtime([engine])
        .with_clock(clock.clone())
        .with_timeouts(Timeouts {
            turn_idle: Some(Duration::from_secs(10)),
            ..Timeouts::default()
        })
        .start(config(Adapter::Codex))
        .unwrap();
    peer.init(Adapter::Codex, "thread/start");
    ready(&session);
    let turn = started(&session, "retry");
    let prompt = peer.call("turn/start");
    peer.codex_ack(&prompt, "retry-turn");
    clock.advance_by(8);
    peer.frame(json!({"method":"error","params":{
        "threadId":"codex-engine","turnId":"retry-turn","willRetry":true,
        "error":{"message":"connection reset"}
    }}));
    // A round trip for an unsupported request confirms earlier frames were
    // processed without registering additional activity for the turn.
    for id in ["after-retry", "past-original-deadline"] {
        peer.frame(json!({"id":id,"method":"fixture/barrier","params":{}}));
        assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], id);
        assert!(
            session
                .events()
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );
        if id == "after-retry" {
            clock.advance_by(4);
        }
    }
    assert_eq!(session.state(), SessionState::Running);
    peer.codex_finish("retry-turn", "completed");
    finished(&session, turn, TurnStatus::Completed);
    session.close().unwrap();
}

#[test]
fn acp_and_codex_plan_notifications_emit_normalized_entries() {
    let long_text = "界".repeat(1_000);
    for adapter in [Adapter::Acp, Adapter::Codex] {
        let (session, peer) = if adapter == Adapter::Acp {
            acp()
        } else {
            codex()
        };
        let turn = started(&session, "plan");
        let mut expected = vec![
            PlanEntry {
                content: "Read sources".into(),
                status: PlanEntryStatus::InProgress,
            },
            PlanEntry {
                content: "Check tests".into(),
                status: PlanEntryStatus::Completed,
            },
            PlanEntry {
                content: "界".repeat(682),
                status: PlanEntryStatus::Pending,
            },
        ];
        expected.extend((3..64).map(|index| PlanEntry {
            content: format!("Step {index}"),
            status: PlanEntryStatus::Pending,
        }));
        if adapter == Adapter::Acp {
            let mut entries = vec![
                json!({"content":"Read sources","status":"in_progress"}),
                json!({"content":"Check tests","status":"done"}),
                json!({"content":long_text,"status":"pending"}),
            ];
            entries.extend(
                (3..66).map(|index| json!({"content":format!("Step {index}"),"status":"pending"})),
            );
            peer.update(
                "acp-engine",
                json!({"sessionUpdate":"plan","explanation":long_text,"entries":entries}),
            );
        } else {
            let prompt = peer.call("turn/start");
            peer.codex_ack(&prompt, "plan-turn");
            let mut entries = vec![
                json!({"step":"Read sources","status":"inProgress"}),
                json!({"step":"Check tests","status":"completed"}),
                json!({"step":long_text,"status":"pending"}),
            ];
            entries.extend(
                (3..66).map(|index| json!({"step":format!("Step {index}"),"status":"pending"})),
            );
            peer.frame(json!({"method":"turn/plan/updated","params":{"threadId":"codex-engine","turnId":"plan-turn",
                "explanation":long_text,"plan":entries}}));
        }
        assert!(matches!(next(&session), AgentEvent::PlanUpdated {
            turn: actual, explanation: Some(explanation), entries
        } if actual == turn && explanation == "界".repeat(682) && entries == expected));
        if adapter == Adapter::Acp {
            let prompt = peer.call("session/prompt");
            peer.acp_finish(&prompt, "end_turn", None);
        } else {
            peer.codex_finish("plan-turn", "completed");
        }
        finished(&session, turn, TurnStatus::Completed);
        session.close().unwrap();
    }
}

#[test]
fn acp_step_tool_call_emits_plan_without_tool_row() {
    let (session, peer) = acp();
    let turn = started(&session, "steps");
    let prompt = peer.call("session/prompt");
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call","toolCallId":"steps-1","kind":"other",
        "title":"Run update_steps","status":"in_progress","rawInput":{"steps":[
            {"title":"Read sources","status":"done"},
            {"title":"Check tests","status":"InProgress"},
            {"title":"Patch code","status":"pending"},
            {"title":"Skip docs","status":"SKIPPED"},
            {"title":"Verify","status":"failed"}
        ]}}),
    );
    assert!(matches!(next(&session), AgentEvent::PlanUpdated {
        turn: actual, explanation: None, entries
    } if actual == turn && entries == [
        PlanEntry { content: "Read sources".into(), status: PlanEntryStatus::Completed },
        PlanEntry { content: "Check tests".into(), status: PlanEntryStatus::InProgress },
        PlanEntry { content: "Patch code".into(), status: PlanEntryStatus::Pending },
        PlanEntry { content: "Skip docs".into(), status: PlanEntryStatus::Skipped },
        PlanEntry { content: "Verify".into(), status: PlanEntryStatus::Failed },
    ]));
    peer.text("after-steps");
    assert!(matches!(next(&session), AgentEvent::TextDelta { text, .. } if text == "after-steps"));
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn acp_step_tool_updates_are_silent_unless_failed() {
    let (session, peer) = acp();
    let turn = started(&session, "updates");
    let prompt = peer.call("session/prompt");
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call","toolCallId":"steps-1","kind":"other",
        "title":"Run update_steps","status":"in_progress",
        "rawInput":{"steps":[{"title":"Read sources","status":"in_progress"}]}}),
    );
    assert!(
        matches!(next(&session), AgentEvent::PlanUpdated { entries, .. }
        if entries == [PlanEntry { content: "Read sources".into(), status: PlanEntryStatus::InProgress }])
    );
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call_update","toolCallId":"steps-1","kind":"other",
        "title":"Run update_steps","status":"completed"}),
    );
    peer.text("after-completed");
    assert!(
        matches!(next(&session), AgentEvent::TextDelta { text, .. } if text == "after-completed")
    );
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call_update","toolCallId":"steps-1","kind":"other",
        "title":"Run update_steps","status":"failed",
        "content":[{"type":"text","text":"update_steps failed"}]}),
    );
    assert!(matches!(next(&session), AgentEvent::ToolUpdated(update)
        if update.turn == turn && update.title.as_deref() == Some("Run update_steps")
            && update.status.as_deref() == Some("failed")
            && update.content == ["update_steps failed"]));
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn acp_step_tools_and_plan_accept_vendor_fields() {
    let (session, peer) = acp();
    let turn = started(&session, "compat");
    let prompt = peer.call("session/prompt");
    let raw = json!({"todos":[
        {"content":"Read sources","status":"completed"},
        {"content":"Check tests","status":"in_progress"}
    ]});
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call","toolCallId":"todo-1","kind":"other",
        "title":"Run TodoWrite","status":"in_progress","rawInput":raw.to_string()}),
    );
    assert!(matches!(next(&session), AgentEvent::PlanUpdated {
        turn: actual, explanation: None, entries
    } if actual == turn && entries == [
        PlanEntry { content: "Read sources".into(), status: PlanEntryStatus::Completed },
        PlanEntry { content: "Check tests".into(), status: PlanEntryStatus::InProgress },
    ]));
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call","toolCallId":"plan-1","kind":"other",
        "status":"in_progress","rawInput":{"tool":"update_plan","explanation":"Plan ready",
        "plan":[
            {"step":"Read sources","status":"completed"},
            {"step":"Check tests","status":"pending"}
        ]}}),
    );
    assert!(matches!(next(&session), AgentEvent::PlanUpdated {
        turn: actual, explanation: Some(explanation), entries
    } if actual == turn && explanation == "Plan ready" && entries == [
        PlanEntry { content: "Read sources".into(), status: PlanEntryStatus::Completed },
        PlanEntry { content: "Check tests".into(), status: PlanEntryStatus::Pending },
    ]));
    for (key, status, expected) in [
        ("entries", "completed", PlanEntryStatus::Completed),
        ("steps", "pending", PlanEntryStatus::Pending),
        ("plan", "skipped", PlanEntryStatus::Skipped),
    ] {
        let mut update = json!({"sessionUpdate":"plan","explanation":"note"});
        update[key] = json!([{"title":format!("Step {key}"),"status":status}]);
        peer.update("acp-engine", update);
        assert!(matches!(next(&session), AgentEvent::PlanUpdated {
            turn: actual, explanation: Some(explanation), entries
        } if actual == turn && explanation == "note" && entries == [
            PlanEntry { content: format!("Step {key}"), status: expected }
        ]));
    }
    peer.text("after-plan");
    assert!(matches!(next(&session), AgentEvent::TextDelta { text, .. } if text == "after-plan"));
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn acp_empty_steps_clear_plan() {
    let (session, peer) = acp();
    let turn = started(&session, "clear");
    let prompt = peer.call("session/prompt");
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call","toolCallId":"steps-1","kind":"other",
        "title":"update_steps","status":"in_progress",
        "rawInput":{"steps":[{"title":"Read sources","status":"in_progress"}]}}),
    );
    assert!(
        matches!(next(&session), AgentEvent::PlanUpdated { entries, .. }
        if entries == [PlanEntry { content: "Read sources".into(), status: PlanEntryStatus::InProgress }])
    );
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call_update","toolCallId":"steps-1","kind":"other",
        "title":"Run update_steps","status":"completed","rawInput":{"steps":[]}}),
    );
    assert!(matches!(next(&session), AgentEvent::PlanUpdated {
        turn: actual, explanation: None, entries
    } if actual == turn && entries.is_empty()));
    peer.text("cleared");
    assert!(matches!(next(&session), AgentEvent::TextDelta { text, .. } if text == "cleared"));
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn built_in_subagent_metadata_is_emitted_and_anulus_tools_are_excluded() {
    let (session, peer) = acp();
    let turn = started(&session, "spawn");
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"tool_call","toolCallId":"subagent-1",
        "kind":"other","title":"Run invoke_subagent","status":"completed",
        "rawInput":{"Role":"reviewer","TypeName":"RustReview","Prompt":"Review the runtime"},
        "rawOutput":{"conversationId":"agent-42","text":"Review complete"}}),
    );
    assert!(matches!(next(&session), AgentEvent::ToolUpdated(update)
        if update.turn == turn && update.title.as_deref() == Some("Subagent · reviewer")
            && update.content == ["Review complete"]
            && update.subagent == Some(SubagentInfo { action:"run".into(), role:Some("reviewer".into()),
                agent_type:Some("RustReview".into()), agent_id:Some("agent-42".into()),
                prompt:Some("Review the runtime".into()), agent_status:Some("completed".into()) })));
    for tool in ["anulus_dispatch", "anulus_handoff"] {
        peer.update(
            "acp-engine",
            json!({"sessionUpdate":"tool_call","toolCallId":tool,
            "kind":"subagent","title":tool,"rawInput":{"role":"L3","prompt":"ignored"}}),
        );
        assert!(matches!(next(&session), AgentEvent::ToolUpdated(update)
            if update.title.as_deref() == Some(tool) && update.subagent.is_none()));
    }
    let prompt = peer.call("session/prompt");
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);

    let (codex, peer) = codex();
    let turn = started(&codex, "spawn");
    let prompt = peer.call("turn/start");
    peer.codex_ack(&prompt, "subagent-turn");
    peer.frame(json!({"method":"item/started","params":{"threadId":"codex-engine","turnId":"subagent-turn",
        "item":{"id":"collab-1","type":"collabAgentToolCall","tool":"spawnAgent","status":"inProgress",
            "prompt":"Inspect errors","receiverThreadIds":["thread-42"],
            "agentsStates":{"thread-42":{"status":"running","message":"Reading files"}}}}}));
    assert!(matches!(next(&codex), AgentEvent::ToolUpdated(update)
        if update.title.as_deref() == Some("Subagent spawn · Inspect errors")
            && update.subagent.as_ref().is_some_and(|info| info.action == "spawn"
            && info.agent_id.as_deref() == Some("thread-42")
            && info.prompt.as_deref() == Some("Inspect errors"))
            && update.content.iter().any(|text| text.contains("Reading files"))));
    peer.codex_finish("subagent-turn", "completed");
    finished(&codex, turn, TurnStatus::Completed);
    codex.close().unwrap();
}

#[test]
fn control_rpc_wait_services_cancel_and_permission_changes_then_defers_commands_in_order() {
    let (mut engine, peer) = mock(ACP);
    let choice = json!({"id":"model","category":"model","currentValue":"one","options":[
        {"name":"One","value":"one"},{"name":"Two","value":"two"}
    ]});
    engine.opening = Some((
        "session/new",
        json!({"sessionId":"acp-engine","configOptions":[choice]}),
        vec![],
    ));
    let session = runtime([engine]).start(config(Adapter::Acp)).unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| session.set_model("two"));
        let control = peer.call("session/set_config_option");
        let (submitted, turn_result) = mpsc::channel();
        let session_ref = &session;
        let submitting = scope.spawn(move || {
            submitted
                .send(session_ref.submit("deferred prompt".into()))
                .unwrap()
        });
        session
            .set_permission_mode(PermissionMode::AutoApprove)
            .unwrap();
        assert_eq!(
            session.cancel(TurnId(1)).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        let updated = json!({"id":"model","category":"model","currentValue":"two","options":[
            {"name":"One","value":"one"},{"name":"Two","value":"two"}
        ]});
        peer.frame(
            json!({"jsonrpc":"2.0","id":control["id"],"result":{"configOptions":[updated]}}),
        );
        worker.join().unwrap().unwrap();
        submitting.join().unwrap();
        let turn = turn_result.recv_timeout(WAIT).unwrap().unwrap();
        while next(&session) != (AgentEvent::TurnStarted { turn }) {}
        let prompt = peer.call("session/prompt");
        peer.acp_finish(&prompt, "end_turn", None);
        assert!(matches!(
            next(&session),
            AgentEvent::TurnFinished {
                status: TurnStatus::Completed,
                ..
            }
        ));
        session
            .set_permission_mode(PermissionMode::Interactive)
            .unwrap();
    });
    session.close().unwrap();
}

#[test]
fn running_session_close_uses_normal_transport_reaping_grace() {
    let (session, peer) = acp();
    let turn = started(&session, "close while running");
    peer.call("session/prompt");
    assert_eq!(session.state(), SessionState::Running);
    session.close().unwrap();
    peer.call("session/close");
    assert!(matches!(next(&session), AgentEvent::TurnFinished {
        turn: actual, status: TurnStatus::Cancelled, ..
    } if actual == turn));
    assert!(matches!(next(&session), AgentEvent::Exited(exit) if exit.requested));
    let timeouts = peer.shutdown_timeouts.lock().unwrap().unwrap();
    assert_eq!(timeouts.exit_grace, Duration::from_millis(300));
    assert_eq!(timeouts.term_grace, Duration::from_millis(500));
}

#[test]
fn startup_close_uses_short_transport_reaping_grace() {
    let (engine, peer) = mock(Handshake::Silent);
    let session = runtime([engine])
        .start_background(config(Adapter::Acp), None)
        .unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["method"],
        "initialize"
    );
    session.close_request()();
    loop {
        if matches!(next(&session), AgentEvent::Exited(exit) if exit.requested) {
            break;
        }
    }
    let timeouts = peer.shutdown_timeouts.lock().unwrap().unwrap();
    assert_eq!(timeouts.exit_grace, Duration::from_millis(20));
    assert_eq!(timeouts.term_grace, Duration::from_millis(60));
}

#[test]
fn cancellation_then_auto_approve_does_not_expire_or_reject_pending_approval_twice() {
    let (session, peer) = acp();
    let turn = started(&session, "cancel approval");
    let prompt = peer.call("session/prompt");
    peer.approval(json!("cancel-pending"), "tool");
    let request = approval(&session, turn);
    session.cancel(turn).unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"]["outcome"]["outcome"],
        "cancelled"
    );
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["method"],
        "session/cancel"
    );
    assert!(matches!(next(&session), AgentEvent::ApprovalResolved {
        id, disposition: ApprovalDisposition::Cancelled
    } if id == request.id));
    session
        .set_permission_mode(PermissionMode::AutoApprove)
        .unwrap();
    assert!(peer.outbound.try_recv().is_err());
    peer.acp_finish(&prompt, "cancelled", None);
    assert!(matches!(next(&session), AgentEvent::TurnFinished {
        turn: actual, status: TurnStatus::Cancelled, ..
    } if actual == turn));
    peer.close_acp(&session);
}

fn timed_acp() -> (SessionHandle, Peer, ManualClock, TurnId) {
    let (mock, peer) = mock(ACP);
    let clock = ManualClock::new();
    let session = runtime([mock])
        .with_clock(clock.clone())
        .with_timeouts(Timeouts {
            turn_idle: Some(Duration::from_secs(10)),
            turn: Some(Duration::from_secs(40)),
            approval: Some(Duration::from_secs(25)),
            ..Timeouts::default()
        })
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let turn = started(&session, "Timed");
    (session, peer, clock, turn)
}

fn expect_turn_timeout(session: &SessionHandle, turn: TurnId, stage: &str) {
    assert!(matches!(next(session), AgentEvent::Error(error)
        if error.code == ErrorCode::Timeout && error.stage == stage));
    assert!(matches!(next(session), AgentEvent::TurnFinished {
        turn: actual, status: TurnStatus::Failed, ..
    } if actual == turn));
}

fn activity(session: &SessionHandle, peer: &Peer) {
    peer.text("progress");
    assert!(matches!(next(session), AgentEvent::TextDelta { text, .. } if text == "progress"));
}

#[test]
fn active_output_can_continue_past_the_idle_timeout() {
    let (session, peer, clock, turn) = timed_acp();
    let prompt = peer.call("session/prompt");
    for _ in 0..3 {
        clock.advance_by(8);
        activity(&session, &peer);
    }
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn default_active_turn_continues_past_an_hour() {
    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    assert_eq!(Timeouts::default().turn, None);
    assert_eq!(Timeouts::default().turn_idle, None);
    assert_eq!(Timeouts::default().first_response, Duration::from_secs(300));
    let session = runtime([engine])
        .with_clock(clock.clone())
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let turn = started(&session, "Keep working");
    let prompt = peer.call("session/prompt");
    activity(&session, &peer);
    for _ in 0..8 {
        clock.advance_by(500);
        activity(&session, &peer);
    }
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn default_turn_idle_allows_long_silence_after_first_response_while_keeping_first_response() {
    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    assert_eq!(Timeouts::default().turn_idle, None);
    assert_eq!(Timeouts::default().first_response, Duration::from_secs(300));
    let session = runtime([engine])
        .with_clock(clock.clone())
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);

    // Cold-start silence still hits first_response.
    let first = started(&session, "cold start");
    let first_prompt = peer.call("session/prompt");
    clock.advance_by(300);
    peer.call("session/cancel");
    clock.advance_by(1);
    peer.acp_finish(&first_prompt, "cancelled", None);
    expect_turn_timeout(&session, first, "first_response");
    assert_eq!(session.state(), SessionState::Ready);

    // Once the first response arrives, default turn_idle (None) never times out on silence.
    let second = started(&session, "background wait");
    let second_prompt = peer.call("session/prompt");
    activity(&session, &peer);
    clock.advance_by(4000);
    peer.frame(
        json!({"jsonrpc":"2.0","id":"after-silence","method":"fixture/barrier","params":{}}),
    );
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["id"],
        "after-silence"
    );
    assert!(
        session
            .events()
            .recv_timeout(Duration::from_millis(30))
            .is_err()
    );
    peer.acp_finish(&second_prompt, "end_turn", None);
    finished(&session, second, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn explicit_turn_idle_pauses_during_active_acp_tool_and_resumes_after_terminal() {
    for (initial_status, terminal_status) in
        [(Some("in_progress"), "completed"), (None, "COMPLETED")]
    {
        let (engine, peer) = mock(ACP);
        let clock = ManualClock::new();
        let session = runtime([engine])
            .with_clock(clock.clone())
            .with_timeouts(Timeouts {
                turn_idle: Some(Duration::from_secs(10)),
                turn: None,
                ..Timeouts::default()
            })
            .start(config(Adapter::Acp))
            .unwrap();
        peer.init(Adapter::Acp, "session/new");
        ready(&session);
        let turn = started(&session, "long tool");
        let prompt = peer.call("session/prompt");

        let mut call = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-1",
            "title": "Run slow command",
            "kind": "execute"
        });
        if let Some(status) = initial_status {
            call["status"] = json!(status);
        }
        peer.update("acp-engine", call);
        assert!(matches!(next(&session), AgentEvent::ToolUpdated(_)));

        clock.advance_by(35);
        peer.frame(
            json!({"jsonrpc":"2.0","id":"during-tool","method":"fixture/barrier","params":{}}),
        );
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap()["id"],
            "during-tool"
        );
        assert!(
            session
                .events()
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );

        peer.update(
            "acp-engine",
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tool-1",
                "status": terminal_status
            }),
        );
        assert!(matches!(next(&session), AgentEvent::ToolUpdated(_)));

        clock.advance_by(9);
        peer.frame(
            json!({"jsonrpc":"2.0","id":"after-tool-9s","method":"fixture/barrier","params":{}}),
        );
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap()["id"],
            "after-tool-9s"
        );
        assert!(
            session
                .events()
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );

        clock.advance_by(1);
        peer.call("session/cancel");
        clock.advance_by(1);
        peer.acp_finish(&prompt, "cancelled", None);
        expect_turn_timeout(&session, turn, "turn_idle");
        assert_eq!(session.state(), SessionState::Ready);
        peer.close_acp(&session);
    }
}

#[test]
fn explicit_turn_idle_pauses_during_active_codex_tool_and_resumes_after_terminal() {
    let cases = [
        (
            json!({"id":"cmd-1","type":"commandExecution","command":"sleep 35","status":"inProgress"}),
            json!({"id":"cmd-1","type":"commandExecution","command":"sleep 35","status":"completed"}),
        ),
        (
            json!({"id":"search-1","type":"webSearch","query":"anulus"}),
            json!({"id":"search-1","type":"webSearch","query":"anulus"}),
        ),
    ];
    for (started_item, completed_item) in cases {
        let (engine, peer) = mock(Handshake::Codex);
        let clock = ManualClock::new();
        let session = runtime([engine])
            .with_clock(clock.clone())
            .with_timeouts(Timeouts {
                turn_idle: Some(Duration::from_secs(10)),
                turn: None,
                ..Timeouts::default()
            })
            .start(config(Adapter::Codex))
            .unwrap();
        peer.init(Adapter::Codex, "thread/start");
        ready(&session);
        let turn = started(&session, "codex tool");
        let prompt = peer.call("turn/start");
        peer.codex_ack(&prompt, "codex-turn");

        peer.frame(json!({"method":"item/started","params":{
            "threadId":"codex-engine","turnId":"codex-turn","item":started_item
        }}));
        assert!(matches!(next(&session), AgentEvent::ToolUpdated(_)));

        clock.advance_by(35);
        peer.frame(json!({"id":"during-codex-tool","method":"fixture/barrier","params":{}}));
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap()["id"],
            "during-codex-tool"
        );
        assert!(
            session
                .events()
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );

        peer.frame(json!({"method":"item/completed","params":{
            "threadId":"codex-engine","turnId":"codex-turn","item":completed_item
        }}));
        assert!(matches!(next(&session), AgentEvent::ToolUpdated(_)));

        clock.advance_by(9);
        peer.frame(json!({"id":"after-codex-tool-9s","method":"fixture/barrier","params":{}}));
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap()["id"],
            "after-codex-tool-9s"
        );
        assert!(
            session
                .events()
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );

        clock.advance_by(1);
        assert_eq!(
            peer.call("turn/interrupt")["params"]["turnId"],
            "codex-turn"
        );
        peer.codex_finish("codex-turn", "interrupted");
        expect_turn_timeout(&session, turn, "turn_idle");
        assert_eq!(session.state(), SessionState::Ready);
        session.close().unwrap();
    }
}

#[test]
fn silent_turn_expires_at_the_idle_limit() {
    let (session, peer, clock, turn) = timed_acp();
    let prompt = peer.call("session/prompt");
    activity(&session, &peer);
    clock.advance_by(10);
    peer.call("session/cancel");
    clock.advance_by(1);
    peer.acp_finish(&prompt, "cancelled", None);
    expect_turn_timeout(&session, turn, "turn_idle");
    assert_eq!(session.state(), SessionState::Ready);
    peer.close_acp(&session);
}

#[test]
fn active_turn_is_still_bounded_by_the_total_limit() {
    let (session, peer, clock, turn) = timed_acp();
    peer.call("session/prompt");
    for _ in 0..4 {
        clock.advance_by(8);
        activity(&session, &peer);
    }
    clock.advance_by(8);
    peer.call("session/cancel");
    clock.advance_by(1);
    assert!(
        session
            .events()
            .recv_timeout(Duration::from_millis(30))
            .is_err()
    );
    clock.advance_by(10);
    expect_turn_timeout(&session, turn, "turn");
    assert!(matches!(next(&session), AgentEvent::Exited(outcome) if !outcome.requested));
}

#[test]
fn timeout_cancel_preserves_the_deadline_stage_on_cancel_send_failure() {
    let (mut engine, peer) = mock(ACP);
    engine.fail_cancel_once = true;
    let clock = ManualClock::new();
    let session = runtime([engine])
        .with_clock(clock.clone())
        .with_timeouts(Timeouts {
            turn_idle: Some(Duration::from_secs(10)),
            ..Timeouts::default()
        })
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let turn = started(&session, "timeout with failed cancellation");
    peer.call("session/prompt");
    activity(&session, &peer);
    clock.advance_by(10);
    expect_turn_timeout(&session, turn, "turn_idle");
    assert!(matches!(next(&session), AgentEvent::Exited(outcome) if !outcome.requested));
}

#[test]
fn codex_timeout_grace_starts_before_the_turn_id_is_available() {
    let (engine, peer) = mock(Handshake::Codex);
    let clock = ManualClock::new();
    let session = runtime([engine])
        .with_clock(clock.clone())
        .with_timeouts(Timeouts {
            turn: Some(Duration::from_secs(10)),
            cancel: Duration::from_secs(5),
            ..Timeouts::default()
        })
        .start(config(Adapter::Codex))
        .unwrap();
    peer.init(Adapter::Codex, "thread/start");
    ready(&session);
    let turn = started(&session, "wait for delayed turn identity");
    let prompt = peer.call("turn/start");
    clock.advance_by(10);
    let deadline = Instant::now() + WAIT;
    while session.state() != SessionState::Cancelling {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    clock.advance_by(4);
    peer.codex_ack(&prompt, "delayed-turn");
    assert_eq!(
        peer.call("turn/interrupt")["params"]["turnId"],
        "delayed-turn"
    );
    clock.advance_by(1);
    expect_turn_timeout(&session, turn, "turn");
    assert!(matches!(next(&session), AgentEvent::Exited(outcome) if !outcome.requested));
}

#[test]
fn acp_first_response_timeout_cancels_gracefully_and_keeps_session_ready() {
    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    assert_eq!(Timeouts::default().first_response, Duration::from_secs(300));
    let session = runtime([engine])
        .with_clock(clock.clone())
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let first = started(&session, "slow cold start");
    let first_prompt = peer.call("session/prompt");
    clock.advance_by(300);
    peer.call("session/cancel");
    clock.advance_by(1);
    peer.acp_finish(&first_prompt, "cancelled", None);
    expect_turn_timeout(&session, first, "first_response");
    assert_eq!(session.state(), SessionState::Ready);

    let second = started(&session, "follow up on same session");
    let second_prompt = peer.call("session/prompt");
    activity(&session, &peer);
    peer.acp_finish(&second_prompt, "end_turn", None);
    finished(&session, second, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn codex_first_response_timeout_grace_starts_before_turn_id() {
    let (engine, peer) = mock(Handshake::Codex);
    let clock = ManualClock::new();
    let session = runtime([engine])
        .with_clock(clock.clone())
        .with_timeouts(Timeouts {
            first_response: Duration::from_secs(10),
            cancel: Duration::from_secs(5),
            ..Timeouts::default()
        })
        .start(config(Adapter::Codex))
        .unwrap();
    peer.init(Adapter::Codex, "thread/start");
    ready(&session);
    let turn = started(&session, "wait for delayed first response");
    let prompt = peer.call("turn/start");
    clock.advance_by(10);
    let deadline = Instant::now() + WAIT;
    while session.state() != SessionState::Cancelling {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    clock.advance_by(4);
    peer.codex_ack(&prompt, "delayed-first");
    assert_eq!(
        peer.call("turn/interrupt")["params"]["turnId"],
        "delayed-first"
    );
    clock.advance_by(1);
    expect_turn_timeout(&session, turn, "first_response");
    assert!(matches!(next(&session), AgentEvent::Exited(outcome) if !outcome.requested));
}

#[test]
fn pending_approval_uses_its_own_deadline_and_resets_idle() {
    let (session, peer, clock, turn) = timed_acp();
    peer.call("session/prompt");
    peer.approval(json!("approval"), "command");
    let request = approval(&session, turn);
    clock.advance_by(15);
    assert!(
        session
            .events()
            .recv_timeout(Duration::from_millis(30))
            .is_err()
    );
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    clock.advance_by(10);
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"]["outcome"]["optionId"],
        "deny-example"
    );
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: request.id,
            disposition: ApprovalDisposition::Expired
        }
    );
    clock.advance_by(10);
    peer.call("session/cancel");
    peer.inbound.send(TransportEvent::Eof).unwrap();
    expect_turn_timeout(&session, turn, "turn_idle");
    assert!(matches!(next(&session), AgentEvent::Exited(outcome) if !outcome.requested));
}

#[test]
fn adjacent_text_chunks_reassemble_mermaid_and_keep_thoughts_separate() {
    let (session, peer) = acp();
    let turn = started(&session, "draw");
    let prompt = peer.call("session/prompt");
    for text in ["before\n`", "``mer", "maid\ngraph TD\n", "A-->B\n", "```\n"] {
        peer.text(text);
    }
    peer.update(
        "acp-engine",
        json!({
            "sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"separate"}
        }),
    );
    peer.acp_finish(&prompt, "end_turn", None);
    let mut body = String::new();
    let mut item = None;
    loop {
        match next(&session) {
            AgentEvent::TextDelta {
                turn: actual,
                text,
                item: current,
            } => {
                assert_eq!(actual, turn);
                assert_eq!(*item.get_or_insert(current), current);
                body.push_str(&text);
            }
            AgentEvent::ThoughtDelta {
                text,
                item: thought,
                ..
            } => {
                assert_eq!(text, "separate");
                assert_ne!(Some(thought), item);
            }
            AgentEvent::TurnFinished { turn: actual, .. } => {
                assert_eq!(actual, turn);
                break;
            }
            event => panic!("unexpected {event:?}"),
        }
    }
    assert_eq!(body, "before\n```mermaid\ngraph TD\nA-->B\n```\n");
    peer.close_acp(&session);
}

#[test]
fn acp_native_approval_round_trips_original_id_and_rejects_duplicate_decision() {
    let (session, peer) = acp();
    let turn = started(&session, "approve");
    let prompt = peer.call("session/prompt");
    peer.approval(json!("engine-approval"), "tool-1");
    let request = approval(&session, turn);
    session
        .decide(request.id, ApprovalDecision::AllowOnce)
        .unwrap();
    let result = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(
        result,
        json!({"jsonrpc":"2.0","id":"engine-approval","result":{
            "outcome":{"outcome":"selected","optionId":"approve-example"}
        }})
    );
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: request.id,
            disposition: ApprovalDisposition::Allowed
        }
    );
    assert_eq!(
        session
            .decide(request.id, ApprovalDecision::Deny)
            .unwrap_err()
            .code,
        ErrorCode::ApprovalExpired
    );
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn cancel_rejects_waiting_approval_before_notifying_engine() {
    let (session, peer) = acp();
    let turn = started(&session, "cancel permission");
    let prompt = peer.call("session/prompt");
    peer.approval(json!(51), "tool-1");
    let request = approval(&session, turn);
    session.cancel(turn).unwrap();
    let denial = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(denial["id"], 51);
    assert_eq!(denial["result"], json!({"outcome":{"outcome":"cancelled"}}));
    assert_eq!(
        peer.call("session/cancel")["params"]["sessionId"],
        "acp-engine"
    );
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: request.id,
            disposition: ApprovalDisposition::Cancelled
        }
    );
    assert_eq!(
        session
            .decide(request.id, ApprovalDecision::AllowOnce)
            .unwrap_err()
            .code,
        ErrorCode::ApprovalExpired
    );
    peer.acp_finish(&prompt, "cancelled", None);
    assert_eq!(finished(&session, turn, TurnStatus::Cancelled), None);
    peer.close_acp(&session);
}

#[test]
fn a_cancelled_acp_turn_can_be_followed_by_a_new_prompt() {
    let (session, peer) = acp();
    let turn = started(&session, "first");
    let prompt = peer.call("session/prompt");
    assert_eq!(
        session.submit("busy".into()).unwrap_err().code,
        ErrorCode::TurnBusy
    );
    session.cancel(turn).unwrap();
    peer.call("session/cancel");
    peer.acp_finish(&prompt, "cancelled", None);
    finished(&session, turn, TurnStatus::Cancelled);
    let next_turn = started(&session, "next");
    let next_prompt = peer.call("session/prompt");
    peer.acp_finish(&prompt, "cancelled", None);
    peer.text("new turn");
    assert!(
        matches!(next(&session), AgentEvent::TextDelta { turn, text, .. } if turn == next_turn && text == "new turn")
    );
    peer.acp_finish(&next_prompt, "end_turn", None);
    finished(&session, next_turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn cold_resume_returns_same_session_and_can_prompt_from_new_process() {
    let (first, first_peer) = mock(ACP);
    let (second, second_peer) = mock(ACP);
    let runtime = runtime([first, second]);
    let cfg = config(Adapter::Acp);
    let session = runtime.start(cfg.clone()).unwrap();
    first_peer.init(Adapter::Acp, "session/new");
    let (identity, _) = ready(&session);
    first_peer.close_acp(&session);
    let resumed = runtime
        .resume(cfg, identity.engine_session_id.clone())
        .unwrap();
    let opening = second_peer.init(Adapter::Acp, "session/load");
    assert_eq!(opening["params"]["sessionId"], identity.engine_session_id.0);
    let (new_identity, _) = ready(&resumed);
    assert_eq!(new_identity.engine_session_id, identity.engine_session_id);
    assert_eq!(
        new_identity.model.session_confirmed,
        Some(ModelId("resumed-model".into()))
    );
    let turn = started(&resumed, "continue");
    let prompt = second_peer.call("session/prompt");
    second_peer.acp_finish(&prompt, "end_turn", None);
    finished(&resumed, turn, TurnStatus::Completed);
    second_peer.close_acp(&resumed);
}

#[test]
fn absent_resume_capability_and_unsupported_rpc_return_resume_unavailable() {
    for resume in [false, true] {
        let (engine, peer) = mock(Handshake::Acp {
            load: false,
            resume,
            close: false,
            reject_resume: true,
        });
        let error = runtime([engine])
            .resume(config(Adapter::Acp), EngineSessionId("acp-engine".into()))
            .err()
            .unwrap();
        assert_eq!(error.code, ErrorCode::ResumeUnavailable);
        peer.call("initialize");
        if resume {
            assert_eq!(error.protocol_code, Some(-32601));
            peer.call("session/resume");
        } else {
            assert!(peer.outbound.try_recv().is_err());
        }
    }
}

#[test]
fn mcp_parameters_and_read_only_structured_results_use_both_wire_shapes() {
    for adapter in [Adapter::Acp, Adapter::Codex] {
        let (engine, peer) = mock(if adapter == Adapter::Acp {
            ACP
        } else {
            Handshake::Codex
        });
        let mut cfg = config(adapter);
        cfg.mcp = vec![McpServer::Stdio {
            name: "example".into(),
            command: "synthetic-mcp".into(),
            args: vec!["--stdio".into()],
            env: BTreeMap::from([("SAMPLE".into(), "value".into())]),
            auto_approve: false,
        }];
        if adapter == Adapter::Codex {
            cfg.access_scope = AccessScope::ReadOnly;
            cfg.permission_mode = PermissionMode::AutoApprove;
        }
        let session = runtime([engine]).start(cfg).unwrap();
        let opening = peer.init(
            adapter,
            if adapter == Adapter::Acp {
                "session/new"
            } else {
                "thread/start"
            },
        );
        ready(&session);
        let turn = started(&session, "search");
        let result = json!({"matches":["example"],"count":1});
        if adapter == Adapter::Acp {
            assert_eq!(
                opening["params"]["mcpServers"][0],
                json!({
                    "name":"example","command":"synthetic-mcp","args":["--stdio"],
                    "env":[{"name":"SAMPLE","value":"value"}]
                })
            );
            let prompt = peer.call("session/prompt");
            peer.update("acp-engine", json!({
                "sessionUpdate":"tool_call","toolCallId":"tool-1","kind":"read","title":"Lookup","status":"pending"
            }));
            peer.update("acp-engine", json!({
                "sessionUpdate":"tool_call_update","toolCallId":"tool-1","status":"completed",
                "rawOutput":{"details":{"toolCommands":[{"inner":{"structuredContent":result}}]}}
            }));
            let AgentEvent::ToolUpdated(begin) = next(&session) else {
                panic!()
            };
            let AgentEvent::ToolUpdated(end) = next(&session) else {
                panic!()
            };
            assert_eq!(begin.item, end.item);
            assert_eq!(end.kind.as_deref(), Some("read"));
            assert_eq!(end.title.as_deref(), Some("Lookup"));
            assert_eq!(
                end.structured_content,
                [StructuredContent(result.to_string())]
            );
            peer.acp_finish(&prompt, "end_turn", None);
            finished(&session, turn, TurnStatus::Completed);
            peer.close_acp(&session);
        } else {
            assert_eq!(opening["params"]["sandbox"], "read-only");
            assert_eq!(opening["params"]["approvalPolicy"], "never");
            assert_eq!(
                opening["params"]["config"]["mcp_servers"]["example"]["env"]["SAMPLE"],
                "value"
            );
            let prompt = peer.call("turn/start");
            peer.codex_ack(&prompt, "tool-turn");
            peer.frame(json!({
                "method":"item/completed","params":{"threadId":"codex-engine","turnId":"tool-turn",
                "item":{"type":"mcpToolCall","id":"call","tool":"search","status":"completed",
                "result":{"structuredContent":result}}}
            }));
            assert!(matches!(next(&session), AgentEvent::ToolUpdated(update)
                if update.turn == turn && update.structured_content == [StructuredContent(result.to_string())]));
            peer.codex_finish("tool-turn", "completed");
            finished(&session, turn, TurnStatus::Completed);
        }
    }
}

#[test]
fn missing_usage_and_turn_model_stay_missing_even_with_a_confirmed_session_model() {
    let (session, peer) = acp();
    let turn = started(&session, "plain");
    let prompt = peer.call("session/prompt");
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"usage_update","used":123,"size":1000}),
    );
    peer.acp_finish(&prompt, "end_turn", None);
    assert_eq!(finished(&session, turn, TurnStatus::Completed), None);
    assert_eq!(
        session.identity().model.session_confirmed,
        Some(ModelId("selected-model".into()))
    );
    assert_eq!(session.identity().model.turn_confirmed, None);
    peer.close_acp(&session);
}

#[test]
fn codex_usage_keeps_last_and_total_as_separate_snapshots_per_turn() {
    let (session, peer) = codex();
    for (index, external) in ["engine-turn-1", "engine-turn-2"].into_iter().enumerate() {
        let turn = started(&session, "count");
        let prompt = peer.call("turn/start");
        peer.codex_ack(&prompt, external);
        let usage = |id: &str, input, output, total| {
            json!({
                "method":"thread/tokenUsage/updated","params":{"threadId":"codex-engine","turnId":id,
                    "tokenUsage":{
                        "last":{"inputTokens":input,"outputTokens":output,"cachedInputTokens":0,
                            "cacheWriteInputTokens":2,"reasoningOutputTokens":1,"totalTokens":total},
                        "total":{"totalTokens":total as u64 + 200 * index as u64}
                    }}
            })
        };
        if index == 1 {
            peer.frame(usage("engine-turn-1", 999, 999, 999));
        }
        let frame = usage(external, 8, 2, 10);
        peer.frame(frame.clone());
        peer.frame(frame);
        peer.frame(usage(external, 14, 3, 17));
        for (scope, total) in [
            (UsageScope::Turn, 10),
            (UsageScope::Session, 10 + 200 * index as u64),
            (UsageScope::Turn, 17),
            (UsageScope::Session, 17 + 200 * index as u64),
        ] {
            assert!(
                matches!(next(&session), AgentEvent::UsageUpdated { turn:Some(actual),usage }
                if actual == turn && usage.scope == scope && usage.total == Some(total))
            );
        }
        peer.codex_finish(external, "completed");
        let usage = finished(&session, turn, TurnStatus::Completed).unwrap();
        assert_eq!(
            (usage.input, usage.output, usage.total),
            (Some(14), Some(3), Some(17))
        );
        assert_eq!(
            (usage.cache_read, usage.cache_write, usage.reasoning),
            (Some(0), Some(2), Some(1))
        );
    }
}

#[test]
fn codex_usage_excludes_cached_tokens_from_input() {
    let (session, peer) = codex();
    for (index, input, cached, expected) in [
        (0, 1000, Some(850), 150),
        (1, 1000, Some(0), 1000),
        (2, 1000, None, 1000),
        (3, 100, Some(850), 0),
    ] {
        let turn = started(&session, "count");
        let prompt = peer.call("turn/start");
        let external = format!("engine-turn-{index}");
        peer.codex_ack(&prompt, &external);
        let mut usage = json!({"inputTokens":input});
        if let Some(cached) = cached {
            usage["cachedInputTokens"] = json!(cached);
        }
        peer.frame(json!({
            "method":"thread/tokenUsage/updated",
            "params":{"threadId":"codex-engine","turnId":external,"tokenUsage":{"last":usage}}
        }));
        assert!(
            matches!(next(&session), AgentEvent::UsageUpdated { turn: Some(actual), usage }
            if actual == turn && usage.input == Some(expected) && usage.cache_read == cached)
        );
        peer.codex_finish(&external, "completed");
        let usage = finished(&session, turn, TurnStatus::Completed).unwrap();
        assert_eq!((usage.input, usage.cache_read), (Some(expected), cached));
    }
}

#[test]
fn independent_sessions_can_interleave_without_cross_delivery() {
    let (engine_a, peer_a) = mock(ACP);
    let (engine_b, peer_b) = mock(Handshake::Codex);
    let runtime = runtime([engine_a, engine_b]);
    let a = runtime.start(config(Adapter::Acp)).unwrap();
    let b = runtime.start(config(Adapter::Codex)).unwrap();
    peer_a.init(Adapter::Acp, "session/new");
    peer_b.init(Adapter::Codex, "thread/start");
    ready(&a);
    ready(&b);
    let a_turn = started(&a, "session A");
    let a_prompt = peer_a.call("session/prompt");
    let b_turn = started(&b, "session B");
    peer_b.codex_ack(&peer_b.call("turn/start"), "b-turn");
    peer_a.update(
        "wrong-engine",
        json!({"sessionUpdate":"agent_message_chunk","content":{"text":"wrong"}}),
    );
    peer_b.frame(json!({"method":"item/reasoning/summaryTextDelta","params":{
        "threadId":"codex-engine","turnId":"b-turn","itemId":"thought","delta":"B"
    }}));
    peer_a.text("A");
    assert!(matches!(next(&a), AgentEvent::TextDelta { text,.. } if text == "A"));
    assert!(matches!(next(&b), AgentEvent::ThoughtDelta { text,.. } if text == "B"));
    peer_b.codex_finish("b-turn", "completed");
    finished(&b, b_turn, TurnStatus::Completed);
    peer_a.acp_finish(&a_prompt, "end_turn", None);
    finished(&a, a_turn, TurnStatus::Completed);
    peer_a.close_acp(&a);
}

#[test]
fn eof_delivers_error_and_one_exited_then_closes_the_command_barrier() {
    let (session, peer) = acp();
    let turn = started(&session, "stop unexpectedly");
    peer.call("session/prompt");
    peer.inbound.send(TransportEvent::Eof).unwrap();
    assert!(
        matches!(next(&session), AgentEvent::TurnFinished { turn:actual,status:TurnStatus::Failed,.. } if actual == turn)
    );
    assert!(
        matches!(next(&session), AgentEvent::Error(error) if error.code == ErrorCode::TransportClosed)
    );
    assert!(matches!(next(&session), AgentEvent::Exited(exit) if !exit.requested));
    assert!(session.events().recv_timeout(WAIT).is_err());
    assert_eq!(session.state(), SessionState::Exited);
    assert_eq!(
        session.submit("too late".into()).unwrap_err().code,
        ErrorCode::TransportClosed
    );
    assert_eq!(
        session.cancel(turn).unwrap_err().code,
        ErrorCode::TransportClosed
    );
}

fn form(peer: &Peer, id: i32, choices: Value) {
    peer.frame(json!({
        "jsonrpc":"2.0","method":"elicitation/create","id":id,"params":{
            "sessionId":"acp-engine","mode":"form","message":"Allow the read-only tool?",
            "requestedSchema":{"type":"object","properties":{"value":{"type":"string","enum":choices}}}
        }
    }));
}

#[test]
fn acp_elicitation_forms_always_route_to_user_input_even_in_auto_approve() {
    let (session, peer) = acp();
    session
        .set_permission_mode(PermissionMode::AutoApprove)
        .unwrap();
    let turn = started(&session, "form");
    let prompt = peer.call("session/prompt");
    form(&peer, 0, json!(["Approve", "Approve Always", "Deny"]));
    let request = user_input(&session, turn);
    assert_eq!(request.fields.len(), 1);
    assert_eq!(request.fields[0].id, "value");
    assert_eq!(request.fields[0].kind, UserInputFieldKind::SingleSelect);
    assert!(
        peer.outbound
            .recv_timeout(Duration::from_millis(40))
            .is_err()
    );
    session
        .respond_user_input(
            request.id,
            UserInputResponse::Submit(vec![answer("value", &["Approve"])]),
        )
        .unwrap();
    let reply = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(reply["id"], 0);
    assert_eq!(
        reply["result"],
        json!({"action":"accept","content":{"value":"Approve"}})
    );
    user_input_resolved(&session, request.id, UserInputDisposition::Submitted);

    form(&peer, 1, json!(["Approve", "Approve Always", "Deny"]));
    let request = user_input(&session, turn);
    session
        .respond_user_input(request.id, UserInputResponse::Decline)
        .unwrap();
    let reply = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(reply["id"], 1);
    assert_eq!(reply["result"], json!({"action":"decline"}));
    user_input_resolved(&session, request.id, UserInputDisposition::Declined);

    form(&peer, 2, json!(["Green", "Blue"]));
    let request = user_input(&session, turn);
    assert_eq!(request.fields[0].kind, UserInputFieldKind::SingleSelect);
    session
        .respond_user_input(request.id, UserInputResponse::Decline)
        .unwrap();
    let reply = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(reply["result"], json!({"action":"decline"}));
    user_input_resolved(&session, request.id, UserInputDisposition::Declined);
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

fn user_input(session: &SessionHandle, turn: TurnId) -> UserInputRequest {
    let AgentEvent::UserInputRequested(request) = next(session) else {
        panic!("expected a user input request");
    };
    assert_eq!(request.turn, turn);
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    request
}

fn answer(field_id: &str, values: &[&str]) -> UserInputAnswer {
    UserInputAnswer {
        field_id: field_id.into(),
        values: values.iter().map(|value| (*value).into()).collect(),
        bool_value: None,
    }
}

fn acp_input(peer: &Peer, id: impl serde::Serialize, schema: Value) {
    peer.frame(
        json!({"jsonrpc":"2.0","method":"elicitation/create","id":id,"params":{
            "sessionId":"acp-engine","message":"Preferences","requestedSchema":schema,
        }}),
    );
}

fn user_input_resolved(
    session: &SessionHandle,
    id: UserInputId,
    disposition: UserInputDisposition,
) {
    assert_eq!(
        next(session),
        AgentEvent::UserInputResolved { id, disposition }
    );
}

#[test]
fn acp_user_input_pauses_deadlines_in_auto_approve_and_validates_typed_answers() {
    let (session, peer, clock, turn) = timed_acp();
    let prompt = peer.call("session/prompt");
    session
        .set_permission_mode(PermissionMode::AutoApprove)
        .unwrap();
    acp_input(
        &peer,
        "form",
        json!({"type":"object","required":["q1","q2","q3","q4","q5","q10"],"properties":{
            "q10":{"type":"number","default":1.25},
            "q4":{"type":"string","format":"password","default":"do-not-show"},
            "q2":{"type":"array","minItems":1,"maxItems":2,"items":{"anyOf":[
                {"const":"a","title":"Alpha","description":"First option"},{"const":"b","title":"Beta"},
            ]}},
            "q1":{"type":"string","title":"Colour","description":"Choose one","enum":["b","g"],"enumNames":["Blue","Green"],"default":"g"},
            "q5":{"type":"integer","default":9},
            "q3":{"type":"boolean","default":false},
            "q11":{"type":"string","oneOf":[{"const":"x","title":"Extra"}]},
        }}),
    );
    let request = user_input(&session, turn);
    assert_eq!(request.title.as_deref(), Some("Preferences"));
    assert_eq!(
        request
            .fields
            .iter()
            .map(|field| field.id.as_str())
            .collect::<Vec<_>>(),
        ["q1", "q2", "q3", "q4", "q5", "q10", "q11"]
    );
    assert_eq!(request.fields[0].options[1].label, "Green");
    assert_eq!(request.fields[0].default_values, ["g"]);
    assert_eq!(request.fields[1].min_items, Some(1));
    assert_eq!(request.fields[1].max_items, Some(2));
    assert_eq!(
        request.fields[1].options[0].description.as_deref(),
        Some("First option")
    );
    assert_eq!(request.fields[2].default_bool, Some(false));
    assert!(request.fields[3].is_secret && request.fields[3].default_values.is_empty());
    assert_eq!(request.fields[4].default_values, ["9"]);
    assert_eq!(request.fields[5].default_values, ["1.25"]);
    assert!(!request.fields[6].required);

    clock.advance();
    assert!(
        peer.outbound
            .recv_timeout(Duration::from_millis(40))
            .is_err()
    );
    assert_eq!(session.state(), SessionState::AwaitingApproval);

    let answers = vec![
        answer("q1", &["b"]),
        answer("q2", &["a", "b"]),
        UserInputAnswer {
            bool_value: Some(false),
            ..answer("q3", &[])
        },
        answer("q4", &["secret answer"]),
        answer("q5", &["-7"]),
        answer("q10", &["2.5"]),
    ];
    for (index, invalid) in [
        (0, answer("q1", &["unknown"])),
        (1, answer("q2", &[])),
        (1, answer("q2", &["b", "c"])),
        (1, answer("q2", &["a", "a"])),
        (2, answer("q3", &["false"])),
        (4, answer("q5", &["1.5"])),
        (4, answer("q5", &["9223372036854775808"])),
        (5, answer("q10", &["NaN"])),
        (5, answer("q10", &["inf"])),
        (5, answer("q5", &["7"])),
    ] {
        let mut retry = answers.clone();
        retry[index] = invalid;
        assert_eq!(
            session
                .respond_user_input(request.id, UserInputResponse::Submit(retry))
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
    assert_eq!(
        session
            .respond_user_input(request.id, UserInputResponse::Submit(vec![]))
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    assert!(peer.outbound.try_recv().is_err());
    session
        .respond_user_input(request.id, UserInputResponse::Submit(answers))
        .unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap(),
        json!({
            "jsonrpc":"2.0","id":"form","result":{"action":"accept","content":{
                "q1":"b","q2":["a","b"],"q3":false,"q4":"secret answer","q5":-7,"q10":2.5,
            }},
        })
    );
    user_input_resolved(&session, request.id, UserInputDisposition::Submitted);
    assert_eq!(session.state(), SessionState::Running);
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn acp_user_input_declines_invalid_or_excessive_requests_and_cleans_up_on_close() {
    let (session, peer) = acp();
    let turn = started(&session, "form limits");
    peer.call("session/prompt");
    let schema = json!({"properties":{"q":{"type":"string"}}});
    for (id, mut params) in [
        (31, json!({"mode":"url"})),
        (32, json!({"sessionId":"wrong"})),
        (
            33,
            json!({"requestedSchema":{"properties":{"q":{"type":"object"}}}}),
        ),
        (
            34,
            json!({"requestedSchema":{"properties":{"q":{"type":"string","enum":vec!["x";65]}}}}),
        ),
        (
            35,
            json!({"requestedSchema":{"properties":{"x".repeat(4097):{"type":"string"}}}}),
        ),
        (
            36,
            json!({"requestedSchema":{"properties":(0..33).map(|i| (i.to_string(),json!({"type":"string"}))).collect::<serde_json::Map<_,_>>()}}),
        ),
    ] {
        if params.get("sessionId").is_none() {
            params["sessionId"] = json!("acp-engine");
        }
        if params.get("requestedSchema").is_none() {
            params["requestedSchema"] = schema.clone();
        }
        peer.frame(json!({"jsonrpc":"2.0","method":"elicitation/create","id":id,"params":params}));
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap()["result"],
            json!({"action":"decline"})
        );
    }
    let ids: Vec<_> = (101..109)
        .map(|id| {
            acp_input(&peer, id, schema.clone());
            user_input(&session, turn).id
        })
        .collect();
    acp_input(&peer, 110, schema.clone());
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"],
        json!({"action":"decline"})
    );
    acp_input(&peer, 101, schema);
    session.close().unwrap();
    for (wire, id) in (101..109).zip(ids) {
        let result = peer.outbound.recv_timeout(WAIT).unwrap();
        assert_eq!(result["id"], wire);
        assert_eq!(result["result"], json!({"action":"cancel"}));
        user_input_resolved(&session, id, UserInputDisposition::Cancelled);
    }
    peer.call("session/close");
    assert!(matches!(next(&session), AgentEvent::TurnFinished {
        turn: actual, status: TurnStatus::Cancelled, ..
    } if actual == turn));
    assert!(matches!(next(&session), AgentEvent::Exited(exit) if exit.requested));
}

#[test]
fn acp_user_input_resolves_on_cancel_and_transport_exit() {
    for disconnect in [false, true] {
        let (session, peer) = acp();
        let turn = started(&session, "cancel form");
        let prompt = peer.call("session/prompt");
        acp_input(&peer, 37, json!({"properties":{"q":{"type":"string"}}}));
        let input = user_input(&session, turn);
        if disconnect {
            peer.inbound.send(TransportEvent::Eof).unwrap();
        } else {
            session.cancel(turn).unwrap();
            assert_eq!(
                peer.outbound.recv_timeout(WAIT).unwrap()["result"],
                json!({"action":"cancel"})
            );
            peer.call("session/cancel");
            peer.acp_finish(&prompt, "cancelled", None);
        }
        user_input_resolved(&session, input.id, UserInputDisposition::Cancelled);
        if disconnect {
            assert!(matches!(next(&session), AgentEvent::TurnFinished {
                turn: actual, status: TurnStatus::Failed, ..
            } if actual == turn));
            assert!(
                matches!(next(&session), AgentEvent::Error(error) if error.code == ErrorCode::TransportClosed)
            );
            assert!(matches!(next(&session), AgentEvent::Exited(_)));
        } else {
            finished(&session, turn, TurnStatus::Cancelled);
            peer.close_acp(&session);
        }
    }
}

#[test]
fn codex_user_input_routes_tool_answers_and_mcp_form_by_thread_and_turn() {
    let (session, peer) = codex();
    session
        .set_permission_mode(PermissionMode::AutoApprove)
        .unwrap();
    let turn = started(&session, "questions");
    let prompt = peer.call("turn/start");
    peer.codex_ack(&prompt, "input-turn");
    let questions = json!([
        {"id":"colour","header":"Colour","question":"Which colour?","isOther":true,"isSecret":false,
         "options":[{"label":"Red","description":"A warm colour"}]},
        {"id":"code","header":"Code","question":"Enter a code","isSecret":true,"isOther":false,"options":null},
    ]);
    let mut tool = json!({"method":"item/tool/requestUserInput","id":"tool","params":{
        "threadId":"codex-engine","turnId":"input-turn","itemId":"question-item","isBlocking":true,"questions":questions,
    }});
    for (key, value) in [("threadId", "wrong-thread"), ("turnId", "wrong-turn")] {
        let mut bad = tool.clone();
        bad["params"][key] = json!(value);
        assert_eq!(
            {
                peer.frame(bad);
                peer.outbound.recv_timeout(WAIT).unwrap()["result"].clone()
            },
            json!({"answers":{}})
        );
    }
    let mcp = json!({"method":"mcpServer/elicitation/request","id":"mcp","params":{
        "threadId":"codex-engine","mode":"form","message":"Confirm",
        "requestedSchema":{"required":["ready"],"properties":{"ready":{"type":"boolean"}}},
    }});
    let mut url = mcp.clone();
    url["params"]["mode"] = json!("url");
    url["id"] = json!("url");
    peer.frame(url);
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"],
        json!({"action":"decline"})
    );
    peer.frame(tool.clone());
    let request = user_input(&session, turn);
    assert!(request.item.is_some());
    assert_eq!(request.fields[0].header.as_deref(), Some("Colour"));
    assert!(request.fields[0].allow_other);
    assert_eq!(
        request.fields[0].options[0].description.as_deref(),
        Some("A warm colour")
    );
    assert!(request.fields[1].is_secret);
    peer.frame(mcp);
    let form = user_input(&session, turn);
    session
        .respond_user_input(
            request.id,
            UserInputResponse::Submit(vec![
                answer("colour", &["custom"]),
                answer("code", &["passcode"]),
            ]),
        )
        .unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap(),
        json!({"id":"tool","result":{
            "answers":{"colour":{"answers":["custom"]},"code":{"answers":["passcode"]}},
        }})
    );
    user_input_resolved(&session, request.id, UserInputDisposition::Submitted);
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    session
        .respond_user_input(
            form.id,
            UserInputResponse::Submit(vec![UserInputAnswer {
                bool_value: Some(true),
                ..answer("ready", &[])
            }]),
        )
        .unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap(),
        json!({"id":"mcp","result":{
            "action":"accept","content":{"ready":true},
        }})
    );
    user_input_resolved(&session, form.id, UserInputDisposition::Submitted);
    tool["id"] = json!("decline");
    peer.frame(tool.clone());
    let declined = user_input(&session, turn);
    session
        .respond_user_input(declined.id, UserInputResponse::Decline)
        .unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"],
        json!({"answers":{}})
    );
    user_input_resolved(&session, declined.id, UserInputDisposition::Declined);
    tool["id"] = json!("cancel");
    peer.frame(tool);
    let cancelled = user_input(&session, turn);
    session.cancel(turn).unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap(),
        json!({"id":"cancel","result":{"answers":{}}})
    );
    user_input_resolved(&session, cancelled.id, UserInputDisposition::Cancelled);
    peer.call("turn/interrupt");
    peer.codex_finish("input-turn", "interrupted");
    finished(&session, turn, TurnStatus::Cancelled);
}

#[test]
fn close_cancels_pending_acp_elicitation_forms_without_approval_expiry() {
    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    let timeouts = Timeouts {
        approval: Some(Duration::from_secs(10)),
        ..Timeouts::default()
    };
    let session = runtime([engine])
        .with_clock(clock.clone())
        .with_timeouts(timeouts)
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let turn = started(&session, "forms");
    peer.call("session/prompt");
    form(&peer, 4, json!(["Approve", "Deny"]));
    let request = user_input(&session, turn);
    clock.advance();
    assert!(
        peer.outbound
            .recv_timeout(Duration::from_millis(40))
            .is_err()
    );
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    session.close().unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap(),
        json!({"jsonrpc":"2.0","id":4,"result":{"action":"cancel"}})
    );
    peer.call("session/close");
    user_input_resolved(&session, request.id, UserInputDisposition::Cancelled);
    assert!(matches!(
        next(&session),
        AgentEvent::TurnFinished {
            status: TurnStatus::Cancelled,
            ..
        }
    ));
    assert!(matches!(next(&session), AgentEvent::Exited(_)));
}

#[test]
fn codex_command_and_file_approvals_and_interrupt_route_by_turn_and_request_id() {
    let (session, peer) = codex();
    let turn = started(&session, "first");
    let prompt = peer.call("turn/start");
    peer.codex_ack(&prompt, "first-id");
    for (id, method, decision, response) in [
        (
            json!(3),
            "item/commandExecution/requestApproval",
            ApprovalDecision::AllowOnce,
            "accept",
        ),
        (
            json!("edit-id"),
            "item/fileChange/requestApproval",
            ApprovalDecision::Deny,
            "decline",
        ),
    ] {
        peer.frame(json!({
            "method":method,"id":id,"params":{
                "threadId":"codex-engine","turnId":"first-id","itemId":"item","reason":"synthetic",
                "availableDecisions":["accept","decline"]
            }
        }));
        let request = approval(&session, turn);
        session.decide(request.id, decision).unwrap();
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap(),
            json!({"id":id,"result":{"decision":response}})
        );
        assert!(
            matches!(next(&session), AgentEvent::ApprovalResolved { id,.. } if id == request.id)
        );
    }
    session.cancel(turn).unwrap();
    let interrupt = peer.call("turn/interrupt");
    assert_eq!(
        interrupt["params"],
        json!({"threadId":"codex-engine","turnId":"first-id"})
    );
    peer.codex_finish("first-id", "interrupted");
    finished(&session, turn, TurnStatus::Cancelled);
    let next_turn = started(&session, "second");
    let prompt = peer.call("turn/start");
    peer.frame(json!({"id":interrupt["id"],"result":{}}));
    peer.codex_ack(&prompt, "second-id");
    peer.codex_finish("first-id", "interrupted");
    peer.codex_finish("second-id", "completed");
    finished(&session, next_turn, TurnStatus::Completed);
}

#[test]
fn codex_cold_resume_preserves_thread_id_and_mcp_mount() {
    let (one, one_peer) = mock(Handshake::Codex);
    let (two, two_peer) = mock(Handshake::Codex);
    let runtime = runtime([one, two]);
    let mut config = config(Adapter::Codex);
    config.mcp.push(McpServer::Stdio {
        name: "sample".into(),
        command: "offline-tool".into(),
        args: vec![],
        env: BTreeMap::new(),
        auto_approve: false,
    });
    let first = runtime.start(config.clone()).unwrap();
    one_peer.init(Adapter::Codex, "thread/start");
    let (id, _) = ready(&first);
    first.close().unwrap();
    let second = runtime
        .resume(config, id.engine_session_id.clone())
        .unwrap();
    let open = two_peer.init(Adapter::Codex, "thread/resume");
    assert_eq!(open["params"]["threadId"], id.engine_session_id.0);
    assert_eq!(
        open["params"]["config"]["mcp_servers"]["sample"]["command"],
        "offline-tool"
    );
    assert_eq!(ready(&second).0, id);
    let turn = started(&second, "again");
    let prompt = two_peer.call("turn/start");
    two_peer.codex_ack(&prompt, "resumed-turn");
    two_peer.codex_finish("resumed-turn", "completed");
    finished(&second, turn, TurnStatus::Completed);
}

#[test]
fn acp_keeps_cost_scope_and_explicit_turn_model_separate() {
    let (session, peer) = acp();
    let turn = started(&session, "usage and model");
    let prompt = peer.call("session/prompt");
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"usage_update","scope":"session",
            "cost":{"amount":0.25,"currency":"USD"},"used":321
        }),
    );
    peer.frame(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn",
        "modelId":"turn-specific","usage":{"inputTokens":3,"outputTokens":2,"cachedReadTokens":1,
            "cachedWriteTokens":0,"thoughtTokens":4,"totalTokens":5,
            "cost":{"amount":0.25,"currency":"USD","scope":"session"}}
    }}));
    assert!(
        matches!(next(&session), AgentEvent::UsageUpdated { usage,.. }
        if usage.scope == UsageScope::Session && usage.input.is_none()
            && usage.cost == Some(ReportedCost {amount:0.25,currency:"USD".into(),scope:UsageScope::Session}))
    );
    assert!(
        matches!(next(&session), AgentEvent::UsageUpdated { usage,.. }
        if usage.scope == UsageScope::Turn && usage.input == Some(3) && usage.reasoning == Some(4)
            && usage.cache_write == Some(0) && usage.cost.is_none())
    );
    assert!(
        matches!(next(&session), AgentEvent::TurnFinished { turn:actual,resolved_model,.. }
        if actual == turn && resolved_model == Some(ModelId("turn-specific".into())))
    );
    assert_eq!(
        session.identity().model,
        ModelProvenance {
            session_confirmed: Some(ModelId("selected-model".into())),
            turn_confirmed: Some(ModelId("turn-specific".into())),
        }
    );
    peer.close_acp(&session);
}

#[test]
fn codex_start_and_resume_forward_model_policy_and_merge_mcp() {
    let (first, first_peer) = mock(Handshake::Codex);
    let (second, second_peer) = mock(Handshake::Codex);
    let runtime = runtime([first, second]);
    let mut cfg = config(Adapter::Codex);
    cfg.model = Some("requested-model".into());
    cfg.codex_sandbox = Some("workspace-write".into());
    cfg.codex_approval_policy = Some("never".into());
    cfg.codex_extra_config = BTreeMap::from([
        (
            "projects".into(),
            json!({"checkout":{"trust_level":"trusted"}}),
        ),
        (
            "mcp_servers".into(),
            json!({
                "example": {"startup_timeout_sec": 5, "env": {"SECOND":"retained","FIRST":"stale"}},
                "other": {"url":"https://example.invalid"},
            }),
        ),
    ]);
    cfg.mcp.push(McpServer::Stdio {
        name: "example".into(),
        command: "mock-mcp".into(),
        args: vec![],
        env: BTreeMap::from([("FIRST".into(), "current".into())]),
        auto_approve: true,
    });
    let session = runtime.start(cfg.clone()).unwrap();
    let identity = ready(&session).0;
    session.close().unwrap();
    let resumed = runtime.resume(cfg, identity.engine_session_id).unwrap();
    for (peer, method) in [(first_peer, "thread/start"), (second_peer, "thread/resume")] {
        let frame = peer.init(Adapter::Codex, method);
        let params = &frame["params"];
        assert_eq!(params["model"], "requested-model");
        assert_eq!(params["sandbox"], "workspace-write");
        assert_eq!(params["approvalPolicy"], "never");
        assert_eq!(
            params["config"]["projects"]["checkout"]["trust_level"],
            "trusted"
        );
        let servers = &params["config"]["mcp_servers"];
        assert_eq!(
            servers["example"],
            json!({
                "command":"mock-mcp","args":[],"required":true,"default_tools_approval_mode":"approve",
                "env":{"FIRST":"current","SECOND":"retained"},"startup_timeout_sec":5,
            })
        );
        assert_eq!(servers["other"]["url"], "https://example.invalid");
    }
    assert_eq!(
        ready(&resumed).0.model.session_confirmed,
        Some(ModelId("confirmed-model".into()))
    );
}

#[test]
fn acp_switches_models_from_config_options_and_legacy_without_guessing() {
    for (option_method, legacy, notification, expected) in [
        (true, false, true, "provider/confirmed"),
        (true, true, false, "original"),
        (false, true, false, "original"),
    ] {
        let (engine, peer) = mock(Handshake::Silent);
        let runtime = runtime([engine]);
        let run = std::thread::spawn(move || {
            let mut cfg = config(Adapter::Acp);
            cfg.model = Some("  requested  ".into());
            runtime.start(cfg).unwrap()
        });
        let init = peer.call("initialize");
        peer.frame(json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}));
        let open = peer.call("session/new");
        let result = if option_method {
            json!({"sessionId":"acp-engine","configOptions":[{"category":"model","id":"choice","currentValue":"original"}]})
        } else {
            json!({"sessionId":"acp-engine","models":{"currentModelId":"original"}})
        };
        peer.frame(json!({"jsonrpc":"2.0","id":open["id"],"result":result}));
        if option_method {
            let change = peer.call("session/set_config_option");
            assert_eq!(
                change["params"],
                json!({"sessionId":"acp-engine","configId":"choice","value":"requested"})
            );
            if legacy {
                peer.frame(json!({"jsonrpc":"2.0","id":change["id"],"error":{"code":-32601}}));
            } else {
                if notification {
                    peer.update(
                        "acp-engine",
                        json!({"sessionUpdate":"config_option_update","configOptions":[
                            {"category":"model","id":"choice","currentValue":"provider/confirmed"}
                        ]}),
                    );
                }
                peer.frame(json!({"jsonrpc":"2.0","id":change["id"],"result":{}}));
            }
        }
        if legacy {
            let change = peer.call("session/set_model");
            assert_eq!(
                change["params"],
                json!({"sessionId":"acp-engine","modelId":"requested"})
            );
            peer.frame(json!({"jsonrpc":"2.0","id":change["id"],"result":{}}));
        }
        let session = run.join().unwrap();
        assert_eq!(
            ready(&session).0.model.session_confirmed,
            Some(ModelId(expected.into()))
        );
    }
}

#[test]
fn acp_uses_the_confirmed_model_id_when_opening_offers_two_model_formats() {
    let (engine, peer) = mock(Handshake::Silent);
    let runtime = runtime([engine]);
    let run = std::thread::spawn(move || {
        let mut cfg = config(Adapter::Acp);
        cfg.model = Some(" provider/model-variant ".into());
        runtime.start(cfg).unwrap()
    });
    let init = peer.call("initialize");
    peer.frame(json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}));
    let open = peer.call("session/new");
    peer.frame(json!({"jsonrpc":"2.0","id":open["id"],"result":{
        "sessionId":"acp-engine",
        "models":{"currentModelId":"provider/model-variant"},
        "configOptions":[{"category":"model","id":"choice","currentValue":"model"}],
    }}));
    let session = run.join().unwrap();
    assert_eq!(
        ready(&session).0.model.session_confirmed,
        Some(ModelId("provider/model-variant".into()))
    );
    assert!(peer.outbound.try_recv().is_err());
}

#[test]
fn acp_ignores_whitespace_only_model_override_without_issuing_switch_rpc() {
    let (engine, peer) = mock(Handshake::Silent);
    let runtime = runtime([engine]);
    let run = std::thread::spawn(move || {
        let mut cfg = config(Adapter::Acp);
        cfg.model = Some("   \t  ".into());
        runtime.start(cfg).unwrap()
    });
    let init = peer.call("initialize");
    peer.frame(json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}));
    let open = peer.call("session/new");
    peer.frame(json!({"jsonrpc":"2.0","id":open["id"],"result":{
        "sessionId":"acp-engine",
        "models":{"currentModelId":"default-model"},
    }}));
    let session = run.join().unwrap();
    assert_eq!(
        ready(&session).0.model.session_confirmed,
        Some(ModelId("default-model".into()))
    );
    assert!(peer.outbound.try_recv().is_err());
}

fn control_update(session: &SessionHandle) -> SessionControls {
    let AgentEvent::ControlsUpdated(controls) = next(session) else {
        panic!("expected ControlsUpdated");
    };
    assert_eq!(controls, session.controls());
    controls
}

#[test]
fn acp_applies_startup_thought_level_only_if_advertised_and_different() {
    let levels = json!([{"id":"effort-choice","category":"thought_level","currentValue":"low",
        "options":[{"name":"Low","value":"low"},{"name":"High","value":"high"}]}]);
    for (advertised, requested, current) in [
        (levels.clone(), "high", Some("high")),
        (levels.clone(), "low", Some("low")),
        (levels, "missing", Some("low")),
        (json!([]), "high", None),
    ] {
        let (mut engine, peer) = mock(ACP);
        engine.opening = Some((
            "session/new",
            json!({"sessionId":"acp-engine","configOptions":advertised}),
            vec![],
        ));
        let mut config = config(Adapter::Acp);
        config.thought_level = Some(requested.into());
        let session = runtime([engine]).start_background(config, None).unwrap();
        peer.init(Adapter::Acp, "session/new");
        if current == Some("high") {
            let call = peer.call("session/set_config_option");
            assert_eq!(
                call["params"],
                json!({
                    "sessionId":"acp-engine","configId":"effort-choice","value":"high"
                })
            );
            peer.frame(json!({"jsonrpc":"2.0","id":call["id"],"result":{}}));
        }
        ready(&session);
        assert_eq!(
            session.controls().current_thought_level_id.as_deref(),
            current
        );
        assert!(peer.outbound.try_recv().is_err());
    }
}

#[test]
fn codex_uses_startup_thought_level_on_first_turn_after_model_discovery() {
    let (mut engine, peer) = mock(Handshake::Codex);
    engine.opening = Some((
        "thread/start",
        json!({"thread":{"id":"codex-engine"},"model":"first","reasoningEffort":"low"}),
        vec![],
    ));
    let mut config = config(Adapter::Codex);
    config.thought_level = Some("high".into());
    let session = runtime([engine]).start(config).unwrap();
    peer.init(Adapter::Codex, "thread/start");
    ready(&session);
    assert_eq!(
        session.controls().current_thought_level_id.as_deref(),
        Some("high")
    );

    let list = peer.call("model/list");
    peer.frame(json!({"id":list["id"],"result":{"data":[
        {"id":"first","model":"first","defaultReasoningEffort":"low",
            "supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]}
    ]}}));
    let controls = control_update(&session);
    assert_eq!(controls.current_thought_level_id.as_deref(), Some("high"));
    let turn = started(&session, "first turn");
    let prompt = peer.call("turn/start");
    assert_eq!(prompt["params"]["effort"], "high");
    peer.codex_ack(&prompt, "first-turn");
    peer.codex_finish("first-turn", "completed");
    finished(&session, turn, TurnStatus::Completed);
}

#[test]
fn acp_model_and_thought_controls_follow_returned_config_options() {
    let (mut engine, peer) = mock(ACP);
    let grouped = json!({"id":"model-choice","category":"model","currentValue":"one",
    "options":[{"group":"main","options":[
        {"name":"One","value":"one"},{"name":"Two","value":"two"}
    ]}]});
    let levels = json!({"id":"effort-choice","category":"thought_level","currentValue":"low",
        "options":[{"name":"Low","value":"low"},{"name":"High","value":"high"}]});
    engine.opening = Some((
        "session/new",
        json!({"sessionId":"acp-engine",
            "configOptions":[grouped.clone(), levels.clone()],
            "models":{"currentModelId":"legacy","availableModels":[{"modelId":"legacy"}]}
        }),
        vec![],
    ));
    let session = runtime([engine]).start(config(Adapter::Acp)).unwrap();
    peer.init(Adapter::Acp, "session/new");
    assert_eq!(
        ready(&session).0.model.session_confirmed,
        Some(ModelId("one".into()))
    );
    let controls = session.controls();
    assert_eq!(controls.models[1].name, "Two");
    assert_eq!(controls.thought_levels[1].id, "high");
    assert_eq!(controls.model_config_id.as_deref(), Some("model-choice"));
    assert_eq!(
        controls.thought_level_config_id.as_deref(),
        Some("effort-choice")
    );
    assert_eq!(
        session.set_model("legacy").unwrap_err().code,
        ErrorCode::InvalidInput
    );

    let mut next_model = grouped.clone();
    next_model["currentValue"] = json!("two");
    // Server replies are driven on a peer thread while the client waits for its RPC.
    let peer = std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let call = peer.call("session/set_config_option");
            assert_eq!(call["params"], json!({"sessionId":"acp-engine","configId":"model-choice","value":"two"}));
            peer.update("another-session", json!({"sessionUpdate":"config_option_update","configOptions":[]}));
            peer.frame(json!({"jsonrpc":"2.0","id":call["id"],"result":{
                "configOptions":[next_model.clone(),levels.clone()]
            }}));
            let call = peer.call("session/set_config_option");
            assert_eq!(call["params"], json!({"sessionId":"acp-engine","configId":"effort-choice","value":"high"}));
            // Confirm the server clamped the requested setting and publishes its new choices.
            let clamped = json!({"id":"effort-choice","category":"thought_level","currentValue":"low",
                "options":[{"name":"Low","value":"low"}]});
            let options = json!([next_model,clamped]);
            peer.update("acp-engine", json!({"sessionUpdate":"config_option_update","configOptions":options}));
            peer.frame(json!({"jsonrpc":"2.0","id":call["id"],"result":{"configOptions": options}}));
            peer
        });
        session.set_model("two").unwrap();
        assert_eq!(
            control_update(&session).current_model_id.as_deref(),
            Some("two")
        );
        session.set_thought_level("high").unwrap();
        let clamped = control_update(&session);
        assert_eq!(clamped.current_thought_level_id.as_deref(), Some("low"));
        assert_eq!(clamped.thought_levels.len(), 1);
        worker.join().unwrap()
    });
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"config_options_update","configOptions":[grouped]}),
    );
    let refreshed = control_update(&session);
    assert_eq!(refreshed.current_model_id.as_deref(), Some("one"));
    assert!(refreshed.thought_levels.is_empty());
    assert_eq!(
        session.set_thought_level("low").unwrap_err().code,
        ErrorCode::UnsupportedCapability
    );
    let turn = started(&session, "wait for completion");
    let prompt = peer.call("session/prompt");
    assert_eq!(
        session.set_model("two").unwrap_err().code,
        ErrorCode::TurnBusy
    );
    assert_eq!(
        session.set_thought_level("low").unwrap_err().code,
        ErrorCode::TurnBusy
    );
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn acp_uses_legacy_set_model_when_only_available_models_are_advertised() {
    let (mut engine, peer) = mock(ACP);
    engine.opening = Some((
        "session/new",
        json!({"sessionId":"acp-engine","models":{
            "currentModelId":"first","availableModels":[{"modelId":"first"},{"modelId":"second"}]
        }}),
        vec![],
    ));
    let session = runtime([engine]).start(config(Adapter::Acp)).unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let peer = std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let call = peer.call("session/set_model");
            assert_eq!(
                call["params"],
                json!({"sessionId":"acp-engine","modelId":"second"})
            );
            peer.frame(
                json!({"jsonrpc":"2.0","id":call["id"],"result":{"currentModelId":"second"}}),
            );
            peer
        });
        session.set_model("second").unwrap();
        worker.join().unwrap()
    });
    assert_eq!(
        control_update(&session).current_model_id.as_deref(),
        Some("second")
    );
    assert_eq!(
        session.identity().model.session_confirmed,
        Some(ModelId("second".into()))
    );
    peer.close_acp(&session);
}

#[test]
fn codex_discovery_is_async_and_control_changes_apply_to_the_next_turn() {
    let (mut engine, peer) = mock(Handshake::Codex);
    engine.opening = Some((
        "thread/start",
        json!({"thread":{"id":"codex-engine"},
            "model":"first"
        }),
        vec![],
    ));
    let session = runtime([engine]).start(config(Adapter::Codex)).unwrap();
    peer.init(Adapter::Codex, "thread/start");
    ready(&session);
    assert_eq!(session.controls().current_thought_level_id, None);
    let list = peer.call("model/list");
    assert_eq!(
        session.set_model("second").unwrap_err().code,
        ErrorCode::UnsupportedCapability
    );

    let first = started(&session, "works before the listing response");
    let prompt = peer.call("turn/start");
    assert!(prompt["params"].get("effort").is_none());
    peer.codex_ack(&prompt, "before-list");
    peer.codex_finish("before-list", "completed");
    finished(&session, first, TurnStatus::Completed);

    peer.frame(json!({"id":list["id"],"result":{"data":[
        {"id":"first-alias","model":"first","displayName":"First","defaultReasoningEffort":"medium",
            "supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Faster"},{"reasoningEffort":"medium"}]}
    ],"nextCursor":"more"}}));
    let controls = control_update(&session);
    assert_eq!(controls.models.len(), 1);
    assert_eq!(controls.current_thought_level_id.as_deref(), Some("medium"));
    let page = peer.call("model/list");
    assert_eq!(page["params"]["cursor"], "more");
    peer.frame(json!({"id":page["id"],"result":{"data":[
        {"id":"second","model":"second","displayName":"Second","defaultReasoningEffort":"high",
            "supportedReasoningEfforts":[{"reasoningEffort":"high"},{"reasoningEffort":"xhigh"}]}
    ],"nextCursor":null}}));
    let controls = control_update(&session);
    assert_eq!(controls.models[0].id, "first");
    assert_eq!(
        controls.thought_levels[0].description.as_deref(),
        Some("Faster")
    );
    assert_eq!(controls.current_thought_level_id.as_deref(), Some("medium"));
    session.set_model("second").unwrap();
    let controls = control_update(&session);
    assert_eq!(controls.current_model_id.as_deref(), Some("second"));
    assert_eq!(controls.current_thought_level_id.as_deref(), Some("high"));
    assert_eq!(
        controls
            .thought_levels
            .iter()
            .map(|level| level.id.as_str())
            .collect::<Vec<_>>(),
        ["high", "xhigh"]
    );
    session.set_thought_level("xhigh").unwrap();
    assert_eq!(
        control_update(&session).current_thought_level_id.as_deref(),
        Some("xhigh")
    );
    let _turn = started(&session, "use the selected controls");
    let prompt = peer.call("turn/start");
    assert_eq!(prompt["params"]["model"], "second");
    assert_eq!(prompt["params"]["effort"], "xhigh");
    assert_eq!(
        session.set_model("first").unwrap_err().code,
        ErrorCode::TurnBusy
    );
    peer.codex_ack(&prompt, "after-list");
    assert_eq!(
        session.identity().model.session_confirmed,
        Some(ModelId("first".into()))
    );
    peer.frame(
        json!({"method":"turn/completed","params":{"threadId":"codex-engine",
            "turn":{"id":"after-list","status":"completed","model":"resolved-second"}
        }}),
    );
    assert!(
        matches!(next(&session), AgentEvent::TurnFinished { resolved_model: Some(model), .. }
        if model.0 == "resolved-second")
    );
}

fn replay_frame(session_id: &str, update: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session_id,"update":update}})
}

fn replay_text(session_id: &str, kind: &str, text: &str) -> Value {
    replay_frame(
        session_id,
        json!({"sessionUpdate":kind,"content":{"type":"text","text":text}}),
    )
}

fn resume_with_replay(frames: Vec<Value>) -> (SessionHandle, Peer) {
    let (mut engine, peer) = mock(ACP);
    engine.opening = Some(("session/load", json!({}), frames));
    let session = runtime([engine])
        .resume(config(Adapter::Acp), EngineSessionId("acp-engine".into()))
        .unwrap();
    let opening = peer.init(Adapter::Acp, "session/load");
    assert_eq!(opening["params"]["sessionId"], "acp-engine");
    ready(&session);
    (session, peer)
}

#[test]
fn acp_load_replays_subagent_metadata_and_excludes_anulus_handoff() {
    let (session, peer) = resume_with_replay(vec![
        replay_frame(
            "acp-engine",
            json!({"sessionUpdate":"tool_call","toolCallId":"subagent",
            "title":"Run invoke_subagent","kind":"other","status":"completed",
            "rawInput":{"Role":"reviewer","TypeName":"RustReview","Prompt":"Review runtime"},
            "rawOutput":{"conversationId":"review-1"}}),
        ),
        replay_frame(
            "acp-engine",
            json!({"sessionUpdate":"tool_call","toolCallId":"handoff",
            "title":"anulus_handoff","kind":"subagent","rawInput":{"role":"L3","prompt":"ignored"}}),
        ),
    ]);
    let entries = session.replayed_entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].title.as_deref(), Some("Subagent · reviewer"));
    assert_eq!(
        entries[0].subagent,
        Some(SubagentInfo {
            action: "run".into(),
            role: Some("reviewer".into()),
            agent_type: Some("RustReview".into()),
            agent_id: Some("review-1".into()),
            prompt: Some("Review runtime".into()),
            agent_status: Some("completed".into()),
        })
    );
    assert_eq!(entries[1].title.as_deref(), Some("anulus_handoff"));
    assert!(entries[1].subagent.is_none());
    peer.close_acp(&session);
}

#[test]
fn acp_load_replays_session_text_and_merges_tool_frames_before_ready() {
    let sid = "acp-engine";
    let frames = vec![
        replay_text(sid, "user_message_chunk", "first"),
        replay_text("unrelated", "agent_message_chunk", "ignore me"),
        replay_text(sid, "user_message_chunk", " question"),
        replay_text(sid, "agent_thought_chunk", "Thinking"),
        replay_frame(
            sid,
            json!({"sessionUpdate":"tool_call","toolCallId":"tool-a","kind":"search",
            "title":"Look up","status":"in_progress","rawInput":{"hidden":"omitted"}}),
        ),
        replay_text(sid, "agent_message_chunk", "The "),
        replay_text(sid, "agent_message_chunk", "answer"),
        replay_frame(
            sid,
            json!({"sessionUpdate":"tool_call_update","toolCallId":"tool-a","status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":"Result"}}]}),
        ),
    ];
    let (session, peer) = resume_with_replay(frames);
    let entries = session.replayed_entries();
    assert_eq!(
        entries.iter().map(|entry| entry.kind).collect::<Vec<_>>(),
        [
            ReplayedEntryKind::UserMessage,
            ReplayedEntryKind::AgentThought,
            ReplayedEntryKind::Tool,
            ReplayedEntryKind::AgentMessage,
        ]
    );
    assert_eq!(entries[0].text.as_deref(), Some("first question"));
    assert_eq!(entries[1].text.as_deref(), Some("Thinking"));
    assert_eq!(entries[2].id, "tool-a");
    assert_eq!(entries[2].tool_kind.as_deref(), Some("search"));
    assert_eq!(entries[2].title.as_deref(), Some("Look up"));
    assert_eq!(entries[2].status.as_deref(), Some("completed"));
    assert_eq!(entries[2].content, ["Result"]);
    assert_eq!(entries[3].text.as_deref(), Some("The answer"));
    peer.close_acp(&session);
}

#[test]
fn codex_live_and_resumed_subagent_tools_share_readable_titles() {
    let long_prompt = format!("Inspect\n\t{}", "界界界界界界界界界界 ".repeat(100));
    let cases = [
        ("spawnAgent", "spawn", json!(long_prompt)),
        ("wait", "wait", Value::Null),
        ("sendInput", "send", json!("Send\r\n a note")),
        ("closeAgent", "close", Value::Null),
    ];
    let items = cases.each_ref().map(|(tool, action, prompt)| {
        json!({"type":"collabAgentToolCall","id":action,"tool":tool,"prompt":prompt,
            "receiverThreadIds":["thread-42"],
            "agentsStates":{"thread-42":{"status":"completed","message":"Review complete"}}})
    });
    let (mut engine, peer) = mock(Handshake::Codex);
    engine.opening = Some((
        "thread/resume",
        json!({"thread":{"id":"codex-engine","turns":[{"id":"earlier","items":items}]}}),
        vec![],
    ));
    let session = runtime([engine])
        .resume(
            config(Adapter::Codex),
            EngineSessionId("codex-engine".into()),
        )
        .unwrap();
    peer.init(Adapter::Codex, "thread/resume");
    ready(&session);
    let entries = session.replayed_entries();
    assert_eq!(entries.len(), items.len());
    let turn = started(&session, "Inspect subagent events");
    let prompt = peer.call("turn/start");
    peer.codex_ack(&prompt, "current");
    let titles = [
        format!(
            "Subagent spawn · Inspect {}",
            "界界界界界界界界界界 ".repeat(5).trim_end()
        ),
        "Subagent wait".into(),
        "Subagent send · Send a note".into(),
        "Subagent close".into(),
    ];
    for (((item, replay), (_, action, prompt)), title) in
        items.into_iter().zip(entries).zip(cases).zip(titles)
    {
        peer.frame(json!({"method":"item/completed","params":{
            "threadId":"codex-engine","turnId":"current","item":item
        }}));
        let AgentEvent::ToolUpdated(live) = next(&session) else {
            panic!("missing live subagent tool {action}");
        };
        assert_eq!(live.title.as_deref(), Some(title.as_str()));
        assert_eq!(live.title, replay.title);
        assert!(title.chars().count() <= 80 && !title.chars().any(char::is_control));
        assert_eq!(live.content, ["thread-42: completed · Review complete"]);
        assert_eq!(live.content, replay.content);
        let info = live.subagent.unwrap();
        assert_eq!(Some(&info), replay.subagent.as_ref());
        assert_eq!(info.action, action);
        assert_eq!(info.agent_id.as_deref(), Some("thread-42"));
        assert_eq!(info.agent_status.as_deref(), Some("completed"));
        match action {
            "spawn" => assert_eq!(
                info.prompt.as_deref(),
                Some(&long_prompt[..long_prompt.floor_char_boundary(2048)])
            ),
            _ => assert_eq!(info.prompt.as_deref(), prompt.as_str()),
        }
    }
    peer.codex_finish("current", "completed");
    finished(&session, turn, TurnStatus::Completed);
    session.close().unwrap();
}

#[test]
fn acp_load_replay_limits_entries_and_total_utf8_text() {
    let sid = "acp-engine";
    let frames = (0..4100)
        .map(|number| {
            let kind = if number % 2 == 0 {
                "user_message_chunk"
            } else {
                "agent_message_chunk"
            };
            replay_text(sid, kind, "内容")
        })
        .collect();
    let (session, peer) = resume_with_replay(frames);
    assert_eq!(session.replayed_entries().len(), 4096);
    peer.close_acp(&session);

    let chunk = "界".repeat(300_000);
    let frames = (0..20)
        .map(|_| replay_text(sid, "agent_message_chunk", &chunk))
        .collect();
    let (session, peer) = resume_with_replay(frames);
    let entries = session.replayed_entries();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    let bytes = entry.text.as_ref().unwrap().len() + entry.id.len();
    assert!((16 * 1024 * 1024 - 2..=16 * 1024 * 1024).contains(&bytes));
    assert!(entry.text.as_ref().unwrap().ends_with('界'));
    peer.close_acp(&session);
}

#[test]
fn permissions_switch_live_and_resolve_an_existing_prompt() {
    let (session, peer) = acp();
    let turn = started(&session, "needs permission");
    let prompt = peer.call("session/prompt");
    peer.frame(json!({
        "jsonrpc":"2.0","method":"session/request_permission","id":"pending","params":{
            "sessionId":"acp-engine","toolCall":{"toolCallId":"tool-1"},
            "options":[
                {"optionId":"allow-always","kind":"allow_always","name":"Allow always"},
                {"optionId":"approve-example","kind":"allow_once","name":"Allow once"},
                {"optionId":"deny-example","kind":"reject_once","name":"Deny"}
            ]
        }
    }));
    let request = approval(&session, turn);
    session
        .set_permission_mode(PermissionMode::AutoApprove)
        .unwrap();
    assert_eq!(session.permission_mode(), PermissionMode::AutoApprove);
    let reply = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(reply["id"], "pending");
    assert_eq!(
        reply["result"]["outcome"],
        json!({"outcome":"selected","optionId":"approve-example"})
    );
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: request.id,
            disposition: ApprovalDisposition::Allowed,
        }
    );
    assert_eq!(session.state(), SessionState::Running);
    peer.frame(json!({
        "jsonrpc":"2.0","method":"session/request_permission","id":"always-only","params":{
            "sessionId":"acp-engine","toolCall":{"toolCallId":"tool-always","title":"Always only"},
            "options":[
                {"optionId":"allow-always","kind":"allow_always","name":"Allow always"},
                {"optionId":"deny-always","kind":"reject_once","name":"Deny"}
            ]
        }
    }));
    let AgentEvent::ApprovalRequested(always_request) = next(&session) else {
        panic!("expected always-only approval");
    };
    assert_eq!(always_request.turn, turn);
    assert!(
        peer.outbound
            .recv_timeout(Duration::from_millis(35))
            .is_err()
    );
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    session
        .set_permission_mode(PermissionMode::Interactive)
        .unwrap();
    session
        .set_permission_mode(PermissionMode::AutoApprove)
        .unwrap();
    assert!(
        peer.outbound
            .recv_timeout(Duration::from_millis(35))
            .is_err()
    );
    session
        .decide(always_request.id, ApprovalDecision::AllowAlways)
        .unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"]["outcome"]["optionId"],
        "allow-always"
    );
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: always_request.id,
            disposition: ApprovalDisposition::Allowed,
        }
    );
    session
        .set_permission_mode(PermissionMode::Interactive)
        .unwrap();
    peer.approval(json!("second"), "tool-2");
    let request = approval(&session, turn);
    session.decide(request.id, ApprovalDecision::Deny).unwrap();
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: request.id,
            disposition: ApprovalDisposition::Denied,
        }
    );
    assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], "second");
    assert_eq!(session.permission_mode(), PermissionMode::Interactive);
    peer.frame(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}));
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn codex_read_only_overrides_policy_and_restores_distinct_messages() {
    let (mut engine, peer) = mock(Handshake::Codex);
    let question = json!({"id":"input","type":"userMessage","content":[
        {"type":"text","text":"Prior question"},{"type":"image","url":"ignored"}
    ]});
    let answer = json!({"id":"answer","type":"agentMessage","text":"Prior answer"});
    engine.opening = Some((
        "thread/resume",
        json!({"thread":{"id":"codex-engine","turns":[
            {"id":"old-turn","items":[question, answer.clone(), answer]},
            {"id":"newer-turn","items":[{"id":"answer","type":"agentMessage","text":"Next answer"}]}
        ]}}),
        vec![],
    ));
    let mut config = config(Adapter::Codex);
    config.access_scope = AccessScope::ReadOnly;
    config.permission_mode = PermissionMode::AutoApprove;
    config.codex_sandbox = Some("danger-full-access".into());
    config.codex_approval_policy = Some("on-request".into());
    config.codex_extra_config.insert(
        "sandbox_workspace_write".into(),
        json!({"writable_roots":["fixture"]}),
    );
    let session = runtime([engine])
        .resume(config, EngineSessionId("codex-engine".into()))
        .unwrap();
    let open = peer.init(Adapter::Codex, "thread/resume");
    ready(&session);
    assert_eq!(open["params"]["sandbox"], "read-only");
    assert_eq!(open["params"]["approvalPolicy"], "never");
    assert!(
        open["params"]["config"]
            .get("sandbox_workspace_write")
            .is_none()
    );
    let entries = session.replayed_entries();
    assert_eq!(
        entries
            .iter()
            .map(|entry| (entry.kind, entry.text.as_deref()))
            .collect::<Vec<_>>(),
        [
            (ReplayedEntryKind::UserMessage, Some("Prior question")),
            (ReplayedEntryKind::AgentMessage, Some("Prior answer")),
            (ReplayedEntryKind::AgentMessage, Some("Next answer")),
        ]
    );
}

#[test]
fn codex_read_only_jobs_send_reserved_roots_and_honor_an_explicit_sandbox() {
    for sandbox in [None, Some("read-only")] {
        let (engine, peer) = mock(Handshake::Codex);
        let mut cfg = config(Adapter::Codex);
        cfg.access_scope = AccessScope::ReadOnly;
        cfg.permission_mode = PermissionMode::AutoApprove;
        cfg.writable_roots = vec![cfg.cwd.join("reports"), cfg.cwd.join("evidence")];
        cfg.codex_sandbox = sandbox.map(str::to_owned);
        let roots = json!(cfg.writable_roots);
        let session = runtime([engine]).start(cfg).unwrap();
        let open = peer.init(Adapter::Codex, "thread/start");
        let params = &open["params"];
        assert_eq!(params["sandbox"], sandbox.unwrap_or("workspace-write"));
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(
            params["config"]["sandbox_workspace_write"]["writable_roots"],
            if sandbox.is_none() {
                roots
            } else {
                Value::Null
            }
        );
        ready(&session);
        session.close().unwrap();
    }
}

#[test]
fn read_only_file_approvals_check_all_targets_under_both_policies() {
    use std::{fs, path::PathBuf};

    struct TestDir(PathBuf);
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let temp =
        TestDir(std::env::temp_dir().join(format!("anulus-path-approval-{}", std::process::id())));
    let checkout = temp.0.join("checkout");
    let reports = temp.0.join("reports");
    fs::create_dir_all(&checkout).unwrap();
    fs::create_dir(&reports).unwrap();
    fs::write(reports.join("existing.md"), "# Report").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&checkout, reports.join("outside")).unwrap();

    for adapter in [Adapter::Acp, Adapter::Codex] {
        let (mock, peer) = mock(if adapter == Adapter::Acp {
            ACP
        } else {
            Handshake::Codex
        });
        let mut cfg = config(adapter);
        cfg.cwd = checkout.clone();
        cfg.access_scope = AccessScope::ReadOnly;
        cfg.writable_roots = vec![reports.clone()];
        let session = runtime([mock]).start(cfg).unwrap();
        let acp = adapter == Adapter::Acp;
        peer.init(adapter, if acp { "session/new" } else { "thread/start" });
        ready(&session);
        let turn = started(&session, "check approvals");
        let prompt = peer.call(if acp { "session/prompt" } else { "turn/start" });
        if !acp {
            peer.codex_ack(&prompt, "check");
        }
        let mut cases = vec![
            (
                " EdIt ",
                json!({"locations":[{"path":"src.rs"}]}),
                json!({"changes":[{"path":"src.rs"}]}),
                false,
            ),
            ("edit", json!({}), json!({}), false),
            (
                "edit",
                json!({"rawInput":{"AbsolutePath":"../reports/../checkout/src.rs"}}),
                json!({"filePath":"../reports/../checkout/src.rs"}),
                false,
            ),
            (
                "move",
                json!({"rawInput":{"source":"src.rs","destination":"../reports/new.md"}}),
                json!({"changes":[{"path":"../reports/new.md"},{"path":"src.rs"}]}),
                false,
            ),
            (
                "delete",
                json!({"rawInput":{"paths":["../reports/existing.md","src.rs"]}}),
                json!({"path":"src.rs","grantRoot":reports}),
                false,
            ),
            (
                "edit",
                json!({"rawInput":{"files":[{"TargetFile":"../reports/nested/new.md"}]}}),
                json!({"path":"../reports/nested/new.md"}),
                true,
            ),
            (
                "edit",
                json!({"locations":[{"path":"../reports/existing.md"}]}),
                json!({"changes":[{"path":"../reports/existing.md"}]}),
                true,
            ),
            ("read", json!({}), json!({}), true),
            ("search", json!({}), json!({}), true),
            ("fetch", json!({}), json!({}), true),
            ("think", json!({}), json!({}), true),
            ("execute", json!({}), json!({}), true),
            ("", json!({}), json!({}), true),
        ];
        #[cfg(unix)]
        cases.push((
            "edit",
            json!({"rawInput":{"file_path":"../reports/outside/new.md"}}),
            json!({"filePath":"../reports/outside/new.md"}),
            false,
        ));
        for (round, mode) in [PermissionMode::AutoApprove, PermissionMode::Interactive]
            .into_iter()
            .enumerate()
        {
            session.set_permission_mode(mode).unwrap();
            for (index, (kind, tool, codex_params, allowed)) in cases.iter().enumerate() {
                let id = 100 + 100 * round + index;
                if acp {
                    let mut tool = tool.clone();
                    tool["toolCallId"] = json!("file-or-command");
                    if !kind.is_empty() {
                        tool["kind"] = json!(kind);
                    }
                    peer.frame(json!({
                        "jsonrpc":"2.0","method":"session/request_permission","id":id,"params":{
                            "sessionId":"acp-engine","toolCall":tool,"options":[
                                {"optionId":"allow","kind":"allow_once"},
                                {"optionId":"deny","kind":"reject_once"}
                            ]
                        }
                    }));
                } else {
                    let method = if matches!(
                        kind.trim().to_ascii_lowercase().as_str(),
                        "edit" | "move" | "delete"
                    ) {
                        "item/fileChange/requestApproval"
                    } else {
                        "item/commandExecution/requestApproval"
                    };
                    let mut params = codex_params.clone();
                    params["threadId"] = json!("codex-engine");
                    params["turnId"] = json!("check");
                    params["itemId"] = json!("file-or-command");
                    peer.frame(json!({"method":method,"id":id,"params":params}));
                }
                if *allowed {
                    let AgentEvent::ApprovalRequested(request) = next(&session) else {
                        panic!("missing approval for {kind} in {mode:?}");
                    };
                    if mode == PermissionMode::Interactive {
                        assert_eq!(request.turn, turn);
                        assert!(peer.outbound.try_recv().is_err());
                        session
                            .decide(request.id, ApprovalDecision::AllowOnce)
                            .unwrap();
                    }
                    assert_eq!(
                        next(&session),
                        AgentEvent::ApprovalResolved {
                            id: request.id,
                            disposition: ApprovalDisposition::Allowed,
                        }
                    );
                }
                let response = peer.outbound.recv_timeout(WAIT).unwrap();
                assert_eq!(response["id"], id);
                if acp {
                    assert_eq!(
                        response["result"]["outcome"]["optionId"],
                        if *allowed { "allow" } else { "deny" }
                    );
                } else {
                    assert_eq!(
                        response["result"]["decision"],
                        if *allowed { "accept" } else { "decline" }
                    );
                }
                assert!(session.events().try_recv().is_err());
            }
        }
        if acp {
            peer.acp_finish(&prompt, "end_turn", None);
        } else {
            peer.codex_finish("check", "completed");
        }
        finished(&session, turn, TurnStatus::Completed);
        session.close().unwrap();
    }
}

#[test]
fn matching_protocol_progress_keeps_each_turn_alive() {
    for adapter in [Adapter::Codex, Adapter::Acp] {
        let (engine, peer) = mock(if adapter == Adapter::Codex {
            Handshake::Codex
        } else {
            ACP
        });
        let clock = ManualClock::new();
        let session = runtime([engine])
            .with_clock(clock.clone())
            .with_timeouts(Timeouts {
                first_response: Duration::from_secs(12),
                turn_idle: Some(Duration::from_secs(10)),
                turn: Some(Duration::from_secs(45)),
                ..Timeouts::default()
            })
            .start(config(adapter))
            .unwrap();
        let codex = adapter == Adapter::Codex;
        peer.init(adapter, if codex { "thread/start" } else { "session/new" });
        ready(&session);
        let turn = started(&session, "Long operation");
        let prompt = peer.call(if codex {
            "turn/start"
        } else {
            "session/prompt"
        });
        if codex {
            peer.codex_ack(&prompt, "active");
        }
        // Unique request responses act as barriers without touching the active turn.
        for id in 101..104 {
            clock.advance_by(8);
            if codex {
                peer.frame(json!({"method":"item/commandExecution/outputDelta","params":{
                    "threadId":"codex-engine","turnId":"active","itemId":"command","delta":"progress"
                }}));
                peer.frame(json!({"id":id,"method":"fixture/ping","params":{}}));
            } else {
                peer.update("acp-engine", json!({"sessionUpdate":"unmapped_progress"}));
                peer.frame(json!({"jsonrpc":"2.0","id":id,"method":"fixture/ping","params":{}}));
            }
            assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], id);
        }
        if codex {
            peer.codex_finish("active", "completed");
        } else {
            peer.acp_finish(&prompt, "end_turn", None);
        }
        finished(&session, turn, TurnStatus::Completed);
    }
}

#[test]
fn text_budget_is_per_turn_even_when_session_output_exceeds_sixteen_mib() {
    let (session, peer) = acp();
    let chunk = "x".repeat(512 * 1024);
    for _ in 0..2 {
        let turn = started(&session, "Write a long answer");
        let prompt = peer.call("session/prompt");
        for _ in 0..18 {
            peer.text(&chunk);
            assert!(
                matches!(next(&session), AgentEvent::TextDelta { text, .. } if text.len() == chunk.len())
            );
        }
        peer.acp_finish(&prompt, "end_turn", None);
        finished(&session, turn, TurnStatus::Completed);
    }
    peer.close_acp(&session);
}

#[test]
fn acp_late_control_response_updates_choices_and_close_interrupts_wait() {
    for close_first in [false, true] {
        let (mut engine, peer) = mock(ACP);
        let choice = json!({"id":"model","category":"model","currentValue":"one","options":[
            {"name":"One","value":"one"},{"name":"Two","value":"two"}
        ]});
        engine.opening = Some((
            "session/new",
            json!({
                "sessionId":"acp-engine","configOptions":[choice.clone()]
            }),
            vec![],
        ));
        let session = runtime([engine])
            .with_timeouts(Timeouts {
                handshake: if close_first {
                    WAIT
                } else {
                    Duration::from_millis(100)
                },
                ..Timeouts::default()
            })
            .start(config(Adapter::Acp))
            .unwrap();
        peer.init(Adapter::Acp, "session/new");
        ready(&session);
        let stop = session.close_request();
        let (done, completed) = mpsc::channel();
        let session = std::thread::spawn(move || {
            let result = session.set_model("two");
            done.send(result).unwrap();
            session
        });
        let call = peer.call("session/set_config_option");
        if close_first {
            let begin = Instant::now();
            stop();
            assert_eq!(
                completed
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap_err()
                    .code,
                ErrorCode::TransportClosed
            );
            session.join().unwrap().close().unwrap();
            assert!(begin.elapsed() < Duration::from_secs(2));
        } else {
            assert_eq!(
                completed.recv_timeout(WAIT).unwrap().unwrap_err().code,
                ErrorCode::Timeout
            );
            let mut choice = choice;
            choice["currentValue"] = json!("two");
            peer.frame(
                json!({"jsonrpc":"2.0","id":call["id"],"result":{"configOptions":[choice]}}),
            );
            let session = session.join().unwrap();
            assert_eq!(
                control_update(&session).current_model_id.as_deref(),
                Some("two")
            );
        }
    }
}

#[test]
fn failed_cancel_send_can_be_retried_in_both_protocols() {
    for adapter in [Adapter::Acp, Adapter::Codex] {
        let codex = adapter == Adapter::Codex;
        let (mut engine, peer) = mock(if codex { Handshake::Codex } else { ACP });
        engine.fail_cancel_once = true;
        let session = runtime([engine]).start(config(adapter)).unwrap();
        peer.init(adapter, if codex { "thread/start" } else { "session/new" });
        ready(&session);
        let turn = started(&session, "Cancel this turn");
        let prompt = peer.call(if codex {
            "turn/start"
        } else {
            "session/prompt"
        });
        if codex {
            peer.codex_ack(&prompt, "cancel-this");
            peer.frame(json!({"id":214,"method":"fixture/ping","params":{}}));
            assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], 214);
        }

        assert_eq!(session.cancel(turn).unwrap_err().code, ErrorCode::QueueFull);
        session.cancel(turn).unwrap();
        peer.call(if codex {
            "turn/interrupt"
        } else {
            "session/cancel"
        });
        if codex {
            peer.codex_finish("cancel-this", "interrupted");
        } else {
            peer.acp_finish(&prompt, "cancelled", None);
        }
        finished(&session, turn, TurnStatus::Cancelled);
    }
}

#[test]
fn auto_approval_expires_stale_request_and_resolves_other_pending_requests() {
    let (session, peer, clock, turn) = timed_acp();
    let prompt = peer.call("session/prompt");
    peer.approval(json!("expired"), "old-tool");
    let expired = approval(&session, turn);
    clock.advance_by(20);
    peer.approval(json!("fresh"), "new-tool");
    let fresh = approval(&session, turn);
    clock.advance_by(6);
    session
        .set_permission_mode(PermissionMode::AutoApprove)
        .unwrap();
    let stale_response = peer.outbound.recv_timeout(WAIT).unwrap();
    let fresh_response = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(stale_response["id"], "expired");
    assert_eq!(
        stale_response["result"]["outcome"]["optionId"],
        "deny-example"
    );
    assert_eq!(fresh_response["id"], "fresh");
    assert_eq!(
        fresh_response["result"]["outcome"]["optionId"],
        "approve-example"
    );
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: expired.id,
            disposition: ApprovalDisposition::Expired
        }
    );
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: fresh.id,
            disposition: ApprovalDisposition::Allowed
        }
    );
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
}

#[test]
fn default_approval_can_wait_before_the_first_engine_response() {
    assert_eq!(Timeouts::default().approval, None);
    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    let session = runtime([engine])
        .with_clock(clock.clone())
        .with_timeouts(Timeouts {
            first_response: Duration::from_secs(5),
            ..Timeouts::default()
        })
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let turn = started(&session, "approve before output");
    let prompt = peer.call("session/prompt");
    peer.approval(json!(14), "first-tool");
    let request = approval(&session, turn);
    clock.advance_by(180);
    assert!(
        peer.outbound
            .recv_timeout(Duration::from_millis(35))
            .is_err()
    );
    session
        .decide(request.id, ApprovalDecision::AllowOnce)
        .unwrap();
    assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], 14);
    assert!(matches!(
        next(&session),
        AgentEvent::ApprovalResolved {
            disposition: ApprovalDisposition::Allowed,
            ..
        }
    ));
    clock.advance_by(4);
    activity(&session, &peer);
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn opening_config_patches_and_empty_control_replies_preserve_choices() {
    let (mut engine, peer) = mock(ACP);
    engine.opening = Some((
        "session/new",
        json!({
            "sessionId":"acp-engine",
            "configOptions":[{"id":"model","category":"model","options":[{"value":"a"},{"value":"b"}]}]
        }),
        vec![
            replay_frame(
                "other-session",
                json!({
                    "sessionUpdate":"config_option_update","configOptions":[{"category":"model","currentValue":"wrong"}]
                }),
            ),
            replay_frame(
                "acp-engine",
                json!({
                    "sessionUpdate":"config_option_update","configOptions":[{"category":"model","id":"model","currentValue":"a"}]
                }),
            ),
        ],
    ));
    let session = runtime([engine]).start(config(Adapter::Acp)).unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    assert_eq!(session.controls().current_model_id.as_deref(), Some("a"));
    peer.update("acp-engine", json!({
        "sessionUpdate":"config_options_update","configOptions":[
            {"category":"thought_level","id":"effort","currentValue":"low","options":[{"value":"low"},{"value":"high"}]}
        ]
    }));
    assert_eq!(control_update(&session).thought_levels.len(), 2);
    peer.update("acp-engine", json!({
        "sessionUpdate":"config_option_update","configOptions":[{"id":"model","currentValue":"b"}]
    }));
    let controls = control_update(&session);
    assert_eq!(controls.current_model_id.as_deref(), Some("b"));
    assert_eq!(controls.models.len(), 2);
    assert_eq!(controls.thought_levels.len(), 2);
    let (session, peer) = std::thread::scope(|scope| {
        let change = scope.spawn(move || {
            session.set_model("a").unwrap();
            session
        });
        let call = peer.call("session/set_config_option");
        peer.frame(json!({"jsonrpc":"2.0","id":call["id"],"result":{}}));
        (change.join().unwrap(), peer)
    });
    assert_eq!(
        control_update(&session).current_model_id.as_deref(),
        Some("a")
    );
    let session = std::thread::scope(|scope| {
        let change = scope.spawn(move || {
            session.set_thought_level("high").unwrap();
            session
        });
        let call = peer.call("session/set_config_option");
        peer.update("acp-engine", json!({
            "sessionUpdate":"config_option_update","configOptions":[{"id":"effort","currentValue":"low"}]
        }));
        peer.frame(json!({"jsonrpc":"2.0","id":call["id"],"result":{}}));
        change.join().unwrap()
    });
    assert_eq!(
        session.controls().current_thought_level_id.as_deref(),
        Some("low")
    );
    peer.close_acp(&session);
}

#[test]
fn acp_tool_text_accepts_large_frames_and_bounds_bytes_and_blocks() {
    let (session, peer) = acp();
    let input = "x".repeat(1024 * 1024 + 1);
    let turn = started(&session, &input);
    let prompt = peer.call("session/prompt");
    assert_eq!(
        prompt["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .len(),
        input.len()
    );
    for (blocks, expected) in [
        (
            vec!["界".repeat(400_000)],
            vec!["界".repeat((1024 * 1024) / 3)],
        ),
        (vec!["block".to_owned(); 280], vec!["block".to_owned(); 256]),
    ] {
        let mut content =
            vec![json!({"type":"content","content":{"type":"image","text":"ignored"}})];
        content.extend(
            blocks
                .into_iter()
                .map(|text| json!({"type":"content","content":{"type":"text","text":text}})),
        );
        peer.update(
            "acp-engine",
            json!({"sessionUpdate":"tool_call_update","toolCallId":"fixture","content":content}),
        );
        let AgentEvent::ToolUpdated(tool) = next(&session) else {
            panic!("missing tool event");
        };
        assert_eq!(tool.content, expected);
    }
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn codex_live_and_replayed_tools_share_titles_and_bounded_content() {
    let mut items = vec![
        json!({"type":"commandExecution","id":"cmd","command":"sample command","status":"completed","aggregatedOutput":"stdout"}),
        json!({"type":"mcpToolCall","id":"mcp","tool":"lookup","result":{"content":[{"type":"text","text":"result"}]}}),
        json!({"type":"dynamicToolCall","id":"dynamic","tool":"convert","contentItems":[{"type":"inputText","text":"converted"}]}),
        json!({"type":"webSearch","id":"web","query":"sample query"}),
        json!({"type":"fileChange","id":"one","changes":[{"path":"a.md","diff":"+ text"},{"path":"a.md"}]}),
        json!({"type":"fileChange","id":"two","changes":[{"path":"a.md"},{"path":"b.md"}]}),
        json!({"type":"fileChange","id":"three","changes":[{"path":"a.md"},{"path":"b.md"},{"path":"c.md"}]}),
        json!({"type":"fileChange","id":"more","changes":[{"path":"a.md"},{"path":"b.md"},{"path":"c.md"},{"path":"d.md"},{"path":"b.md"}]}),
        json!({"type":"fileChange","id":"fallback","filePath":"fallback.rs"}),
        json!({"type":"commandExecution","id":"bytes","command":"long","aggregatedOutput":"界".repeat(400_000)}),
    ];
    let blocks = vec![json!({"type":"text","text":"chunk"}); 270];
    items.push(json!({"type":"dynamicToolCall","id":"blocks","tool":"many","contentItems":blocks}));
    let (mut engine, peer) = mock(Handshake::Codex);
    engine.opening = Some((
        "thread/resume",
        json!({"thread":{"id":"codex-engine","turns":[{"id":"earlier","items":items}]}}),
        vec![],
    ));
    let session = runtime([engine])
        .resume(
            config(Adapter::Codex),
            EngineSessionId("codex-engine".into()),
        )
        .unwrap();
    peer.init(Adapter::Codex, "thread/resume");
    ready(&session);
    let entries = session.replayed_entries();
    let turn = started(&session, "show tools");
    let prompt = peer.call("turn/start");
    peer.codex_ack(&prompt, "current");
    let titles = [
        "sample command",
        "lookup",
        "convert",
        "sample query",
        "a.md",
        "a.md, b.md",
        "a.md, b.md, c.md",
        "a.md, b.md (+2)",
        "fallback.rs",
        "long",
        "many",
    ];
    assert_eq!(entries.len(), items.len());
    for (index, (item, replay)) in items.into_iter().zip(entries).enumerate() {
        peer.frame(json!({
            "method":"item/completed","params":{"threadId":"codex-engine","turnId":"current","item":item}
        }));
        let AgentEvent::ToolUpdated(live) = next(&session) else {
            panic!("missing live tool {index}");
        };
        assert_eq!(live.kind, replay.tool_kind);
        assert_eq!(
            live.status.as_deref(),
            replay.status.as_deref().or(Some("completed"))
        );
        assert_eq!(live.title.as_deref(), Some(titles[index]));
        assert_eq!(live.title, replay.title);
        assert_eq!(live.content, replay.content);
        match index {
            0 => assert_eq!(live.content, ["stdout"]),
            1 => assert_eq!(live.content, ["result"]),
            2 => assert_eq!(live.content, ["converted"]),
            4 => assert_eq!(live.content, ["+ text"]),
            9 => assert_eq!(live.content[0].len(), 1024 * 1024 - 1),
            10 => assert_eq!(live.content.len(), 256),
            _ => assert!(live.content.is_empty()),
        }
    }
    peer.codex_finish("current", "completed");
    finished(&session, turn, TurnStatus::Completed);
    session.close().unwrap();
}

#[test]
fn acp_opening_waits_for_trailing_config_option_update_and_applies_model_and_thought_level() {
    let (engine, peer) = mock(Handshake::Silent);
    let clock = ManualClock::new();
    let runtime = runtime([engine]).with_clock(clock);
    let run = std::thread::spawn(move || {
        let mut cfg = config(Adapter::Acp);
        cfg.model = Some("target-model".into());
        cfg.thought_level = Some("high".into());
        runtime.start(cfg).unwrap()
    });
    let init = peer.call("initialize");
    peer.frame(json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}));
    let open = peer.call("session/new");
    peer.frame(json!({"jsonrpc":"2.0","id":open["id"],"result":{
        "sessionId":"acp-engine","configOptions":[]
    }}));
    // Confirm the worker is inside the opening grace loop and pumps client callbacks.
    peer.frame(json!({"jsonrpc":"2.0","id":"grace-ping","method":"fixture/ping","params":{}}));
    let ping_reply = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(ping_reply["id"], "grace-ping");
    assert_eq!(ping_reply["error"]["code"], -32601);
    assert!(
        peer.outbound
            .recv_timeout(Duration::from_millis(25))
            .is_err()
    );

    let model_opt = json!({
        "id":"model-choice","category":"model","currentValue":"default-model",
        "options":[{"name":"Default","value":"default-model"},{"name":"Target","value":"target-model"}]
    });
    let effort_opt = json!({
        "id":"effort-choice","category":"thought_level","currentValue":"low",
        "options":[{"name":"Low","value":"low"},{"name":"High","value":"high"}]
    });
    peer.update(
        "acp-engine",
        json!({"sessionUpdate":"config_option_update","configOptions":[model_opt.clone(), effort_opt.clone()]}),
    );

    let set_model = peer.call("session/set_config_option");
    assert_eq!(
        set_model["params"],
        json!({"sessionId":"acp-engine","configId":"model-choice","value":"target-model"})
    );
    let mut updated_model = model_opt;
    updated_model["currentValue"] = json!("target-model");
    peer.frame(json!({"jsonrpc":"2.0","id":set_model["id"],"result":{
        "configOptions":[updated_model.clone(), effort_opt.clone()]
    }}));

    let set_effort = peer.call("session/set_config_option");
    assert_eq!(
        set_effort["params"],
        json!({"sessionId":"acp-engine","configId":"effort-choice","value":"high"})
    );
    let mut updated_effort = effort_opt;
    updated_effort["currentValue"] = json!("high");
    peer.frame(json!({"jsonrpc":"2.0","id":set_effort["id"],"result":{
        "configOptions":[updated_model, updated_effort]
    }}));

    let session = run.join().unwrap();
    let (identity, _) = ready(&session);
    assert_eq!(
        identity.model.session_confirmed,
        Some(ModelId("target-model".into()))
    );
    let controls = session.controls();
    assert_eq!(controls.current_model_id.as_deref(), Some("target-model"));
    assert_eq!(controls.current_thought_level_id.as_deref(), Some("high"));
    session.close().unwrap();
}

#[test]
fn acp_opening_probes_set_config_option_after_grace_and_enters_ready() {
    for (opening_current_model, return_options, notify_option, expected_model) in [
        (None, true, None, "probed-model"),
        (None, false, None, "probed-model"),
        (Some("default-model"), false, None, "probed-model"),
        (
            Some("default-model"),
            false,
            Some(json!({"id":"model","category":"model","currentValue":"notified-model"})),
            "notified-model",
        ),
        (
            Some("default-model"),
            false,
            Some(json!({
                "id":"model","name":"Model","type":"select","currentValue":"notified-model",
                "options":[{"value":"notified-model","name":"Notified"}]
            })),
            "notified-model",
        ),
        (
            Some("default-model"),
            false,
            Some(json!({"id":"model","currentValue":"notified-model"})),
            "notified-model",
        ),
        (
            Some("default-model"),
            false,
            Some(json!({"id":"model","category":"mode","currentValue":"code"})),
            "probed-model",
        ),
    ] {
        let (engine, peer) = mock(Handshake::Silent);
        let clock = ManualClock::new();
        let runtime = runtime([engine]).with_clock(clock.clone());
        let run = std::thread::spawn(move || {
            let mut cfg = config(Adapter::Acp);
            cfg.model = Some("probed-model".into());
            cfg.thought_level = Some("high".into());
            runtime.start(cfg).unwrap()
        });
        let init = peer.call("initialize");
        peer.frame(json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}));
        let open = peer.call("session/new");
        let open_result = match opening_current_model {
            Some(current) => json!({"sessionId":"acp-engine","currentModelId":current}),
            None => json!({"sessionId":"acp-engine"}),
        };
        peer.frame(json!({"jsonrpc":"2.0","id":open["id"],"result":open_result}));
        peer.frame(json!({"jsonrpc":"2.0","id":"barrier","method":"fixture/ping","params":{}}));
        assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], "barrier");
        assert!(
            peer.outbound
                .recv_timeout(Duration::from_millis(25))
                .is_err()
        );

        clock.advance_by(3);
        let probe = peer.call("session/set_config_option");
        assert_eq!(
            probe["params"],
            json!({"sessionId":"acp-engine","configId":"model","value":"probed-model"})
        );
        if let Some(option) = notify_option {
            peer.update(
                "acp-engine",
                json!({"sessionUpdate":"config_option_update","configOptions":[option]}),
            );
        }
        if return_options {
            let model_opt = json!({
                "id":"model","category":"model","currentValue":"probed-model",
                "options":[{"name":"Probed","value":"probed-model"}]
            });
            let effort_opt = json!({
                "id":"effort","category":"thought_level","currentValue":"low",
                "options":[{"name":"Low","value":"low"},{"name":"High","value":"high"}]
            });
            peer.frame(json!({"jsonrpc":"2.0","id":probe["id"],"result":{
                "configOptions":[model_opt, effort_opt]
            }}));
            let set_effort = peer.call("session/set_config_option");
            assert_eq!(
                set_effort["params"],
                json!({"sessionId":"acp-engine","configId":"effort","value":"high"})
            );
            peer.frame(json!({"jsonrpc":"2.0","id":set_effort["id"],"result":{}}));
        } else {
            peer.frame(json!({"jsonrpc":"2.0","id":probe["id"],"result":{}}));
        }

        let session = run.join().unwrap();
        let (identity, _) = ready(&session);
        assert_eq!(
            identity.model.session_confirmed,
            Some(ModelId(expected_model.into()))
        );
        assert_eq!(
            session.controls().current_model_id.as_deref(),
            Some(expected_model)
        );
        if return_options {
            assert_eq!(
                session.controls().current_thought_level_id.as_deref(),
                Some("high")
            );
        }
        session.close().unwrap();
    }
}

#[test]
fn acp_opening_probe_maps_unsupported_errors_and_preserves_other_protocol_errors() {
    for (code, message, expected_code, expected_stage) in [
        (
            -32601,
            "Method not found",
            ErrorCode::UnsupportedCapability,
            "acp_model",
        ),
        (
            -32602,
            "Unknown configId: model",
            ErrorCode::UnsupportedCapability,
            "acp_model",
        ),
        (
            -32000,
            "Unknown configId: model",
            ErrorCode::ProtocolError,
            "session/set_config_option",
        ),
        (
            -32000,
            "Invalid configuration value: model is not supported for your account",
            ErrorCode::ProtocolError,
            "session/set_config_option",
        ),
        (
            -32000,
            "Invalid configuration value: model is unavailable for your account",
            ErrorCode::ProtocolError,
            "session/set_config_option",
        ),
        (
            429,
            "Quota exhausted",
            ErrorCode::ProtocolError,
            "session/set_config_option",
        ),
    ] {
        let (engine, peer) = mock(Handshake::Silent);
        let clock = ManualClock::new();
        let runtime = runtime([engine]).with_clock(clock.clone());
        let started_at = Instant::now();
        let run = std::thread::spawn(move || {
            let mut cfg = config(Adapter::Acp);
            cfg.model = Some("target-model".into());
            runtime.start(cfg)
        });
        let init = peer.call("initialize");
        peer.frame(json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}));
        let open = peer.call("session/new");
        peer.frame(json!({"jsonrpc":"2.0","id":open["id"],"result":{"sessionId":"acp-engine"}}));
        peer.frame(json!({"jsonrpc":"2.0","id":"barrier","method":"fixture/ping","params":{}}));
        assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], "barrier");

        clock.advance_by(3);
        let probe = peer.call("session/set_config_option");
        assert_eq!(
            probe["params"],
            json!({"sessionId":"acp-engine","configId":"model","value":"target-model"})
        );
        peer.frame(json!({
            "jsonrpc":"2.0","id":probe["id"],"error":{"code":code,"message":message}
        }));

        let error = run.join().unwrap().err().unwrap();
        assert_eq!((error.code, error.stage), (expected_code, expected_stage));
        if expected_code == ErrorCode::ProtocolError {
            assert_eq!(error.protocol_code, Some(code));
            assert_eq!(error.detail.as_deref(), Some(message));
        }
        assert!(started_at.elapsed() < WAIT);
    }
}

#[test]
fn probe_reads_bounded_initialize_metadata_without_other_requests() {
    let methods = (0..20)
        .map(|index| json!({"id":format!("method-{index}"),"description":"ignored","credential":"ignored"}))
        .collect::<Vec<_>>();
    for (adapter, result, name, version, title) in [
        (
            Adapter::Acp,
            json!({"protocolVersion":1,"agentInfo":{"name":" Example ","version":"1.2","title":"界".repeat(100)},
                "agentCapabilities":{"loadSession":true,"mcpCapabilities":{"http":true}},
                "authMethods":methods}),
            "Example",
            "1.2",
            Some("界".repeat(85)),
        ),
        (
            Adapter::Codex,
            json!({"serverInfo":{"name":"Server","version":"2.1","title":"Server title"},"userAgent":"Fallback/0.1"}),
            "Server",
            "2.1",
            Some("Server title".into()),
        ),
        (
            Adapter::Codex,
            json!({"userAgent":"Fallback/2.3"}),
            "Fallback",
            "2.3",
            None,
        ),
    ] {
        let (engine, peer) = mock(Handshake::Silent);
        let outcome = std::thread::scope(|scope| {
            let worker = scope.spawn(move || runtime([engine]).probe(config(adapter)));
            let request = peer.call("initialize");
            let mut response = json!({"id":request["id"],"result":result});
            if adapter == Adapter::Acp {
                response["jsonrpc"] = json!("2.0");
                peer.approval(json!("unexpected"), "initialize-only");
            }
            peer.frame(response);
            worker.join().unwrap().unwrap()
        });
        assert_eq!(outcome.adapter, adapter);
        assert_eq!(outcome.server.name.as_deref(), Some(name));
        assert_eq!(outcome.server.version.as_deref(), Some(version));
        assert_eq!(outcome.server.title, title);
        assert!(outcome.capabilities.mcp_stdio);
        if adapter == Adapter::Acp {
            assert!(outcome.capabilities.load_session);
            assert!(outcome.capabilities.mcp_http);
            assert_eq!(
                outcome.auth_methods,
                (0..16)
                    .map(|index| format!("method-{index}"))
                    .collect::<Vec<_>>()
            );
        } else {
            assert!(outcome.capabilities.resume_session);
            assert!(outcome.auth_methods.is_empty());
        }
        assert!(peer.outbound.try_recv().is_err());
        assert!(peer.shutdown_timeouts.lock().unwrap().is_some());
    }
}

#[test]
fn acp_auth_required_is_stable_at_each_opening_stage() {
    for (stage, load, resume) in [
        ("initialize", false, false),
        ("session/new", false, false),
        ("session/load", true, true),
        ("session/resume", false, true),
    ] {
        let (engine, peer) = mock(Handshake::Silent);
        let error = std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let runtime = runtime([engine]);
                let config = config(Adapter::Acp);
                if resume {
                    runtime
                        .resume(config, EngineSessionId("previous".into()))
                        .err()
                } else {
                    runtime.start(config).err()
                }
            });
            let initialize = peer.call("initialize");
            let request = if stage == "initialize" {
                initialize
            } else {
                peer.frame(json!({"jsonrpc":"2.0","id":initialize["id"],"result":{
                    "protocolVersion":1,"agentCapabilities":{"loadSession":load,"sessionCapabilities":{"resume":resume}}
                }}));
                peer.call(stage)
            };
            peer.frame(json!({"jsonrpc":"2.0","id":request["id"],"error":{
                "code":-32000,"message":"sample remote detail"
            }}));
            worker.join().unwrap().unwrap()
        });
        assert_eq!(
            (error.code, error.stage, error.protocol_code),
            (ErrorCode::ProtocolError, "auth_required", Some(-32000))
        );
        assert!(error.detail.is_none());
    }
}

#[test]
fn probe_reaps_transport_on_eof_and_version_mismatch() {
    for eof in [false, true] {
        let (engine, peer) = mock(Handshake::Silent);
        let error = std::thread::scope(|scope| {
            let worker = scope.spawn(move || runtime([engine]).probe(config(Adapter::Acp)));
            let request = peer.call("initialize");
            if eof {
                peer.inbound.send(TransportEvent::Eof).unwrap();
            } else {
                peer.frame(
                    json!({"jsonrpc":"2.0","id":request["id"],"result":{"protocolVersion":2}}),
                );
            }
            worker.join().unwrap().unwrap_err()
        });
        let expected = if eof {
            (ErrorCode::TransportClosed, "eof")
        } else {
            (ErrorCode::UnsupportedCapability, "acp_version")
        };
        assert_eq!((error.code, error.stage), expected);
        assert!(peer.outbound.try_recv().is_err());
        assert!(peer.shutdown_timeouts.lock().unwrap().is_some());
    }
}

#[test]
fn acp_mixed_content_replays_user_text_but_ignores_live_echoes() {
    let mixed =
        json!([{"text":"one"},{"type":"image","text":"ignored"},{"type":"text","text":" two"}]);
    let user = json!({"sessionUpdate":"user_message_chunk","content":mixed});
    let thought = json!({"sessionUpdate":"agent_thought_chunk","content":mixed});
    let answer = json!({"sessionUpdate":"agent_message_chunk","content":{"text":"answer"}});
    let tool_content = json!([
        {"type":"content","content":{"type":"text","text":"nested"}},
        {"type":"text","text":"direct"},
        {"type":"diff","path":"file.txt","oldText":"old","newText":"new"},
        {"type":"terminal","terminalId":"terminal-1"}
    ]);
    let tool =
        json!({"sessionUpdate":"tool_call_update","toolCallId":"mixed","content":tool_content});
    let sid = "acp-engine";
    let (session, peer) = resume_with_replay(
        [&user, &thought, &answer, &tool]
            .into_iter()
            .map(|update| replay_frame(sid, update.clone()))
            .collect(),
    );
    let entries = session.replayed_entries();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].kind, ReplayedEntryKind::UserMessage);
    assert_eq!(entries[0].text.as_deref(), Some("one two"));
    assert_eq!(entries[1].kind, ReplayedEntryKind::AgentThought);
    assert_eq!(entries[1].text.as_deref(), Some("one two"));
    assert_eq!(entries[2].text.as_deref(), Some("answer"));
    assert_eq!(
        entries[3].content,
        ["nested", "direct", "file.txt\n- old\n+ new", "terminal-1"]
    );

    let turn = started(&session, "question");
    let prompt = peer.call("session/prompt");
    for update in [user, thought, answer, tool] {
        peer.update(sid, update);
    }
    let mut thought = String::new();
    while thought.len() < "one two".len() {
        match next(&session) {
            AgentEvent::ThoughtDelta { text, .. } => thought.push_str(&text),
            event => panic!("expected thought delta, got {event:?}"),
        }
    }
    assert_eq!(thought, "one two");
    assert!(matches!(next(&session), AgentEvent::TextDelta { text, .. } if text == "answer"));
    assert!(
        matches!(next(&session), AgentEvent::ToolUpdated(tool) if tool.content == entries[3].content)
    );
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn acp_diff_stops_when_the_next_utf8_character_does_not_fit() {
    let prefix = "a".repeat(1024 * 1024 - 1);
    let content = json!([
        {"type":"text","text":prefix},
        {"type":"diff","path":"界.txt","newText":"new"},
        {"type":"text","text":"z"}
    ]);
    let tool = json!({"sessionUpdate":"tool_call_update","toolCallId":"utf8","content":content});
    let (session, peer) = resume_with_replay(vec![replay_frame("acp-engine", tool.clone())]);
    assert_eq!(session.replayed_entries()[0].content, [prefix.as_str()]);
    let turn = started(&session, "question");
    let prompt = peer.call("session/prompt");
    peer.update("acp-engine", tool);
    assert!(
        matches!(next(&session), AgentEvent::ToolUpdated(tool) if tool.content == [prefix.as_str()])
    );
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn acp_string_raw_input_enforces_read_only_paths_and_fails_closed_on_invalid_or_over_budget() {
    use std::{fs, path::PathBuf};

    struct TestDir(PathBuf);
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let temp =
        TestDir(std::env::temp_dir().join(format!("anulus-str-rawinput-{}", std::process::id())));
    let checkout = temp.0.join("checkout");
    let reports = temp.0.join("reports");
    fs::create_dir_all(&checkout).unwrap();
    fs::create_dir(&reports).unwrap();
    fs::write(reports.join("existing.md"), "# Report").unwrap();

    let (mock, peer) = mock(ACP);
    let mut cfg = config(Adapter::Acp);
    cfg.cwd = checkout;
    cfg.access_scope = AccessScope::ReadOnly;
    cfg.permission_mode = PermissionMode::AutoApprove;
    cfg.writable_roots = vec![reports];
    let session = runtime([mock]).start(cfg).unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let turn = started(&session, "string rawInput checks");
    let prompt = peer.call("session/prompt");

    let mut deep = json!("../reports/existing.md");
    for _ in 0..20 {
        deep = json!([deep]);
    }
    let too_many_paths: Vec<String> = (0..257)
        .map(|i| format!("../reports/file-{i}.md"))
        .collect();

    let cases = [
        (
            "outside-path-in-json-string-with-allowed-location",
            json!({
                "kind":"edit",
                "locations":[{"path":"../reports/existing.md"}],
                "rawInput": json!({"file_path":"src.rs"}).to_string(),
            }),
            false,
        ),
        (
            "invalid-non-empty-string-raw-input-fails-closed",
            json!({
                "kind":"edit",
                "locations":[{"path":"../reports/existing.md"}],
                "rawInput": "{not valid json",
            }),
            false,
        ),
        (
            "non-object-json-string-raw-input-fails-closed",
            json!({
                "kind":"edit",
                "locations":[{"path":"../reports/existing.md"}],
                "rawInput": "\"../reports/existing.md\"",
            }),
            false,
        ),
        (
            "too-many-paths-fails-closed",
            json!({
                "kind":"edit",
                "rawInput": json!({"paths": too_many_paths}).to_string(),
            }),
            false,
        ),
        (
            "excessive-nesting-depth-fails-closed",
            json!({
                "kind":"edit",
                "rawInput": {"paths": deep},
            }),
            false,
        ),
        (
            "valid-in-root-json-string-raw-input-allowed",
            json!({
                "kind":"edit",
                "rawInput": json!({"file_path":"../reports/new.md"}).to_string(),
            }),
            true,
        ),
        (
            "valid-in-root-location-with-empty-string-raw-input-allowed",
            json!({
                "kind":"edit",
                "locations":[{"path":"../reports/existing.md"}],
                "rawInput": "   ",
            }),
            true,
        ),
    ];

    for (index, (label, mut tool, allowed)) in cases.into_iter().enumerate() {
        let id = format!("str-case-{index}");
        tool["toolCallId"] = json!("edit-call");
        peer.frame(json!({
            "jsonrpc":"2.0","method":"session/request_permission","id":id,"params":{
                "sessionId":"acp-engine","toolCall":tool,"options":[
                    {"optionId":"allow","kind":"allow_once"},
                    {"optionId":"deny","kind":"reject_once"}
                ]
            }
        }));
        if allowed {
            let AgentEvent::ApprovalRequested(request) = next(&session) else {
                panic!("expected ApprovalRequested for {label}");
            };
            assert_eq!(
                next(&session),
                AgentEvent::ApprovalResolved {
                    id: request.id,
                    disposition: ApprovalDisposition::Allowed
                }
            );
        }
        let response = peer.outbound.recv_timeout(WAIT).unwrap();
        assert_eq!(response["id"], id, "{label}");
        assert_eq!(
            response["result"]["outcome"]["optionId"],
            if allowed { "allow" } else { "deny" },
            "{label}"
        );
        assert!(session.events().try_recv().is_err(), "{label}");
    }

    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn inbound_approval_budgets_reject_oversized_ids_and_options_and_allow_reusing_completed_ids() {
    let (session, peer) = acp();
    let turn = started(&session, "approval budgets and id reuse");
    let prompt = peer.call("session/prompt");

    // 1. Oversized wire ID (> 4096 bytes) on an approval request is immediately declined.
    let huge_id = "x".repeat(4097);
    peer.approval(json!(huge_id), "tool-huge");
    let response = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(response["id"], huge_id);
    assert_eq!(
        response["result"],
        json!({"outcome":{"outcome":"cancelled"}})
    );
    assert!(session.events().try_recv().is_err());

    // 2. Excessive approval option count (> 64) is immediately declined.
    let too_many_options: Vec<_> = (0..65)
        .map(|i| json!({"optionId":format!("opt-{i}"),"kind":"allow_once","name":"Allow"}))
        .collect();
    peer.frame(json!({
        "jsonrpc":"2.0","method":"session/request_permission","id":"too-many-opts","params":{
            "sessionId":"acp-engine",
            "toolCall":{"toolCallId":"tool-opts","title":"Big"},
            "options":too_many_options
        }
    }));
    let response = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(response["id"], "too-many-opts");
    assert_eq!(
        response["result"],
        json!({"outcome":{"outcome":"cancelled"}})
    );
    assert!(session.events().try_recv().is_err());

    // 3. Long approval title and option label are bounded to 4096 bytes,
    //    duplicate pending ID is ignored, and reusing the same ID after completion works.
    let long_title = "t".repeat(5000);
    let long_label = "l".repeat(5000);
    let send_reused_approval = |tool_id: &str| {
        peer.frame(json!({
            "jsonrpc":"2.0","method":"session/request_permission","id":"reused-id","params":{
                "sessionId":"acp-engine",
                "toolCall":{"toolCallId":tool_id,"title":long_title},
                "options":[
                    {"optionId":"allow","kind":"allow_once","name":long_label},
                    {"optionId":"deny","kind":"reject_once","name":"Deny"}
                ]
            }
        }));
    };
    send_reused_approval("tool-first");
    let first = approval(&session, turn);
    assert_eq!(first.title.as_deref().map(str::len), Some(4096));
    assert_eq!(first.options[0].label.len(), 4096);
    // Duplicate while still pending must be ignored.
    send_reused_approval("tool-duplicate-pending");
    assert!(
        session
            .events()
            .recv_timeout(Duration::from_millis(30))
            .is_err()
    );
    session
        .decide(first.id, ApprovalDecision::AllowOnce)
        .unwrap();
    let reply = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(reply["id"], "reused-id");
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: first.id,
            disposition: ApprovalDisposition::Allowed
        }
    );

    // Reusing the same JSON-RPC request ID after completion must succeed.
    send_reused_approval("tool-second");
    let second = approval(&session, turn);
    assert_ne!(second.id, first.id);
    session.decide(second.id, ApprovalDecision::Deny).unwrap();
    let reply = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(reply["id"], "reused-id");
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: second.id,
            disposition: ApprovalDisposition::Denied
        }
    );

    // Same for user input: reusing a completed wire ID must succeed.
    let schema = json!({"properties":{"q":{"type":"string"}}});
    acp_input(&peer, "reused-id", schema.clone());
    let first_input = user_input(&session, turn);
    session
        .respond_user_input(
            first_input.id,
            UserInputResponse::Submit(vec![answer("q", &["one"])]),
        )
        .unwrap();
    assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], "reused-id");
    user_input_resolved(&session, first_input.id, UserInputDisposition::Submitted);

    acp_input(&peer, "reused-id", schema);
    let second_input = user_input(&session, turn);
    assert_ne!(second_input.id, first_input.id);
    session
        .respond_user_input(second_input.id, UserInputResponse::Decline)
        .unwrap();
    assert_eq!(peer.outbound.recv_timeout(WAIT).unwrap()["id"], "reused-id");
    user_input_resolved(&session, second_input.id, UserInputDisposition::Declined);

    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn codex_read_only_clamps_danger_full_access_and_never_policy_with_writable_roots() {
    for mode in [PermissionMode::AutoApprove, PermissionMode::Interactive] {
        for (configured_sandbox, expected_sandbox, expects_roots) in [
            (Some("danger-full-access"), "workspace-write", true),
            (Some("workspace-write"), "workspace-write", true),
            (Some("read-only"), "read-only", false),
            (None, "workspace-write", true),
        ] {
            let (engine, peer) = mock(Handshake::Codex);
            let mut cfg = config(Adapter::Codex);
            cfg.access_scope = AccessScope::ReadOnly;
            cfg.permission_mode = mode;
            cfg.writable_roots = vec![cfg.cwd.join("reports"), cfg.cwd.join("evidence")];
            cfg.codex_sandbox = configured_sandbox.map(str::to_owned);
            cfg.codex_approval_policy = Some("never".into());
            let roots = json!(cfg.writable_roots);
            assert_eq!(cfg.effective_codex_approval_policy(), "on-request");
            let session = runtime([engine]).start(cfg).unwrap();
            let open = peer.init(Adapter::Codex, "thread/start");
            let params = &open["params"];
            assert_eq!(params["sandbox"], expected_sandbox);
            assert_eq!(params["approvalPolicy"], "on-request");
            assert_eq!(
                params["config"]["sandbox_workspace_write"]["writable_roots"],
                if expects_roots { roots } else { Value::Null }
            );
            ready(&session);
            session.close().unwrap();
        }
    }
}

#[test]
fn codex_cancel_before_turn_id_arms_cancel_grace_and_interrupts_when_id_arrives() {
    // Case A: turn/start never returns a turnId; cancel grace still expires after timeouts.cancel.
    {
        let (engine, peer) = mock(Handshake::Codex);
        let clock = ManualClock::new();
        let session = runtime([engine])
            .with_clock(clock.clone())
            .with_timeouts(Timeouts {
                cancel: Duration::from_secs(5),
                first_response: Duration::from_secs(300),
                ..Timeouts::default()
            })
            .start(config(Adapter::Codex))
            .unwrap();
        peer.init(Adapter::Codex, "thread/start");
        ready(&session);
        let turn = started(&session, "hang before turn id");
        let _prompt = peer.call("turn/start");

        session.cancel(turn).unwrap();
        assert_eq!(session.state(), SessionState::Cancelling);
        assert!(peer.outbound.try_recv().is_err());

        clock.advance_by(5);
        assert!(matches!(
            next(&session),
            AgentEvent::TurnFinished {
                turn: actual,
                status: TurnStatus::Failed,
                ..
            } if actual == turn
        ));
        assert!(matches!(
            next(&session),
            AgentEvent::Error(error)
                if error.code == ErrorCode::Timeout && error.stage == "cancel"
        ));
        assert!(matches!(next(&session), AgentEvent::Exited(exit) if !exit.requested));
    }

    // Case B: turnId arrives before cancel grace expires; turn/interrupt is sent immediately.
    {
        let (engine, peer) = mock(Handshake::Codex);
        let clock = ManualClock::new();
        let session = runtime([engine])
            .with_clock(clock.clone())
            .with_timeouts(Timeouts {
                cancel: Duration::from_secs(5),
                first_response: Duration::from_secs(300),
                ..Timeouts::default()
            })
            .start(config(Adapter::Codex))
            .unwrap();
        peer.init(Adapter::Codex, "thread/start");
        ready(&session);
        let turn = started(&session, "late turn id");
        let prompt = peer.call("turn/start");

        session.cancel(turn).unwrap();
        assert_eq!(session.state(), SessionState::Cancelling);
        clock.advance_by(1);
        peer.codex_ack(&prompt, "late-turn");
        let interrupt = peer.call("turn/interrupt");
        assert_eq!(interrupt["params"]["turnId"], "late-turn");
        peer.codex_finish("late-turn", "interrupted");
        finished(&session, turn, TurnStatus::Cancelled);
        assert_eq!(session.state(), SessionState::Ready);
    }
}

#[test]
fn codex_model_discovery_falls_back_invalid_startup_thought_level() {
    for (default_effort, expected) in [(Some("low"), Some("low")), (None, None)] {
        let (mut engine, peer) = mock(Handshake::Codex);
        engine.opening = Some((
            "thread/start",
            json!({"thread":{"id":"codex-engine"},"model":"first"}),
            vec![],
        ));
        let mut cfg = config(Adapter::Codex);
        cfg.thought_level = Some("unsupported-effort".into());
        let session = runtime([engine]).start(cfg).unwrap();
        peer.init(Adapter::Codex, "thread/start");
        ready(&session);
        assert_eq!(
            session.controls().current_thought_level_id.as_deref(),
            Some("unsupported-effort")
        );

        let list = peer.call("model/list");
        let mut model_entry = json!({
            "id":"first",
            "model":"first",
            "supportedReasoningEfforts":[
                {"reasoningEffort":"low"},
                {"reasoningEffort":"high"}
            ]
        });
        if let Some(default_effort) = default_effort {
            model_entry["defaultReasoningEffort"] = json!(default_effort);
        }
        peer.frame(json!({"id":list["id"],"result":{"data":[model_entry]}}));
        let controls = control_update(&session);
        assert_eq!(controls.current_thought_level_id.as_deref(), expected);

        let turn = started(&session, "after fallback");
        let prompt = peer.call("turn/start");
        assert_eq!(
            prompt["params"].get("effort").and_then(Value::as_str),
            expected
        );
        peer.codex_ack(&prompt, "fallback-turn");
        peer.codex_finish("fallback-turn", "completed");
        finished(&session, turn, TurnStatus::Completed);
    }
}

#[test]
fn acp_step_tool_reclassification_clears_active_tool_for_turn_idle() {
    for with_steps in [true, false] {
        let (engine, peer) = mock(ACP);
        let clock = ManualClock::new();
        let session = runtime([engine])
            .with_clock(clock.clone())
            .with_timeouts(Timeouts {
                turn_idle: Some(Duration::from_secs(10)),
                turn: None,
                ..Timeouts::default()
            })
            .start(config(Adapter::Acp))
            .unwrap();
        peer.init(Adapter::Acp, "session/new");
        ready(&session);
        let turn = started(&session, "streaming step tool");
        let prompt = peer.call("session/prompt");

        // Initial frame arrives without a title, so it is tracked as an active tool.
        peer.update(
            "acp-engine",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "step-call",
                "status": "in_progress"
            }),
        );
        assert!(matches!(next(&session), AgentEvent::ToolUpdated(_)));

        // While tracked as an active tool, turn_idle stays paused.
        clock.advance_by(20);
        peer.frame(
            json!({"jsonrpc":"2.0","id":"while-active","method":"fixture/barrier","params":{}}),
        );
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap()["id"],
            "while-active"
        );
        assert!(
            session
                .events()
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );

        // Follow-up frame identifies the call as update_steps (Plan or Silent) and clears active tool.
        let mut follow_up = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "step-call",
            "title": "Run update_steps",
            "status": "completed"
        });
        if with_steps {
            follow_up["rawInput"] = json!({"steps":[{"title":"Inspect","status":"completed"}]});
        }
        peer.update("acp-engine", follow_up);
        if with_steps {
            assert!(matches!(next(&session), AgentEvent::PlanUpdated { .. }));
        } else {
            peer.frame(
                json!({"jsonrpc":"2.0","id":"after-silent","method":"fixture/barrier","params":{}}),
            );
            assert_eq!(
                peer.outbound.recv_timeout(WAIT).unwrap()["id"],
                "after-silent"
            );
        }

        // Now turn_idle must resume and fire after 10 seconds of silence.
        clock.advance_by(10);
        peer.call("session/cancel");
        clock.advance_by(1);
        peer.acp_finish(&prompt, "cancelled", None);
        expect_turn_timeout(&session, turn, "turn_idle");
        assert_eq!(session.state(), SessionState::Ready);
        peer.close_acp(&session);
    }
}

#[test]
fn acp_load_replay_aligns_with_step_tool_outcome_and_ignores_missing_tool_call_id() {
    let frames = vec![
        replay_text("acp-engine", "agent_message_chunk", "Hello "),
        // Malformed tool frame without toolCallId must not split adjacent agent text.
        replay_frame(
            "acp-engine",
            json!({"sessionUpdate": "tool_call", "title": "broken"}),
        ),
        replay_text("acp-engine", "agent_message_chunk", "world"),
        // Step tool with steps (Plan) and silent step tool must not emit Tool entries.
        replay_frame(
            "acp-engine",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "step-plan",
                "title": "Run update_steps",
                "status": "completed",
                "rawInput": {"steps": [{"title": "Inspect", "status": "completed"}]}
            }),
        ),
        // Placeholder tool_call later reclassified into update_plan must be removed from Tool entries.
        replay_frame(
            "acp-engine",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "step-late",
                "status": "in_progress"
            }),
        ),
        replay_frame(
            "acp-engine",
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "step-late",
                "title": "Run update_plan",
                "status": "completed"
            }),
        ),
        // Failed step tool must remain a visible Tool entry (matching live ACP).
        replay_frame(
            "acp-engine",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "step-failed",
                "title": "Run todowrite",
                "status": "failed"
            }),
        ),
    ];
    let (session, peer) = resume_with_replay(frames);
    let entries = session.replayed_entries();
    assert_eq!(entries.len(), 2, "unexpected replayed entries: {entries:?}");
    assert_eq!(entries[0].kind, ReplayedEntryKind::AgentMessage);
    assert_eq!(entries[0].text.as_deref(), Some("Hello world"));
    assert_eq!(entries[1].kind, ReplayedEntryKind::Tool);
    assert_eq!(entries[1].id, "step-failed");
    assert_eq!(entries[1].status.as_deref(), Some("failed"));
    peer.close_acp(&session);
}

#[test]
fn long_approval_wait_is_deducted_from_total_turn_timeout() {
    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    let session = runtime([engine])
        .with_clock(clock.clone())
        .with_timeouts(Timeouts {
            turn: Some(Duration::from_secs(10)),
            turn_idle: None,
            approval: Some(Duration::from_secs(60)),
            ..Timeouts::default()
        })
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);

    let turn = started(&session, "approval wait test");
    let prompt = peer.call("session/prompt");
    // 5s of active work before approval arrives.
    clock.advance_by(5);
    activity(&session, &peer);

    // Approval waits 30s (3x the total turn budget of 10s).
    peer.approval(json!("slow-approval"), "command");
    let req = approval(&session, turn);
    clock.advance_by(30);
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    assert!(
        session
            .events()
            .recv_timeout(Duration::from_millis(30))
            .is_err(),
        "turn timeout must not fire while waiting on approval"
    );

    // Approving after 30s leaves 5s of turn budget remaining.
    session.decide(req.id, ApprovalDecision::AllowOnce).unwrap();
    let _ = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: req.id,
            disposition: ApprovalDisposition::Allowed
        }
    );

    // 4s after approval (9s total active work < 10s limit): must still be running.
    clock.advance_by(4);
    activity(&session, &peer);
    assert_eq!(session.state(), SessionState::Running);

    // 1s later (10s total active work): now total turn timeout fires.
    clock.advance_by(1);
    peer.call("session/cancel");
    clock.advance_by(1);
    peer.acp_finish(&prompt, "cancelled", None);
    expect_turn_timeout(&session, turn, "turn");
    assert_eq!(session.state(), SessionState::Ready);
    peer.close_acp(&session);
}

#[test]
fn acp_user_input_supports_one_of_and_any_of_free_string_branch_and_rejects_blank_required_other() {
    let (session, peer) = acp();
    let turn = started(&session, "free text select");
    let prompt = peer.call("session/prompt");

    // Outer type omitted with anyOf, outer type "string" with oneOf + custom default,
    // plus an optional oneOf with free string branch.
    acp_input(
        &peer,
        "free-select",
        json!({
            "type":"object",
            "required":["q1","q2"],
            "properties":{
                "q1":{
                    "title":"Choice A",
                    "anyOf":[
                        {"const":"a","title":"Alpha"},
                        {"const":"b","title":"Beta"},
                        {"type":"string","title":"Other","description":"Custom"}
                    ]
                },
                "q2":{
                    "type":"string",
                    "title":"Choice B",
                    "default":"preset-custom",
                    "oneOf":[
                        {"const":"x","title":"Ex"},
                        {"type":"string"}
                    ]
                },
                "q3":{
                    "anyOf":[
                        {"const":"opt","title":"Opt"},
                        {"type":"string"}
                    ]
                }
            }
        }),
    );
    let request = user_input(&session, turn);
    assert_eq!(request.fields.len(), 3);
    for field in &request.fields {
        assert_eq!(field.kind, UserInputFieldKind::SingleSelect);
        assert!(field.allow_other);
    }
    assert_eq!(request.fields[0].options.len(), 2);
    assert_eq!(request.fields[1].options.len(), 1);
    assert_eq!(request.fields[1].default_values, ["preset-custom"]);
    assert!(request.fields[0].required);
    assert!(request.fields[1].required);
    assert!(!request.fields[2].required);

    // Pure whitespace custom answer on required SingleSelect with allow_other must be rejected
    // without clearing the pending request.
    assert_eq!(
        session
            .respond_user_input(
                request.id,
                UserInputResponse::Submit(vec![answer("q1", &["   "]), answer("q2", &["x"])])
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(session.state(), SessionState::AwaitingApproval);
    assert!(peer.outbound.try_recv().is_err());

    // Submit preset option for q1, custom text for q2, blank custom for optional q3.
    session
        .respond_user_input(
            request.id,
            UserInputResponse::Submit(vec![
                answer("q1", &["a"]),
                answer("q2", &["my custom value"]),
                answer("q3", &["  "]),
            ]),
        )
        .unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap(),
        json!({
            "jsonrpc":"2.0",
            "id":"free-select",
            "result":{
                "action":"accept",
                "content":{"q1":"a","q2":"my custom value","q3":"  "}
            }
        })
    );
    user_input_resolved(&session, request.id, UserInputDisposition::Submitted);

    // Invalid free-text branch forms must fail closed with {"action":"decline"}.
    let mut sixty_four_plus_other: Vec<Value> =
        (0..64).map(|i| json!({"const": format!("o{i}")})).collect();
    sixty_four_plus_other.push(json!({"type":"string"}));
    let sixty_five_consts: Vec<Value> =
        (0..65).map(|i| json!({"const": format!("o{i}")})).collect();
    let invalid_schemas = [
        // Illegal branch type
        json!({"properties":{"q":{"anyOf":[{"const":"a"},{"type":"integer"}]}}}),
        // Non-string const
        json!({"properties":{"q":{"oneOf":[{"const":1},{"type":"string"}]}}}),
        // Nested enum in string branch
        json!({"properties":{"q":{"anyOf":[{"const":"a"},{"type":"string","enum":["b"]}]}}}),
        // Only free string branch with no fixed options
        json!({"properties":{"q":{"oneOf":[{"type":"string"}]}}}),
        // Duplicate const values
        json!({"properties":{"q":{"anyOf":[{"const":"a"},{"const":"a"},{"type":"string"}]}}}),
        // 65 const options (exceeds MAX_OPTIONS)
        json!({"properties":{"q":{"oneOf": sixty_five_consts}}}),
        // Array MultiSelect must not accept free string branch
        json!({"properties":{"q":{"type":"array","items":{"anyOf":[{"const":"a"},{"type":"string"}]}}}}),
    ];
    for (idx, schema) in invalid_schemas.into_iter().enumerate() {
        acp_input(&peer, format!("bad-{idx}"), schema);
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap()["result"],
            json!({"action":"decline"}),
            "schema {idx} should decline"
        );
    }

    // Boundary: 64 const options + 1 free string branch is accepted.
    acp_input(
        &peer,
        "boundary-64",
        json!({"properties":{"q":{"oneOf": sixty_four_plus_other}}}),
    );
    let boundary = user_input(&session, turn);
    assert_eq!(boundary.fields[0].options.len(), 64);
    assert!(boundary.fields[0].allow_other);
    session
        .respond_user_input(
            boundary.id,
            UserInputResponse::Submit(vec![answer("q", &["custom-65"])]),
        )
        .unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"],
        json!({"action":"accept","content":{"q":"custom-65"}})
    );
    user_input_resolved(&session, boundary.id, UserInputDisposition::Submitted);

    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn acp_permission_choice_waits_in_auto_approve_and_read_only_and_keeps_acp_outcome_wire_format() {
    for access_scope in [AccessScope::Write, AccessScope::ReadOnly] {
        let (engine, peer) = mock(ACP);
        let mut cfg = config(Adapter::Acp);
        cfg.access_scope = access_scope;
        cfg.permission_mode = PermissionMode::AutoApprove;
        let session = runtime([engine]).start(cfg).unwrap();
        peer.init(Adapter::Acp, "session/new");
        ready(&session);

        let turn = started(&session, "permission choice test");
        let prompt = peer.call("session/prompt");

        // 1. Multiple allow_once options (with reject_once + reject_always): must NOT auto-approve.
        peer.frame(json!({
            "jsonrpc":"2.0",
            "method":"session/request_permission",
            "id":"perm-multi",
            "params":{
                "sessionId":"acp-engine",
                "toolCall":{"toolCallId":"tc-1","title":"Pick target","kind":"edit","locations":[{"path":"/outside/forbidden"}]},
                "options":[
                    {"optionId":"opt-a","name":"Option A","kind":"allow_once"},
                    {"optionId":"opt-b","name":"Option B","kind":"allow_once"},
                    {"optionId":"rej-1","name":"Skip","kind":"reject_once"},
                    {"optionId":"rej-all","name":"Never","kind":"reject_always"}
                ]
            }
        }));
        let req = user_input(&session, turn);
        assert_eq!(req.title.as_deref(), Some("Pick target"));
        assert_eq!(req.fields.len(), 1);
        assert_eq!(req.fields[0].id, "choice");
        assert_eq!(req.fields[0].label, "Pick target");
        assert_eq!(req.fields[0].kind, UserInputFieldKind::SingleSelect);
        assert!(req.fields[0].required);
        assert!(!req.fields[0].allow_other);
        assert_eq!(
            req.fields[0]
                .options
                .iter()
                .map(|o| (o.value.as_str(), o.label.as_str()))
                .collect::<Vec<_>>(),
            vec![("opt-a", "Option A"), ("opt-b", "Option B")]
        );
        assert!(peer.outbound.try_recv().is_err());

        session
            .respond_user_input(
                req.id,
                UserInputResponse::Submit(vec![answer("choice", &["opt-b"])]),
            )
            .unwrap();
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap(),
            json!({
                "jsonrpc":"2.0",
                "id":"perm-multi",
                "result":{"outcome":{"outcome":"selected","optionId":"opt-b"}}
            })
        );
        user_input_resolved(&session, req.id, UserInputDisposition::Submitted);

        // 2. toolCall.rawInput.questions non-empty with reject_once: decline selects reject_once.
        peer.frame(json!({
            "jsonrpc":"2.0",
            "method":"session/request_permission",
            "id":"perm-q-reject",
            "params":{
                "sessionId":"acp-engine",
                "toolCall":{
                    "toolCallId":"tc-2",
                    "title":"Fallback title",
                    "rawInput":{"questions":[{"id":"env","header":"Env","question":"Which env?"}]}
                },
                "options":[
                    {"optionId":"staging","name":"Staging","kind":"allow_once"},
                    {"optionId":"skip","name":"Skip","kind":"reject_once"}
                ]
            }
        }));
        let req2 = user_input(&session, turn);
        assert_eq!(req2.fields[0].id, "env");
        assert_eq!(req2.fields[0].header.as_deref(), Some("Env"));
        assert_eq!(req2.fields[0].label, "Which env?");
        session
            .respond_user_input(req2.id, UserInputResponse::Decline)
            .unwrap();
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap(),
            json!({
                "jsonrpc":"2.0",
                "id":"perm-q-reject",
                "result":{"outcome":{"outcome":"selected","optionId":"skip"}}
            })
        );
        user_input_resolved(&session, req2.id, UserInputDisposition::Declined);

        // 3. reject_always fallback when reject_once is absent, and cancelled when no reject option exists.
        peer.frame(json!({
            "jsonrpc":"2.0",
            "method":"session/request_permission",
            "id":"perm-reject-always",
            "params":{
                "sessionId":"acp-engine",
                "toolCall":{"toolCallId":"tc-3a","title":"Choose always"},
                "options":[
                    {"optionId":"one","name":"One","kind":"allow_once"},
                    {"optionId":"two","name":"Two","kind":"allow_once"},
                    {"optionId":"never","name":"Never","kind":"reject_always"}
                ]
            }
        }));
        let req_always = user_input(&session, turn);
        session
            .respond_user_input(req_always.id, UserInputResponse::Decline)
            .unwrap();
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap(),
            json!({
                "jsonrpc":"2.0",
                "id":"perm-reject-always",
                "result":{"outcome":{"outcome":"selected","optionId":"never"}}
            })
        );
        user_input_resolved(&session, req_always.id, UserInputDisposition::Declined);

        peer.frame(json!({
            "jsonrpc":"2.0",
            "method":"session/request_permission",
            "id":"perm-no-reject",
            "params":{
                "sessionId":"acp-engine",
                "toolCall":{"toolCallId":"tc-3","title":"Choose"},
                "options":[
                    {"optionId":"one","name":"One","kind":"allow_once"},
                    {"optionId":"two","name":"Two","kind":"allow_once"}
                ]
            }
        }));
        let req3 = user_input(&session, turn);
        session
            .respond_user_input(req3.id, UserInputResponse::Decline)
            .unwrap();
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap(),
            json!({
                "jsonrpc":"2.0",
                "id":"perm-no-reject",
                "result":{"outcome":{"outcome":"cancelled"}}
            })
        );
        user_input_resolved(&session, req3.id, UserInputDisposition::Declined);

        // 4. Error / over-budget / mismatch cases on session/request_permission must return ACP cancelled,
        //    never elicitation {"action":"decline"}.
        let too_many: Vec<Value> = (0..65)
            .map(|i| json!({"optionId": format!("o{i}"),"name": format!("O{i}"),"kind":"allow_once"}))
            .collect();
        let huge_title = "x".repeat(130 * 1024);
        for (id, session_id, title, options) in [
            (
                "err-session",
                "wrong",
                "Q",
                json!([
                    {"optionId":"a","kind":"allow_once"},
                    {"optionId":"b","kind":"allow_once"}
                ]),
            ),
            (
                "err-empty-choices",
                "acp-engine",
                "Q",
                json!([
                    {"optionId":"r1","kind":"reject_once"},
                    {"optionId":"r2","kind":"reject_always"}
                ]),
            ),
            ("err-too-many", "acp-engine", "Q", Value::Array(too_many)),
            (
                "err-oversize-id",
                "acp-engine",
                "Q",
                json!([
                    {"optionId":"a".repeat(4097),"kind":"allow_once"},
                    {"optionId":"b","kind":"allow_once"}
                ]),
            ),
            (
                "err-budget",
                "acp-engine",
                huge_title.as_str(),
                json!([
                    {"optionId":"a","kind":"allow_once"},
                    {"optionId":"b","kind":"allow_once"}
                ]),
            ),
        ] {
            let mut params = json!({
                "sessionId": session_id,
                "toolCall":{"toolCallId":"tc-err","title":title},
                "options": options
            });
            if id == "err-empty-choices" {
                params["toolCall"]["rawInput"] = json!({"questions":[{"question":"pick"}]});
            }
            peer.frame(json!({
                "jsonrpc":"2.0",
                "method":"session/request_permission",
                "id":id,
                "params":params
            }));
            assert_eq!(
                peer.outbound.recv_timeout(WAIT).unwrap(),
                json!({
                    "jsonrpc":"2.0",
                    "id":id,
                    "result":{"outcome":{"outcome":"cancelled"}}
                }),
                "case {id} must respond with ACP cancelled"
            );
        }

        // 5. Regular single allow_once tool approval in AutoApprove still auto-allows without regression.
        peer.approval(json!("normal-approval"), "tool-ok");
        let AgentEvent::ApprovalRequested(approval_req) = next(&session) else {
            panic!("expected ApprovalRequested");
        };
        assert_eq!(approval_req.turn, turn);
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap(),
            json!({
                "jsonrpc":"2.0",
                "id":"normal-approval",
                "result":{"outcome":{"outcome":"selected","optionId":"approve-example"}}
            })
        );
        assert_eq!(
            next(&session),
            AgentEvent::ApprovalResolved {
                id: approval_req.id,
                disposition: ApprovalDisposition::Allowed
            }
        );
        assert_eq!(session.state(), SessionState::Running);

        // 6. Pending permission choice cancelled when turn is cancelled.
        peer.frame(json!({
            "jsonrpc":"2.0",
            "method":"session/request_permission",
            "id":"perm-cancel",
            "params":{
                "sessionId":"acp-engine",
                "toolCall":{"toolCallId":"tc-cancel","title":"Cancel me"},
                "options":[
                    {"optionId":"a","name":"A","kind":"allow_once"},
                    {"optionId":"b","name":"B","kind":"allow_once"},
                    {"optionId":"rej","name":"Reject","kind":"reject_once"}
                ]
            }
        }));
        let req_cancel = user_input(&session, turn);
        session.cancel(turn).unwrap();
        assert_eq!(
            peer.outbound.recv_timeout(WAIT).unwrap(),
            json!({
                "jsonrpc":"2.0",
                "id":"perm-cancel",
                "result":{"outcome":{"outcome":"cancelled"}}
            })
        );
        peer.call("session/cancel");
        peer.acp_finish(&prompt, "cancelled", None);
        user_input_resolved(&session, req_cancel.id, UserInputDisposition::Cancelled);
        finished(&session, turn, TurnStatus::Cancelled);
        peer.close_acp(&session);
    }
}

#[test]
fn process_transport_drains_tail_line_wakes_immediately_and_reaps_cleanly() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{fs, path::PathBuf};

    struct TestDir(PathBuf);
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let dir =
        TestDir(std::env::temp_dir().join(format!("anulus-transport-wake-{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir.0);
    fs::create_dir_all(&dir.0).unwrap();
    let script = dir.0.join("tail_peer.py");
    fs::write(
        &script,
        r#"import json, sys, time
for raw in sys.stdin:
    frame = json.loads(raw)
    method = frame.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"result":{"protocolVersion":1,"agentCapabilities":{}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"result":{"sessionId":"tail-1"}}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"tail-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"TAIL-OK"}}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"result":{"stopReason":"end_turn"}}), flush=True)
        sys.stderr.write("diagnostic-noise\n" * 16)
        sys.stderr.flush()
        sys.exit(0)
"#,
    )
    .unwrap();

    let mut cfg = config(Adapter::Acp);
    cfg.command = "/usr/bin/env".into();
    cfg.args = vec!["python3".into(), "-u".into(), script.into()];
    cfg.cwd = dir.0.clone();

    let runtime = AgentRuntime::new();
    let session = runtime.start(cfg).unwrap();
    let wake_count = Arc::new(AtomicUsize::new(0));
    let counter = wake_count.clone();
    session.set_event_waker(Arc::new(move || {
        counter.fetch_add(1, Ordering::Release);
    }));

    let turn = session
        .submit(TurnInput {
            text: "emit tail and exit".into(),
            extra_context: None,
        })
        .unwrap();
    let mut saw_tail = false;
    let mut saw_finished = false;
    let mut saw_exited = false;
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline && !saw_exited {
        match session
            .events()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(AgentEvent::TextDelta { text, .. }) if text.contains("TAIL-OK") => saw_tail = true,
            Ok(AgentEvent::TurnFinished {
                turn: actual,
                status: TurnStatus::Completed,
                ..
            }) if actual == turn => saw_finished = true,
            Ok(AgentEvent::Exited(exit)) => {
                assert!(exit.group_reaped);
                assert_eq!(exit.code, Some(0));
                saw_exited = true;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert!(saw_tail, "tail line before immediate exit must not be lost");
    assert!(saw_finished, "TurnFinished must arrive before EOF");
    assert!(saw_exited, "Exited must arrive cleanly");
    assert!(wake_count.load(Ordering::Acquire) >= 2);
    session.close().unwrap();

    // Verify waker wakes a blocking receive() immediately (well under 50ms) on ProcessTransport.
    let sleep_script = dir.0.join("idle_peer.sh");
    fs::write(&sleep_script, "#!/bin/sh\nsleep 30\n").unwrap();
    let mut idle_cfg = config(Adapter::Acp);
    idle_cfg.command = "/bin/sh".into();
    idle_cfg.args = vec![sleep_script.into()];
    idle_cfg.cwd = dir.0.clone();
    let mut transport = ProcessTransport::spawn(&idle_cfg).unwrap();
    let waker = transport.waker().expect("ProcessTransport exposes a waker");
    let wake_thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(15));
        waker();
    });
    let start = Instant::now();
    let event = transport.receive(Duration::from_secs(5)).unwrap();
    assert!(event.is_none());
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "waker should unblock receive() promptly, took {:?}",
        start.elapsed()
    );
    wake_thread.join().unwrap();
    let exit = transport.shutdown(&Timeouts::default()).unwrap();
    assert!(exit.group_reaped);
}

#[test]
fn acp_spontaneous_session_update_after_turn_finished_streams_on_last_turn() {
    let (engine, peer) = mock(ACP);
    let session = runtime([engine]).start(config(Adapter::Acp)).unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    let turn = started(&session, "run background build");
    let prompt = peer.call("session/prompt");
    peer.text("waiting for background task");
    peer.acp_finish(&prompt, "end_turn", None);
    let mut saw_finished = false;
    while let Ok(event) = session.events().recv_timeout(WAIT) {
        if matches!(
            event,
            AgentEvent::TurnFinished {
                turn: actual,
                status: TurnStatus::Completed,
                ..
            } if actual == turn
        ) {
            saw_finished = true;
            break;
        }
    }
    assert!(saw_finished);
    assert_eq!(session.state(), SessionState::Ready);

    // After TurnFinished, simulate spontaneous background task wakeup notifications while idle.
    peer.update(
        "acp-engine",
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "bg-cmd-1",
            "title": "cargo test",
            "status": "completed",
            "content": [{"type":"content","content":{"type":"text","text":"test result: ok"}}]
        }),
    );
    peer.text("background task finished");

    let mut saw_tool = false;
    let mut saw_text = false;
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline && !(saw_tool && saw_text) {
        match session
            .events()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(AgentEvent::ToolUpdated(update))
                if update.turn == turn
                    && update.title.as_deref() == Some("cargo test")
                    && update.status.as_deref() == Some("completed") =>
            {
                saw_tool = true;
            }
            Ok(AgentEvent::TextDelta {
                turn: actual, text, ..
            }) if actual == turn && text.contains("background task finished") => {
                saw_text = true;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert!(
        saw_tool,
        "spontaneous ACP tool update after TurnFinished must be emitted"
    );
    assert!(
        saw_text,
        "spontaneous ACP text delta after TurnFinished must be emitted"
    );
    peer.close_acp(&session);
}
