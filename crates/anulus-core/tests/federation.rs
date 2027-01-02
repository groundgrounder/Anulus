use anulus_core::{
    AnulusHost, Config, HostSessionEvent, Role, StatsFilter,
    agent::{AgentEvent, SessionState},
    bus::{Credentials, invoke},
    daemon::{
        BridgeOptions, DaemonClient, DaemonServeOptions, DaemonTransport, MAX_REMOTE_DIR_ENTRIES,
        MAX_REMOTE_FILE_BYTES, RemoteEntryKind, bridge_stdio, instance_key, list_paired_clients,
        pair_client, query_status, revoke_paired_client, serve_daemon, stop_daemon,
    },
    guardrails::Tool,
    orchestrator::{HostOptions, SessionRequest},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::{fs::PermissionsExt, fs::symlink, net::UnixStream},
    path::PathBuf,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

struct FederationFixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    skills_dir: PathBuf,
    domain_dir: PathBuf,
}

impl FederationFixture {
    fn new(host_id: &str, tls_enabled: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let l1_dir = root.join("l1");
        let domain_dir = root.join("domain");
        let repo_dir = root.join("repo");
        let data_dir = root.join("data");
        let skills_dir = root.join("skills");
        let cred_dir = root.join("creds");
        for dir in [
            &l1_dir,
            &domain_dir,
            &repo_dir,
            &data_dir,
            &skills_dir,
            &cred_dir,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let mock = root.join("mock_protocol_engine.py");
        fs::write(
            &mock,
            include_str!("../../anulus-cli/tests/fixtures/mock_protocol_engine.py")
                .replace("EXAMPLE_ENGINE_VALUE", "EXAMPLE_API_KEY"),
        )
        .unwrap();
        let config_path = root.join("config.toml");
        let config = format!(
            r#"
[level1]
id = "root"
path = "l1"

[[level2]]
id = "domain"
path = "domain"

[[level3]]
id = "repo"
path = "repo"
level2 = "domain"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--cred-dir", {cred_dir:?}]
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = true
idle_timeout_sec = 30
on_ui_close = "detach"
id = "{host_id}"

[host.network]
enabled = {tls_enabled}
listen = "127.0.0.1:0"
"#
        );
        fs::write(&config_path, config).unwrap();
        Self {
            _tmp: tmp,
            root,
            config_path,
            data_dir,
            skills_dir,
            domain_dir,
        }
    }

    fn load_config(&self) -> Config {
        Config::load(&self.config_path, &self.root).unwrap()
    }

    fn options(&self) -> HostOptions {
        HostOptions::new(
            "fallback-host",
            PathBuf::from("/usr/bin/false"),
            self.skills_dir.clone(),
        )
        .with_data_dir(self.data_dir.clone())
    }

    fn start_daemon(&self) -> (Arc<AtomicBool>, thread::JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let config_path = self.config_path.clone();
        let home_dir = self.root.clone();
        let config = self.load_config();
        let options = self.options();
        let handle = thread::spawn(move || {
            serve_daemon(
                DaemonServeOptions {
                    config_path,
                    home_dir,
                    config,
                    options,
                    idle_timeout: Duration::from_secs(60),
                },
                || stop_flag.load(Ordering::Acquire),
            )
            .unwrap();
        });
        wait_until("daemon ready", Duration::from_secs(5), || {
            query_status(&self.config_path, &self.data_dir).is_ok_and(|s| s.running)
        });
        (stop, handle)
    }

    fn read_endpoint_token(&self) -> String {
        let key = instance_key(&self.config_path, &self.data_dir).unwrap();
        let ep_path = self
            .data_dir
            .join("daemon")
            .join(format!("endpoint-{key}.json"));
        let val: Value = serde_json::from_slice(&fs::read(ep_path).unwrap()).unwrap();
        val["token"].as_str().unwrap().to_owned()
    }

    fn write_tls_peer_config(&self, listen: &str, cert_sha256: &str, token: &str) -> Config {
        let token_dir = self.data_dir.join("daemon/peer-tokens");
        fs::create_dir_all(&token_dir).unwrap();
        let token_path = token_dir.join("peer.token");
        fs::write(&token_path, token).unwrap();
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
        let toml = format!(
            r#"
[level1]
id = "root"
path = "l1"

[engines.example]
program = "true"
protocol = "acp"

[profiles]
general = [{{ engine = "example" }}]

[peers.remote]
transport = "tls"
address = "{listen}"
cert_sha256 = "{cert_sha256}"
token_file = "daemon/peer-tokens/peer.token"
"#
        );
        Config::parse(&toml, &self.root, &self.root).unwrap()
    }

    fn wait_creds(&self, session_id: &str) -> Credentials {
        let path = self.root.join("creds").join(format!("{session_id}.cred"));
        let mut out = None;
        wait_until("session credentials", Duration::from_secs(8), || {
            out = fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|env| {
                    serde_json::from_value::<Credentials>(json!({
                        "session_id": env.get("ANULUS_SESSION_ID")?,
                        "role": env.get("ANULUS_ROLE")?,
                        "workspace": env.get("ANULUS_WORKSPACE")?,
                        "token": env.get("ANULUS_SESSION_TOKEN")?,
                    }))
                    .ok()
                });
            out.is_some()
        });
        out.unwrap()
    }
}

fn wait_until(label: &str, timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for {label}");
}

fn drain_until(
    rx: &mpsc::Receiver<HostSessionEvent>,
    label: &str,
    mut stop: impl FnMut(&HostSessionEvent) -> bool,
) -> Vec<HostSessionEvent> {
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(event) => {
                let done = stop(&event);
                events.push(event);
                if done {
                    return events;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    panic!("timed out waiting for {label}");
}

#[test]
fn tls_pairing_hello_streaming_remote_fs_and_security_gates() {
    let fixture = FederationFixture::new("node-tls", true);
    let (_stop, handle) = fixture.start_daemon();

    let status = query_status(&fixture.config_path, &fixture.data_dir).unwrap();
    assert!(status.running);
    assert_eq!(status.host_id.as_deref(), Some("node-tls"));
    let listen = status.tls_listen_addr.clone().unwrap();
    let cert_fp = status.tls_cert_sha256.clone().unwrap();
    assert!(!listen.ends_with(":0"));
    assert_eq!(cert_fp.len(), 64);

    let bundle = pair_client(
        &fixture.config_path,
        &fixture.load_config(),
        &fixture.data_dir,
        "fallback",
        "phone",
    )
    .unwrap();
    assert_eq!(bundle.host_id, "node-tls");
    assert_eq!(bundle.listen, listen);
    assert_eq!(bundle.cert_sha256, cert_fp);

    let clients_raw = fs::read_to_string(fixture.data_dir.join("daemon/clients.json")).unwrap();
    assert!(!clients_raw.contains(&bundle.token));
    assert_eq!(list_paired_clients(&fixture.data_dir).unwrap().len(), 1);

    let client_cfg = fixture.write_tls_peer_config(&listen, &cert_fp, &bundle.token);
    let host = AnulusHost::attach_peer("remote", &client_cfg, Some(&fixture.data_dir)).unwrap();
    let hello = host.hello().unwrap();
    assert_eq!(hello.protocol_version, 1);
    assert_eq!(hello.host_id, "node-tls");
    assert_eq!(hello.workspaces, ["root", "domain"]);
    assert_eq!(hello.repos, ["repo"]);
    assert!(hello.capabilities.iter().any(|c| c == "remote_fs_read"));
    assert!(
        hello
            .capabilities
            .iter()
            .any(|c| c == "open_l2_interactive")
    );
    assert!(hello.capabilities.iter().any(|c| c == "tls_transport"));

    let overview = host.overview_status().unwrap();
    assert!(overview.workspaces.iter().any(|w| w.id == "domain"));
    let stats = host.stats_report(&StatsFilter::default()).unwrap();
    assert_eq!(stats.overall.total_runs, 0);

    // Open session, subscribe over TLS 1.3, and run a turn.
    let session = host
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    wait_until("tls session ready", Duration::from_secs(5), || {
        host.session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (_, rx) = host.subscribe_session_events(&session).unwrap();
    host.submit_turn(&session, "PING".into()).unwrap();
    let turn_events = drain_until(&rx, "tls turn finished", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });
    assert!(!turn_events.is_empty());

    // Populate sandbox files for remote_fs tests.
    let sub_dir = fixture.domain_dir.join("sub");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::write(fixture.domain_dir.join("hello.txt"), "hello world\n").unwrap();
    fs::write(sub_dir.join("nested.txt"), "nested").unwrap();
    fs::write(fixture.domain_dir.join("bin.dat"), b"abc\x00def").unwrap();
    let large_text = "L".repeat(2048);
    fs::write(fixture.domain_dir.join("large.txt"), &large_text).unwrap();
    let outside = fixture.root.join("secret_outside.txt");
    fs::write(&outside, "must not escape").unwrap();
    symlink(&outside, fixture.domain_dir.join("escape_link")).unwrap();
    let outside_dir = fixture.root.join("outside_dir");
    fs::create_dir_all(&outside_dir).unwrap();
    fs::write(outside_dir.join("secret.txt"), "escape").unwrap();
    symlink(&outside_dir, fixture.domain_dir.join("escape_dir")).unwrap();
    let fifo = fixture.domain_dir.join("pipe.fifo");
    let mkfifo = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(mkfifo.success());

    let listing = host
        .list_session_dir(&session, ".", MAX_REMOTE_DIR_ENTRIES)
        .unwrap();
    assert!(!listing.truncated);
    assert!(
        listing
            .entries
            .iter()
            .any(|e| e.name == "sub" && e.kind == RemoteEntryKind::Directory)
    );
    assert!(
        listing
            .entries
            .iter()
            .any(|e| e.name == "hello.txt" && e.kind == RemoteEntryKind::File)
    );
    assert!(
        listing
            .entries
            .iter()
            .any(|e| e.name == "escape_link" && e.kind == RemoteEntryKind::Symlink)
    );

    let file = host
        .read_session_file(&session, "hello.txt", MAX_REMOTE_FILE_BYTES)
        .unwrap();
    assert!(!file.is_binary);
    assert!(!file.truncated);
    assert_eq!(file.content.as_deref(), Some("hello world\n"));

    let truncated = host.read_session_file(&session, "large.txt", 100).unwrap();
    assert!(truncated.truncated);
    assert_eq!(truncated.total_bytes, 2048);
    assert_eq!(truncated.content.as_ref().unwrap().len(), 100);

    let binary = host
        .read_session_file(&session, "bin.dat", MAX_REMOTE_FILE_BYTES)
        .unwrap();
    assert!(binary.is_binary);
    assert!(binary.content.is_none());

    // Security rejections: traversal, symlink escape, absolute path, FIFO non-blocking rejection.
    for bad_path in [
        "../secret_outside.txt",
        "sub/../../secret_outside.txt",
        "/etc/passwd",
        "escape_link",
        "escape_dir/secret.txt",
        "pipe.fifo",
    ] {
        assert!(
            host.read_session_file(&session, bad_path, MAX_REMOTE_FILE_BYTES)
                .is_err(),
            "expected remote_fs rejection for {bad_path}"
        );
    }
    assert!(
        host.list_session_dir(&session, "../", MAX_REMOTE_DIR_ENTRIES)
            .is_err()
    );
    assert!(
        host.list_session_dir(&session, "escape_dir", MAX_REMOTE_DIR_ENTRIES)
            .is_err()
    );

    // Security gates on TLS port:
    // 1. Wrong cert_sha256 rejected at handshake.
    let bad_fp = "f".repeat(64);
    let bad_pin_cfg = fixture.write_tls_peer_config(&listen, &bad_fp, &bundle.token);
    assert!(DaemonClient::connect_peer("remote", &bad_pin_cfg, Some(&fixture.data_dir)).is_err());

    // 2. Invalid bearer token rejected.
    let bad_tok_cfg = fixture.write_tls_peer_config(&listen, &cert_fp, "0".repeat(64).as_str());
    assert!(DaemonClient::connect_peer("remote", &bad_tok_cfg, Some(&fixture.data_dir)).is_err());

    // 3. Local Unix socket token strictly forbidden on TLS port.
    let local_unix_token = fixture.read_endpoint_token();
    let unix_tok_cfg = fixture.write_tls_peer_config(&listen, &cert_fp, &local_unix_token);
    assert!(DaemonClient::connect_peer("remote", &unix_tok_cfg, Some(&fixture.data_dir)).is_err());

    // 4. Revoked client invalidated immediately without restarting daemon.
    assert!(revoke_paired_client(&fixture.data_dir, &bundle.client_id).unwrap());
    let revoked_cfg = fixture.write_tls_peer_config(&listen, &cert_fp, &bundle.token);
    assert!(DaemonClient::connect_peer("remote", &revoked_cfg, Some(&fixture.data_dir)).is_err());
    assert!(host.hello().is_err());

    drop(rx);
    drop(host);
    stop_daemon(
        &fixture.config_path,
        &fixture.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle.join().unwrap();
}

#[test]
fn ssh_bridge_stdio_relays_one_shot_rpcs_and_live_subscriptions() {
    let fixture = FederationFixture::new("node-bridge", false);
    let (_stop, handle) = fixture.start_daemon();

    // Test bridge_stdio directly over OS socketpairs for one-shot RPC and live streaming.
    let run_bridge_pair = || {
        let (client_end, bridge_end) = UnixStream::pair().unwrap();
        let bridge_read = bridge_end.try_clone().unwrap();
        let opts = BridgeOptions {
            config_path: fixture.config_path.clone(),
            home_dir: fixture.root.clone(),
            data_dir: fixture.data_dir.clone(),
            host_id: "node-bridge".into(),
            mcp_program: PathBuf::from("/usr/bin/false"),
            skills_root: fixture.skills_dir.clone(),
            path_env: None,
        };
        let th = thread::spawn(move || bridge_stdio(opts, bridge_read, bridge_end));
        (client_end, th)
    };

    // One-shot Hello with a fake client token rewritten by bridge_stdio.
    {
        use std::io::{BufRead, BufReader, Write};
        let (mut client, th) = run_bridge_pair();
        writeln!(
            client,
            "{}",
            json!({"token": "placeholder-ignored", "request": {"op": "hello"}})
        )
        .unwrap();
        client.flush().unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        let mut line = String::new();
        BufReader::new(client).read_line(&mut line).unwrap();
        let resp: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(resp["type"], "hello");
        assert_eq!(resp["value"]["host_id"], "node-bridge");
        th.join().unwrap().unwrap();
    }

    // Live subscription + turn completion through DaemonTransport::local_bridge relay script.
    let relay_script = fixture.root.join("relay_bridge.py");
    let ep_key = instance_key(&fixture.config_path, &fixture.data_dir).unwrap();
    let ep_path = fixture
        .data_dir
        .join("daemon")
        .join(format!("endpoint-{ep_key}.json"));
    fs::write(
        &relay_script,
        format!(
            r#"#!/usr/bin/env python3
import json, socket, sys, threading
ep = json.load(open({ep_path:?}))
first = sys.stdin.buffer.readline()
if not first:
    sys.exit(0)
env = json.loads(first.decode())
env["token"] = ep["token"]
sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.connect(ep["socket_path"])
sock.sendall((json.dumps(env) + "\n").encode())
def pump_in():
    while True:
        chunk = sys.stdin.buffer.read1(8192)
        if not chunk:
            try:
                sock.shutdown(socket.SHUT_WR)
            except OSError:
                pass
            break
        sock.sendall(chunk)
threading.Thread(target=pump_in, daemon=True).start()
while True:
    chunk = sock.recv(8192)
    if not chunk:
        break
    sys.stdout.buffer.write(chunk)
    sys.stdout.buffer.flush()
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&relay_script, fs::Permissions::from_mode(0o755)).unwrap();

    let transport = DaemonTransport::local_bridge(relay_script, Vec::new());
    let client = DaemonClient::attach_transport(transport, fixture.root.clone(), true).unwrap();
    let hello = client.hello().unwrap();
    assert_eq!(hello.host_id, "node-bridge");
    let session = client
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    wait_until("bridge session ready", Duration::from_secs(5), || {
        client
            .session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (_, rx) = client
        .subscribe_session_events_with_wake(&session, None)
        .unwrap();
    client.submit_turn(&session, "PING".into()).unwrap();
    let events = drain_until(&rx, "bridge turn finished", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });
    assert!(!events.is_empty());
    client.kill_session(&session).unwrap();
    client.detach();

    stop_daemon(
        &fixture.config_path,
        &fixture.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle.join().unwrap();
}

#[test]
fn l1_open_session_local_confirm_remote_peer_and_role_guards() {
    let remote = FederationFixture::new("node-remote", true);
    let (_stop_remote, remote_handle) = remote.start_daemon();
    let remote_status = query_status(&remote.config_path, &remote.data_dir).unwrap();
    let remote_listen = remote_status.tls_listen_addr.unwrap();
    let remote_fp = remote_status.tls_cert_sha256.unwrap();
    let remote_bundle = pair_client(
        &remote.config_path,
        &remote.load_config(),
        &remote.data_dir,
        "node-remote",
        "origin-l1",
    )
    .unwrap();

    let origin = FederationFixture::new("node-origin", false);
    let token_dir = origin.data_dir.join("daemon/peer-tokens");
    fs::create_dir_all(&token_dir).unwrap();
    let tok_file = token_dir.join("node-remote.token");
    fs::write(&tok_file, &remote_bundle.token).unwrap();
    fs::set_permissions(&tok_file, fs::Permissions::from_mode(0o600)).unwrap();

    let origin_cfg_text = format!(
        "{}\n[peers.node-remote]\ntransport = \"tls\"\naddress = \"{remote_listen}\"\ncert_sha256 = \"{remote_fp}\"\ntoken_file = \"daemon/peer-tokens/node-remote.token\"\n",
        fs::read_to_string(&origin.config_path).unwrap()
    );
    fs::write(&origin.config_path, origin_cfg_text).unwrap();

    let host = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let bus_addr = host.bus_address();
    let l1_session = host
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();
    let l1_creds = origin.wait_creds(&l1_session);

    // Rejects L1 and L3 workspace targets.
    for bad_ws in ["root", "repo", "missing"] {
        let resp = invoke(
            &bus_addr,
            l1_creds.clone(),
            Tool::AnulusOpenSession,
            json!({
                "target_workspace": bad_ws,
                "initial_prompt": "hello"
            }),
        )
        .unwrap();
        assert_eq!(resp["ok"], false, "expected rejection for {bad_ws}: {resp}");
        assert_eq!(resp["error_code"], "ERR_INVALID_ARGUMENT");
    }

    // Local L2_INTERACTIVE with auto_submit = true.
    let opened = invoke(
        &bus_addr,
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_workspace": "domain",
            "initial_prompt": "PING from L1",
            "title": "Domain handoff",
            "auto_submit": true
        }),
    )
    .unwrap();
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["host_id"], "node-origin");
    assert_eq!(opened["workspace"], "domain");
    assert_eq!(opened["auto_submitted"], true);
    let local_l2_id = opened["session_id"].as_str().unwrap().to_owned();
    let local_l2_creds = origin.wait_creds(&local_l2_id);
    wait_until(
        "auto-submitted turn observed",
        Duration::from_secs(8),
        || {
            host.subscribe_session_events(&local_l2_id)
                .is_some_and(|(events, _)| {
                    events.iter().any(|ev| {
                        matches!(
                            ev,
                            HostSessionEvent::TurnSubmitted { text, .. } if text == "PING from L1"
                        )
                    })
                })
        },
    );

    // Non-L1 roles cannot call anulus_open_session.
    let denied = invoke(
        &bus_addr,
        local_l2_creds,
        Tool::AnulusOpenSession,
        json!({
            "target_workspace": "domain",
            "initial_prompt": "forbidden"
        }),
    )
    .unwrap();
    assert_eq!(denied["error_code"], "ERR_ROLE_FORBIDDEN");
    for (role, ws) in [
        (Role::L2Handoff, "domain"),
        (Role::L3, "repo"),
        (Role::Verify, "repo"),
    ] {
        let sid = host
            .open_session(SessionRequest::new(role, ws, "general"))
            .unwrap();
        let creds = origin.wait_creds(&sid);
        let resp = invoke(
            &bus_addr,
            creds,
            Tool::AnulusOpenSession,
            json!({
                "target_workspace": "domain",
                "initial_prompt": "forbidden"
            }),
        )
        .unwrap();
        assert_eq!(
            resp["error_code"], "ERR_ROLE_FORBIDDEN",
            "expected ERR_ROLE_FORBIDDEN for {role}: {resp}"
        );
        let _ = host.kill_session(&sid);
    }

    // Local L2_INTERACTIVE with auto_submit = false sends no opening turn.
    let no_submit = invoke(
        &bus_addr,
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_workspace": "domain",
            "initial_prompt": "Draft only",
            "auto_submit": false
        }),
    )
    .unwrap();
    assert_eq!(no_submit["ok"], true, "{no_submit}");
    assert_eq!(no_submit["auto_submitted"], false);
    let no_submit_id = no_submit["session_id"].as_str().unwrap().to_owned();
    wait_until("draft session ready", Duration::from_secs(5), || {
        host.session_protocol(&no_submit_id)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (draft_events, _) = host.subscribe_session_events(&no_submit_id).unwrap();
    assert!(
        !draft_events
            .iter()
            .any(|ev| matches!(ev, HostSessionEvent::TurnSubmitted { .. }))
    );

    // Remote peer L2_INTERACTIVE opened via target_host.
    let remote_opened = invoke(
        &bus_addr,
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_host": "node-remote",
            "target_workspace": "domain",
            "initial_prompt": "Remote handoff",
            "title": "Remote Domain",
            "auto_submit": true
        }),
    )
    .unwrap();
    assert_eq!(remote_opened["ok"], true, "{remote_opened}");
    assert_eq!(remote_opened["host_id"], "node-remote");
    assert_eq!(remote_opened["workspace"], "domain");
    assert_eq!(remote_opened["auto_submitted"], true);
    let remote_sess = remote_opened["session_id"].as_str().unwrap().to_owned();
    let raw_remote_sess = remote_opened["raw_session_id"].as_str().unwrap().to_owned();
    assert_eq!(
        anulus_core::parse_peer_session_id(&remote_sess),
        Some(("node-remote", raw_remote_sess.as_str()))
    );
    let remote_client = DaemonClient::attach_transport(
        DaemonTransport::from_peer("node-remote", &origin.load_config(), Some(&origin.data_dir))
            .unwrap(),
        origin.root.clone(),
        false,
    )
    .unwrap();
    wait_until(
        "remote opened session received prompt",
        Duration::from_secs(8),
        || {
            remote_client
                .subscribe_session_events_with_wake(&raw_remote_sess, None)
                .is_some_and(|(events, _)| {
                    events.iter().any(|ev| {
                        matches!(
                            ev,
                            HostSessionEvent::TurnSubmitted { text, .. } if text == "Remote handoff"
                        )
                    })
                })
        },
    );
    remote_client.kill_session(&raw_remote_sess).unwrap();
    remote_client.detach();

    // confirm_before_dispatch = true: deny and allow flows.
    let mut settings = host.runtime_settings();
    settings.confirm_before_dispatch = true;
    host.update_runtime_settings(settings, None).unwrap();

    let pending_deny = invoke(
        &bus_addr,
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_workspace": "domain",
            "initial_prompt": "Denied launch"
        }),
    )
    .unwrap();
    assert_eq!(pending_deny["status"], "awaiting_approval");
    let deny_id = pending_deny["job_id"].as_str().unwrap();
    assert!(
        host.overview_status()
            .unwrap()
            .pending_dispatches
            .iter()
            .any(|p| p.job_id == deny_id && p.role == Role::L2Interactive)
    );
    let rejected = host.confirm_dispatch(deny_id, false).unwrap();
    assert_eq!(rejected["status"], "rejected");
    assert!(
        host.overview_status()
            .unwrap()
            .pending_dispatches
            .is_empty()
    );

    let pending_allow = invoke(
        &bus_addr,
        l1_creds,
        Tool::AnulusOpenSession,
        json!({
            "target_workspace": "domain",
            "initial_prompt": "Approved launch",
            "auto_submit": false
        }),
    )
    .unwrap();
    assert_eq!(pending_allow["status"], "awaiting_approval");
    let allow_id = pending_allow["job_id"].as_str().unwrap();
    let approved = host.confirm_dispatch(allow_id, true).unwrap();
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(approved["workspace"], "domain");
    assert!(approved["session_id"].is_string());
    assert!(
        host.overview_status()
            .unwrap()
            .pending_dispatches
            .is_empty()
    );

    drop(host);
    stop_daemon(
        &remote.config_path,
        &remote.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    remote_handle.join().unwrap();
}
