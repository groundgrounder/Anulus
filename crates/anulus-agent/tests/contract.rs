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

struct Mock {
    inbound: mpsc::Receiver<TransportEvent>,
    inject: mpsc::Sender<TransportEvent>,
    outbound: mpsc::Sender<Value>,
    polling: Option<mpsc::Sender<()>>,
    handshake: Handshake,
}

struct Peer {
    inbound: mpsc::Sender<TransportEvent>,
    outbound: mpsc::Receiver<Value>,
    polling: mpsc::Receiver<()>,
}

fn mock(handshake: Handshake) -> (Mock, Peer) {
    let (inject, inbound) = mpsc::channel();
    let (outbound, output) = mpsc::channel();
    let (polling, polls) = mpsc::channel();
    (
        Mock {
            inbound,
            inject: inject.clone(),
            outbound,
            polling: Some(polling),
            handshake,
        },
        Peer {
            inbound: inject,
            outbound: output,
            polling: polls,
        },
    )
}

impl Transport for Mock {
    fn send(&mut self, line: Vec<u8>) -> RuntimeResult<()> {
        let frame: Value = serde_json::from_slice(&line).unwrap();
        let _ = self.outbound.send(frame.clone());
        let method = frame["method"].as_str().unwrap_or_default();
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

    fn shutdown(&mut self, _: &Timeouts) -> RuntimeResult<ExitOutcome> {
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
        let frame = self.outbound.recv_timeout(WAIT).unwrap();
        assert_eq!(frame["method"], method, "{frame}");
        frame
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
        mcp: vec![],
        model: None,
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
        *self.elapsed.lock().unwrap() += Duration::from_secs(120);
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

    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    let session = self::runtime([engine])
        .with_clock(clock.clone())
        .start(config(Adapter::Acp))
        .unwrap();
    peer.init(Adapter::Acp, "session/new");
    ready(&session);
    started(&session, "no response");
    peer.call("session/prompt");
    clock.advance();
    assert!(matches!(
        next(&session),
        AgentEvent::TurnFinished {
            status: TurnStatus::Failed,
            ..
        }
    ));
    assert!(matches!(next(&session), AgentEvent::Error(error)
        if error.code == ErrorCode::Timeout && error.stage == "first_response"));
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
    assert_eq!(denial["result"]["outcome"]["optionId"], "deny-example");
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
            cfg.permission_mode = PermissionMode::ReadOnly;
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
fn acp_approval_forms_allow_decline_and_reject_unrelated_enums() {
    let (session, peer) = acp();
    let turn = started(&session, "form");
    let prompt = peer.call("session/prompt");
    for (id, choice, expected) in [
        (
            0,
            ApprovalDecision::Select(0),
            json!({"action":"accept","content":{"value":"Approve"}}),
        ),
        (1, ApprovalDecision::Deny, json!({"action":"decline"})),
    ] {
        form(&peer, id, json!(["Approve", "Approve Always", "Deny"]));
        let request = approval(&session, turn);
        session.decide(request.id, choice).unwrap();
        let reply = peer.outbound.recv_timeout(WAIT).unwrap();
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"], expected);
        assert!(
            matches!(next(&session), AgentEvent::ApprovalResolved { id,.. } if id == request.id)
        );
    }
    form(&peer, 2, json!(["Green", "Blue"]));
    let reply = peer.outbound.recv_timeout(WAIT).unwrap();
    assert_eq!(reply["result"], json!({"action":"decline"}));
    peer.acp_finish(&prompt, "end_turn", None);
    finished(&session, turn, TurnStatus::Completed);
    peer.close_acp(&session);
}

#[test]
fn close_and_timeout_decline_pending_acp_forms() {
    let (engine, peer) = mock(ACP);
    let clock = ManualClock::new();
    let timeouts = Timeouts {
        approval: Duration::from_secs(10),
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
    let request = approval(&session, turn);
    clock.advance();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"],
        json!({"action":"decline"})
    );
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: request.id,
            disposition: ApprovalDisposition::Expired
        }
    );
    assert_eq!(
        session
            .decide(request.id, ApprovalDecision::AllowOnce)
            .unwrap_err()
            .code,
        ErrorCode::ApprovalExpired
    );
    form(&peer, 5, json!(["Approve", "Deny"]));
    let request = approval(&session, turn);
    session.close().unwrap();
    assert_eq!(
        peer.outbound.recv_timeout(WAIT).unwrap()["result"],
        json!({"action":"decline"})
    );
    peer.call("session/close");
    assert_eq!(
        next(&session),
        AgentEvent::ApprovalResolved {
            id: request.id,
            disposition: ApprovalDisposition::Cancelled
        }
    );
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
