// SPDX-License-Identifier: AGPL-3.0-only
//! Wave E TUI regression suite: dirty-buffer guards, passive refresh preservation,
//! Reading-mode save / `:w!`, background async `HostSync` non-blocking loop,
//! disconnect resync + >512 burst wake continuation, `--peer` thin-client isolation,
//! non-`general` profile fallback, remote-only `/new` + `initial_draft`, pairing & overlay
//! hygiene, and Kitty 297 diacritics column clamping.

use anulus_core::{
    AnulusHost, Config, FederationOverview, HostOverview, HostSessionEvent, ProtocolKind,
    ProtocolSessionOverview, Role, SessionOverview, TuiGraphicsProtocol, TuiKeymapMode,
    TuiLanguage, WorkspaceOverview,
    agent::{
        AgentEvent, ApprovalId, ApprovalRequest, ItemId, SessionState, TurnId, TurnStatus,
        UserInputField, UserInputFieldKind, UserInputId, UserInputRequest,
    },
    bus::{Credentials, invoke},
    daemon::{DaemonServeOptions, pair_client, query_status, serve_daemon, stop_daemon},
    guardrails::Tool,
    orchestrator::{HostOptions, SessionRequest},
};
use anulus_tui::{
    app::{
        actions,
        federation_state::RemotePeerPicker,
        input,
        input_rails::{SidebarItem, sidebar_items},
        overlays::{OverlayState, SettingsTab},
        settings_actions,
        state::{
            AppState, DirtyConfirmKind, Focus, InspectorTab, LeftTab, NewSessionStep, PickerState,
            PreviewMode, TurnBlock,
        },
        sync::HostSync,
    },
    diagram::{
        DiagramCache,
        kitty::{DIACRITICS, MAX_PLACEHOLDER_INDEX, placeholder_cell},
    },
    theme::catppuccin_mocha,
    ui,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui_core::{buffer::Buffer, layout::Rect};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const SIMPLE_MOCK_ACP: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

session_id = f"mock-wave-e-{os.getpid()}"
cred_dir = sys.argv[1] if len(sys.argv) >= 2 else None

def emit(obj):
    obj["jsonrpc"] = "2.0"
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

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
                "agentInfo": {"name": "mock-wave-e", "version": "1.0"},
            },
        })
    elif method in ("session/new", "session/load"):
        if method == "session/load" and msg.get("params", {}).get("sessionId"):
            session_id = msg["params"]["sessionId"]
        if cred_dir:
            servers = msg.get("params", {}).get("mcpServers", [])
            env_map = {}
            for srv in servers:
                for entry in srv.get("env", []):
                    if isinstance(entry, dict) and "name" in entry and "value" in entry:
                        env_map[entry["name"]] = entry["value"]
            if "ANULUS_SESSION_ID" in env_map:
                os.makedirs(cred_dir, exist_ok=True)
                cred_path = os.path.join(cred_dir, f"{env_map['ANULUS_SESSION_ID']}.cred")
                with open(cred_path, "w") as f:
                    json.dump({
                        "session_id": env_map["ANULUS_SESSION_ID"],
                        "role": env_map["ANULUS_ROLE"],
                        "workspace": env_map["ANULUS_WORKSPACE"],
                        "token": env_map["ANULUS_SESSION_TOKEN"],
                    }, f)
        emit({"id": req_id, "result": {"sessionId": session_id}})
    elif method == "session/prompt":
        prompt = msg.get("params", {}).get("prompt", [])
        text = "".join(item.get("text", "") for item in prompt if item.get("type") == "text")
        if "FAIL_EXIT" in text:
            sys.exit(2)
        emit({
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": f"ECHO:{text}"},
                },
            },
        })
        emit({"id": req_id, "result": {"stopReason": "end_turn"}})
"#;

fn write_mock_acp(dir: &Path) -> PathBuf {
    let script = dir.join("mock_acp.py");
    fs::write(&script, SIMPLE_MOCK_ACP).unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();
    script
}

fn build_local_fixture(profile_name: &str, host_id: &str, tls_enabled: bool) -> TestHostFixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    let data = root.join("data");
    let l1 = root.join("l1");
    let ws_a = root.join("ws-a");
    let ws_b = root.join("ws-b");
    let skills = root.join("skills");
    let creds_dir = root.join("creds");
    for d in [&home, &data, &l1, &ws_a, &ws_b, &skills, &creds_dir] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(ws_a.join("notes.txt"), "line1\nline2\n").unwrap();
    fs::write(ws_b.join("other.txt"), "other\n").unwrap();
    let mock = write_mock_acp(&root);
    let tls_block = if tls_enabled {
        "[host.network]\nenabled = true\nlisten = \"127.0.0.1:0\"\n"
    } else {
        ""
    };
    let config_toml = format!(
        r#"[host]
id = "{host_id}"
shared_daemon = true
idle_timeout_sec = 30
on_ui_close = "detach"

{tls_block}

[tui]
language = "en"
theme = "catppuccin-mocha"
keymap = "default"
graphics_protocol = "ascii"

[level1]
id = "hub"
path = "{l1}"

[[level2]]
id = "alpha"
path = "{ws_a}"

[[level2]]
id = "beta"
path = "{ws_b}"

[engines.mock]
protocol = "acp"
program = "python3"
protocol_args = ["-u", "{mock}", "{creds}"]
home_mode = "native"
enforce_landlock = false

[profiles]
{profile_name} = [{{ engine = "mock" }}]
"#,
        l1 = l1.display(),
        ws_a = ws_a.display(),
        ws_b = ws_b.display(),
        mock = mock.display(),
        creds = creds_dir.display(),
    );
    let config_path = root.join("config.toml");
    fs::write(&config_path, config_toml).unwrap();
    let config = Config::load(&config_path, &home).unwrap();
    let options = HostOptions::new(host_id, PathBuf::from("/usr/bin/true"), skills.clone())
        .with_data_dir(data.clone());
    let host = Arc::new(AnulusHost::new(config, options).unwrap());
    TestHostFixture {
        _tmp: tmp,
        home,
        data,
        skills,
        creds_dir,
        ws_a,
        ws_b,
        config_path,
        host,
    }
}

struct TestHostFixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    skills: PathBuf,
    creds_dir: PathBuf,
    ws_a: PathBuf,
    ws_b: PathBuf,
    config_path: PathBuf,
    host: Arc<AnulusHost>,
}

fn wait_creds(creds_dir: &Path, session_id: &str) -> Credentials {
    let path = creds_dir.join(format!("{session_id}.cred"));
    let mut out = None;
    wait_until("session creds", Duration::from_secs(8), || {
        out = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Credentials>(&bytes).ok());
        out.is_some()
    });
    out.unwrap()
}

fn assistant_text_concat(turns: &[TurnBlock]) -> String {
    let mut out = String::new();
    for block in turns {
        if let TurnBlock::Assistant { text, .. } = block {
            out.push_str(text);
        }
    }
    out
}

fn make_session_overview(
    id: &str,
    workspace: &str,
    cwd: PathBuf,
    parent: Option<&str>,
) -> SessionOverview {
    SessionOverview {
        session_id: id.into(),
        label: Some(id.into()),
        title: Some(id.into()),
        brief_version: None,
        role: Role::L2Interactive,
        workspace: workspace.into(),
        cwd,
        engine: "mock".into(),
        model: None,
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
            protocol: ProtocolKind::Acp,
            state: SessionState::Ready,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: Vec::new(),
            permission_mode: anulus_core::agent::PermissionMode::Interactive,
            access_mode: anulus_core::AccessMode::Write,
            permission_locked: false,
            can_switch_permission_live: true,
            controls: Default::default(),
            active_turn: None,
            capabilities: None,
            engine_session_id: None,
            exit: None,
        },
    }
}

fn wait_until(desc: &str, timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for: {desc}");
}

#[test]
fn dirty_guard_blocks_active_session_and_workspace_switch_until_confirmed() {
    let fix = build_local_fixture("general", "tui-dirty-guard", false);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    state.overview = HostOverview {
        workspaces: vec![
            WorkspaceOverview {
                id: "alpha".into(),
                path: fix.ws_a.clone(),
                role: Role::L2Interactive,
                parent: None,
            },
            WorkspaceOverview {
                id: "beta".into(),
                path: fix.ws_b.clone(),
                role: Role::L2Interactive,
                parent: None,
            },
        ],
        tasks: Vec::new(),
        sessions: vec![
            make_session_overview("sess-a", "alpha", fix.ws_a.clone(), None),
            make_session_overview("sess-b", "beta", fix.ws_b.clone(), None),
        ],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    };

    state.select_session("sess-a".into());
    let file_a = fix.ws_a.join("notes.txt");
    state.inspector.open_file_from_tree(file_a.clone());
    assert!(state.inspector.try_toggle_source_mode().is_ok());
    state.inspector.editor.as_mut().unwrap().insert_char('X');
    assert!(state.inspector.editor_dirty());

    // First active switch to sess-b (different cwd) must arm DirtyConfirmKind::SwitchSession
    // without discarding the dirty buffer.
    assert!(!state.select_session_guarded("sess-b".into()));
    assert_eq!(state.active_session_id.as_deref(), Some("sess-a"));
    assert!(state.inspector.editor_dirty());
    assert!(matches!(
        state.dirty_confirm,
        Some((DirtyConfirmKind::SwitchSession(ref id), _)) if id == "sess-b"
    ));

    // Active workspace switch to beta also arms SwitchWorkspace and keeps dirty buffer.
    assert!(!state.select_workspace_guarded("beta".into()));
    assert_eq!(state.selected_workspace.as_deref(), Some("alpha"));
    assert!(state.inspector.editor_dirty());
    assert!(matches!(
        state.dirty_confirm,
        Some((DirtyConfirmKind::SwitchWorkspace(ref ws), _)) if ws == "beta"
    ));

    // Second confirming workspace switch succeeds and updates inspector root.
    assert!(state.select_workspace_guarded("beta".into()));
    assert_eq!(state.selected_workspace.as_deref(), Some("beta"));
}

#[test]
fn passive_overview_exit_fallback_preserves_dirty_editor_buffer() {
    let fix = build_local_fixture("general", "tui-passive-dirty", false);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    let workspaces = vec![
        WorkspaceOverview {
            id: "alpha".into(),
            path: fix.ws_a.clone(),
            role: Role::L2Interactive,
            parent: None,
        },
        WorkspaceOverview {
            id: "beta".into(),
            path: fix.ws_b.clone(),
            role: Role::L2Interactive,
            parent: None,
        },
    ];
    state.apply_overview(HostOverview {
        workspaces: workspaces.clone(),
        tasks: Vec::new(),
        sessions: vec![
            make_session_overview("parent-beta", "beta", fix.ws_b.clone(), None),
            make_session_overview(
                "child-alpha",
                "alpha",
                fix.ws_a.clone(),
                Some("parent-beta"),
            ),
        ],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    });
    state.select_session("child-alpha".into());
    let file_a = fix.ws_a.join("notes.txt");
    state.inspector.open_file_from_tree(file_a.clone());
    assert!(state.inspector.try_toggle_source_mode().is_ok());
    let ed = state.inspector.editor.as_mut().unwrap();
    ed.insert_char('!');
    let unsaved_before = ed.lines.clone();
    assert!(state.inspector.editor_dirty());

    // Background passive refresh: child-alpha exits cleanly, causing auto-focus fallback to parent-beta (different cwd).
    state.apply_overview(HostOverview {
        workspaces,
        tasks: Vec::new(),
        sessions: vec![make_session_overview(
            "parent-beta",
            "beta",
            fix.ws_b.clone(),
            None,
        )],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    });

    assert_eq!(state.active_session_id.as_deref(), Some("parent-beta"));
    assert!(
        state.inspector.editor_dirty(),
        "passive exit fallback must NEVER clear a dirty editor buffer"
    );
    assert_eq!(
        state.inspector.selected_file.as_deref(),
        Some(file_a.as_path())
    );
    assert_eq!(
        state.inspector.editor.as_ref().unwrap().lines,
        unsaved_before
    );
}

#[test]
fn reading_mode_ctrl_s_wq_and_conflict_force_overwrite_work() {
    let fix = build_local_fixture("general", "tui-reading-save", false);
    let mut sync = HostSync::new(fix.host.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    state.keymap_mode = TuiKeymapMode::Vim;
    state.vim.on_keymap_changed(TuiKeymapMode::Vim);
    state.inspector.load_root(fix.ws_a.clone());
    let file_a = fix.ws_a.join("notes.txt");
    state.inspector.open_file_from_tree(file_a.clone());
    assert!(state.inspector.try_toggle_source_mode().is_ok());
    state.inspector.editor.as_mut().unwrap().insert_char('A');
    assert!(state.inspector.editor_dirty());

    // Switch back to Reading mode via Esc while keeping the dirty buffer.
    state.focus = Focus::Files;
    state.inspector.tab = InspectorTab::Preview;
    state.inspector.mode = PreviewMode::Reading;
    assert!(state.inspector.editor_dirty());

    // Ctrl+S in Reading mode saves the dirty editor buffer.
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
    ));
    assert!(!state.inspector.editor_dirty());
    assert!(fs::read_to_string(&file_a).unwrap().starts_with('A'));

    // Edit again, return to Reading mode, save via `:wq`.
    state.inspector.editor.as_mut().unwrap().insert_char('B');
    state.inspector.mode = PreviewMode::Reading;
    state.vim.command_input = Some("wq".into());
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(!state.inspector.editor_dirty());
    assert!(!state.should_quit);
    assert!(fs::read_to_string(&file_a).unwrap().starts_with("AB"));

    // Modify file externally -> `:w` conflicts, then `:w!` force-overwrites!
    state.inspector.editor.as_mut().unwrap().insert_char('C');
    fs::write(&file_a, "external-change\n").unwrap();
    state.vim.command_input = Some("w".into());
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(state.inspector.editor_dirty());
    assert_eq!(fs::read_to_string(&file_a).unwrap(), "external-change\n");

    state.vim.command_input = Some("w!".into());
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(!state.inspector.editor_dirty());
    assert!(fs::read_to_string(&file_a).unwrap().starts_with("ABC"));

    // External conflict + `:wq!` also force-overwrites cleanly.
    state.inspector.editor.as_mut().unwrap().insert_char('D');
    fs::write(&file_a, "external-change-2\n").unwrap();
    state.vim.command_input = Some("wq!".into());
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(!state.inspector.editor_dirty());
    assert!(fs::read_to_string(&file_a).unwrap().starts_with("ABCD"));
}

#[test]
fn async_host_sync_does_not_block_ui_loop_on_slow_remote_peer() {
    // Bind a black-hole TCP listener that accepts TLS connections and stalls for 700ms before closing,
    // proving the TUI UI thread's `HostSync::poll` never blocks on slow remote network calls.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let srv_handle = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !stop_srv.load(Ordering::Acquire) && Instant::now() < deadline {
            if let Ok((stream, _)) = listener.accept() {
                thread::sleep(Duration::from_millis(600));
                drop(stream);
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
    });

    // Attach to a real TLS daemon first so we have valid certs/token, then test async worker non-blocking poll.
    let fix = build_local_fixture("general", "tui-async-peer", true);
    let token_path = fix.data.join("daemon/peer-tokens/slow.token");
    fs::create_dir_all(token_path.parent().unwrap()).unwrap();
    fs::write(&token_path, "tok").unwrap();
    let mut cfg = Config::load(&fix.config_path, &fix.home).unwrap();
    cfg.peers.insert(
        "slow-peer".into(),
        anulus_core::PeerConfig {
            transport: anulus_core::PeerTransport::Tls,
            ssh_target: None,
            ssh_args: Vec::new(),
            remote_anulus: None,
            remote_config: None,
            remote_data_dir: None,
            address: Some(addr.to_string()),
            cert_sha256: Some("00".repeat(32)),
            token_env: None,
            token_file: Some(token_path.to_string_lossy().into_owned()),
        },
    );
    let slow_host = Arc::new(
        AnulusHost::new(
            cfg,
            HostOptions::new(
                "tui-async-local",
                PathBuf::from("/usr/bin/true"),
                fix.skills.clone(),
            )
            .with_data_dir(fix.data.clone()),
        )
        .unwrap(),
    );

    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_cb = {
        let wake_count = wake_count.clone();
        Arc::new(move || {
            wake_count.fetch_add(1, Ordering::Relaxed);
        }) as Arc<dyn Fn() + Send + Sync>
    };
    let mut sync = HostSync::new(slow_host, Some(wake_cb));
    assert!(sync.is_async());
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );

    let start = Instant::now();
    sync.bootstrap(&mut state);
    for _ in 0..5 {
        let _ = sync.poll(&mut state);
    }
    assert!(
        start.elapsed() < Duration::from_millis(100),
        "async HostSync::bootstrap + poll must return immediately without blocking UI loop (took {:?})",
        start.elapsed()
    );

    wait_until(
        "background worker delivers overview snapshot",
        Duration::from_secs(5),
        || {
            sync.poll(&mut state);
            !state.overview.workspaces.is_empty()
        },
    );
    assert!(wake_count.load(Ordering::Relaxed) >= 1);

    stop.store(true, Ordering::Release);
    drop(sync);
    let _ = srv_handle.join();
}

#[test]
fn disconnect_resubscribe_rebuilds_authoritative_snapshot_preserving_scroll_and_draft() {
    let fix = build_local_fixture("general", "tui-resync", false);
    let sid = fix
        .host
        .open_session(SessionRequest::new(Role::L2Interactive, "alpha", "general"))
        .unwrap();
    fix.host.submit_turn(&sid, "HELLO_RESYNC".into()).unwrap();

    wait_until("turn finishes on host", Duration::from_secs(8), || {
        let Some((history, _rx)) = fix.host.subscribe_session_events(&sid) else {
            return false;
        };
        history.iter().any(|ev| {
            matches!(
                ev,
                HostSessionEvent::Agent(AgentEvent::TurnFinished {
                    status: TurnStatus::Completed,
                    ..
                })
            )
        })
    });

    let mut sync = HostSync::new(fix.host.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    sync.bootstrap(&mut state);
    assert_eq!(state.active_session_id.as_deref(), Some(sid.as_str()));

    // Simulate stale pre-disconnect state: scroll offset, unsent composer draft, and stale pending approval/input.
    state.composer.insert_str("unsent draft text");
    {
        let tr = state.transcripts.get_mut(&sid).unwrap();
        tr.scroll_from_bottom = 7;
        tr.pending_approvals.insert(
            ApprovalId(999),
            ApprovalRequest {
                id: ApprovalId(999),
                turn: TurnId(1),
                item: None,
                title: Some("stale approval".into()),
                options: Vec::new(),
            },
        );
        tr.pending_user_inputs.insert(
            UserInputId(888),
            anulus_tui::app::state::UserInputFormState::new(UserInputRequest {
                id: UserInputId(888),
                turn: TurnId(1),
                item: None,
                title: Some("stale question".into()),
                fields: vec![UserInputField {
                    id: "f1".into(),
                    header: None,
                    label: "Q".into(),
                    description: None,
                    required: false,
                    allow_other: false,
                    is_secret: false,
                    options: Vec::new(),
                    default_values: Vec::new(),
                    default_bool: None,
                    min_items: None,
                    max_items: None,
                    kind: UserInputFieldKind::Text,
                }],
            }),
        );
    }

    // Inject a disconnected stream receiver to simulate single-stream drop.
    let (tx, rx) = mpsc::channel::<HostSessionEvent>();
    drop(tx);
    sync.insert_stream_for_test(sid.clone(), rx);
    // First poll detects Disconnected and removes dead receiver; next poll resubscribes with authoritative `initial`.
    sync.poll(&mut state);
    sync.poll(&mut state);

    let tr = state.transcripts.get(&sid).unwrap();
    assert!(
        tr.pending_approvals.is_empty(),
        "stale approval must be cleared by authoritative resubscribe snapshot"
    );
    assert!(
        tr.pending_user_inputs.is_empty(),
        "stale pending user input must be cleared by authoritative resubscribe snapshot"
    );
    assert_eq!(
        tr.scroll_from_bottom, 7,
        "scroll offset must be preserved across disconnect resubscribe"
    );
    assert_eq!(
        state.composer.text, "unsent draft text",
        "unsent composer draft must be preserved across disconnect resubscribe"
    );
    assert!(
        assistant_text_concat(&tr.turns).contains("ECHO:HELLO_RESYNC"),
        "authoritative turn text must be reconstructed on resubscribe"
    );
}

#[test]
fn burst_over_512_events_reemits_wake_and_drains_all() {
    let fix = build_local_fixture("general", "tui-burst-512", false);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake_cb = {
        let wakes = wakes.clone();
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::Relaxed);
        }) as Arc<dyn Fn() + Send + Sync>
    };
    let mut sync = HostSync::new(fix.host.clone(), Some(wake_cb));
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );

    let (tx, rx) = mpsc::channel::<HostSessionEvent>();
    for idx in 0..620usize {
        tx.send(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: ItemId(1),
            text: format!("[{idx}]"),
        }))
        .unwrap();
    }
    sync.insert_stream_for_test("sess-burst".into(), rx);

    let wakes_before = wakes.load(Ordering::Relaxed);
    assert!(sync.drain_streams_only(&mut state));
    assert!(
        wakes.load(Ordering::Relaxed) > wakes_before,
        "hitting the 512 per-tick drain cap must immediately re-emit wake"
    );
    let text_after_first =
        assistant_text_concat(&state.transcripts.get("sess-burst").unwrap().turns);
    assert!(text_after_first.contains("[511]"));
    assert!(!text_after_first.contains("[619]"));

    // Second drain finishes the remaining 108 events cleanly.
    assert!(sync.drain_streams_only(&mut state));
    let text_after_second =
        assistant_text_concat(&state.transcripts.get("sess-burst").unwrap().turns);
    assert!(text_after_second.contains("[619]"));
}

#[test]
fn remote_peer_thin_client_appearance_applies_locally_without_clobbering_profiles() {
    let remote = build_local_fixture("general", "remote-peer-node", true);
    let cfg_path = remote.config_path.clone();
    let home = remote.home.clone();
    let data = remote.data.clone();
    let skills = remote.skills.clone();
    // Stop in-process host before starting TLS shared daemon on the same data_dir.
    drop(remote.host);
    let cfg_for_daemon = cfg_path.clone();
    let home_for_daemon = home.clone();
    let data_for_daemon = data.clone();
    let stop_daemon_flag = Arc::new(AtomicBool::new(false));
    let stop_flag_thread = stop_daemon_flag.clone();
    let daemon_thread: JoinHandle<()> = thread::spawn(move || {
        let config = Config::load(&cfg_for_daemon, &home_for_daemon).unwrap();
        let options = HostOptions::new("remote-peer-node", PathBuf::from("/usr/bin/true"), skills)
            .with_data_dir(data_for_daemon);
        let _ = serve_daemon(
            DaemonServeOptions {
                config_path: cfg_for_daemon,
                home_dir: home_for_daemon,
                config,
                options,
                idle_timeout: Duration::from_secs(60),
            },
            || stop_flag_thread.load(Ordering::Acquire),
        );
    });

    let status = {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(st) = query_status(&cfg_path, &data)
                && st.tls_listen_addr.is_some()
            {
                break st;
            }
            assert!(Instant::now() < deadline, "TLS daemon failed to start");
            thread::sleep(Duration::from_millis(20));
        }
    };
    let listen = status.tls_listen_addr.unwrap();
    let cert_fp = status.tls_cert_sha256.unwrap();
    let remote_cfg = Config::load(&cfg_path, &home).unwrap();
    let bundle = pair_client(&cfg_path, &remote_cfg, &data, "remote-peer-node", "thin").unwrap();

    // Local thin-client config has its own distinct `[profiles.local_only]`!
    let local_tmp = tempfile::tempdir().unwrap();
    let local_home = local_tmp.path().join("home");
    let local_data = local_tmp.path().join("data");
    let local_l1 = local_tmp.path().join("l1");
    let local_ws = local_tmp.path().join("ws");
    for d in [&local_home, &local_data, &local_l1, &local_ws] {
        fs::create_dir_all(d).unwrap();
    }
    let token_path = local_data.join("daemon/peer-tokens/remote.token");
    fs::create_dir_all(token_path.parent().unwrap()).unwrap();
    fs::write(&token_path, &bundle.token).unwrap();
    let local_cfg_path = local_tmp.path().join("config.toml");
    let local_toml = format!(
        r#"[tui]
language = "en"
theme = "catppuccin-mocha"
keymap = "default"
graphics_protocol = "ascii"

[level1]
id = "local-hub"
path = "{l1}"

[[level2]]
id = "local-ws"
path = "{ws}"

[engines.local_eng]
protocol = "acp"
program = "/usr/bin/true"

[profiles]
local_only = [{{ engine = "local_eng" }}]

[peers.remote-node]
transport = "tls"
address = "{listen}"
cert_sha256 = "{cert_fp}"
token_file = "daemon/peer-tokens/remote.token"
"#,
        l1 = local_l1.display(),
        ws = local_ws.display(),
    );
    fs::write(&local_cfg_path, local_toml).unwrap();
    let local_cfg = Config::load(&local_cfg_path, &local_home).unwrap();
    let peer_host =
        Arc::new(AnulusHost::attach_peer("remote-node", &local_cfg, Some(&local_data)).unwrap());
    assert!(peer_host.is_remote_peer());

    let mut sync = HostSync::new(peer_host, None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        true,
        None,
        None,
    );
    state.is_remote_peer = true;
    state.remote_peer_id = Some("remote-node".into());
    state.config_path = Some(local_cfg_path.clone());
    state.home_dir = Some(local_home.clone());
    sync.bootstrap(&mut state);

    // 1. Appearance change writes local config.toml and takes effect immediately in memory
    // WITHOUT sending reload_config to the remote peer!
    settings_actions::open_settings(&sync, &mut state, SettingsTab::Appearance);
    settings_actions::cycle_language(&sync, &mut state);
    assert_eq!(state.lang, TuiLanguage::Zh);
    let reloaded_local = Config::load(&local_cfg_path, &local_home).unwrap();
    assert_eq!(reloaded_local.tui.language, TuiLanguage::Zh);
    assert!(reloaded_local.profiles.contains_key("local_only"));

    // 2. Routing promote on --peer thin client is blocked (does NOT write remote profiles into local config.toml).
    settings_actions::open_settings(&sync, &mut state, SettingsTab::Routing);
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.profiles.insert(
            "general".into(),
            vec![
                anulus_core::StackCandidate {
                    engine: "mock".into(),
                    model: None,
                    model_family: None,
                    thought_level: None,
                },
                anulus_core::StackCandidate {
                    engine: "second".into(),
                    model: None,
                    model_family: None,
                    thought_level: None,
                },
            ],
        );
        s.routing_candidate_idx = 1;
    }
    settings_actions::promote_selected_candidate(&sync, &mut state);
    let after_local = Config::load(&local_cfg_path, &local_home).unwrap();
    assert!(
        after_local.profiles.contains_key("local_only")
            && !after_local.profiles.contains_key("general"),
        "thin client must NEVER clobber local [profiles] with remote profiles"
    );

    // 3. Tools probe on --peer thin client is blocked.
    settings_actions::trigger_tool_probe(&sync, &mut state, "mock".into());
    assert!(state.tool_probes.is_empty());

    drop(sync);
    stop_daemon_flag.store(true, Ordering::Release);
    let _ = stop_daemon(&cfg_path, &data, Duration::from_secs(5));
    let _ = daemon_thread.join();
}

#[test]
fn non_general_profile_fallback_remote_only_new_session_and_initial_draft() {
    // Configure host with ONLY `[profiles.custom_main]` (no `"general"` profile at all!).
    let fix = build_local_fixture("custom_main", "tui-custom-profile", false);
    let mut sync = HostSync::new(fix.host.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    sync.bootstrap(&mut state);

    // Create session succeeds using fallback profile `custom_main`.
    actions::create_session(&mut sync, &mut state, "alpha".into(), "mock".into());
    let sid = state
        .active_session_id
        .clone()
        .expect("create_session must succeed without a 'general' profile");
    assert!(!sid.is_empty());

    // Open a session with `auto_submit = false` via real L1 `anulus_open_session` MCP call:
    let l1_sid = fix
        .host
        .open_session(SessionRequest::new(Role::L1, "hub", "custom_main"))
        .unwrap();
    let l1_creds = wait_creds(&fix.creds_dir, &l1_sid);
    let opened = invoke(
        &fix.host.bus_address(),
        l1_creds,
        Tool::AnulusOpenSession,
        serde_json::json!({
            "target_workspace": "beta",
            "initial_prompt": "Draft prompt from Wave D",
            "profile": "custom_main",
            "auto_submit": false
        }),
    )
    .unwrap();
    let draft_sid = opened["session_id"].as_str().unwrap().to_owned();
    sync.poll(&mut state);
    state.select_session(draft_sid.clone());
    assert_eq!(
        state.composer.text, "Draft prompt from Wave D",
        "auto_submit=false initial_draft must prefill TUI composer"
    );

    // Remote-only workspace in `/new` picker skips local engine step (`NewSessionStep::Tool`)
    // instead of prompting for local engines!
    let mut fed = FederationOverview::default();
    fed.remote_only_workspaces
        .insert("L2:remote-only".into(), "peer-x".into());
    state.federation = fed;
    state.picker = Some(PickerState::NewSession {
        step: NewSessionStep::Workspace,
        selected: 0,
        workspace: None,
        workspaces: vec![("remote-only".into(), Role::L2Interactive)],
        engines: vec!["mock".into(), "other".into()],
    });
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(
        state.picker.is_none(),
        "remote-only workspace in /new must skip local engine picker step"
    );
}

#[test]
fn pairing_uses_effective_host_id_client_cursor_revoke_confirm_and_overlay_backdrop_guard() {
    let fix = build_local_fixture("general", "my-custom-host-id", true);
    let mut sync = HostSync::new(fix.host.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    state.config_path = Some(fix.config_path.clone());
    state.home_dir = Some(fix.home.clone());
    state.data_dir = Some(fix.data.clone());
    sync.bootstrap(&mut state);

    // 1. Pair two clients in HostSync settings -> host_id must match [host].id ("my-custom-host-id").
    settings_actions::open_settings(&sync, &mut state, SettingsTab::HostSync);
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
    ));
    let bundle1 = state
        .last_pairing
        .clone()
        .expect("pairing must produce bundle");
    assert_eq!(bundle1.host_id, "my-custom-host-id");

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
    ));
    let bundle2 = state
        .last_pairing
        .clone()
        .expect("second pairing must produce bundle");
    assert_eq!(state.paired_clients.len(), 2);

    // 2. Navigate cursor down to the SECOND paired client (rows: 0,1,2 host settings; 3 = client0; 4 = client1).
    for _ in 0..4 {
        input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
    }
    // First 'x' arms revoke confirmation (client is NOT yet revoked).
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    assert!(
        state.paired_clients.iter().all(|c| !c.revoked),
        "first revoke press must arm confirmation before revoking"
    );
    // Second 'x' confirms and revokes ONLY the selected second client (not blindly the first!).
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    assert!(
        !state
            .paired_clients
            .iter()
            .find(|c| c.client_id == bundle1.client_id)
            .unwrap()
            .revoked
    );
    assert!(
        state
            .paired_clients
            .iter()
            .find(|c| c.client_id == bundle2.client_id)
            .unwrap()
            .revoked
    );

    // 3. Re-pair so `last_pairing` holds a plaintext token, then open custom theme editor,
    // dirty a color field, and click outside the modal backdrop (0, 0):
    // must guard dirty custom theme on first click instead of silently closing!
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
    );
    assert!(state.last_pairing.is_some());
    settings_actions::open_custom_theme_editor(&mut state);
    if let Some(OverlayState::Settings(s)) = &mut state.overlay
        && let Some(ed) = s.custom_theme_editor.as_mut()
    {
        ed.select_row(1);
        ed.backspace_char();
        ed.insert_hex_char('0');
        assert!(ed.is_dirty());
    }
    let mut buf = Buffer::empty(Rect::new(0, 0, 120, 36));
    let (hits, _) = ui::render(&state, &mut buf);
    let backdrop_click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    assert!(input::handle_mouse(
        &mut sync,
        &mut state,
        backdrop_click,
        &hits
    ));
    // Custom theme editor must still be open with discard_armed == true!
    assert!(matches!(
        &state.overlay,
        Some(OverlayState::Settings(s))
            if s.custom_theme_editor.as_ref().is_some_and(|ed| ed.discard_armed)
    ));
    // Second backdrop click discards custom theme editor, third closes settings AND clears `last_pairing`!
    assert!(input::handle_mouse(
        &mut sync,
        &mut state,
        backdrop_click,
        &hits
    ));
    assert!(matches!(
        &state.overlay,
        Some(OverlayState::Settings(s)) if s.custom_theme_editor.is_none()
    ));
    assert!(input::handle_mouse(
        &mut sync,
        &mut state,
        backdrop_click,
        &hits
    ));
    assert!(state.overlay.is_none());
    assert!(
        state.last_pairing.is_none(),
        "closing overlay via backdrop click must clear plaintext pairing bundle cache"
    );
}

#[test]
fn kitty_unicode_placeholders_support_297_diacritics_and_clamp_overwide_columns() {
    assert_eq!(DIACRITICS.len(), 297);
    assert_eq!(MAX_PLACEHOLDER_INDEX, 297);
    let unique: HashSet<char> = DIACRITICS.iter().copied().collect();
    assert_eq!(
        unique.len(),
        297,
        "all 297 Kitty placeholder diacritics must be distinct"
    );

    // Columns > 144 (previously overflowing) up to 296 must produce distinct column diacritics
    // without wrapping back to DIACRITICS[0].
    let col0_cell = placeholder_cell(0, 0);
    let mut seen_cells = HashSet::new();
    for col in 0..MAX_PLACEHOLDER_INDEX {
        let cell = placeholder_cell(0, col);
        assert!(
            seen_cells.insert(cell.clone()),
            "duplicate placeholder cell at col {col}"
        );
        if col > 0 {
            assert_ne!(cell, col0_cell, "col {col} must never wrap to col 0");
        }
    }

    // Over-wide Mermaid render request (max_cols = 400 > 297) must clamp cols <= 297.
    let cache = DiagramCache::new();
    let theme = catppuccin_mocha();
    if let Some(asset) = cache.render_graphics(
        "flowchart LR\nA[Very Wide Node One] --> B[Very Wide Node Two] --> C[Very Wide Node Three] --> D[Very Wide Node Four] --> E[Very Wide Node Five]\n",
        400,
        (8, 16),
        &theme,
    ) {
        assert!(
            asset.cols <= MAX_PLACEHOLDER_INDEX,
            "rendered cols {} exceeded Kitty placeholder limit {}",
            asset.cols,
            MAX_PLACEHOLDER_INDEX
        );
    }
}

fn dirty_alpha_notes(state: &mut AppState, ws_a: &Path, local_session_id: &str) -> Vec<String> {
    state.dirty_confirm = None;
    state.picker = None;
    state.remote_peer_picker = None;
    state.left_tab = LeftTab::Workspaces;
    state.select_session(local_session_id.to_owned());
    assert!(!state.inspector.is_remote());
    assert_eq!(state.inspector.root.as_deref(), Some(ws_a));
    let file_a = ws_a.join("notes.txt");
    state.inspector.open_file_from_tree(file_a);
    assert!(state.inspector.try_toggle_source_mode().is_ok());
    let ed = state.inspector.editor.as_mut().unwrap();
    ed.insert_char('Z');
    let snapshot = ed.lines.clone();
    assert!(state.inspector.editor_dirty());
    snapshot
}

#[test]
fn ui_dirty_guard_blocks_exited_retry_history_activation_and_cross_workspace_new() {
    let fix = build_local_fixture("general", "tui-dirty-ui-local", false);
    let sess_a = fix
        .host
        .open_session(SessionRequest::new(Role::L2Interactive, "alpha", "general"))
        .unwrap();
    let sess_b_exited = fix
        .host
        .open_session(SessionRequest::new(Role::L2Interactive, "beta", "general"))
        .unwrap();
    wait_until("initial sessions ready", Duration::from_secs(8), || {
        fix.host
            .session_protocol(&sess_a)
            .is_some_and(|p| p.state == SessionState::Ready)
            && fix
                .host
                .session_protocol(&sess_b_exited)
                .is_some_and(|p| p.state == SessionState::Ready)
    });

    // Force sess_b_exited to exit non-zero so it stays in overview as a retryable exited session.
    fix.host
        .submit_turn(&sess_b_exited, "FAIL_EXIT".into())
        .unwrap();
    wait_until("sess_b_exited exits", Duration::from_secs(8), || {
        fix.host
            .session_protocol(&sess_b_exited)
            .is_some_and(|p| p.state == SessionState::Exited && p.exit.is_some())
    });

    // Create and dismiss a second exited session in `beta` so it lives purely in session history.
    let hist_beta_id = fix
        .host
        .open_session(SessionRequest::new(Role::L2Interactive, "beta", "general"))
        .unwrap();
    wait_until("hist_beta_id ready", Duration::from_secs(8), || {
        fix.host
            .session_protocol(&hist_beta_id)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    fix.host
        .submit_turn(&hist_beta_id, "FAIL_EXIT".into())
        .unwrap();
    wait_until("hist_beta_id exits", Duration::from_secs(8), || {
        fix.host
            .session_protocol(&hist_beta_id)
            .is_some_and(|p| p.state == SessionState::Exited && p.exit.is_some())
    });
    fix.host.dismiss_exited_session(&hist_beta_id).unwrap();

    let mut sync = HostSync::new(fix.host.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    sync.bootstrap(&mut state);

    // 1a. Sidebar Enter on cross-workspace exited session in `beta`.
    let unsaved = dirty_alpha_notes(&mut state, &fix.ws_a, &sess_a);
    let exited_idx = sidebar_items(&state)
        .iter()
        .position(|item| {
            matches!(
                item,
                SidebarItem::Session {
                    session_id,
                    exited: true,
                    ..
                } if session_id == &sess_b_exited
            )
        })
        .expect("exited beta session must appear in sidebar");
    state.focus = Focus::Sidebar;
    state.sidebar_selected = exited_idx;

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert_eq!(state.active_session_id.as_deref(), Some(sess_a.as_str()));
    assert_eq!(state.focus, Focus::Sidebar);
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);
    assert_eq!(state.inspector.root.as_deref(), Some(fix.ws_a.as_path()));
    assert!(matches!(
        state.dirty_confirm,
        Some((DirtyConfirmKind::SwitchSession(ref id), _)) if id == &sess_b_exited
    ));
    assert!(
        fix.host
            .session_protocol(&sess_b_exited)
            .is_some_and(|p| p.state == SessionState::Exited),
        "first Enter must not resume exited session on host"
    );

    // Second Enter confirms: resumes on host and switches right-pane root to `beta`.
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert_eq!(
        state.active_session_id.as_deref(),
        Some(sess_b_exited.as_str())
    );
    assert_eq!(state.inspector.root.as_deref(), Some(fix.ws_b.as_path()));
    assert!(!state.inspector.editor_dirty());
    wait_until("resumed sess_b ready", Duration::from_secs(8), || {
        fix.host
            .session_protocol(&sess_b_exited)
            .is_some_and(|p| p.state == SessionState::Ready && p.exit.is_none())
    });

    // 1b. Sidebar `r` on cross-workspace exited session in `beta`.
    fix.host
        .submit_turn(&sess_b_exited, "FAIL_EXIT".into())
        .unwrap();
    wait_until("sess_b exits second time", Duration::from_secs(8), || {
        fix.host
            .session_protocol(&sess_b_exited)
            .is_some_and(|p| p.state == SessionState::Exited && p.exit.is_some())
    });
    sync.poll(&mut state);
    let unsaved = dirty_alpha_notes(&mut state, &fix.ws_a, &sess_a);
    let exited_idx = sidebar_items(&state)
        .iter()
        .position(|item| {
            matches!(
                item,
                SidebarItem::Session {
                    session_id,
                    exited: true,
                    ..
                } if session_id == &sess_b_exited
            )
        })
        .unwrap();
    state.focus = Focus::Sidebar;
    state.sidebar_selected = exited_idx;

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
    ));
    assert_eq!(state.active_session_id.as_deref(), Some(sess_a.as_str()));
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);
    assert!(
        fix.host
            .session_protocol(&sess_b_exited)
            .is_some_and(|p| p.state == SessionState::Exited),
        "first 'r' must not resume exited session on host"
    );

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
    ));
    assert_eq!(
        state.active_session_id.as_deref(),
        Some(sess_b_exited.as_str())
    );
    assert_eq!(state.inspector.root.as_deref(), Some(fix.ws_b.as_path()));
    assert!(!state.inspector.editor_dirty());

    // 2. Sidebar History tab Enter on cross-workspace interactive history entry.
    let unsaved = dirty_alpha_notes(&mut state, &fix.ws_a, &sess_a);
    state.selected_workspace = None;
    state.left_tab = LeftTab::History;
    sync.refresh_history(&mut state);
    let hist_idx = sidebar_items(&state)
        .iter()
        .position(|item| {
            matches!(
                item,
                SidebarItem::History { entry } if entry.session_id == hist_beta_id
            )
        })
        .expect("seeded beta history entry must appear in History tab");
    state.focus = Focus::Sidebar;
    state.sidebar_selected = hist_idx;

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert_eq!(state.active_session_id.as_deref(), Some(sess_a.as_str()));
    assert_eq!(state.left_tab, LeftTab::History);
    assert_eq!(state.focus, Focus::Sidebar);
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);
    assert!(
        fix.host.session_protocol(&hist_beta_id).is_none(),
        "first History Enter must not resume session on host"
    );

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert_eq!(
        state.active_session_id.as_deref(),
        Some(hist_beta_id.as_str())
    );
    assert_eq!(state.left_tab, LeftTab::Workspaces);
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.inspector.root.as_deref(), Some(fix.ws_b.as_path()));
    assert!(!state.inspector.editor_dirty());
    assert!(fix.host.session_protocol(&hist_beta_id).is_some());

    // 3. Cross-workspace `/new` driven via Composer slash keystrokes + picker Enter.
    let unsaved = dirty_alpha_notes(&mut state, &fix.ws_a, &sess_a);
    let sessions_before = fix.host.overview_status().unwrap().sessions.len();
    state.focus = Focus::Composer;
    state.composer.clear();
    for ch in ['/', 'n', 'e', 'w'] {
        assert!(input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        ));
    }
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    let beta_picker_idx = match &state.picker {
        Some(PickerState::NewSession { workspaces, .. }) => workspaces
            .iter()
            .position(|(id, _)| id == "beta")
            .expect("beta must be listed in /new picker"),
        other => panic!("expected NewSession picker, got {other:?}"),
    };
    if let Some(PickerState::NewSession { selected, .. }) = &mut state.picker {
        *selected = beta_picker_idx;
    }

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert_eq!(
        fix.host.overview_status().unwrap().sessions.len(),
        sessions_before,
        "first /new Enter on cross-workspace must not create a session on host"
    );
    assert!(
        state.picker.is_some(),
        "picker must stay open for 2nd Enter"
    );
    assert_eq!(state.active_session_id.as_deref(), Some(sess_a.as_str()));
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);
    assert!(matches!(
        state.dirty_confirm,
        Some((
            DirtyConfirmKind::CreateSession {
                ref workspace_id,
                peer_id: None
            },
            _
        )) if workspace_id == "beta"
    ));

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(state.picker.is_none());
    assert_eq!(
        fix.host.overview_status().unwrap().sessions.len(),
        sessions_before + 1
    );
    let created_beta = state.active_session_id.clone().unwrap();
    assert_ne!(created_beta, sess_a);
    assert_eq!(state.inspector.root.as_deref(), Some(fix.ws_b.as_path()));
    assert!(!state.inspector.editor_dirty());

    // 4. Async HostSync mode: 2nd confirming `/new` completes right-pane switch once worker delivers overview.
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake_cb = {
        let wakes = wakes.clone();
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::Relaxed);
        }) as Arc<dyn Fn() + Send + Sync>
    };
    let mut async_sync = HostSync::new(fix.host.clone(), Some(wake_cb));
    assert!(async_sync.is_async());
    let mut async_state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    async_sync.bootstrap(&mut async_state);
    wait_until("async overview hydrated", Duration::from_secs(5), || {
        async_sync.poll(&mut async_state);
        async_state
            .overview
            .sessions
            .iter()
            .any(|s| s.session_id == sess_a)
    });
    let unsaved = dirty_alpha_notes(&mut async_state, &fix.ws_a, &sess_a);
    let sessions_before_async = fix.host.overview_status().unwrap().sessions.len();
    async_state.focus = Focus::Composer;
    async_state.composer.clear();
    for ch in ['/', 'n', 'e', 'w'] {
        input::handle_key(
            &mut async_sync,
            &mut async_state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        );
    }
    input::handle_key(
        &mut async_sync,
        &mut async_state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    let beta_idx = match &async_state.picker {
        Some(PickerState::NewSession { workspaces, .. }) => {
            workspaces.iter().position(|(id, _)| id == "beta").unwrap()
        }
        other => panic!("expected NewSession picker, got {other:?}"),
    };
    if let Some(PickerState::NewSession { selected, .. }) = &mut async_state.picker {
        *selected = beta_idx;
    }
    input::handle_key(
        &mut async_sync,
        &mut async_state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert_eq!(
        fix.host.overview_status().unwrap().sessions.len(),
        sessions_before_async
    );
    assert_eq!(
        async_state.inspector.editor.as_ref().unwrap().lines,
        unsaved
    );

    // Second Enter confirms; async worker subsequently syncs the new session into overview and switches root.
    input::handle_key(
        &mut async_sync,
        &mut async_state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert_eq!(
        fix.host.overview_status().unwrap().sessions.len(),
        sessions_before_async + 1
    );
    wait_until(
        "async confirmed new session switches inspector root to beta",
        Duration::from_secs(5),
        || {
            async_sync.poll(&mut async_state);
            async_state.inspector.root.as_deref() == Some(fix.ws_b.as_path())
                && !async_state.inspector.editor_dirty()
                && async_state.active_session_id.as_deref() != Some(sess_a.as_str())
        },
    );
}

#[test]
fn ui_dirty_guard_blocks_remote_exited_retry_remote_only_new_and_peer_picker() {
    // Build remote peer daemon `host_b` with shared `alpha` + remote-only `remote_lab`.
    let remote_tmp = tempfile::tempdir().unwrap();
    let remote_root = remote_tmp.path().canonicalize().unwrap();
    let r_home = remote_root.join("home");
    let r_data = remote_root.join("data");
    let r_l1 = remote_root.join("l1");
    let r_alpha = remote_root.join("alpha");
    let r_lab = remote_root.join("remote-lab");
    let r_skills = remote_root.join("skills");
    for d in [&r_home, &r_data, &r_l1, &r_alpha, &r_lab, &r_skills] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(r_lab.join("remote.txt"), "remote lab\n").unwrap();
    let r_mock = write_mock_acp(&remote_root);
    let r_cfg_path = remote_root.join("config.toml");
    let r_toml = format!(
        r#"[host]
id = "host_b"
shared_daemon = true
idle_timeout_sec = 60
on_ui_close = "detach"

[host.network]
enabled = true
listen = "127.0.0.1:0"

[level1]
id = "hub"
path = "{l1}"

[[level2]]
id = "alpha"
path = "{alpha}"

[[level2]]
id = "remote_lab"
path = "{lab}"

[engines.mock]
protocol = "acp"
program = "python3"
protocol_args = ["-u", "{mock}"]
home_mode = "native"
enforce_landlock = false

[profiles]
general = [{{ engine = "mock" }}]
"#,
        l1 = r_l1.display(),
        alpha = r_alpha.display(),
        lab = r_lab.display(),
        mock = r_mock.display(),
    );
    fs::write(&r_cfg_path, r_toml).unwrap();

    let stop_b = Arc::new(AtomicBool::new(false));
    let stop_b_thread = stop_b.clone();
    let cfg_b_thread = r_cfg_path.clone();
    let home_b_thread = r_home.clone();
    let data_b_thread = r_data.clone();
    let skills_b_thread = r_skills.clone();
    let daemon_b: JoinHandle<()> = thread::spawn(move || {
        let config = Config::load(&cfg_b_thread, &home_b_thread).unwrap();
        let options = HostOptions::new("host_b", PathBuf::from("/usr/bin/true"), skills_b_thread)
            .with_data_dir(data_b_thread);
        let _ = serve_daemon(
            DaemonServeOptions {
                config_path: cfg_b_thread,
                home_dir: home_b_thread,
                config,
                options,
                idle_timeout: Duration::from_secs(60),
            },
            || stop_b_thread.load(Ordering::Acquire),
        );
    });

    let status_b = {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(st) = query_status(&r_cfg_path, &r_data)
                && st.tls_listen_addr.is_some()
            {
                break st;
            }
            assert!(Instant::now() < deadline, "host_b TLS daemon did not start");
            thread::sleep(Duration::from_millis(20));
        }
    };
    let listen_b = status_b.tls_listen_addr.unwrap();
    let cert_b = status_b.tls_cert_sha256.unwrap();
    let cfg_b = Config::load(&r_cfg_path, &r_home).unwrap();
    let bundle_b = pair_client(&r_cfg_path, &cfg_b, &r_data, "host_b", "host_a").unwrap();

    // Open an exited remote session on `host_b` before connecting `host_a`.
    let b_client = AnulusHost::attach_existing_or_standalone(
        &r_cfg_path,
        &r_home,
        cfg_b,
        HostOptions::new("host_b", PathBuf::from("/usr/bin/true"), r_skills.clone())
            .with_data_dir(r_data.clone()),
    )
    .unwrap();
    let raw_b_exited = b_client
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "remote_lab",
            "general",
        ))
        .unwrap();
    wait_until("remote_lab session ready", Duration::from_secs(8), || {
        b_client
            .session_protocol(&raw_b_exited)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    b_client
        .submit_turn(&raw_b_exited, "FAIL_EXIT".into())
        .unwrap();
    wait_until("remote_lab session exited", Duration::from_secs(8), || {
        b_client
            .session_protocol(&raw_b_exited)
            .is_some_and(|p| p.state == SessionState::Exited && p.exit.is_some())
    });

    // Build local `host_a` paired with `host_b`.
    let local = build_local_fixture("general", "host_a", false);
    drop(local.host);
    let token_path = local.data.join("daemon/peer-tokens/host_b.token");
    fs::create_dir_all(token_path.parent().unwrap()).unwrap();
    fs::write(&token_path, &bundle_b.token).unwrap();
    let mut local_cfg = Config::load(&local.config_path, &local.home).unwrap();
    local_cfg.peers.insert(
        "host_b".into(),
        anulus_core::PeerConfig {
            transport: anulus_core::PeerTransport::Tls,
            ssh_target: None,
            ssh_args: Vec::new(),
            remote_anulus: None,
            remote_config: None,
            remote_data_dir: None,
            address: Some(listen_b),
            cert_sha256: Some(cert_b),
            token_env: None,
            token_file: Some(token_path.to_string_lossy().into_owned()),
        },
    );
    let host_a = Arc::new(
        AnulusHost::new(
            local_cfg,
            HostOptions::new(
                "host_a",
                PathBuf::from("/usr/bin/true"),
                local.skills.clone(),
            )
            .with_data_dir(local.data.clone()),
        )
        .unwrap(),
    );
    let local_a = host_a
        .open_session(SessionRequest::new(Role::L2Interactive, "alpha", "general"))
        .unwrap();
    wait_until("local_a ready", Duration::from_secs(8), || {
        host_a
            .session_protocol(&local_a)
            .is_some_and(|p| p.state == SessionState::Ready)
    });

    let mut sync = HostSync::new(host_a.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );
    sync.bootstrap(&mut state);

    let remote_exited_sid = format!("peer:host_b:{raw_b_exited}");
    wait_until(
        "host_a federation converges",
        Duration::from_secs(10),
        || {
            sync.poll(&mut state);
            state
                .federation
                .peers
                .iter()
                .any(|p| p.peer_id == "host_b" && p.online)
                && state
                    .overview
                    .sessions
                    .iter()
                    .any(|s| s.session_id == remote_exited_sid && s.protocol.exit.is_some())
                && state
                    .federation
                    .remote_only_peer(Role::L2Interactive, "remote_lab")
                    == Some("host_b")
        },
    );

    // 1. Sidebar `r` on remote exited session `@host_b`.
    let unsaved = dirty_alpha_notes(&mut state, &local.ws_a, &local_a);
    let remote_exited_idx = sidebar_items(&state)
        .iter()
        .position(|item| {
            matches!(
                item,
                SidebarItem::Session {
                    session_id,
                    exited: true,
                    ..
                } if session_id == &remote_exited_sid
            )
        })
        .expect("remote exited session must appear in sidebar");
    state.focus = Focus::Sidebar;
    state.sidebar_selected = remote_exited_idx;

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
    ));
    assert_eq!(state.active_session_id.as_deref(), Some(local_a.as_str()));
    assert!(!state.inspector.is_remote());
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);
    assert!(
        b_client
            .session_protocol(&raw_b_exited)
            .is_some_and(|p| p.state == SessionState::Exited),
        "first 'r' on remote exited session must not resume on peer"
    );

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
    ));
    assert_eq!(
        state.active_session_id.as_deref(),
        Some(remote_exited_sid.as_str())
    );
    assert!(state.inspector.is_remote());
    assert_eq!(
        state.inspector.remote_session_id.as_deref(),
        Some(remote_exited_sid.as_str())
    );
    assert!(!state.inspector.editor_dirty());

    // 2. Sidebar `n` on remote-only workspace `remote_lab`.
    let unsaved = dirty_alpha_notes(&mut state, &local.ws_a, &local_a);
    let remote_before = b_client.overview_status().unwrap().sessions.len();
    let lab_ws_idx = sidebar_items(&state)
        .iter()
        .position(|item| matches!(item, SidebarItem::Workspace { id } if id == "remote_lab"))
        .expect("remote_lab workspace must appear in sidebar");
    state.focus = Focus::Sidebar;
    state.sidebar_selected = lab_ws_idx;

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
    ));
    assert_eq!(
        b_client.overview_status().unwrap().sessions.len(),
        remote_before,
        "first 'n' on remote-only workspace must not spawn session on peer"
    );
    assert!(!state.inspector.is_remote());
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);
    assert!(matches!(
        state.dirty_confirm,
        Some((
            DirtyConfirmKind::CreateSession {
                ref workspace_id,
                peer_id: Some(ref p)
            },
            _
        )) if workspace_id == "remote_lab" && p == "host_b"
    ));

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
    ));
    assert_eq!(
        b_client.overview_status().unwrap().sessions.len(),
        remote_before + 1
    );
    let new_lab_sid = state.active_session_id.clone().unwrap();
    assert!(new_lab_sid.starts_with("peer:host_b:"));
    assert!(state.inspector.is_remote());
    assert_eq!(
        state.inspector.remote_session_id.as_deref(),
        Some(new_lab_sid.as_str())
    );
    assert!(!state.inspector.editor_dirty());

    // 3. `/new` picker selecting remote-only workspace `remote_lab`.
    let unsaved = dirty_alpha_notes(&mut state, &local.ws_a, &local_a);
    let remote_before = b_client.overview_status().unwrap().sessions.len();
    state.focus = Focus::Composer;
    state.composer.clear();
    for ch in ['/', 'n', 'e', 'w'] {
        input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        );
    }
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    let lab_picker_idx = match &state.picker {
        Some(PickerState::NewSession { workspaces, .. }) => workspaces
            .iter()
            .position(|(id, _)| id == "remote_lab")
            .expect("remote_lab must appear in /new picker"),
        other => panic!("expected NewSession picker, got {other:?}"),
    };
    if let Some(PickerState::NewSession { selected, .. }) = &mut state.picker {
        *selected = lab_picker_idx;
    }

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert_eq!(
        b_client.overview_status().unwrap().sessions.len(),
        remote_before,
        "first /new Enter on remote-only workspace must not spawn session on peer"
    );
    assert!(state.picker.is_some());
    assert!(!state.inspector.is_remote());
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(state.picker.is_none());
    assert_eq!(
        b_client.overview_status().unwrap().sessions.len(),
        remote_before + 1
    );
    assert!(state.inspector.is_remote());
    assert!(!state.inspector.editor_dirty());

    // 4. Remote peer picker (both single-peer Shift+N and multi-peer RemotePeerPicker Enter) on shared `alpha`.
    let unsaved = dirty_alpha_notes(&mut state, &local.ws_a, &local_a);
    let remote_before = b_client.overview_status().unwrap().sessions.len();
    let alpha_ws_idx = sidebar_items(&state)
        .iter()
        .position(|item| matches!(item, SidebarItem::Workspace { id } if id == "alpha"))
        .unwrap();
    state.focus = Focus::Sidebar;
    state.sidebar_selected = alpha_ws_idx;

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT),
    ));
    assert_eq!(
        b_client.overview_status().unwrap().sessions.len(),
        remote_before
    );
    assert!(!state.inspector.is_remote());
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT),
    ));
    assert_eq!(
        b_client.overview_status().unwrap().sessions.len(),
        remote_before + 1
    );
    assert!(state.inspector.is_remote());
    assert!(!state.inspector.editor_dirty());

    // Multi-peer RemotePeerPicker Enter confirmation flow.
    let unsaved = dirty_alpha_notes(&mut state, &local.ws_a, &local_a);
    let remote_before = b_client.overview_status().unwrap().sessions.len();
    state.remote_peer_picker = Some(RemotePeerPicker {
        workspace_id: "alpha".into(),
        peers: vec!["host_b".into(), "host_c".into()],
        selected: 0,
    });
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(
        state.remote_peer_picker.is_some(),
        "remote peer picker must remain open until 2nd confirming Enter"
    );
    assert_eq!(
        b_client.overview_status().unwrap().sessions.len(),
        remote_before
    );
    assert!(!state.inspector.is_remote());
    assert!(state.inspector.editor_dirty());
    assert_eq!(state.inspector.editor.as_ref().unwrap().lines, unsaved);

    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    ));
    assert!(state.remote_peer_picker.is_none());
    assert_eq!(
        b_client.overview_status().unwrap().sessions.len(),
        remote_before + 1
    );
    assert!(state.inspector.is_remote());
    assert!(!state.inspector.editor_dirty());

    drop(sync);
    drop(host_a);
    drop(b_client);
    stop_b.store(true, Ordering::Release);
    let _ = stop_daemon(&r_cfg_path, &r_data, Duration::from_secs(5));
    let _ = daemon_b.join();
}

#[test]
fn host_sync_cooperative_shutdown_stops_worker_and_is_idempotent() {
    let fix = build_local_fixture("general", "tui-sync-shutdown", false);
    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    let wake_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let mut sync = HostSync::new(fix.host.clone(), Some(wake_cb));
    assert!(sync.is_async());
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("alpha".into()),
        None,
    );

    // Queue initial Poll + RefreshHistory, then immediately tear down with wake receiver dropped.
    sync.bootstrap(&mut state);
    drop(wake_rx);
    sync.request_shutdown();
    assert!(!sync.poll(&mut state));
    sync.refresh_history(&mut state);
    sync.shutdown();
    // Repeated shutdown and subsequent Drop must remain safe no-ops.
    sync.shutdown();
    drop(sync);
}
