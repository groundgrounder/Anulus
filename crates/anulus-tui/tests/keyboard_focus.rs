use anulus_core::{
    AnulusHost, Config, HostOverview, HostSessionEvent, Role, SessionExit, SessionOverview,
    TuiGraphicsProtocol, TuiKeymapMode, TuiLanguage, TurnOrigin,
    agent::{
        AgentEvent, ItemId, PermissionMode, SessionControls, SessionState, ToolUpdate, TurnId,
        UserInputField, UserInputFieldKind, UserInputId, UserInputOption, UserInputRequest,
    },
    ledger::ReasonCode,
    orchestrator::{
        HostOptions, PendingDispatch, ProtocolSessionOverview, SessionRequest, UndeliveredReceipt,
        WorkspaceOverview,
    },
};
use anulus_tui::{
    app::{
        input,
        state::{
            AppState, CompactPane, Focus, InspectorTab, LeftTab, PickerState, PreviewMode,
            TurnBlock, VimMode,
        },
        sync::HostSync,
    },
    theme::catppuccin_mocha,
    tty::render_buffer_plain,
    ui::{self, layout::HitAction},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui_core::{buffer::Buffer, layout::Rect};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

const FORBIDDEN_BOX_CHARS: &[char] = &['│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼'];

const MOCK_PEER: &str = r#"#!/usr/bin/env python3
import json
import sys
import threading

session_id = "mock-kb-1"
active_cancel = None
lock = threading.Lock()
cancel_count = 0

def emit(obj):
    obj["jsonrpc"] = "2.0"
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def update(kind, **fields):
    emit({
        "method": "session/update",
        "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": kind, **fields},
        },
    })

def say(text):
    update("agent_message_chunk", content={"type": "text", "text": text})

def await_reply(req_id):
    for line in sys.stdin:
        msg = json.loads(line)
        if msg.get("id") == req_id:
            return msg
        if msg.get("method") == "session/cancel":
            continue
    return None

def read_loop():
    global active_cancel, cancel_count
    pending_prompt = None
    for line in sys.stdin:
        msg = json.loads(line)
        method = msg.get("method")
        req_id = msg.get("id")
        if method == "initialize":
            emit({
                "id": req_id,
                "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": {"loadSession": True},
                    "agentInfo": {"name": "mock-kb-peer", "version": "1.0"},
                },
            })
        elif method == "session/new":
            emit({
                "id": req_id,
                "result": {
                    "sessionId": session_id,
                    "configOptions": [
                        {
                            "id": "thought_level",
                            "category": "thought_level",
                            "currentValue": "low",
                            "options": [
                                {"value": "low", "name": "Low"},
                                {"value": "high", "name": "High"},
                            ],
                        },
                    ],
                },
            })
        elif method == "session/cancel":
            cancel_count += 1
            if active_cancel is not None:
                active_cancel.set()
        elif method == "session/prompt":
            prompt_text = " ".join(
                part.get("text", "") for part in msg.get("params", {}).get("prompt", [])
            )
            if "HOLD_OPEN" in prompt_text:
                ev = threading.Event()
                active_cancel = ev
                say("Holding turn open")
                def waiter(rid, event):
                    global active_cancel
                    event.wait(timeout=10.0)
                    say(f"cancelled_count={cancel_count}")
                    emit({"id": rid, "result": {"stopReason": "cancelled"}})
                    active_cancel = None
                threading.Thread(target=waiter, args=(req_id, ev), daemon=True).start()
            elif "TRIGGER_APPROVAL" in prompt_text:
                say("Need approval")
                emit({
                    "id": 801,
                    "method": "session/request_permission",
                    "params": {
                        "sessionId": session_id,
                        "toolCall": {"title": "Approve test"},
                        "options": [
                            {"optionId": "allow_once", "kind": "allow_once", "name": "Allow once"},
                            {"optionId": "allow_always", "kind": "allow_always", "name": "Always allow"},
                            {"optionId": "reject_once", "kind": "reject_once", "name": "Deny"},
                        ],
                    },
                })
                pending_prompt = (req_id, 801, "approval")
            elif "TRIGGER_FORM" in prompt_text:
                say("Need form")
                emit({
                    "id": 802,
                    "method": "elicitation/create",
                    "params": {
                        "sessionId": session_id,
                        "mode": "form",
                        "message": "Pick env",
                        "requestedSchema": {
                            "type": "object",
                            "required": ["env"],
                            "properties": {
                                "env": {
                                    "type": "string",
                                    "title": "Target",
                                    "enum": ["dev", "prod"],
                                },
                                "note": {
                                    "type": "string",
                                    "title": "Optional note",
                                },
                            },
                        },
                    },
                })
                pending_prompt = (req_id, 802, "form")
            else:
                say("ECHO:" + prompt_text)
                emit({"id": req_id, "result": {"stopReason": "end_turn"}})
        elif req_id is not None and pending_prompt is not None and req_id == pending_prompt[1]:
            prompt_id, _, kind = pending_prompt
            pending_prompt = None
            res = msg.get("result", {})
            if kind == "approval":
                say("approval=" + str(res.get("outcome", {}).get("optionId")))
            else:
                say("form_action=" + str(res.get("action")))
            emit({"id": prompt_id, "result": {"stopReason": "end_turn"}})
        elif method == "session/load":
            emit({"id": req_id, "result": {"configOptions": []}})
        elif method == "session/set_config_option":
            emit({"id": req_id, "result": {"configOptions": []}})

read_loop()
"#;

struct KbEnv {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    data_dir: PathBuf,
    host: Arc<AnulusHost>,
}

impl KbEnv {
    fn new() -> Self {
        Self::with_dead_session(false)
    }

    fn with_dead_session(seed_dead: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for dir in ["ws/src", "worker", "skills/level2-core", "data"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("skills/level2-core/SKILL.md"), "# skill\n").unwrap();
        fs::write(
            root.join("ws/src/lib.rs"),
            (1..=40)
                .map(|i| format!("pub fn item_{i}() -> usize {{ {i} }}\n"))
                .collect::<String>(),
        )
        .unwrap();
        fs::write(
            root.join("ws/notes.md"),
            "alpha\nbeta\ngamma\ndelta\ntarget line\nepsilon\nzeta\neta\ntheta\niota\n",
        )
        .unwrap();

        let peer = root.join("mock_kb_peer.py");
        fs::write(&peer, MOCK_PEER).unwrap();
        fs::set_permissions(&peer, fs::Permissions::from_mode(0o755)).unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "ws"
path = "ws"

[[level2]]
id = "area"
path = "ws"

[[level3]]
id = "worker"
path = "worker"
level2 = "area"

[engines.mock]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {peer:?}]
home_mode = "native"
enforce_landlock = false

[profiles]
general = [{{ engine = "mock" }}]
"#
            ),
        )
        .unwrap();

        let cfg = Config::load(&config_path, &root).unwrap();
        let data_dir = root.join("data");
        if seed_dead {
            let dead_dir = data_dir.join("sessions/s_dead");
            fs::create_dir_all(&dead_dir).unwrap();
            fs::write(
                dead_dir.join("meta.json"),
                serde_json::json!({
                    "format": 1,
                    "session_id": "s_dead",
                    "workspace": "ws",
                    "role": "L1",
                    "engine": "mock",
                    "adapter": "acp",
                    "external_session_id": "mock-kb-1",
                    "label": "Exited L1",
                    "title": "Exited L1",
                    "model": "mock-1",
                    "created_at_ms": 1000,
                    "updated_at_ms": 1500,
                    "status": "exited",
                    "has_transcript": false
                })
                .to_string(),
            )
            .unwrap();
            let hist_dir = data_dir.join("sessions/child_h1");
            fs::create_dir_all(&hist_dir).unwrap();
            fs::write(
                hist_dir.join("meta.json"),
                serde_json::json!({
                    "format": 1,
                    "session_id": "child_h1",
                    "workspace": "ws",
                    "role": "L3",
                    "engine": "mock",
                    "adapter": "acp",
                    "external_session_id": null,
                    "label": "Saved child",
                    "title": "Saved child",
                    "model": "mock-1",
                    "created_at_ms": 1000,
                    "updated_at_ms": 2000,
                    "status": "exited",
                    "has_transcript": true
                })
                .to_string(),
            )
            .unwrap();
            fs::write(
                hist_dir.join("transcript.json"),
                serde_json::json!({
                    "version": 1,
                    "entries": [
                        {"kind": "assistant", "text": "Saved preview text", "thoughts": [], "tools": [], "approvals": [], "status": "completed"}
                    ]
                })
                .to_string(),
            )
            .unwrap();
        }
        let opts = HostOptions::new(
            "kb-test",
            PathBuf::from("/usr/bin/true"),
            root.join("skills"),
        )
        .with_data_dir(data_dir.clone());
        let host = Arc::new(AnulusHost::new(cfg, opts).unwrap());
        Self {
            _tmp: tmp,
            root,
            data_dir,
            host,
        }
    }

    fn ws_dir(&self) -> PathBuf {
        self.root.join("ws")
    }

    fn make_state(&self) -> AppState {
        let mut state = AppState::new(
            TuiLanguage::En,
            catppuccin_mocha(),
            TuiGraphicsProtocol::Ascii,
            false,
            Some("ws".into()),
            None,
        );
        state.home_dir = Some(self.root.clone());
        state.viewport_cols = 156;
        state.apply_overview(HostOverview {
            workspaces: vec![
                WorkspaceOverview {
                    id: "ws".into(),
                    path: self.ws_dir(),
                    role: Role::L1,
                    parent: None,
                },
                WorkspaceOverview {
                    id: "area".into(),
                    path: self.ws_dir(),
                    role: Role::L2Interactive,
                    parent: None,
                },
                WorkspaceOverview {
                    id: "worker".into(),
                    path: self.root.join("worker"),
                    role: Role::L3,
                    parent: Some("area".into()),
                },
            ],
            tasks: Vec::new(),
            sessions: vec![sample_session(
                "s1",
                "ws",
                Role::L1,
                None,
                self.ws_dir(),
                SessionState::Ready,
            )],
            pending_dispatches: Vec::new(),
            batches: Vec::new(),
            locks: Vec::new(),
            undelivered_receipts: Vec::new(),
            diagnostics: BTreeMap::new(),
        });
        state.select_session("s1".into());
        state
    }
}

fn sample_session(
    id: &str,
    ws: &str,
    role: Role,
    parent: Option<&str>,
    cwd: PathBuf,
    st: SessionState,
) -> SessionOverview {
    SessionOverview {
        session_id: id.into(),
        label: Some(format!("Session {id}")),
        title: Some(format!("Title {id}")),
        brief_version: None,
        role,
        workspace: ws.into(),
        cwd,
        engine: "mock".into(),
        model: Some("mock-1".into()),
        requested_model: None,
        job_id: None,
        task_id: None,
        governance_workspace: None,
        parent_session_id: parent.map(str::to_owned),
        parent_job_id: None,
        handoff_origin: None,
        batch_id: None,
        waiting_reply: false,
        protocol: ProtocolSessionOverview {
            protocol: anulus_core::ProtocolKind::Acp,
            state: st,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: Vec::new(),
            permission_mode: PermissionMode::Interactive,
            access_mode: anulus_core::AccessMode::Write,
            permission_locked: false,
            can_switch_permission_live: true,
            controls: SessionControls::default(),
            active_turn: (st == SessionState::Running).then_some(1),
            capabilities: None,
            engine_session_id: None,
            exit: (st == SessionState::Exited).then_some(SessionExit {
                exit_code: Some(1),
                signal: None,
            }),
        },
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn alt(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)
}

fn assert_no_box_chars(text: &str, label: &str) {
    for ch in FORBIDDEN_BOX_CHARS {
        assert!(
            !text.contains(*ch),
            "{label} contained forbidden box char {ch:?}:\n{text}"
        );
    }
}

fn wait_until(label: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {label}");
}

fn assistant_text(state: &AppState, session_id: &str) -> String {
    let Some(tr) = state.transcripts.get(session_id) else {
        return String::new();
    };
    let mut out = String::new();
    for block in &tr.turns {
        if let TurnBlock::Assistant { text, .. } = block {
            out.push_str(text);
        }
    }
    out
}

fn find_pane_blank_cell(hits: &ui::layout::HitMap, target: HitAction) -> (u16, u16) {
    for row in 1..41u16 {
        for col in 1..155u16 {
            let matched = matches!(
                (hits.hit_test(col, row), &target),
                (Some(HitAction::FocusFiles), HitAction::FocusFiles)
                    | (Some(HitAction::FocusComposer), HitAction::FocusComposer)
                    | (Some(HitAction::FocusSidebar), HitAction::FocusSidebar)
            );
            if matched {
                return (col, row);
            }
        }
    }
    panic!("could not find hit cell for {target:?}");
}
fn find_text_cell(buf: &Buffer, needle: &str, min_col: u16) -> (u16, u16) {
    let area = buf.area;
    let chars: Vec<char> = needle.chars().collect();
    for row in area.top()..area.bottom() {
        for col in min_col..area.right() {
            if col + chars.len() as u16 > area.right() {
                break;
            }
            let matched = chars.iter().enumerate().all(|(i, ch)| {
                let symbol = buf[(col + i as u16, row)].symbol();
                symbol.chars().eq(std::iter::once(*ch))
            });
            if matched {
                return (col, row);
            }
        }
    }
    panic!("could not find {needle:?} at col >= {min_col}");
}

fn find_center_rule_row(buf: &Buffer, center: Rect) -> u16 {
    for row in (center.top() + 1)..center.bottom() {
        if (center.left()..center.right()).all(|col| buf[(col, row)].symbol() == "─") {
            return row;
        }
    }
    panic!("could not find composer divider rule in center pane");
}

fn find_stream_blank_cell(
    buf: &Buffer,
    hits: &ui::layout::HitMap,
    center: Rect,
    rule_row: u16,
) -> (u16, u16) {
    for row in (center.top() + 1)..rule_row {
        for col in center.left()..center.right() {
            if buf[(col, row)].symbol() == " "
                && matches!(hits.hit_test(col, row), Some(HitAction::FocusComposer))
            {
                return (col, row);
            }
        }
    }
    panic!("could not find blank stream cell in center pane");
}

fn click(sync: &mut HostSync, state: &mut AppState, hits: &ui::layout::HitMap, col: u16, row: u16) {
    assert!(input::handle_mouse(
        sync,
        state,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        },
        hits,
    ));
}

fn wheel(
    sync: &mut HostSync,
    state: &mut AppState,
    hits: &ui::layout::HitMap,
    col: u16,
    row: u16,
    up: bool,
) {
    input::handle_mouse(
        sync,
        state,
        MouseEvent {
            kind: if up {
                MouseEventKind::ScrollUp
            } else {
                MouseEventKind::ScrollDown
            },
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        },
        hits,
    );
}

fn render_wide(state: &AppState) -> (Buffer, ui::layout::HitMap, Option<(u16, u16)>) {
    let mut buf = Buffer::empty(Rect::new(0, 0, 156, 42));
    let (hits, cursor) = ui::render(state, &mut buf);
    assert_no_box_chars(&render_buffer_plain(&buf), "wide frame");
    (buf, hits, cursor)
}

#[test]
fn read_only_preview_blocks_mutations_unknown_slash_paste_order_and_undo() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();
    let sid = state.active_session_id.clone().unwrap();
    state.transcripts.get_mut(&sid).unwrap().active_turn = Some(TurnId(42));
    state
        .transcripts
        .get_mut(&sid)
        .unwrap()
        .controls
        .models
        .push(anulus_core::agent::ModelOption {
            id: "m1".into(),
            name: "Model One".into(),
            description: None,
            thought_levels: Vec::new(),
            default_thought_level_id: None,
        });

    // Unknown slash command keeps input and toasts instead of sending to the model.
    state.composer.insert_str("/nonexistent");
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    assert_eq!(state.composer.text, "/nonexistent");
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Unknown command"))
    );
    state.composer.clear();

    // /cancel without active session shows an explicit toast.
    let saved_sid = state.active_session_id.take();
    assert!(anulus_tui::app::actions::execute_slash_line(
        &mut sync, &mut state, "/cancel"
    ));
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("No active session"))
    );
    state.active_session_id = saved_sid;

    // Mixed paste order preserved & Ctrl+Z undoes in Default keymap.
    state.composer.insert_str("before");
    assert!(input::handle_paste(&mut state, "p1\np2\np3\np4"));
    state.composer.insert_str("after");
    assert_eq!(state.composer.pasted_blocks.len(), 1);
    let cloned = state.composer.clone();
    assert_eq!(
        state.composer.take_payload(),
        "before\np1\np2\np3\np4\nafter"
    );
    state.composer = cloned;
    assert_eq!(state.composer.pasted_blocks.len(), 1);
    input::handle_key(&mut sync, &mut state, ctrl('z'));
    assert_eq!(state.composer.text, "before");

    // Failed submit restores pasted chips intact.
    state.active_session_id = Some("missing-session".into());
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    assert_eq!(state.composer.pasted_blocks.len(), 1);
    state.active_session_id = Some(sid.clone());
    state.composer.clear();

    // History preview with truncated=true and Ok(None) title fallback.
    state.history_preview = Some(anulus_tui::app::state::HistoryPreview {
        session_id: "hist-9".into(),
        workspace: "ws".into(),
        role: Role::L3,
        title: "hist-9".into(),
        engine: "demo".into(),
        model: None,
        transcript: anulus_tui::app::state::SessionTranscript::default(),
        truncated: true,
    });
    let (pbuf, phits, _) = render_wide(&state);
    let plain = render_buffer_plain(&pbuf);
    assert!(
        plain.contains("Truncated"),
        "banner missing Truncated:\n{plain}"
    );
    // Metadata row buttons must NOT register hit actions during read-only preview.
    let meta_row = pbuf.area.height - 2;
    for col in 0..pbuf.area.width {
        if let Some(act) = phits.hit_test(col, meta_row) {
            assert!(
                !matches!(
                    act,
                    HitAction::OpenModelPicker
                        | HitAction::OpenThoughtPicker
                        | HitAction::OpenPermissionPicker
                ),
                "metadata action leaked in read-only preview: {act:?}"
            );
        }
    }
    // Model/thought/permission/cancel shortcuts are blocked during preview.
    input::handle_key(&mut sync, &mut state, ctrl('o'));
    assert!(state.picker.is_none());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Read-only preview"))
    );
    // Ctrl+C closes read-only preview WITHOUT cancelling the underlying running turn.
    input::handle_key(&mut sync, &mut state, ctrl('c'));
    assert!(state.history_preview.is_none());
    assert_eq!(state.transcripts[&sid].active_turn, Some(TurnId(42)));
}

#[test]
fn dynamic_approval_options_queue_count_sidebar_reachability_and_picker_scroll() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();
    let sid = state.active_session_id.clone().unwrap();

    // Two queued approvals; first has custom label + RejectAlways and NO AllowAlways.
    let tr = state.transcripts.get_mut(&sid).unwrap();
    tr.pending_approvals.insert(
        anulus_core::agent::ApprovalId(1),
        anulus_core::agent::ApprovalRequest {
            id: anulus_core::agent::ApprovalId(1),
            turn: TurnId(1),
            item: None,
            title: Some("Deploy?".into()),
            options: vec![
                anulus_core::agent::ApprovalOption {
                    kind: anulus_core::agent::ApprovalOptionKind::AllowOnce,
                    label: "Run Now".into(),
                },
                anulus_core::agent::ApprovalOption {
                    kind: anulus_core::agent::ApprovalOptionKind::RejectAlways,
                    label: "Block Forever".into(),
                },
            ],
        },
    );
    tr.pending_approvals.insert(
        anulus_core::agent::ApprovalId(2),
        anulus_core::agent::ApprovalRequest {
            id: anulus_core::agent::ApprovalId(2),
            turn: TurnId(1),
            item: None,
            title: Some("Second?".into()),
            options: vec![],
        },
    );
    let (buf, hits, _) = render_wide(&state);
    let plain = render_buffer_plain(&buf);
    assert!(plain.contains("1/2"), "missing queue count 1/2:\n{plain}");
    assert!(plain.contains("Run Now"), "{plain}");
    assert!(plain.contains("Block Forever"), "{plain}");
    assert!(!plain.contains("Always Allow"), "{plain}");
    // Verify hit regions emit ApprovalDecision::Select(0) and Select(1).
    let mut saw_sel0 = false;
    let mut saw_sel1 = false;
    for row in 0..buf.area.height {
        for col in 0..buf.area.width {
            match hits.hit_test(col, row) {
                Some(HitAction::DecideApproval {
                    decision: anulus_core::agent::ApprovalDecision::Select(0),
                    ..
                }) => saw_sel0 = true,
                Some(HitAction::DecideApproval {
                    decision: anulus_core::agent::ApprovalDecision::Select(1),
                    ..
                }) => saw_sel1 = true,
                _ => {}
            }
        }
    }
    assert!(saw_sel0 && saw_sel1);

    // Pressing 'a' when AllowAlways is absent must NOT trigger approval.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('a')));
    assert_eq!(state.transcripts[&sid].pending_approvals.len(), 2);
    assert_eq!(state.composer.text, "a");
    state.composer.clear();
    // Pressing 'y' from Sidebar focus reaches the approval handler.
    state.focus = Focus::Sidebar;
    state.toast = None;
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        key(KeyCode::Char('y'))
    ));
    assert!(state.toast.is_some()); // host returns error/no pending, proving routing ran

    // Slash picker > 8 items auto-scrolls items 9..=15 into view with counter.
    state.focus = Focus::Composer;
    state
        .transcripts
        .get_mut(&sid)
        .unwrap()
        .pending_approvals
        .clear();
    state.composer.insert_str("/");
    state.picker = Some(PickerState::Slash {
        selected: 10,
        filter: "/".into(),
    });
    let (sbuf, _, _) = render_wide(&state);
    let splain = render_buffer_plain(&sbuf);
    assert!(splain.contains("11/"), "missing scroll counter:\n{splain}");
    assert!(
        splain.contains("› /"),
        "selected item must stay visible:\n{splain}"
    );

    // Empty slash match renders localized empty state with no PickItem hit regions.
    state.picker = Some(PickerState::Slash {
        selected: 0,
        filter: "/zzz".into(),
    });
    let (ebuf, ehits, _) = render_wide(&state);
    assert!(render_buffer_plain(&ebuf).contains("No matching items"));
    for row in 0..ebuf.area.height {
        for col in 0..ebuf.area.width {
            assert!(!matches!(
                ehits.hit_test(col, row),
                Some(HitAction::PickItem(_))
            ));
        }
    }

    // NewSessionNoTools placeholder is unselectable and emits no PickItem hit.
    state.picker = Some(PickerState::NewSession {
        step: anulus_tui::app::state::NewSessionStep::Tool,
        selected: 0,
        workspace: Some("ws".into()),
        workspaces: vec![("ws".into(), Role::L1)],
        engines: vec![],
    });
    let (nbuf, nhits, _) = render_wide(&state);
    assert!(render_buffer_plain(&nbuf).contains("No tools configured"));
    for row in 0..nbuf.area.height {
        for col in 0..nbuf.area.width {
            assert!(!matches!(
                nhits.hit_test(col, row),
                Some(HitAction::PickItem(_))
            ));
        }
    }
}

#[test]
fn multi_question_form_scroll_validation_header_desc_cursor_and_focus_hit() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();
    let sid = state.active_session_id.clone().unwrap();

    let mut form = anulus_tui::app::state::UserInputFormState::new(UserInputRequest {
        id: UserInputId(200),
        turn: TurnId(1),
        item: None,
        title: Some("Survey".into()),
        fields: vec![
            UserInputField {
                id: "tags".into(),
                header: Some("Tag Header".into()),
                label: "Pick tags".into(),
                description: Some("Select one or more".into()),
                kind: UserInputFieldKind::MultiSelect,
                required: true,
                allow_other: false,
                is_secret: false,
                options: (0..12)
                    .map(|i| anulus_core::agent::UserInputOption {
                        value: format!("v{i}"),
                        label: format!("Opt {i}"),
                        description: (i == 0).then(|| "First option desc".into()),
                    })
                    .collect(),
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
            UserInputField {
                id: "sec".into(),
                header: None,
                label: "Secret pick".into(),
                description: None,
                kind: UserInputFieldKind::SingleSelect,
                required: true,
                allow_other: true,
                is_secret: true,
                options: vec![],
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
            UserInputField {
                id: "flag".into(),
                header: None,
                label: "Confirm".into(),
                description: None,
                kind: UserInputFieldKind::Boolean,
                required: false,
                allow_other: false,
                is_secret: false,
                options: vec![],
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
            UserInputField {
                id: "note".into(),
                header: None,
                label: "Note".into(),
                description: None,
                kind: UserInputFieldKind::Text,
                required: false,
                allow_other: false,
                is_secret: false,
                options: vec![],
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
        ],
    });

    // Required MultiSelect with min_items=None rejects empty submission.
    assert!(matches!(
        form.try_submit(anulus_tui::i18n::TuiLanguage::En),
        anulus_tui::app::state::SubmitAttempt::Invalid
    ));
    // Select first option so validation moves to required secret Other field.
    if let anulus_tui::app::state::FieldDraft::MultiSelect { selected } = &mut form.drafts[0] {
        selected.insert(0);
    }
    if let anulus_tui::app::state::FieldDraft::SingleSelect {
        using_other,
        other_text,
        ..
    } = &mut form.drafts[1]
    {
        *using_other = true;
        *other_text = "   ".into();
    }
    assert!(matches!(
        form.try_submit(anulus_tui::i18n::TuiLanguage::En),
        anulus_tui::app::state::SubmitAttempt::Invalid
    ));

    // Render header, description, option description, and scroll indicator.
    form.field_cursor = 0;
    form.option_cursor = 0;
    state
        .transcripts
        .get_mut(&sid)
        .unwrap()
        .pending_user_inputs
        .insert(UserInputId(200), form);
    let (buf, _, _) = render_wide(&state);
    let plain = render_buffer_plain(&buf);
    assert!(plain.contains("Tag Header"), "{plain}");
    assert!(plain.contains("Select one or more"), "{plain}");
    assert!(plain.contains("First option desc"), "{plain}");

    // Move to Boolean field (idx 2): Left/Right toggles option focus marker.
    state
        .transcripts
        .get_mut(&sid)
        .unwrap()
        .pending_user_inputs
        .get_mut(&UserInputId(200))
        .unwrap()
        .focus_field(2);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Right));
    let (bbuf, _, _) = render_wide(&state);
    assert!(render_buffer_plain(&bbuf).contains("› ○ No"));

    // Move to Text field (idx 3): verify FocusInputField hit region & cursor editing.
    state
        .transcripts
        .get_mut(&sid)
        .unwrap()
        .pending_user_inputs
        .get_mut(&UserInputId(200))
        .unwrap()
        .focus_field(3);
    let (tbuf, thits, _) = render_wide(&state);
    let mut saw_focus_hit = false;
    for row in 0..tbuf.area.height {
        for col in 0..tbuf.area.width {
            if matches!(
                thits.hit_test(col, row),
                Some(HitAction::FocusInputField { field: 3, .. })
            ) {
                saw_focus_hit = true;
            }
        }
    }
    assert!(saw_focus_hit, "text field must expose FocusInputField hit");
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('a')));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('c')));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Left));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('b')));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Home));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Delete));
    input::handle_key(&mut sync, &mut state, key(KeyCode::End));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('d')));
    if let anulus_tui::app::state::FieldDraft::Text { value } =
        &state.transcripts[&sid].pending_user_inputs[&UserInputId(200)].drafts[3]
    {
        assert_eq!(value, "bcd");
    } else {
        panic!("expected text draft");
    }
}

#[test]
fn focus_isolation_honest_cursor_click_focus_and_wheel_routing() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let sid = env
        .host
        .open_session(SessionRequest::new(Role::L1, "ws", "general"))
        .unwrap();
    wait_until("session ready", || {
        env.host
            .session_protocol(&sid)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("ws".into()),
        None,
    );
    state.home_dir = Some(env.root.clone());
    sync.bootstrap(&mut state);
    state.select_session(sid.clone());
    state
        .transcripts
        .get_mut(&sid)
        .unwrap()
        .apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: ItemId(1),
            text: "Hello stream".into(),
        }));

    // Composer focused -> honest cursor returned & accent `❯`.
    let (buf, _, cursor) = render_wide(&state);
    let (cx, cy) = cursor.expect("composer cursor must be visible");
    assert_eq!(buf[(cx.saturating_sub(2), cy)].symbol(), "❯");
    assert_eq!(buf[(cx.saturating_sub(2), cy)].fg, state.theme.accent);

    // Sidebar focused -> None cursor, muted `❯`, `▍` on sidebar header, zero leak.
    state.focus = Focus::Sidebar;
    let (buf, hits, cursor) = render_wide(&state);
    assert!(cursor.is_none(), "sidebar must not return hardware cursor");
    assert_eq!(buf[(cx.saturating_sub(2), cy)].fg, state.theme.muted);
    assert_eq!(buf[(0, 0)].symbol(), "▍");
    assert_eq!(buf[(0, 0)].fg, state.theme.accent);
    for ch in ['a', '中', 'q'] {
        assert!(input::handle_key(
            &mut sync,
            &mut state,
            key(KeyCode::Char(ch))
        ));
    }
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        key(KeyCode::Enter)
    ));
    assert!(state.composer.text.is_empty());
    assert!(!state.should_quit);
    assert!(!input::handle_paste(&mut state, "ignored"));
    assert!(state.composer.text.is_empty());

    // Stream focused -> None cursor, muted `❯`, zero leak.
    state.focus = Focus::Stream;
    let (buf, _, cursor) = render_wide(&state);
    assert!(cursor.is_none(), "stream must not return hardware cursor");
    assert_eq!(buf[(cx.saturating_sub(2), cy)].fg, state.theme.muted);
    for ch in ['z', '文', 'q'] {
        assert!(input::handle_key(
            &mut sync,
            &mut state,
            key(KeyCode::Char(ch))
        ));
    }
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        key(KeyCode::Enter)
    ));
    assert!(state.composer.text.is_empty());
    assert!(!state.should_quit);

    // Files tree focused -> None cursor, zero leak.
    state.focus = Focus::Files;
    state.inspector.tab = InspectorTab::Files;
    let (_buf, _, cursor) = render_wide(&state);
    assert!(
        cursor.is_none(),
        "files tree must not return hardware cursor"
    );
    for ch in ['x', '测', 'q'] {
        assert!(input::handle_key(
            &mut sync,
            &mut state,
            key(KeyCode::Char(ch))
        ));
    }
    assert!(state.composer.text.is_empty());
    assert!(!state.should_quit);

    // Files Preview Reading -> None cursor, zero leak; click preview body text locks Focus::Files.
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("notes.md"));
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    state.focus = Focus::Composer;
    let (buf_preview, hits_preview, _) = render_wide(&state);
    let (fx, fy) = find_text_cell(&buf_preview, "alpha", 112);
    assert_eq!(buf_preview[(fx, fy)].symbol(), "a");
    assert!(
        matches!(hits_preview.hit_test(fx, fy), Some(HitAction::FocusFiles)),
        "preview body cell must hit FocusFiles, got {:?}",
        hits_preview.hit_test(fx, fy)
    );
    click(&mut sync, &mut state, &hits_preview, fx, fy);
    assert_eq!(state.focus, Focus::Files);
    let (_buf, _, cursor) = render_wide(&state);
    assert!(
        cursor.is_none(),
        "reading preview must not return hardware cursor"
    );
    for ch in ['a', 'b', '中', 'q'] {
        assert!(input::handle_key(
            &mut sync,
            &mut state,
            key(KeyCode::Char(ch))
        ));
    }
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        key(KeyCode::Enter)
    ));
    assert!(state.composer.text.is_empty());
    assert!(!state.should_quit);

    // Mouse wheel over preview scrolls preview_scroll, not transcript.
    let before_stream = state.transcripts.get(&sid).unwrap().scroll_from_bottom;
    wheel(&mut sync, &mut state, &hits_preview, fx, fy, false);
    assert!(state.inspector.preview_scroll > 0);
    assert_eq!(
        state.transcripts.get(&sid).unwrap().scroll_from_bottom,
        before_stream
    );

    // Files Preview Source -> returns honest editor cursor inside right pane, typing edits file.
    assert!(state.inspector.toggle_source_mode());
    let (buf_src, hits_src, cursor) = render_wide(&state);
    let (sx, _sy) = cursor.expect("source editor must return hardware cursor");
    assert!(
        sx >= 110,
        "source cursor must sit inside right pane, got x={sx}"
    );
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        key(KeyCode::Char('Z'))
    ));
    assert!(state.composer.text.is_empty());
    let ed = state.inspector.editor.as_ref().unwrap();
    assert!(ed.lines[ed.cursor_line].starts_with('Z'));

    // Click center stream blank area -> Focus::Composer, typing + Enter submits to the live peer.
    let areas = ui::layout::WorkbenchAreas::compute_responsive(
        Rect::new(0, 0, 156, 42),
        state.left_visible,
        state.right_visible,
        state.dual_show_right,
        state.compact_pane,
    );
    let center = areas.center.expect("center pane must be visible");
    let rule_row = find_center_rule_row(&buf_src, center);
    let (mx, my) = find_stream_blank_cell(&buf_src, &hits_src, center, rule_row);
    assert_eq!(buf_src[(mx, my)].symbol(), " ");
    assert!(
        matches!(hits_src.hit_test(mx, my), Some(HitAction::FocusComposer)),
        "stream blank cell must hit FocusComposer, got {:?}",
        hits_src.hit_test(mx, my)
    );
    click(&mut sync, &mut state, &hits_src, mx, my);
    assert_eq!(state.focus, Focus::Composer);
    for ch in "CLICK_SUBMIT".chars() {
        assert!(input::handle_key(
            &mut sync,
            &mut state,
            key(KeyCode::Char(ch))
        ));
    }
    assert_eq!(state.composer.text, "CLICK_SUBMIT");
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        key(KeyCode::Enter)
    ));
    assert!(state.composer.text.is_empty());
    wait_until("click submit reaches transcript and mock echo", || {
        sync.poll(&mut state);
        let submitted = state.transcripts.get(&sid).is_some_and(|transcript| {
            transcript.turns.iter().any(
                |block| matches!(block, TurnBlock::User { text, .. } if text == "CLICK_SUBMIT"),
            )
        });
        submitted && assistant_text(&state, &sid).contains("ECHO:CLICK_SUBMIT")
    });

    // Mouse wheel over left rail moves sidebar selection.
    let (lx, ly) = find_pane_blank_cell(&hits, HitAction::FocusSidebar);
    wheel(&mut sync, &mut state, &hits, lx, ly, false);
    assert!(state.sidebar_selected > 0);

    // Mouse wheel over center scrolls transcript.
    wheel(&mut sync, &mut state, &hits_src, mx, my, true);
    assert_eq!(state.transcripts.get(&sid).unwrap().scroll_from_bottom, 3);
}

#[test]
fn layered_escape_and_ctrl_c_guard_running_turn() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let sid = env
        .host
        .open_session(SessionRequest::new(Role::L1, "ws", "general"))
        .unwrap();
    wait_until("session ready", || {
        env.host
            .session_protocol(&sid)
            .is_some_and(|p| p.state == SessionState::Ready)
    });

    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("ws".into()),
        None,
    );
    state.home_dir = Some(env.root.clone());
    sync.bootstrap(&mut state);
    state.select_session(sid.clone());

    // Start a real running turn held open by the mock peer.
    env.host.submit_turn(&sid, "HOLD_OPEN".into()).unwrap();
    wait_until("turn running", || {
        sync.poll(&mut state);
        assistant_text(&state, &sid).contains("Holding turn open")
    });

    // Open file in Source mode under Focus::Files.
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("notes.md"));
    assert!(state.inspector.toggle_source_mode());
    state.focus = Focus::Files;

    // 3 consecutive Esc presses peel Source -> Reading -> Files -> Composer without stopping turn.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert_eq!(state.inspector.tab, InspectorTab::Preview);
    assert_eq!(state.focus, Focus::Files);

    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert_eq!(state.inspector.tab, InspectorTab::Files);
    assert_eq!(state.focus, Focus::Files);

    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert_eq!(state.focus, Focus::Composer);
    assert!(state.cancel_armed_until.is_none());
    assert!(
        env.host
            .session_protocol(&sid)
            .is_some_and(|p| p.active_turn.is_some()),
        "peeling right pane must never stop active turn"
    );

    // First Esc in Composer only arms cancellation.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert!(state.cancel_armed_until.is_some());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Press Esc again or Ctrl+C")),
        "unexpected toast: {:?}",
        state.toast
    );

    // Any non-Esc key disarms cancellation.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('x')));
    assert!(state.cancel_armed_until.is_none());
    state.composer.clear();

    // Expired arm window re-arms instead of cancelling.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    state.cancel_armed_until = Some(Instant::now() - Duration::from_millis(50));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert!(state.cancel_armed_until.is_some());

    // Second Esc within 1.5s actually cancels the running turn.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert!(state.cancel_armed_until.is_none());
    wait_until("turn cancelled by double Esc", || {
        sync.poll(&mut state);
        assistant_text(&state, &sid).contains("cancelled_count=1")
    });

    // Start a second running turn and stop it with a single Ctrl+C.
    env.host.submit_turn(&sid, "HOLD_OPEN".into()).unwrap();
    wait_until("second turn running", || {
        sync.poll(&mut state);
        state
            .active_session()
            .is_some_and(|s| s.protocol.active_turn.is_some())
    });
    input::handle_key(&mut sync, &mut state, ctrl('c'));
    wait_until("turn cancelled by Ctrl+C", || {
        sync.poll(&mut state);
        assistant_text(&state, &sid).contains("cancelled_count=2")
            && state
                .active_session()
                .is_some_and(|s| s.protocol.active_turn.is_none())
            && state
                .transcripts
                .get(&sid)
                .is_some_and(|t| t.active_turn.is_none())
    });

    // Idle Ctrl+C clears draft (preserving undo), then shows detach hint when empty.
    state.composer.insert_str("draft");
    input::handle_key(&mut sync, &mut state, ctrl('c'));
    assert!(state.composer.text.is_empty());
    assert!(state.composer.undo());
    assert_eq!(state.composer.text, "draft");
    state.composer.clear();
    input::handle_key(&mut sync, &mut state, ctrl('c'));
    assert!(!state.should_quit);
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Ctrl+D"))
    );

    // Picker open -> Ctrl+C closes picker.
    state.picker = Some(PickerState::Permission { selected: 0 });
    input::handle_key(&mut sync, &mut state, ctrl('c'));
    assert!(state.picker.is_none());

    // Chinese double-Esc toast check.
    state.lang = TuiLanguage::Zh;
    state.transcripts.get_mut(&sid).unwrap().active_turn = Some(TurnId(99));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("再按一次 Esc 或按 Ctrl+C"))
    );
    state.transcripts.get_mut(&sid).unwrap().active_turn = None;
    state.cancel_armed_until = None;

    // Layer 6 history preview closes on Esc.
    state.history_preview = Some(anulus_tui::app::state::HistoryPreview {
        session_id: "h1".into(),
        workspace: "ws".into(),
        role: Role::L3,
        title: "Old".into(),
        engine: "mock".into(),
        model: None,
        transcript: Default::default(),
        truncated: false,
    });
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert!(state.history_preview.is_none());
}

#[test]
fn cross_pane_switching_f6_tab_vim_ctrl_w_and_i_return() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();

    // Empty Composer Tab walks Composer -> Sidebar -> Stream -> Files -> Composer.
    assert_eq!(state.focus, Focus::Composer);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    assert_eq!(state.focus, Focus::Sidebar);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    assert_eq!(state.focus, Focus::Stream);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    assert_eq!(state.focus, Focus::Files);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    assert_eq!(state.focus, Focus::Composer);

    // Shift+Tab from non-Composer moves backwards.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    assert_eq!(state.focus, Focus::Sidebar);
    input::handle_key(&mut sync, &mut state, key(KeyCode::BackTab));
    assert_eq!(state.focus, Focus::Composer);

    // Non-empty Composer: Tab keeps focus and draft; F6 cycles keeping draft.
    state.composer.insert_str("keep me");
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.composer.text, "keep me");

    input::handle_key(&mut sync, &mut state, key(KeyCode::F(6)));
    assert_eq!(state.focus, Focus::Sidebar);
    assert_eq!(state.composer.text, "keep me");

    // `i` jumps back to Composer.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('i')));
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.composer.text, "keep me");

    // Dual breakpoint updates dual_show_right automatically on F6.
    state.viewport_cols = 112;
    state.dual_show_right = false;
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(6)));
    assert_eq!(state.focus, Focus::Sidebar);
    assert!(!state.dual_show_right);
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(6)));
    assert_eq!(state.focus, Focus::Stream);
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(6)));
    assert_eq!(state.focus, Focus::Files);
    assert!(state.dual_show_right);

    // Compact breakpoint updates compact_pane on F6.
    state.viewport_cols = 84;
    state.focus = Focus::Composer;
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(6)));
    assert_eq!(state.focus, Focus::Sidebar);
    assert_eq!(state.compact_pane, CompactPane::Workspaces);
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(6)));
    assert_eq!(state.focus, Focus::Stream);
    assert_eq!(state.compact_pane, CompactPane::Session);
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(6)));
    assert_eq!(state.focus, Focus::Files);
    assert_eq!(state.compact_pane, CompactPane::Files);

    // Alt+1..4 direct jumps.
    input::handle_key(&mut sync, &mut state, alt('1'));
    assert_eq!(state.focus, Focus::Sidebar);
    input::handle_key(&mut sync, &mut state, alt('4'));
    assert_eq!(state.focus, Focus::Stream);
    input::handle_key(&mut sync, &mut state, alt('3'));
    assert_eq!(state.focus, Focus::Files);
    input::handle_key(&mut sync, &mut state, alt('2'));
    assert_eq!(state.focus, Focus::Composer);

    // Vim Normal Ctrl+W h/j/k/l/w and `i` returning to Insert mode.
    state.viewport_cols = 156;
    state.keymap_mode = TuiKeymapMode::Vim;
    state.vim.on_keymap_changed(TuiKeymapMode::Vim);
    input::handle_key(&mut sync, &mut state, ctrl('w'));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('h')));
    assert_eq!(state.focus, Focus::Sidebar);
    assert_eq!(state.composer.text, "keep me");
    input::handle_key(&mut sync, &mut state, ctrl('w'));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('k')));
    assert_eq!(state.focus, Focus::Stream);
    input::handle_key(&mut sync, &mut state, ctrl('w'));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('l')));
    assert_eq!(state.focus, Focus::Files);
    input::handle_key(&mut sync, &mut state, ctrl('w'));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('w')));
    assert_eq!(state.focus, Focus::Composer);
    input::handle_key(&mut sync, &mut state, ctrl('w'));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('h')));
    assert_eq!(state.focus, Focus::Sidebar);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('i')));
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.vim.mode, VimMode::Insert);

    // Ctrl+W j from Files Reading returns to Composer.
    state.vim.mode = VimMode::Normal;
    state.focus = Focus::Files;
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("notes.md"));
    input::handle_key(&mut sync, &mut state, ctrl('w'));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('j')));
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.composer.text, "keep me");

    // In Vim Source Insert mode, Esc peels Insert -> Normal -> Reading -> Files -> Composer.
    state.focus = Focus::Files;
    assert!(state.inspector.toggle_source_mode());
    state.vim.mode = VimMode::Insert;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert_eq!(state.vim.mode, VimMode::Normal);
    assert_eq!(state.inspector.mode, PreviewMode::Source);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert_eq!(state.inspector.tab, InspectorTab::Files);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert_eq!(state.focus, Focus::Composer);
}

#[test]
fn sidebar_keyboard_governance_history_and_scrolling_loop() {
    let env = KbEnv::with_dead_session(true);

    // Seed a real undelivered receipt and a persisted child history record.
    let receipt = UndeliveredReceipt {
        receipt_id: "rcpt-1".into(),
        workspace: "area".into(),
        caller_session_id: "parent".into(),
        job_id: "job-old".into(),
        batch_id: None,
        role: Role::L3,
        task_id: "T-1".into(),
        brief_version: None,
        status: "delivered".into(),
        reason_code: ReasonCode::Ok,
        engine: "mock".into(),
        model: None,
        report_path: None,
        artifact_version: None,
        execution_cwd: env.ws_dir(),
        summary: "done".into(),
        envelope: "env".into(),
        created_at: chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .fixed_offset(),
    };
    fs::write(
        env.data_dir.join("undelivered_receipts.json"),
        serde_json::to_string(&vec![&receipt]).unwrap(),
    )
    .unwrap();

    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();
    // Seed a pending dispatch, receipt, parent + child + exited sessions in overview for cursor actions.
    let mut ov = state.overview.clone();
    ov.pending_dispatches.push(PendingDispatch {
        job_id: "job-pd-1".into(),
        task_id: "T-PD".into(),
        target: "worker".into(),
        role: Role::L3,
        parent_session_id: "s1".into(),
    });
    ov.undelivered_receipts.push(receipt);
    ov.sessions.push(sample_session(
        "s_child",
        "ws",
        Role::L3,
        Some("s1"),
        env.ws_dir(),
        SessionState::Ready,
    ));
    ov.sessions.push(sample_session(
        "s_dead",
        "ws",
        Role::L1,
        None,
        env.ws_dir(),
        SessionState::Exited,
    ));
    state.apply_overview(ov);
    state.focus = Focus::Sidebar;
    state.sidebar_selected = 0;

    // Item 0: PendingDispatch -> `y` and `d` trigger confirm_dispatch (reports missing job on mock overview).
    state.toast = None;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('y')));
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Action failed")),
        "expected confirm_dispatch(allow=true) call, got {:?}",
        state.toast
    );
    state.toast = None;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('d')));
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Action failed")),
        "expected confirm_dispatch(allow=false) call, got {:?}",
        state.toast
    );

    // Move down to item 1: UndeliveredReceipt -> `x` marks handled on real receipt store.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Down));
    assert_eq!(state.sidebar_selected, 1);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('x')));
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Receipt marked handled")),
        "expected receipt dismissed toast, got {:?}",
        state.toast
    );
    let remaining_raw = fs::read_to_string(env.data_dir.join("undelivered_receipts.json")).unwrap();
    assert_eq!(remaining_raw.trim(), "[]");

    // Re-add deterministic overview with parent, child, and exited session to test `p`, `r`, `x`.
    let mut ov2 = HostOverview {
        workspaces: vec![WorkspaceOverview {
            id: "ws".into(),
            path: env.ws_dir(),
            role: Role::L1,
            parent: None,
        }],
        tasks: Vec::new(),
        sessions: vec![
            sample_session(
                "s1",
                "ws",
                Role::L1,
                None,
                env.ws_dir(),
                SessionState::Ready,
            ),
            sample_session(
                "s_child",
                "ws",
                Role::L3,
                Some("s1"),
                env.ws_dir(),
                SessionState::Ready,
            ),
            sample_session(
                "s_dead",
                "ws",
                Role::L1,
                None,
                env.ws_dir(),
                SessionState::Exited,
            ),
        ],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    };
    // Add extra sessions so we also verify sidebar_scroll viewport clipping on a long list.
    for i in 0..25 {
        ov2.sessions.push(sample_session(
            &format!("extra_{i:02}"),
            "ws",
            Role::L1,
            None,
            env.ws_dir(),
            SessionState::Ready,
        ));
    }
    state.apply_overview(ov2);
    // Index 0 = ws, 1 = s1, 2 = s_child, 3 = s_dead.
    state.sidebar_selected = 2;
    state.active_session_id = Some("s_child".into());
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('p')));
    assert_eq!(state.active_session_id.as_deref(), Some("s1"));
    assert_eq!(state.focus, Focus::Composer);
    state.focus = Focus::Sidebar;

    // Compact 84x34: `p` jumps to parent without leaving focus on the hidden sidebar pane.
    state.viewport_cols = 84;
    state.compact_pane = CompactPane::Workspaces;
    state.sidebar_selected = 2;
    state.active_session_id = Some("s_child".into());
    state.focus = Focus::Sidebar;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('p')));
    assert_eq!(state.active_session_id.as_deref(), Some("s1"));
    assert_eq!(state.compact_pane, CompactPane::Session);
    assert_eq!(state.focus, Focus::Composer);
    state.viewport_cols = 156;
    state.focus = Focus::Sidebar;

    // Move to exited session s_dead: `r` calls retry (real resume_history_session), `x` calls dismiss.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('j')));
    assert_eq!(state.sidebar_selected, 3);
    state.toast = None;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('r')));
    wait_until("retry started a session", || state.toast.is_some());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Session resumed")),
        "got {:?}",
        state.toast
    );
    assert_eq!(state.focus, Focus::Composer);

    // Dismiss exited session using `x`.
    state.focus = Focus::Sidebar;
    let mut ov3 = HostOverview {
        workspaces: vec![WorkspaceOverview {
            id: "ws".into(),
            path: env.ws_dir(),
            role: Role::L1,
            parent: None,
        }],
        tasks: Vec::new(),
        sessions: vec![
            sample_session(
                "s1",
                "ws",
                Role::L1,
                None,
                env.ws_dir(),
                SessionState::Ready,
            ),
            sample_session(
                "s_child",
                "ws",
                Role::L3,
                Some("s1"),
                env.ws_dir(),
                SessionState::Ready,
            ),
            sample_session(
                "s_dead_2",
                "ws",
                Role::L1,
                None,
                env.ws_dir(),
                SessionState::Exited,
            ),
        ],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    };
    for i in 0..25 {
        ov3.sessions.push(sample_session(
            &format!("extra_{i:02}"),
            "ws",
            Role::L1,
            None,
            env.ws_dir(),
            SessionState::Ready,
        ));
    }
    state.apply_overview(ov3);
    state.sidebar_selected = 3;
    state.toast = None;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('x')));
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Action failed")),
        "expected dismiss_exited_session call, got {:?}",
        state.toast
    );
    // Restore long list after sync.poll inside dismiss_exited_session and verify viewport scrolling.
    let mut ov4 = HostOverview {
        workspaces: vec![WorkspaceOverview {
            id: "ws".into(),
            path: env.ws_dir(),
            role: Role::L1,
            parent: None,
        }],
        tasks: Vec::new(),
        sessions: Vec::new(),
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    };
    for i in 0..25 {
        ov4.sessions.push(sample_session(
            &format!("extra_{i:02}"),
            "ws",
            Role::L1,
            None,
            env.ws_dir(),
            SessionState::Ready,
        ));
    }
    state.apply_overview(ov4);

    // Scroll down to bottom item and verify sidebar renders it in a short viewport.
    for _ in 0..30 {
        input::handle_key(&mut sync, &mut state, key(KeyCode::Char('j')));
    }
    let mut short_buf = Buffer::empty(Rect::new(0, 0, 140, 14));
    ui::render(&state, &mut short_buf);
    let plain = render_buffer_plain(&short_buf);
    assert!(
        plain.contains("Title extra_24"),
        "scrolled sidebar missed last item:\n{plain}"
    );

    // `]` switches to History tab, refreshes history, `Enter` activates read-only preview.
    state.selected_workspace = Some("ws".into());
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char(']')));
    assert_eq!(state.left_tab, LeftTab::History);
    assert!(
        state
            .history_entries
            .iter()
            .any(|e| e.session_id == "child_h1")
    );
    let idx = state
        .history_entries
        .iter()
        .position(|e| e.session_id == "child_h1")
        .unwrap();
    state.sidebar_selected = idx;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    assert!(state.history_preview.is_some());
    assert_eq!(state.focus, Focus::Composer);

    // `[` from Sidebar switches back to Workspaces, `n` opens New Session picker in Composer.
    state.focus = Focus::Sidebar;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('[')));
    assert_eq!(state.left_tab, LeftTab::Workspaces);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('n')));
    assert!(matches!(state.picker, Some(PickerState::NewSession { .. })));
    assert_eq!(state.focus, Focus::Composer);
}

#[test]
fn inspector_stream_ctrl_t_withdraw_approval_and_user_input_skip_loop() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let sid = env
        .host
        .open_session(SessionRequest::new(Role::L1, "ws", "general"))
        .unwrap();
    wait_until("session ready", || {
        env.host
            .session_protocol(&sid)
            .is_some_and(|p| p.state == SessionState::Ready)
    });

    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("ws".into()),
        None,
    );
    state.home_dir = Some(env.root.clone());
    sync.bootstrap(&mut state);
    state.select_session(sid.clone());

    // Inspector tree collapse/parent jump + Reading Backspace/h/e/o.
    state.focus = Focus::Files;
    state.inspector.tab = InspectorTab::Files;
    let src_dir = env.ws_dir().join("src");
    state.inspector.toggle_dir(src_dir.clone());
    let lib_idx = state
        .inspector
        .tree_rows
        .iter()
        .position(|r| r.name == "lib.rs")
        .unwrap();
    state.inspector.tree_cursor = lib_idx;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('h')));
    assert_eq!(
        state.inspector.tree_rows[state.inspector.tree_cursor].path,
        src_dir
    );
    input::handle_key(&mut sync, &mut state, key(KeyCode::Left));
    assert!(!state.inspector.expanded_dirs.contains(&src_dir));

    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("notes.md"));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Backspace));
    assert_eq!(state.inspector.tab, InspectorTab::Files);
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("notes.md"));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('h')));
    assert_eq!(state.inspector.tab, InspectorTab::Files);
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("notes.md"));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('e')));
    assert_eq!(state.inspector.mode, PreviewMode::Source);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('o')));
    assert!(state.pending_editor.is_some());
    state.pending_editor = None;

    // Vim Normal in Reading mode: Backspace/h return to tree without touching composer.
    state.keymap_mode = TuiKeymapMode::Vim;
    state.vim.on_keymap_changed(TuiKeymapMode::Vim);
    state.focus = Focus::Files;
    state.inspector.tab = InspectorTab::Preview;
    state.inspector.mode = PreviewMode::Reading;
    state.composer.insert_str("keep");
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('d')));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('d')));
    assert_eq!(state.composer.text, "keep");
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('h')));
    assert_eq!(state.inspector.tab, InspectorTab::Files);
    state.keymap_mode = TuiKeymapMode::Default;
    state.vim.on_keymap_changed(TuiKeymapMode::Default);
    state.composer.clear();
    state.focus = Focus::Composer;

    // Seed a thought block, tool output with path:line, and Markdown path:line.
    let tr = state.transcripts.get_mut(&sid).unwrap();
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::ThoughtDelta {
        turn: TurnId(1),
        item: ItemId(1),
        text: "Deep reasoning".into(),
    }));
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::ToolUpdated(
        ToolUpdate {
            turn: TurnId(1),
            item: ItemId(2),
            kind: Some("read".into()),
            title: Some("Read notes".into()),
            status: Some("completed".into()),
            structured_content: Vec::new(),
            content: vec!["notes.md:3".into()],
            subagent: None,
        },
    )));
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
        turn: TurnId(1),
        item: ItemId(3),
        text: "Inspect src/lib.rs:12 now.".into(),
    }));
    tr.apply_event(HostSessionEvent::TurnSubmitted {
        turn: TurnId(2),
        text: "Follow up".into(),
        origin: TurnOrigin::User,
    });

    // Ctrl+T toggles latest thought block from Composer.
    input::handle_key(&mut sync, &mut state, ctrl('t'));
    assert!(match &state.transcripts.get(&sid).unwrap().turns[0] {
        TurnBlock::Assistant { thoughts, .. } => thoughts[0].expanded,
        _ => false,
    });
    input::handle_key(&mut sync, &mut state, ctrl('t'));
    assert!(match &state.transcripts.get(&sid).unwrap().turns[0] {
        TurnBlock::Assistant { thoughts, .. } => !thoughts[0].expanded,
        _ => false,
    });

    // /withdraw with empty queue shows status toast.
    state.composer.insert_str("/withdraw");
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("No queued messages")),
        "got {:?}",
        state.toast
    );

    // Focus::Stream `[` / `]` + Enter toggles thought & opens inline path:line.
    state.focus = Focus::Stream;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char(']')));
    assert_eq!(state.stream_target_idx, Some(0));
    let (sbuf, _, _) = render_wide(&state);
    assert!(render_buffer_plain(&sbuf).contains("› ▸ Thinking"));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    assert!(match &state.transcripts.get(&sid).unwrap().turns[0] {
        TurnBlock::Assistant { thoughts, .. } => thoughts[0].expanded,
        _ => false,
    });
    // Advance past tool path target (1) to Markdown path target (2: src/lib.rs:12).
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char(']')));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char(']')));
    assert_eq!(state.stream_target_idx, Some(2));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    assert_eq!(state.inspector.highlight_line, Some(12));
    assert!(
        state
            .inspector
            .selected_file
            .as_deref()
            .is_some_and(|p| p.ends_with("src/lib.rs"))
    );

    // Queue a turn while HOLD_OPEN is running, then withdraw with `/withdraw`.
    state.focus = Focus::Composer;
    env.host.submit_turn(&sid, "HOLD_OPEN".into()).unwrap();
    wait_until("hold open active", || {
        sync.poll(&mut state);
        state
            .active_session()
            .is_some_and(|s| s.protocol.active_turn.is_some())
    });
    env.host.submit_turn(&sid, "QUEUED_WORK".into()).unwrap();
    wait_until("queued turn visible", || {
        sync.poll(&mut state);
        state
            .transcripts
            .get(&sid)
            .is_some_and(|t| !t.queued_turns.is_empty())
    });
    state.composer.insert_str("/withdraw");
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    wait_until("queued turn withdrawn", || {
        sync.poll(&mut state);
        state
            .transcripts
            .get(&sid)
            .is_some_and(|t| t.queued_turns.is_empty())
    });
    // Stop held turn via Ctrl+C.
    input::handle_key(&mut sync, &mut state, ctrl('c'));
    wait_until("hold open stopped", || {
        sync.poll(&mut state);
        state
            .active_session()
            .is_some_and(|s| s.protocol.active_turn.is_none())
    });

    // Approval card: `→` + `Enter` triggers Always Allow end-to-end.
    env.host
        .submit_turn(&sid, "TRIGGER_APPROVAL".into())
        .unwrap();
    wait_until("approval requested", || {
        sync.poll(&mut state);
        state
            .transcripts
            .get(&sid)
            .is_some_and(|t| !t.pending_approvals.is_empty())
    });
    input::handle_key(&mut sync, &mut state, key(KeyCode::Right));
    assert_eq!(state.approval_selected, 1);
    let (abuf, _, _) = render_wide(&state);
    assert!(render_buffer_plain(&abuf).contains("› Always Allow"));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    wait_until("allow_always sent", || {
        sync.poll(&mut state);
        assistant_text(&state, &sid).contains("approval=allow_always")
    });

    // Multi-question form: Tab through fields -> Submit -> Skip, Enter triggers Decline.
    env.host.submit_turn(&sid, "TRIGGER_FORM".into()).unwrap();
    wait_until("form requested", || {
        sync.poll(&mut state);
        state
            .transcripts
            .get(&sid)
            .is_some_and(|t| !t.pending_user_inputs.is_empty())
    });
    // 2 fields (`env`, `note`) -> Submit (idx 2) -> Skip (idx 3).
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    let (fbuf1, _, _) = render_wide(&state);
    assert!(render_buffer_plain(&fbuf1).contains("› Submit"));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Tab));
    let (fbuf2, _, _) = render_wide(&state);
    assert!(render_buffer_plain(&fbuf2).contains("› Skip"));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Enter));
    wait_until("form declined via Skip", || {
        sync.poll(&mut state);
        assistant_text(&state, &sid).contains("form_action=decline")
    });

    // Sanity check: confirm blank-optional confirmation cleared by Esc (Layer 7).
    let tr = state.transcripts.get_mut(&sid).unwrap();
    tr.pending_user_inputs.insert(
        UserInputId(77),
        anulus_tui::app::state::UserInputFormState::new(UserInputRequest {
            id: UserInputId(77),
            turn: TurnId(9),
            item: None,
            title: Some("Ask".into()),
            fields: vec![UserInputField {
                id: "opt".into(),
                header: None,
                label: "Optional".into(),
                description: None,
                kind: UserInputFieldKind::Text,
                required: false,
                allow_other: false,
                is_secret: false,
                options: vec![UserInputOption {
                    value: "a".into(),
                    label: "A".into(),
                    description: None,
                }],
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            }],
        }),
    );
    tr.pending_user_inputs
        .get_mut(&UserInputId(77))
        .unwrap()
        .confirm_blank_optional = true;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    assert!(
        !state
            .transcripts
            .get(&sid)
            .unwrap()
            .pending_user_inputs
            .get(&UserInputId(77))
            .unwrap()
            .confirm_blank_optional
    );
}

#[test]
fn linux_safe_shortcuts_dual_ctrl_backslash_compact_panes_copy_and_mouse() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();

    // Without listed models, Ctrl+O and Ctrl+M toast an explicit empty-model notice.
    input::handle_key(&mut sync, &mut state, ctrl('o'));
    assert!(state.picker.is_none());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("No models"))
    );
    state.toast = None;
    input::handle_key(&mut sync, &mut state, ctrl('m'));
    assert!(state.picker.is_none());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("No models"))
    );
    // With populated models, both Ctrl+O and Ctrl+M open the picker.
    let sid = state.active_session_id.clone().unwrap();
    state
        .transcripts
        .get_mut(&sid)
        .unwrap()
        .controls
        .models
        .push(anulus_core::agent::ModelOption {
            id: "m-test".into(),
            name: "Model Test".into(),
            description: None,
            thought_levels: Vec::new(),
            default_thought_level_id: None,
        });
    input::handle_key(&mut sync, &mut state, ctrl('o'));
    assert!(matches!(state.picker, Some(PickerState::Model { .. })));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    input::handle_key(&mut sync, &mut state, ctrl('m'));
    assert!(matches!(state.picker, Some(PickerState::Model { .. })));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));

    // Ctrl+J and Alt+Enter insert newlines in Composer.
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('a')));
    input::handle_key(&mut sync, &mut state, ctrl('j'));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('b')));
    input::handle_key(&mut sync, &mut state, alt('\r'));
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
    );
    assert_eq!(state.composer.text, "a\nb\n");

    // F3 opens Settings, F2 opens Stats, F4 toggles left sidebar.
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(3)));
    assert!(matches!(
        state.overlay,
        Some(anulus_tui::app::overlays::OverlayState::Settings(_))
    ));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(2)));
    assert!(matches!(
        state.overlay,
        Some(anulus_tui::app::overlays::OverlayState::Stats(_))
    ));
    input::handle_key(&mut sync, &mut state, key(KeyCode::Esc));

    let prev_left = state.left_visible;
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(4)));
    assert_eq!(state.left_visible, !prev_left);
    input::handle_key(&mut sync, &mut state, key(KeyCode::F(4)));
    assert_eq!(state.left_visible, prev_left);

    // CapsLock uppercase Ctrl+C clears composer draft identically to lowercase.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('C'), KeyModifiers::CONTROL),
    );
    assert!(state.composer.text.is_empty());

    // Dual breakpoint (110x32): Ctrl+\ eliminates XOR deadlock even if right_visible was false.
    state.viewport_cols = 110;
    state.dual_show_right = false;
    state.right_visible = false;
    input::handle_key(&mut sync, &mut state, ctrl('\\'));
    assert!(state.dual_show_right && state.right_visible);
    input::handle_key(&mut sync, &mut state, ctrl('\\'));
    assert!(!state.dual_show_right);
    // Repeat starting from default (right_visible=true, dual_show_right=false).
    state.right_visible = true;
    input::handle_key(&mut sync, &mut state, ctrl('\\'));
    assert!(state.dual_show_right && state.right_visible);
    input::handle_key(&mut sync, &mut state, ctrl('\\'));
    assert!(!state.dual_show_right);

    // Compact breakpoint (80x24): Ctrl+\, Ctrl+B/F4, and plain 1/2/3 outside text input.
    state.viewport_cols = 80;
    state.viewport_rows = 24;
    state.compact_pane = CompactPane::Session;
    state.focus = Focus::Composer;
    input::handle_key(&mut sync, &mut state, ctrl('\\'));
    assert_eq!(state.compact_pane, CompactPane::Files);
    assert_eq!(state.focus, Focus::Files);
    input::handle_key(&mut sync, &mut state, ctrl('\\'));
    assert_eq!(state.compact_pane, CompactPane::Session);
    assert_eq!(state.focus, Focus::Composer);

    input::handle_key(&mut sync, &mut state, key(KeyCode::F(4)));
    assert_eq!(state.compact_pane, CompactPane::Workspaces);
    assert_eq!(state.focus, Focus::Sidebar);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('3')));
    assert_eq!(state.compact_pane, CompactPane::Files);
    assert_eq!(state.focus, Focus::Files);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('1')));
    assert_eq!(state.compact_pane, CompactPane::Workspaces);
    assert_eq!(state.focus, Focus::Sidebar);
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('2')));
    assert_eq!(state.compact_pane, CompactPane::Session);
    assert_eq!(state.focus, Focus::Composer);

    let mut compact_buf = Buffer::empty(Rect::new(0, 0, 80, 24));
    ui::render(&state, &mut compact_buf);
    let compact_plain = render_buffer_plain(&compact_buf);
    assert!(!compact_plain.contains("Alt+1"));
    assert!(!compact_plain.contains("Alt+2"));
    assert!(!compact_plain.contains("Alt+3"));
    assert!(compact_plain.contains("Workspaces 1"));

    // Stream `y` key and `/copy` command populate pending_clipboard; `/mouse` toggles state.
    let tr = state.transcripts.get_mut("s1").unwrap();
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
        turn: TurnId(1),
        item: ItemId(1),
        text: "Copyable assistant reply".into(),
    }));
    state.focus = Focus::Stream;
    input::handle_key(&mut sync, &mut state, key(KeyCode::Char('y')));
    assert_eq!(
        state.pending_clipboard.take().as_deref(),
        Some("Copyable assistant reply")
    );
    state.focus = Focus::Composer;
    assert!(anulus_tui::app::actions::execute_slash_line(
        &mut sync, &mut state, "/copy"
    ));
    assert_eq!(
        state.pending_clipboard.take().as_deref(),
        Some("Copyable assistant reply")
    );
    assert!(state.mouse_enabled);
    assert!(anulus_tui::app::actions::execute_slash_line(
        &mut sync, &mut state, "/mouse"
    ));
    assert!(!state.mouse_enabled);
    assert!(anulus_tui::app::actions::execute_slash_line(
        &mut sync, &mut state, "/mouse"
    ));
    assert!(state.mouse_enabled);
}

#[test]
fn bracketed_paste_routes_all_inputs_and_cjk_scroll_aligns() {
    let env = KbEnv::new();
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();

    // 1. QuickJump paste.
    anulus_tui::app::settings_actions::open_quick_jump(&sync, &mut state);
    assert!(input::handle_paste(&mut state, "notes\n.md"));
    if let Some(anulus_tui::app::overlays::OverlayState::QuickJump(qj)) = &state.overlay {
        assert_eq!(qj.query, "notes .md");
    } else {
        panic!("expected QuickJump overlay");
    }
    state.overlay = None;

    // 2. CustomThemeEditor hex field paste.
    anulus_tui::app::settings_actions::open_settings(
        &sync,
        &mut state,
        anulus_tui::app::overlays::SettingsTab::Appearance,
    );
    anulus_tui::app::settings_actions::open_custom_theme_editor(&mut state);
    if let Some(anulus_tui::app::overlays::OverlayState::Settings(s)) = &mut state.overlay {
        s.custom_theme_editor.as_mut().unwrap().selected = 1;
    }
    assert!(input::handle_paste(&mut state, "#a1b2c3xyz"));
    if let Some(anulus_tui::app::overlays::OverlayState::Settings(s)) = &state.overlay {
        assert_eq!(
            s.custom_theme_editor.as_ref().unwrap().fields[0].1,
            "#a1b2c3"
        );
    }
    state.overlay = None;

    // 3. Vim `:` and `/` prompt paste.
    state.vim.command_input = Some(String::new());
    assert!(input::handle_paste(&mut state, "set\n"));
    assert_eq!(state.vim.command_input.as_deref(), Some("set"));
    state.vim.command_input = None;
    state.vim.search_input = Some(String::new());
    assert!(input::handle_paste(&mut state, "target\r\n"));
    assert_eq!(state.vim.search_input.as_deref(), Some("target"));
    state.vim.search_input = None;

    // 4. UserInput text / number / Other fields paste.
    let form = anulus_tui::app::state::UserInputFormState::new(UserInputRequest {
        id: UserInputId(99),
        turn: TurnId(1),
        item: None,
        title: Some("Form".into()),
        fields: vec![
            UserInputField {
                id: "note".into(),
                header: None,
                label: "Note".into(),
                description: None,
                kind: UserInputFieldKind::Text,
                required: false,
                allow_other: false,
                is_secret: false,
                options: Vec::new(),
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
            UserInputField {
                id: "count".into(),
                header: None,
                label: "Count".into(),
                description: None,
                kind: UserInputFieldKind::Integer,
                required: false,
                allow_other: false,
                is_secret: false,
                options: Vec::new(),
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
            UserInputField {
                id: "choice".into(),
                header: None,
                label: "Choice".into(),
                description: None,
                kind: UserInputFieldKind::SingleSelect,
                required: false,
                allow_other: true,
                is_secret: false,
                options: vec![UserInputOption {
                    value: "a".into(),
                    label: "A".into(),
                    description: None,
                }],
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
        ],
    });
    state
        .transcripts
        .get_mut("s1")
        .unwrap()
        .pending_user_inputs
        .insert(UserInputId(99), form);
    assert!(input::handle_paste(&mut state, "hello\nworld"));
    state
        .transcripts
        .get_mut("s1")
        .unwrap()
        .pending_user_inputs
        .get_mut(&UserInputId(99))
        .unwrap()
        .next_field();
    assert!(input::handle_paste(&mut state, "abc-42def"));
    state
        .transcripts
        .get_mut("s1")
        .unwrap()
        .pending_user_inputs
        .get_mut(&UserInputId(99))
        .unwrap()
        .next_field();
    assert!(input::handle_paste(&mut state, "custom\nchoice"));
    {
        let f = state
            .transcripts
            .get("s1")
            .unwrap()
            .pending_user_inputs
            .get(&UserInputId(99))
            .unwrap();
        assert!(matches!(
            &f.drafts[0],
            anulus_tui::app::state::FieldDraft::Text { value } if value == "hello world"
        ));
        assert!(matches!(
            &f.drafts[1],
            anulus_tui::app::state::FieldDraft::Number { value } if value == "-42"
        ));
        assert!(matches!(
            &f.drafts[2],
            anulus_tui::app::state::FieldDraft::SingleSelect { using_other: true, other_text, .. } if other_text == "custom choice"
        ));
    }
    state
        .transcripts
        .get_mut("s1")
        .unwrap()
        .pending_user_inputs
        .clear();

    // 5. Inspector Source editor multi-line paste.
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("notes.md"));
    assert!(state.inspector.toggle_source_mode());
    state.focus = Focus::Files;
    let orig_lines = state.inspector.editor.as_ref().unwrap().lines.len();
    assert!(input::handle_paste(&mut state, "L1\r\nL2\nL3"));
    let ed = state.inspector.editor.as_ref().unwrap();
    assert_eq!(ed.lines.len(), orig_lines + 2);
    assert_eq!(ed.lines[0], "L1");
    assert_eq!(ed.lines[1], "L2");
    assert!(ed.lines[2].starts_with("L3"));

    // 6. CJK + ASCII Up/Down display-column alignment & grapheme backspace in Composer and Source.
    state.focus = Focus::Composer;
    state.composer.clear();
    state.composer.insert_str("中文AB\n123456\ne\u{0301}👨‍👩‍👧‍👦");
    state.composer.cursor = "中文AB".len(); // display col = 6
    input::handle_key(&mut sync, &mut state, key(KeyCode::Down));
    assert_eq!(state.composer.cursor, "中文AB\n123456".len()); // col 6 -> after '6'
    input::handle_key(&mut sync, &mut state, key(KeyCode::Up));
    assert_eq!(state.composer.cursor, "中文AB".len());
    state.composer.cursor = state.composer.text.len();
    state.composer.backspace();
    assert!(state.composer.text.ends_with("e\u{0301}"));
    state.composer.backspace();
    assert!(state.composer.text.ends_with('\n'));

    // Composer >5 lines vertical viewport scroll + long-line horizontal scroll following cursor.
    state.composer.clear();
    state
        .composer
        .insert_str("row1\nrow2\nrow3\nrow4\nrow5\nrow6\nrow7");
    state.composer.cursor = 2; // on row1
    let mut cbuf = Buffer::empty(Rect::new(0, 0, 80, 24));
    let (_, cur) = ui::render(&state, &mut cbuf);
    let plain = render_buffer_plain(&cbuf);
    assert!(
        plain.contains("row1"),
        "viewport must scroll up to cursor row:\n{plain}"
    );
    assert!(cur.is_some());

    state.composer.clear();
    state
        .composer
        .insert_str(&format!("{}{}", "a".repeat(120), "TAIL_MARK"));
    let mut hbuf = Buffer::empty(Rect::new(0, 0, 80, 24));
    let (_, cur) = ui::render(&state, &mut hbuf);
    assert!(render_buffer_plain(&hbuf).contains("TAIL_MARK"));
    assert!(cur.is_some_and(|(x, _)| x < 80));

    // Source editor CJK alignment & horizontal scroll rendering.
    state.focus = Focus::Files;
    let ed = state.inspector.editor.as_mut().unwrap();
    ed.lines = vec![
        "中文AB".into(),
        "123456".into(),
        format!("{}END_TOKEN", "x".repeat(90)),
    ];
    ed.cursor_line = 0;
    ed.cursor_col = 4; // display col = 6
    ed.move_down();
    assert_eq!(ed.cursor_line, 1);
    assert_eq!(ed.cursor_col, 6);
    ed.move_up();
    assert_eq!(ed.cursor_line, 0);
    assert_eq!(ed.cursor_col, 4);
    ed.cursor_line = 2;
    ed.move_end();
    let mut sbuf = Buffer::empty(Rect::new(0, 0, 140, 30));
    let (_, scur) = ui::render(&state, &mut sbuf);
    assert!(render_buffer_plain(&sbuf).contains("END_TOKEN"));
    assert!(scur.is_some_and(|(x, _)| x < 140));
}
