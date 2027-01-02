use anulus_core::{
    AnulusHost, Config, HostSessionEvent, Role, TuiGraphicsProtocol, TuiLanguage,
    agent::{AgentEvent, SessionState},
    daemon::{DaemonServeOptions, query_status, serve_daemon, stop_daemon},
    orchestrator::{HostOptions, SessionRequest},
};
use anulus_tui::{
    app::{actions, input, state::AppState, sync::HostSync},
    theme::catppuccin_mocha,
    tty::render_buffer_plain,
    ui,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui_core::{buffer::Buffer, layout::Rect};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MOCK_PEER: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

session_id = "mock-acp-1"
model = "mock-a"
thought = "medium"

def emit(obj):
    obj["jsonrpc"] = "2.0"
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
    return None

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
                "agentInfo": {"name": "mock-tui-peer", "version": "1.0"},
            },
        })
    elif method == "session/new":
        emit({
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "configOptions": [
                    {
                        "id": "model",
                        "category": "model",
                        "currentValue": model,
                        "options": [
                            {"value": "mock-a", "name": "Mock A"},
                            {"value": "mock-b", "name": "Mock B"},
                        ],
                    },
                    {
                        "id": "thought_level",
                        "category": "thought_level",
                        "currentValue": thought,
                        "options": [
                            {"value": "low", "name": "Low"},
                            {"value": "medium", "name": "Medium"},
                        ],
                    },
                ],
            },
        })
    elif method == "session/prompt":
        prompt_text = " ".join(
            part.get("text", "") for part in msg.get("params", {}).get("prompt", [])
        )
        if "TRIGGER_APPROVAL" in prompt_text:
            say("Waiting for permission")
            emit({
                "id": 901,
                "method": "session/request_permission",
                "params": {
                    "sessionId": session_id,
                    "toolCall": {"title": "Run demo check"},
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once", "name": "Allow once"},
                        {"optionId": "allow_always", "kind": "allow_always", "name": "Always allow"},
                        {"optionId": "reject_once", "kind": "reject_once", "name": "Deny"},
                    ],
                },
            })
            ans = await_reply(901)
            say(f"approval={ans.get('result', {}).get('outcome', {}).get('optionId')}")
        elif "TRIGGER_FORM" in prompt_text:
            say("Asking form")
            emit({
                "id": 902,
                "method": "elicitation/create",
                "params": {
                    "sessionId": session_id,
                    "mode": "form",
                    "message": "Select options",
                    "requestedSchema": {
                        "type": "object",
                        "required": ["env"],
                        "properties": {
                            "env": {
                                "type": "string",
                                "title": "Target",
                                "enum": ["dev", "staging"],
                            },
                            "note": {
                                "type": "string",
                                "title": "Optional note",
                            },
                        },
                    },
                },
            })
            ans = await_reply(902)
            say("form=" + json.dumps(ans.get("result", {}).get("content", {}), sort_keys=True))
        else:
            say("ECHO:" + prompt_text)
        emit({"id": req_id, "result": {"stopReason": "end_turn"}})
    elif method == "session/set_config_option":
        if msg["params"].get("configId") == "model":
            model = msg["params"].get("value")
        emit({"id": req_id, "result": {"configOptions": []}})
    elif method == "session/cancel":
        pass
"#;

struct SharedFixture {
    _tmp: tempfile::TempDir,
    config_path: PathBuf,
    data_dir: PathBuf,
    home_dir: PathBuf,
    skills_dir: PathBuf,
    stop_flag: Arc<AtomicBool>,
    daemon_thread: Option<JoinHandle<()>>,
}

impl SharedFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for dir in ["root", "area", "worker", "skills/level2-core", "data"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("skills/level2-core/SKILL.md"), "# skill\n").unwrap();
        let peer = root.join("mock_tui_peer.py");
        fs::write(&peer, MOCK_PEER).unwrap();
        fs::set_permissions(&peer, fs::Permissions::from_mode(0o755)).unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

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

[host]
shared_daemon = true
idle_timeout_sec = 30
on_ui_close = "detach"
"#
            ),
        )
        .unwrap();

        Self {
            _tmp: tmp,
            config_path,
            data_dir: root.join("data"),
            home_dir: root.clone(),
            skills_dir: root.join("skills"),
            stop_flag: Arc::new(AtomicBool::new(false)),
            daemon_thread: None,
        }
    }

    fn start_daemon(&mut self) {
        let config_path = self.config_path.clone();
        let home_dir = self.home_dir.clone();
        let data_dir = self.data_dir.clone();
        let skills_dir = self.skills_dir.clone();
        let stop = self.stop_flag.clone();
        let config = Config::load(&config_path, &home_dir).unwrap();
        let options = HostOptions::new("sync-daemon", PathBuf::from("/usr/bin/true"), skills_dir)
            .with_data_dir(data_dir.clone());
        let handle = thread::spawn(move || {
            serve_daemon(
                DaemonServeOptions {
                    config_path,
                    home_dir,
                    config,
                    options,
                    idle_timeout: Duration::from_secs(30),
                },
                || stop.load(Ordering::Acquire),
            )
            .unwrap();
        });
        self.daemon_thread = Some(handle);
        wait_until("shared daemon ready", || {
            query_status(&self.config_path, &self.data_dir).is_ok_and(|s| s.running)
        });
    }

    fn attach(&self) -> Arc<AnulusHost> {
        let config = Config::load(&self.config_path, &self.home_dir).unwrap();
        let opts = HostOptions::new(
            "sync-test",
            PathBuf::from("/usr/bin/true"),
            self.skills_dir.clone(),
        )
        .with_data_dir(self.data_dir.clone());
        Arc::new(
            AnulusHost::attach_or_spawn(&self.config_path, &self.home_dir, config, opts).unwrap(),
        )
    }
}

impl Drop for SharedFixture {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        let _ = stop_daemon(&self.config_path, &self.data_dir, Duration::from_secs(5));
        if let Some(handle) = self.daemon_thread.take() {
            let _ = handle.join();
        }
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

fn has_assistant_text(state: &AppState, session_id: &str, needle: &str) -> bool {
    state.transcripts.get(session_id).is_some_and(|t| {
        t.turns.iter().any(|turn| match turn {
            anulus_tui::app::state::TurnBlock::Assistant { text, .. } => text.contains(needle),
            _ => false,
        })
    })
}

#[test]
fn shared_daemon_bidirectional_sync_approval_form_paste_and_detach() {
    let mut fixture = SharedFixture::new();

    // Seed a persisted child job history entry before starting the shared daemon.
    let hist_dir = fixture.data_dir.join("sessions/child_hist_01");
    fs::create_dir_all(&hist_dir).unwrap();
    fs::write(
        hist_dir.join("meta.json"),
        serde_json::json!({
            "format": 1,
            "session_id": "child_hist_01",
            "workspace": "worker",
            "role": "L3",
            "engine": "mock",
            "adapter": "acp",
            "external_session_id": null,
            "label": "Saved child job",
            "title": "Saved child job",
            "model": "mock-a",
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
                {"kind": "user", "text": "Historical prompt"},
                {"kind": "assistant", "text": "Historical answer", "thoughts": [], "tools": [], "approvals": [], "status": "completed"}
            ]
        })
        .to_string(),
    )
    .unwrap();

    fixture.start_daemon();
    let client_a = fixture.attach();
    assert!(client_a.is_remote());

    let session_id = client_a
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait_until("session ready on client A", || {
        client_a
            .session_protocol(&session_id)
            .is_some_and(|p| p.state == SessionState::Ready)
    });

    // Subscribe on Client A to observe TUI-initiated resolutions syncing back.
    let (_init_a, rx_a) = client_a.subscribe_session_events(&session_id).unwrap();
    // Streamed text may arrive split across several TextDelta events.
    let mut rx_a_text = String::new();
    let drain_rx_a = |buffer: &mut String| {
        while let Ok(ev) = rx_a.try_recv() {
            if let HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) = ev {
                buffer.push_str(&text);
            }
        }
    };
    client_a
        .submit_turn(&session_id, "HELLO_FROM_DESKTOP".into())
        .unwrap();

    // Attach Client B (TUI state machine) to the same shared daemon data_dir.
    let client_b = fixture.attach();
    assert!(client_b.is_remote());
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Auto,
        true,
        Some("area".into()),
        None,
    );
    let mut sync = HostSync::new(client_b, None);
    sync.bootstrap(&mut state);

    wait_until("TUI sees desktop session and streamed reply", || {
        sync.poll(&mut state);
        state.active_session_id.as_deref() == Some(session_id.as_str())
            && has_assistant_text(&state, &session_id, "ECHO:HELLO_FROM_DESKTOP")
    });

    // 1. Desktop triggers approval -> TUI presses 'y' -> syncs back to Desktop.
    client_a
        .submit_turn(&session_id, "TRIGGER_APPROVAL".into())
        .unwrap();
    wait_until("TUI receives approval request", || {
        sync.poll(&mut state);
        state
            .transcripts
            .get(&session_id)
            .is_some_and(|t| !t.pending_approvals.is_empty())
    });
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)
    ));
    wait_until("approval resolution syncs to desktop", || {
        drain_rx_a(&mut rx_a_text);
        rx_a_text.contains("approval=allow_once")
    });

    // 2. Desktop triggers multi-question form -> TUI enforces blank optional second confirm.
    client_a
        .submit_turn(&session_id, "TRIGGER_FORM".into())
        .unwrap();
    wait_until("TUI receives user input request", || {
        sync.poll(&mut state);
        state
            .transcripts
            .get(&session_id)
            .is_some_and(|t| !t.pending_user_inputs.is_empty())
    });
    // Pick option 1 ("dev") for required field `env`, leave optional `note` blank.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE),
    );
    // First Enter triggers ANL-ASK-02B confirmation warning without sending.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    let form_confirm = state
        .transcripts
        .get(&session_id)
        .unwrap()
        .pending_user_inputs
        .values()
        .next()
        .unwrap()
        .confirm_blank_optional;
    assert!(form_confirm);
    assert!(
        !client_a
            .pending_user_inputs(&session_id)
            .unwrap()
            .is_empty()
    );

    // Second Enter submits verbatim with blank optional omitted.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    wait_until("form response syncs to desktop", || {
        drain_rx_a(&mut rx_a_text);
        rx_a_text.contains(r#"form={"env": "dev"}"#)
    });

    // 3. Multi-line burst paste (>= 4 lines) folds and submits verbatim.
    assert!(input::handle_paste(&mut state, "p1\np2\np3\np4"));
    let mut buf = Buffer::empty(Rect::new(0, 0, 140, 38));
    ui::render(&state, &mut buf);
    assert!(render_buffer_plain(&buf).contains("[Pasted 4 lines"));
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    wait_until("pasted multi-line payload echoed back", || {
        sync.poll(&mut state);
        has_assistant_text(&state, &session_id, "p1\np2\np3\np4")
    });

    // 4. Persisted child job history entry opens zero-subprocess read-only preview with composer disabled.
    let preview_entry = sync
        .host()
        .list_session_history(Some("worker"))
        .unwrap()
        .into_iter()
        .find(|e| e.session_id == "child_hist_01")
        .expect("seeded child history entry must be listed");
    actions::activate_history_entry(&mut sync, &mut state, &preview_entry);
    assert!(state.history_preview.is_some());
    assert!(state.is_composer_disabled());
    let mut prev_buf = Buffer::empty(Rect::new(0, 0, 140, 38));
    ui::render(&state, &mut prev_buf);
    let prev_plain = render_buffer_plain(&prev_buf);
    assert!(prev_plain.contains("Historical answer"), "{prev_plain}");
    assert!(
        prev_plain.contains("Read-only transcript preview"),
        "{prev_plain}"
    );

    // Selecting back the live session drops the transient preview.
    state.select_session(session_id.clone());
    assert!(state.history_preview.is_none());
    assert!(!state.is_composer_disabled());

    // 5. Detach (q) sets should_quit and does NOT stop client A's live session.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
    );
    assert!(state.should_quit);
    drop(sync);
    drop(state);

    assert!(
        client_a
            .session_protocol(&session_id)
            .is_some_and(|p| p.state != SessionState::Exited)
    );
    client_a
        .submit_turn(&session_id, "STILL_ALIVE".into())
        .unwrap();
    wait_until("client A keeps running after TUI detach", || {
        drain_rx_a(&mut rx_a_text);
        rx_a_text.contains("ECHO:STILL_ALIVE")
    });
}

#[allow(dead_code)]
fn _path_check(_: &Path) {}

#[test]
fn host_sync_enters_backoff_on_disconnect_and_skips_immediate_retries() {
    let mut env = SharedFixture::new();
    env.start_daemon();
    let client = env.attach();
    let mut sync = HostSync::new(client.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        true,
        Some("worker".into()),
        None,
    );
    state.home_dir = Some(env.home_dir.clone());
    sync.bootstrap(&mut state);
    assert!(!sync.is_disconnected());

    stop_daemon(&env.config_path, &env.data_dir, Duration::from_secs(5)).unwrap();
    if let Some(handle) = env.daemon_thread.take() {
        handle.join().unwrap();
    }

    assert!(sync.poll(&mut state));
    assert!(sync.is_disconnected());
    let first_retry = sync.next_retry_at().expect("backoff retry must be armed");
    assert!(first_retry > Instant::now());
    // Subsequent poll before backoff elapses returns false without blocking.
    let before = Instant::now();
    assert!(!sync.poll(&mut state));
    assert!(before.elapsed() < Duration::from_millis(50));
}

#[test]
fn remote_peer_inspector_lists_previews_blocks_edits_and_shows_peer_badge() {
    use anulus_core::daemon::pair_client;
    use anulus_tui::app::{
        overlays::SettingsTab,
        settings_actions,
        state::{Focus, InspectorTab, PreviewMode},
    };

    let mut env = SharedFixture::new();
    let cfg_raw = fs::read_to_string(&env.config_path)
        .unwrap()
        .replace("[host]\n", "[host]\nid = \"tui-tls-peer\"\n")
        + "\n[host.network]\nenabled = true\nlisten = \"127.0.0.1:0\"\n";
    fs::write(&env.config_path, cfg_raw).unwrap();
    env.start_daemon();

    let status = query_status(&env.config_path, &env.data_dir).unwrap();
    let listen = status.tls_listen_addr.unwrap();
    let cert_fp = status.tls_cert_sha256.unwrap();
    let bundle = pair_client(
        &env.config_path,
        &Config::load(&env.config_path, &env.home_dir).unwrap(),
        &env.data_dir,
        "local",
        "tui-test",
    )
    .unwrap();

    let worker_dir = env.home_dir.join("worker");
    fs::create_dir_all(worker_dir.join("docs")).unwrap();
    fs::write(
        worker_dir.join("docs/guide.md"),
        "# Peer Guide\nhello remote\n",
    )
    .unwrap();
    fs::write(worker_dir.join("docs/raw.bin"), [0u8, 2, 4]).unwrap();

    let token_dir = env.data_dir.join("daemon/peer-tokens");
    fs::create_dir_all(&token_dir).unwrap();
    let token_path = token_dir.join("node.token");
    fs::write(&token_path, &bundle.token).unwrap();
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();

    let peer_cfg_path = env.home_dir.join("peer-client.toml");
    fs::write(
        &peer_cfg_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.mock]
program = "true"
protocol = "acp"

[profiles]
general = [{{ engine = "mock" }}]

[peers.nixos]
transport = "tls"
address = "{listen}"
cert_sha256 = "{cert_fp}"
token_file = "daemon/peer-tokens/node.token"
"#
        ),
    )
    .unwrap();

    // Local session opened on daemon so remote peer can browse its cwd.
    let local_client = env.attach();
    let session_id = local_client
        .open_session(SessionRequest::new(Role::L3, "worker", "general"))
        .unwrap();
    wait_until("local daemon session ready", || {
        local_client
            .session_protocol(&session_id)
            .is_some_and(|p| p.state == SessionState::Ready)
    });

    // Attach via remote peer over TLS.
    let peer_cfg = Config::load(&peer_cfg_path, &env.home_dir).unwrap();
    let peer_host =
        Arc::new(AnulusHost::attach_peer("nixos", &peer_cfg, Some(&env.data_dir)).unwrap());
    assert!(peer_host.is_remote_peer());
    assert_eq!(peer_host.remote_peer_id(), Some("nixos"));

    let mut sync = HostSync::new(peer_host.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        true,
        Some("worker".into()),
        Some(session_id.clone()),
    );
    state.config_path = Some(peer_cfg_path.clone());
    state.home_dir = Some(env.home_dir.clone());
    state.data_dir = Some(env.data_dir.clone());
    state.is_remote_peer = true;
    state.remote_peer_id = Some("nixos".into());
    state.inspector.configure_remote_host(peer_host.clone());
    sync.bootstrap(&mut state);

    assert_eq!(
        state.active_session_id.as_deref(),
        Some(session_id.as_str())
    );
    let docs_idx = state
        .inspector
        .tree_rows
        .iter()
        .position(|r| r.name == "docs" && r.is_dir)
        .expect("remote docs dir must be listed");
    state
        .inspector
        .toggle_dir(state.inspector.tree_rows[docs_idx].path.clone());
    assert!(
        state
            .inspector
            .tree_rows
            .iter()
            .any(|r| r.path == Path::new("docs/guide.md"))
    );

    // Open text file and verify read-only preview hides edit/external actions and renders @nixos.
    state
        .inspector
        .open_file_from_tree(PathBuf::from("docs/guide.md"));
    assert_eq!(state.inspector.tab, InspectorTab::Preview);
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(!state.inspector.can_edit_source());
    assert!(
        state
            .inspector
            .preview_lines
            .iter()
            .any(|l| l.contains("Peer Guide"))
    );

    let mut buf = Buffer::empty(Rect::new(0, 0, 140, 36));
    ui::render(&state, &mut buf);
    let rendered = render_buffer_plain(&buf);
    assert!(
        rendered.contains("@nixos"),
        "expected @nixos badge:\n{rendered}"
    );
    assert!(
        !rendered.contains("Open Externally"),
        "remote preview must hide Open Externally:\n{rendered}"
    );
    assert!(
        !rendered.contains("Source"),
        "remote preview must hide Source toggle:\n{rendered}"
    );

    // Guard edit (`e`), save (`Ctrl+S`), and external editor (`Ctrl+G`) shortcuts.
    state.focus = Focus::Files;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
    );
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("read-only"))
    );
    state.toast = None;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
    );
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("read-only"))
    );
    state.toast = None;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    assert!(state.pending_editor.is_none());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("read-only"))
    );

    // Binary file notice.
    state
        .inspector
        .open_file_from_tree(PathBuf::from("docs/raw.bin"));
    assert!(state.inspector.preview_binary);

    // Settings HostSync displays configured [peers.*] overview without local pairing controls in remote mode.
    settings_actions::open_settings(&sync, &mut state, SettingsTab::HostSync);
    let mut sbuf = Buffer::empty(Rect::new(0, 0, 120, 32));
    ui::render(&state, &mut sbuf);
    let srendered = render_buffer_plain(&sbuf);
    assert!(
        srendered.contains("@nixos"),
        "HostSync should list configured peer:\n{srendered}"
    );
    assert!(
        srendered.contains("tls"),
        "HostSync should show peer transport:\n{srendered}"
    );
    assert!(
        !srendered.contains("Pair Client"),
        "remote mode must hide local Pair Client button:\n{srendered}"
    );

    // Remote peer shortcuts must not pair or revoke local clients.
    state.paired_clients = anulus_core::daemon::list_paired_clients(&env.data_dir).unwrap();
    assert_eq!(state.paired_clients.len(), 1);
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
    );
    assert!(state.last_pairing.is_none());
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    assert!(!state.paired_clients[0].revoked);

    drop(sync);
    drop(peer_host);
    drop(local_client);
    stop_daemon(&env.config_path, &env.data_dir, Duration::from_secs(5)).unwrap();
    if let Some(handle) = env.daemon_thread.take() {
        handle.join().unwrap();
    }
}

#[test]
fn local_host_sync_pairs_and_revokes_clients_without_persisting_plaintext_token() {
    use anulus_tui::app::{overlays::SettingsTab, settings_actions};

    let mut env = SharedFixture::new();
    let cfg_raw = fs::read_to_string(&env.config_path)
        .unwrap()
        .replace("[host]\n", "[host]\nid = \"tui-local-node\"\n")
        + "\n[host.network]\nenabled = true\nlisten = \"127.0.0.1:0\"\n";
    fs::write(&env.config_path, cfg_raw).unwrap();
    env.start_daemon();

    let cfg = Config::load(&env.config_path, &env.home_dir).unwrap();
    let host = Arc::new(
        AnulusHost::new(
            cfg,
            HostOptions::new(
                "tui-local-node",
                PathBuf::from("/usr/bin/true"),
                env.skills_dir.clone(),
            )
            .with_data_dir(env.data_dir.clone()),
        )
        .unwrap(),
    );
    let mut sync = HostSync::new(host, None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        None,
        None,
    );
    state.config_path = Some(env.config_path.clone());
    state.home_dir = Some(env.home_dir.clone());
    state.data_dir = Some(env.data_dir.clone());

    settings_actions::open_settings(&sync, &mut state, SettingsTab::HostSync);
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
    );
    let bundle = state
        .last_pairing
        .clone()
        .expect("pairing bundle must be generated");
    assert_eq!(state.paired_clients.len(), 1);
    let clients_raw = fs::read_to_string(env.data_dir.join("daemon/clients.json")).unwrap();
    assert!(!clients_raw.contains(&bundle.token));
    assert!(!format!("{bundle:?}").contains(&bundle.token));

    let mut buf = Buffer::empty(Rect::new(0, 0, 120, 32));
    let (hits, _) = ui::render(&state, &mut buf);
    let plain = render_buffer_plain(&buf);
    assert!(plain.contains("Pair Client"), "{plain}");
    assert!(plain.contains("Revoke"), "{plain}");
    assert!(plain.contains(&bundle.client_id), "{plain}");
    assert!(
        (0..buf.area.height).any(|y| (0..buf.area.width).any(|x| matches!(
            hits.hit_test(x, y),
            Some(anulus_tui::ui::layout::HitAction::SettingsPairClient)
        ))),
        "Pair Client hit region missing"
    );
    assert!(
        (0..buf.area.height).any(|y| (0..buf.area.width)
            .any(|x| matches!(hits.hit_test(x, y), Some(anulus_tui::ui::layout::HitAction::SettingsRevokeClient(id)) if id == &bundle.client_id))),
        "Revoke client hit region missing"
    );

    // Revoke via keyboard (`x`) arms confirmation first, then second `x` revokes and clears active bundle.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    assert!(!state.paired_clients[0].revoked);
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    assert!(state.last_pairing.is_none());
    assert!(state.paired_clients[0].revoked);

    let mut rbuf = Buffer::empty(Rect::new(0, 0, 120, 32));
    let (rhits, _) = ui::render(&state, &mut rbuf);
    let rplain = render_buffer_plain(&rbuf);
    assert!(rplain.contains("Revoked"), "{rplain}");
    assert!(
        !(0..rbuf.area.height).any(|y| (0..rbuf.area.width).any(|x| matches!(
            rhits.hit_test(x, y),
            Some(anulus_tui::ui::layout::HitAction::SettingsRevokeClient(_))
        ))),
        "revoked client must not expose Revoke hit region"
    );

    // Closing overlay keeps last_pairing cleared.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
    );
    assert!(state.overlay.is_none());
    assert!(state.last_pairing.is_none());

    stop_daemon(&env.config_path, &env.data_dir, Duration::from_secs(5)).unwrap();
    if let Some(handle) = env.daemon_thread.take() {
        handle.join().unwrap();
    }
}

#[test]
fn local_shared_daemon_host_sync_pairs_and_revokes_clients() {
    use anulus_tui::app::{overlays::SettingsTab, settings_actions};

    let mut env = SharedFixture::new();
    let cfg_raw = fs::read_to_string(&env.config_path)
        .unwrap()
        .replace("[host]\n", "[host]\nid = \"tui-local-node\"\n")
        + "\n[host.network]\nenabled = true\nlisten = \"127.0.0.1:0\"\n";
    fs::write(&env.config_path, cfg_raw).unwrap();
    env.start_daemon();

    let host = env.attach();
    assert!(host.is_remote());
    assert!(!host.is_remote_peer());
    let is_remote_peer = host.is_remote_peer();
    let mut sync = HostSync::new(host, None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        true,
        None,
        None,
    );
    state.is_remote_peer = is_remote_peer;
    state.config_path = Some(env.config_path.clone());
    state.home_dir = Some(env.home_dir.clone());
    state.data_dir = Some(env.data_dir.clone());

    settings_actions::open_settings(&sync, &mut state, SettingsTab::HostSync);
    let mut buf = Buffer::empty(Rect::new(0, 0, 120, 32));
    ui::render(&state, &mut buf);
    let plain = render_buffer_plain(&buf);
    assert!(
        plain.contains("Paired Clients"),
        "shared daemon HostSync should show Paired Clients:\n{plain}"
    );
    assert!(
        plain.contains("Pair Client"),
        "shared daemon HostSync should show Pair Client button:\n{plain}"
    );

    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
    );
    let bundle = state
        .last_pairing
        .clone()
        .expect("pairing bundle must be generated");
    assert_eq!(state.paired_clients.len(), 1);
    let clients_raw = fs::read_to_string(env.data_dir.join("daemon/clients.json")).unwrap();
    assert!(!clients_raw.contains(&bundle.token));
    assert!(!format!("{bundle:?}").contains(&bundle.token));
    assert_eq!(bundle.host_id, "tui-local-node");

    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    assert!(!state.paired_clients[0].revoked);
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    assert!(state.last_pairing.is_none());
    assert!(state.paired_clients[0].revoked);

    stop_daemon(&env.config_path, &env.data_dir, Duration::from_secs(5)).unwrap();
    if let Some(handle) = env.daemon_thread.take() {
        handle.join().unwrap();
    }
}

#[test]
fn unified_tree_federation_loopback_tls_mixing_remote_new_dynamic_inspector_and_offline_notice() {
    use anulus_core::daemon::pair_client;
    use anulus_tui::app::{
        input_rails::{SidebarItem, sidebar_items},
        overlays::SettingsTab,
        settings_actions,
        state::{Focus, InspectorTab, PreviewMode},
    };

    // Host B: remote peer with TLS 1.3 enabled, shared `area`/`worker` workspaces, plus remote-only `remote_lab`.
    let mut host_b = SharedFixture::new();
    fs::create_dir_all(host_b.home_dir.join("remote_lab")).unwrap();
    fs::create_dir_all(host_b.home_dir.join("worker/docs")).unwrap();
    fs::write(
        host_b.home_dir.join("worker/docs/remote_note.md"),
        "# Remote Note\nfrom host b\n",
    )
    .unwrap();
    let cfg_b_raw = fs::read_to_string(&host_b.config_path)
        .unwrap()
        .replace(
            "[[level3]]",
            "[[level2]]\nid = \"remote_lab\"\npath = \"remote_lab\"\n\n[[level3]]",
        )
        .replace("[host]\n", "[host]\nid = \"host_b\"\n")
        + "\n[host.network]\nenabled = true\nlisten = \"127.0.0.1:0\"\n";
    fs::write(&host_b.config_path, cfg_b_raw).unwrap();
    host_b.start_daemon();

    let status_b = query_status(&host_b.config_path, &host_b.data_dir).unwrap();
    let listen_b = status_b.tls_listen_addr.unwrap();
    let cert_fp_b = status_b.tls_cert_sha256.unwrap();
    let bundle_b = pair_client(
        &host_b.config_path,
        &Config::load(&host_b.config_path, &host_b.home_dir).unwrap(),
        &host_b.data_dir,
        "local",
        "host-a-federation",
    )
    .unwrap();

    // Open two native sessions on Host B (`area` and `worker`).
    let client_b = host_b.attach();
    let mut req_b_area = SessionRequest::new(Role::L2Interactive, "area", "general");
    req_b_area.label = Some("Remote Area Work".into());
    let raw_b_area_sid = client_b.open_session(req_b_area).unwrap();
    let mut req_b_worker = SessionRequest::new(Role::L3, "worker", "general");
    req_b_worker.label = Some("Remote Worker Job".into());
    let raw_b_worker_sid = client_b.open_session(req_b_worker).unwrap();
    wait_until("Host B sessions ready", || {
        client_b
            .session_protocol(&raw_b_area_sid)
            .is_some_and(|p| p.state == SessionState::Ready)
            && client_b
                .session_protocol(&raw_b_worker_sid)
                .is_some_and(|p| p.state == SessionState::Ready)
    });

    // Host A: local host configuring `[peers.host_b]` (no `--peer` thin-client flag).
    let host_a_env = SharedFixture::new();
    let local_doc_path = host_a_env.home_dir.join("worker/local_doc.txt");
    fs::write(&local_doc_path, "original local text\n").unwrap();
    let token_dir = host_a_env.data_dir.join("daemon/peer-tokens");
    fs::create_dir_all(&token_dir).unwrap();
    let token_path = token_dir.join("host_b.token");
    fs::write(&token_path, &bundle_b.token).unwrap();
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();

    let cfg_a_raw = fs::read_to_string(&host_a_env.config_path)
        .unwrap()
        .replace("[host]\n", "[host]\nid = \"host_a\"\n")
        + &format!(
            r#"
[host.network]
enabled = true
listen = "127.0.0.1:0"

[peers.host_b]
transport = "tls"
address = "{listen_b}"
cert_sha256 = "{cert_fp_b}"
token_file = "daemon/peer-tokens/host_b.token"
"#
        );
    fs::write(&host_a_env.config_path, cfg_a_raw).unwrap();
    let cfg_a = Config::load(&host_a_env.config_path, &host_a_env.home_dir).unwrap();
    let host_a = Arc::new(
        AnulusHost::new(
            cfg_a,
            HostOptions::new(
                "host_a",
                PathBuf::from("/usr/bin/true"),
                host_a_env.skills_dir.clone(),
            )
            .with_data_dir(host_a_env.data_dir.clone()),
        )
        .unwrap(),
    );
    assert!(!host_a.is_remote_peer());

    let mut req_a_area = SessionRequest::new(Role::L2Interactive, "area", "general");
    req_a_area.label = Some("Local Area Work".into());
    let local_area_sid = host_a.open_session(req_a_area).unwrap();
    let mut req_a_worker = SessionRequest::new(Role::L3, "worker", "general");
    req_a_worker.label = Some("Local Worker Job".into());
    let local_worker_sid = host_a.open_session(req_a_worker).unwrap();
    wait_until("Host A local sessions ready", || {
        host_a
            .session_protocol(&local_area_sid)
            .is_some_and(|p| p.state == SessionState::Ready)
            && host_a
                .session_protocol(&local_worker_sid)
                .is_some_and(|p| p.state == SessionState::Ready)
    });

    let mut sync = HostSync::new(host_a.clone(), None);
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        false,
        Some("area".into()),
        None,
    );
    state.config_path = Some(host_a_env.config_path.clone());
    state.home_dir = Some(host_a_env.home_dir.clone());
    state.data_dir = Some(host_a_env.data_dir.clone());
    sync.bootstrap(&mut state);

    let expected_b_area = format!("peer:host_b:{raw_b_area_sid}");
    let expected_b_worker = format!("peer:host_b:{raw_b_worker_sid}");
    wait_until("Host A federation converges with online Host B", || {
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
                .any(|s| s.session_id == expected_b_area)
            && state
                .overview
                .sessions
                .iter()
                .any(|s| s.session_id == expected_b_worker)
            && state
                .federation
                .remote_only_workspaces
                .get("remote_lab")
                .map(String::as_str)
                == Some("host_b")
    });

    // 1. Unified sidebar renders local session without `@host_b`, remote session with plain `@host_b`,
    //    remote-only workspace `remote_lab` with `@host_b`, and zero offline footer when online.
    let mut buf = Buffer::empty(Rect::new(0, 0, 150, 36));
    ui::render(&state, &mut buf);
    let plain = render_buffer_plain(&buf);
    for ch in ['│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼'] {
        assert!(!plain.contains(ch), "unexpected box char {ch:?}:\n{plain}");
    }
    let sidebar_lines: Vec<String> = plain
        .lines()
        .map(|l| l.chars().take(30).collect())
        .collect();
    let local_line = sidebar_lines
        .iter()
        .find(|l| l.contains("Local Area"))
        .expect("local session row missing from sidebar");
    assert!(
        !local_line.contains('@'),
        "local session row must not render @peer tag: {local_line:?}"
    );
    let remote_line = sidebar_lines
        .iter()
        .find(|l| l.contains("Remote Area"))
        .expect("remote session row missing from sidebar");
    assert!(
        remote_line.contains("@host_b"),
        "remote session row must render plain-text @host_b: {remote_line:?}"
    );
    assert!(
        !remote_line.contains("[@host_b]") && !remote_line.contains("(@host_b)"),
        "remote tag must be plain text without brackets: {remote_line:?}"
    );
    let remote_ws_line = sidebar_lines
        .iter()
        .find(|l| l.contains("remote_lab"))
        .expect("remote-only workspace missing from sidebar");
    assert!(
        remote_ws_line.contains("@host_b"),
        "remote-only workspace must render @host_b: {remote_ws_line:?}"
    );
    assert!(
        !plain.contains("offline · reconnecting"),
        "online peers must not render offline footer:\n{plain}"
    );

    // 2. Pressing `N` (Shift+N) in sidebar on `area` creates a new `peer:host_b:<id>` session and selects it.
    let items = sidebar_items(&state);
    let area_ws_idx = items
        .iter()
        .position(|item| matches!(item, SidebarItem::Workspace { id } if id == "area"))
        .expect("area workspace must exist in sidebar");
    state.focus = Focus::Sidebar;
    state.sidebar_selected = area_ws_idx;
    let before_remote_count = state
        .overview
        .sessions
        .iter()
        .filter(|s| s.session_id.starts_with("peer:host_b:"))
        .count();
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT),
    );
    let created_sid = state
        .active_session_id
        .clone()
        .expect("new remote session must be auto-selected");
    assert!(
        created_sid.starts_with("peer:host_b:"),
        "expected peer:host_b:* session, got {created_sid}"
    );
    assert_ne!(created_sid, expected_b_area);
    assert_ne!(created_sid, expected_b_worker);
    let after_remote_count = state
        .overview
        .sessions
        .iter()
        .filter(|s| s.session_id.starts_with("peer:host_b:"))
        .count();
    assert_eq!(after_remote_count, before_remote_count + 1);

    // Pressing `n` on remote-only workspace `remote_lab` creates directly on `host_b` with no picker popup.
    let items_after = sidebar_items(&state);
    let remote_lab_idx = items_after
        .iter()
        .position(|item| matches!(item, SidebarItem::Workspace { id } if id == "remote_lab"))
        .expect("remote_lab must exist in sidebar");
    state.focus = Focus::Sidebar;
    state.sidebar_selected = remote_lab_idx;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
    );
    assert!(state.picker.is_none());
    assert!(
        state
            .active_session_id
            .as_deref()
            .is_some_and(|sid| sid.starts_with("peer:host_b:")),
        "remote-only workspace `n` must open on host_b"
    );

    // 3. Selecting Host B's worker session switches right pane into remote read-only mode;
    //    switching back to Host A's local worker session restores local browsing + source edit + Ctrl+S save.
    state.select_session(expected_b_worker.clone());
    assert!(state.inspector.is_remote());
    assert_eq!(state.session_peer_id(&expected_b_worker), Some("host_b"));
    let docs_idx = state
        .inspector
        .tree_rows
        .iter()
        .position(|r| r.name == "docs" && r.is_dir)
        .expect("remote worker docs dir must be listed via RPC");
    state
        .inspector
        .toggle_dir(state.inspector.tree_rows[docs_idx].path.clone());
    state
        .inspector
        .open_file_from_tree(PathBuf::from("docs/remote_note.md"));
    assert_eq!(state.inspector.tab, InspectorTab::Preview);
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(!state.inspector.can_edit_source());
    assert!(
        state
            .inspector
            .preview_lines
            .iter()
            .any(|l| l.contains("from host b"))
    );
    let mut remote_buf = Buffer::empty(Rect::new(0, 0, 150, 36));
    ui::render(&state, &mut remote_buf);
    let remote_plain = render_buffer_plain(&remote_buf);
    assert!(
        remote_plain.contains("@host_b"),
        "center/inspector must show @host_b:\n{remote_plain}"
    );
    assert!(
        !remote_plain.contains("Open Externally"),
        "remote session must hide Open Externally:\n{remote_plain}"
    );
    assert!(
        !remote_plain.contains("Source"),
        "remote session must hide Source button:\n{remote_plain}"
    );
    state.focus = Focus::Files;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
    );
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("read-only"))
    );
    state.toast = None;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
    );
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("read-only"))
    );
    state.toast = None;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    assert!(state.pending_editor.is_none());

    // Switch back to Host A's local worker session -> local FS browsing, `e` source edit, `Ctrl+S` save, `Ctrl+G`.
    state.select_session(local_worker_sid.clone());
    assert!(!state.inspector.is_remote());
    assert_eq!(state.session_peer_id(&local_worker_sid), None);
    assert!(
        state
            .inspector
            .tree_rows
            .iter()
            .any(|r| r.name == "local_doc.txt"),
        "local worker file must be listed after switching back from remote session"
    );
    state.inspector.open_file_from_tree(local_doc_path.clone());
    assert!(state.inspector.can_edit_source());
    let mut local_buf = Buffer::empty(Rect::new(0, 0, 150, 36));
    ui::render(&state, &mut local_buf);
    let local_plain = render_buffer_plain(&local_buf);
    assert!(
        local_plain.contains("Source"),
        "local session preview must restore Source button:\n{local_plain}"
    );
    assert!(
        local_plain.contains("Open Externally"),
        "local session preview must restore Open Externally:\n{local_plain}"
    );
    state.focus = Focus::Files;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
    );
    assert_eq!(state.inspector.mode, PreviewMode::Source);
    for ch in "EDITED ".chars() {
        input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        );
    }
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
    );
    let saved = fs::read_to_string(&local_doc_path).unwrap();
    assert!(
        saved.starts_with("EDITED original local text"),
        "Ctrl+S must save local file after switching back from remote: {saved:?}"
    );
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    assert!(
        state.pending_editor.is_some(),
        "Ctrl+G must restore external editor launch on local session"
    );
    state.pending_editor = None;

    // 4a. Settings -> HostSync shows live Online status for host_b AND local Paired Clients controls.
    settings_actions::open_settings(&sync, &mut state, SettingsTab::HostSync);
    let mut hs_online = Buffer::empty(Rect::new(0, 0, 120, 32));
    ui::render(&state, &mut hs_online);
    let hs_online_plain = render_buffer_plain(&hs_online);
    assert!(hs_online_plain.contains("@host_b"), "{hs_online_plain}");
    assert!(hs_online_plain.contains("Online"), "{hs_online_plain}");
    assert!(
        hs_online_plain.contains("Paired Clients"),
        "{hs_online_plain}"
    );
    assert!(hs_online_plain.contains("Pair Client"), "{hs_online_plain}");
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
    );

    // 4b. Stop Host B -> sidebar bottom row renders subtle offline notice (EN & ZH) and HostSync shows Offline.
    drop(client_b);
    stop_daemon(
        &host_b.config_path,
        &host_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    if let Some(handle) = host_b.daemon_thread.take() {
        handle.join().unwrap();
    }
    wait_until("Host A federation observes Host B offline", || {
        sync.poll(&mut state);
        state
            .federation
            .peers
            .iter()
            .any(|p| p.peer_id == "host_b" && !p.online)
    });

    let mut off_en = Buffer::empty(Rect::new(0, 0, 150, 36));
    ui::render(&state, &mut off_en);
    let off_en_plain = render_buffer_plain(&off_en);
    assert!(
        off_en_plain.contains("host_b offline"),
        "expected offline notice in EN sidebar footer:\n{off_en_plain}"
    );

    state.lang = TuiLanguage::Zh;
    let mut off_zh = Buffer::empty(Rect::new(0, 0, 150, 36));
    ui::render(&state, &mut off_zh);
    let off_zh_plain = render_buffer_plain(&off_zh);
    assert!(
        off_zh_plain.contains("host_b 离线"),
        "expected offline notice in ZH sidebar footer:\n{off_zh_plain}"
    );
    state.lang = TuiLanguage::En;

    settings_actions::open_settings(&sync, &mut state, SettingsTab::HostSync);
    let mut hs_off = Buffer::empty(Rect::new(0, 0, 120, 32));
    ui::render(&state, &mut hs_off);
    let hs_off_plain = render_buffer_plain(&hs_off);
    assert!(hs_off_plain.contains("@host_b"), "{hs_off_plain}");
    assert!(hs_off_plain.contains("Offline"), "{hs_off_plain}");
    assert!(hs_off_plain.contains("Pair Client"), "{hs_off_plain}");

    // Closing overlay and pressing `N` on `area` while `host_b` is offline gives a clear toast.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
    );
    let items_offline = sidebar_items(&state);
    let area_idx_off = items_offline
        .iter()
        .position(|item| matches!(item, SidebarItem::Workspace { id } if id == "area"))
        .unwrap();
    state.focus = Focus::Sidebar;
    state.sidebar_selected = area_idx_off;
    state.toast = None;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT),
    );
    assert!(state.remote_peer_picker.is_none());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("No online remote host")),
        "expected no-online-peer toast, got {:?}",
        state.toast
    );

    drop(sync);
    drop(host_a);
}
