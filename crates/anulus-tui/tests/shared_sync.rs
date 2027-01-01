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

    // Revoke via keyboard (`x`) clears active bundle and hides Revoke button on revoked client.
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
