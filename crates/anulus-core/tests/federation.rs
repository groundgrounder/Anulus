use anulus_core::{
    AnulusHost, Config, ErrorCode, FederationOverview, HostSessionEvent, Role, SessionOrigin,
    StatsFilter, TurnOrigin,
    agent::{AgentEvent, SessionState},
    bus::{Credentials, invoke},
    daemon::{
        BridgeOptions, CAPABILITY_FEDERATION_OVERVIEW, DaemonClient, DaemonServeOptions,
        DaemonTransport, MAX_REMOTE_DIR_ENTRIES, MAX_REMOTE_FILE_BYTES, RemoteEntryKind,
        bridge_stdio, instance_key, list_paired_clients, pair_client, query_status,
        revoke_paired_client, serve_daemon, stop_daemon,
    },
    guardrails::Tool,
    orchestrator::{HostError, HostOptions, SessionRequest},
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

#[test]
fn anulus_open_session_draft_opened_by_l1_closed_approval_notifications_and_remote_faults() {
    let remote = FederationFixture::new("node-remote-open", true);
    let (_stop_remote, remote_handle) = remote.start_daemon();
    let status = query_status(&remote.config_path, &remote.data_dir).unwrap();
    let listen = status.tls_listen_addr.unwrap();
    let cert_fp = status.tls_cert_sha256.unwrap();
    let bundle = pair_client(
        &remote.config_path,
        &remote.load_config(),
        &remote.data_dir,
        "fallback",
        "origin-open-test",
    )
    .unwrap();

    let origin = FederationFixture::new("node-origin-open", false);
    let token_dir = origin.data_dir.join("daemon/peer-tokens");
    fs::create_dir_all(&token_dir).unwrap();
    let token_path = token_dir.join("node-remote-open.token");
    fs::write(&token_path, &bundle.token).unwrap();
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
    let mut cfg_raw = fs::read_to_string(&origin.config_path).unwrap();
    cfg_raw.push_str(&format!(
        "\n[peers.node-remote-open]\ntransport = \"tls\"\naddress = \"{listen}\"\ncert_sha256 = \"{cert_fp}\"\ntoken_file = \"daemon/peer-tokens/node-remote-open.token\"\n"
    ));
    fs::write(&origin.config_path, cfg_raw).unwrap();

    let host = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    wait_until(
        "origin sees remote peer online",
        Duration::from_secs(5),
        || {
            host.federation_overview()
                .unwrap()
                .peers
                .iter()
                .any(|p| p.peer_id == "node-remote-open" && p.online)
        },
    );

    let l1 = host
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();
    let l1_creds = origin.wait_creds(&l1);
    wait_until("L1 session ready", Duration::from_secs(5), || {
        host.session_protocol(&l1)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (_, l1_rx) = host.subscribe_session_events(&l1).unwrap();

    // 1. auto_submit = false preserves initial_draft + opened_by locally AND notifies live L1.
    let local_draft_opened = invoke(
        &host.bus_address(),
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_workspace": "domain",
            "initial_prompt": "Keep this draft for L2 user review",
            "title": "Local Draft Session",
            "auto_submit": false
        }),
    )
    .unwrap();
    assert_eq!(local_draft_opened["ok"], true, "{local_draft_opened}");
    assert_eq!(local_draft_opened["auto_submitted"], false);
    assert_eq!(
        local_draft_opened["initial_draft"],
        "Keep this draft for L2 user review"
    );
    assert_eq!(
        local_draft_opened["opened_by"]["host_id"],
        "node-origin-open"
    );
    assert_eq!(local_draft_opened["opened_by"]["session_id"], l1);
    let local_draft_sess = local_draft_opened["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let expected_origin = SessionOrigin {
        host_id: "node-origin-open".into(),
        session_id: l1.clone(),
    };
    let meta = host
        .session_opening_meta(&local_draft_sess)
        .expect("opening meta persisted");
    assert_eq!(meta.opened_by.as_ref(), Some(&expected_origin));
    assert_eq!(
        meta.initial_draft.as_deref(),
        Some("Keep this draft for L2 user review")
    );
    assert!(
        origin
            .data_dir
            .join("sessions")
            .join(&local_draft_sess)
            .join("opening.json")
            .is_file()
    );

    let expected_local_notice = format!(
        "[ANULUS SESSION OPENED] host=node-origin-open workspace=domain session_id={local_draft_sess}"
    );
    drain_until(&l1_rx, "L1 receives direct open receipt", |ev| {
        matches!(
            ev,
            HostSessionEvent::TurnSubmitted {
                origin: TurnOrigin::Receipt,
                text,
                ..
            } if text == &expected_local_notice
        )
    });

    // 2. Remote auto_submit = false persists initial_draft + opened_by on peer and notifies L1.
    let remote_draft_opened = invoke(
        &host.bus_address(),
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_host": "node-remote-open",
            "target_workspace": "domain",
            "initial_prompt": "Remote draft prompt",
            "auto_submit": false
        }),
    )
    .unwrap();
    assert_eq!(remote_draft_opened["ok"], true, "{remote_draft_opened}");
    let remote_draft_sess = remote_draft_opened["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let remote_meta = host
        .session_opening_meta(&remote_draft_sess)
        .expect("remote opening meta persisted");
    assert_eq!(remote_meta.opened_by.as_ref(), Some(&expected_origin));
    assert_eq!(
        remote_meta.initial_draft.as_deref(),
        Some("Remote draft prompt")
    );
    let expected_remote_notice = format!(
        "[ANULUS SESSION OPENED] host=node-remote-open workspace=domain session_id={remote_draft_sess}"
    );
    drain_until(&l1_rx, "L1 receives remote open receipt", |ev| {
        matches!(
            ev,
            HostSessionEvent::TurnSubmitted {
                origin: TurnOrigin::Receipt,
                text,
                ..
            } if text == &expected_remote_notice
        )
    });

    // 3. Remote invalid workspace returns ERR_INVALID_ARGUMENT.
    let bad_ws = invoke(
        &host.bus_address(),
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_host": "node-remote-open",
            "target_workspace": "does_not_exist",
            "initial_prompt": "Should fail with invalid argument"
        }),
    )
    .unwrap();
    assert_eq!(bad_ws["ok"], false, "{bad_ws}");
    assert_eq!(bad_ws["error_code"], "ERR_INVALID_ARGUMENT", "{bad_ws}");

    // 4. Remote open succeeds while submit_turn fails (>128 KiB prompt):
    // must immediately refresh federation and preserve peer:<peer_id>:<sess> + draft.
    let oversized_prompt = "P".repeat(130 * 1024);
    let submit_failed = invoke(
        &host.bus_address(),
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_host": "node-remote-open",
            "target_workspace": "domain",
            "initial_prompt": oversized_prompt,
            "title": "Submit Failure Recovery",
            "auto_submit": true
        }),
    )
    .unwrap();
    assert_eq!(submit_failed["ok"], false, "{submit_failed}");
    assert_eq!(
        submit_failed["error_code"], "ERR_RUNTIME",
        "{submit_failed}"
    );
    let preserved_peer_sess = submit_failed["session_id"]
        .as_str()
        .expect("session_id must be preserved on submit_turn failure")
        .to_owned();
    assert!(
        anulus_core::parse_peer_session_id(&preserved_peer_sess)
            .is_some_and(|(p, _)| p == "node-remote-open"),
        "expected namespaced peer session_id in failure receipt: {submit_failed}"
    );
    assert!(
        host.overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.session_id == preserved_peer_sess),
        "created remote session must be immediately visible in overview, not an invisible orphan"
    );
    assert_eq!(
        host.session_initial_draft(&preserved_peer_sess)
            .map(|d| d.len()),
        Some(130 * 1024)
    );

    // 5. confirm_before_dispatch = true:
    // (a) When L1 stays alive, approval creates L2 and notifies L1 with [ANULUS SESSION OPENED].
    // (b) When L1 closes BEFORE approval, approval STILL succeeds creating L2.
    let mut settings = host.runtime_settings();
    settings.confirm_before_dispatch = true;
    host.update_runtime_settings(settings, None).unwrap();

    let pending_alive = invoke(
        &host.bus_address(),
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_workspace": "domain",
            "initial_prompt": "Approved while L1 alive",
            "auto_submit": false
        }),
    )
    .unwrap();
    assert_eq!(pending_alive["status"], "awaiting_approval");
    let alive_job = pending_alive["job_id"].as_str().unwrap().to_owned();
    let approved_alive = host.confirm_dispatch(&alive_job, true).unwrap();
    assert_eq!(approved_alive["ok"], true, "{approved_alive}");
    let approved_alive_sess = approved_alive["session_id"].as_str().unwrap().to_owned();
    let expected_approved_notice = format!(
        "[ANULUS SESSION OPENED] host=node-origin-open workspace=domain session_id={approved_alive_sess}"
    );
    drain_until(&l1_rx, "L1 receives approved open receipt", |ev| {
        matches!(
            ev,
            HostSessionEvent::TurnSubmitted {
                origin: TurnOrigin::Receipt,
                text,
                ..
            } if text == &expected_approved_notice
        )
    });

    // Queue another open_session, then close L1 BEFORE approving.
    let pending_after_close = invoke(
        &host.bus_address(),
        l1_creds.clone(),
        Tool::AnulusOpenSession,
        json!({
            "target_workspace": "domain",
            "initial_prompt": "Approved after L1 closed",
            "auto_submit": false
        }),
    )
    .unwrap();
    assert_eq!(pending_after_close["status"], "awaiting_approval");
    let closed_l1_job = pending_after_close["job_id"].as_str().unwrap().to_owned();

    drop(l1_rx);
    host.kill_session(&l1).unwrap();
    wait_until("L1 session fully exited", Duration::from_secs(5), || {
        !host
            .overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.session_id == l1)
    });
    assert!(
        host.overview_status()
            .unwrap()
            .pending_dispatches
            .iter()
            .any(|pd| pd.job_id == closed_l1_job),
        "pending open_session must not be discarded when L1 closes"
    );
    let approved_after_close = host.confirm_dispatch(&closed_l1_job, true).unwrap();
    assert_eq!(approved_after_close["ok"], true, "{approved_after_close}");
    let survivor_sess = approved_after_close["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        host.session_initial_draft(&survivor_sess).as_deref(),
        Some("Approved after L1 closed")
    );
    assert_eq!(
        host.session_opened_by(&survivor_sess).as_ref(),
        Some(&expected_origin)
    );

    // Submitting a turn clears initial_draft while preserving opened_by.
    host.submit_turn(&survivor_sess, "Submitted by human".into())
        .unwrap();
    assert_eq!(host.session_initial_draft(&survivor_sess), None);
    assert_eq!(
        host.session_opened_by(&survivor_sess).as_ref(),
        Some(&expected_origin)
    );

    // 6. Stop remote peer daemon: remote anulus_open_session must return ERR_RUNTIME,
    // NEVER misreporting transport outage as ERR_INVALID_ARGUMENT.
    let mut settings_direct = host.runtime_settings();
    settings_direct.confirm_before_dispatch = false;
    host.update_runtime_settings(settings_direct, None).unwrap();

    stop_daemon(
        &remote.config_path,
        &remote.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    remote_handle.join().unwrap();

    let l1_new = host
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();
    let l1_new_creds = origin.wait_creds(&l1_new);
    let offline_err = invoke(
        &host.bus_address(),
        l1_new_creds,
        Tool::AnulusOpenSession,
        json!({
            "target_host": "node-remote-open",
            "target_workspace": "domain",
            "initial_prompt": "Peer is offline"
        }),
    )
    .unwrap();
    assert_eq!(offline_err["ok"], false, "{offline_err}");
    assert_eq!(
        offline_err["error_code"], "ERR_RUNTIME",
        "offline remote peer must report ERR_RUNTIME, not ERR_INVALID_ARGUMENT: {offline_err}"
    );

    // 7. Verify initial_draft & opened_by survive host restart via HistoryStore.
    drop(host);
    let restarted = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let reloaded_meta = restarted
        .session_opening_meta(&local_draft_sess)
        .expect("opening meta must survive host restart");
    assert_eq!(reloaded_meta.opened_by.as_ref(), Some(&expected_origin));
    assert_eq!(
        reloaded_meta.initial_draft.as_deref(),
        Some("Keep this draft for L2 user review")
    );
    drop(restarted);
}

fn assert_permission_denied<T: std::fmt::Debug>(res: Result<T, HostError>, label: &str) {
    match res {
        Err(HostError::Guardrail(err)) => {
            assert_eq!(
                err.error_code,
                ErrorCode::ErrUnauthorized,
                "{label}: unexpected error code: {err}"
            );
            assert!(
                err.message
                    .to_ascii_lowercase()
                    .contains("permission denied"),
                "{label}: expected permission denied message, got: {}",
                err.message
            );
        }
        other => panic!("{label}: expected permission denied guardrail error, got {other:?}"),
    }
}

#[test]
fn tls_paired_client_cannot_invoke_admin_rpcs_local_settings_locked_and_revoke_cuts_live_streams_and_lease()
 {
    let fixture = FederationFixture::new("node-rbac", true);
    let (_stop, handle) = fixture.start_daemon();

    let status = query_status(&fixture.config_path, &fixture.data_dir).unwrap();
    assert!(status.running);
    let listen = status.tls_listen_addr.clone().unwrap();
    let cert_fp = status.tls_cert_sha256.clone().unwrap();

    let bundle = pair_client(
        &fixture.config_path,
        &fixture.load_config(),
        &fixture.data_dir,
        "fallback",
        "tablet",
    )
    .unwrap();

    // Attach TLS client WITH a lease and open an active session + live subscription stream.
    let client_cfg = fixture.write_tls_peer_config(&listen, &cert_fp, &bundle.token);
    let tls_client =
        DaemonClient::attach_peer("remote", &client_cfg, Some(&fixture.data_dir)).unwrap();
    wait_until("tls lease registered", Duration::from_secs(3), || {
        query_status(&fixture.config_path, &fixture.data_dir)
            .is_ok_and(|st| st.connected_clients == 1)
    });

    let session = tls_client
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    wait_until("tls session ready", Duration::from_secs(5), || {
        tls_client
            .session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (_initial, rx) = tls_client
        .subscribe_session_events_with_wake(&session, None)
        .unwrap();

    // 1. All host configuration, proxy injection, pairing management, and shutdown RPCs MUST be
    // rejected for TLS paired clients.
    let cfg_before = fs::read_to_string(&fixture.config_path).unwrap();
    let loaded = fixture.load_config();
    let workspaces = tls_client.configured_workspaces();
    let engines = tls_client.configured_engines();
    let profiles = tls_client.configured_profiles();
    let descriptions = tls_client.configured_profile_descriptions();
    let settings = tls_client.runtime_settings();
    let decoy_path = fixture.root.join("decoy-tls.toml");

    assert_permission_denied(tls_client.apply_config(loaded), "apply_config");
    assert_permission_denied(
        tls_client.reload_config(&fixture.config_path),
        "reload_config",
    );
    assert_permission_denied(
        tls_client.update_engines(engines.clone(), Some(&decoy_path)),
        "update_engines",
    );
    assert_permission_denied(
        tls_client.update_runtime_settings(settings.clone(), Some(&decoy_path)),
        "update_runtime_settings",
    );
    assert_permission_denied(
        tls_client.update_settings_and_engines(
            settings.clone(),
            engines.clone(),
            Some(&decoy_path),
        ),
        "update_settings_and_engines",
    );
    assert_permission_denied(
        tls_client.update_all_settings(
            settings.clone(),
            workspaces.clone(),
            engines.clone(),
            &decoy_path,
        ),
        "update_all_settings",
    );
    assert_permission_denied(
        tls_client.update_full_settings(
            settings.clone(),
            workspaces.clone(),
            engines.clone(),
            profiles.clone(),
            &decoy_path,
        ),
        "update_full_settings",
    );
    assert_permission_denied(
        tls_client.update_full_settings_with_descriptions(
            settings.clone(),
            workspaces.clone(),
            engines.clone(),
            profiles.clone(),
            descriptions.clone(),
            &decoy_path,
        ),
        "update_full_settings_with_descriptions",
    );
    assert_permission_denied(
        tls_client.set_inherited_proxy_env(std::collections::BTreeMap::from([(
            "HTTP_PROXY".to_owned(),
            "http://127.0.0.1:9999".to_owned(),
        )])),
        "set_inherited_proxy_env",
    );
    assert_permission_denied(tls_client.pair_client("evil"), "pair_client");
    assert_permission_denied(
        tls_client.revoke_paired_client(&bundle.client_id),
        "revoke_paired_client",
    );
    assert_permission_denied(tls_client.list_paired_clients(), "list_paired_clients");
    assert_permission_denied(
        tls_client.call_shutdown_for_test_or_raw(&listen, &cert_fp, &bundle.token),
        "shutdown_over_tls",
    );
    assert!(!decoy_path.exists());
    assert_eq!(
        fs::read_to_string(&fixture.config_path).unwrap(),
        cfg_before
    );
    assert!(
        query_status(&fixture.config_path, &fixture.data_dir)
            .unwrap()
            .running
    );

    // 2. Local admin Update*Settings* MUST ignore arbitrary external paths and always write to the
    // daemon's own bound config file.
    let ep_socket = status.socket_path.clone().unwrap();
    let local_token = fixture.read_endpoint_token();
    let local_client = DaemonClient::attach_transport(
        DaemonTransport::unix(ep_socket, local_token),
        fixture.root.clone(),
        false,
    )
    .unwrap();
    let external_target = fixture.root.join("external-protected.toml");
    let external_sentinel = "# DO NOT OVERWRITE\n";
    fs::write(&external_target, external_sentinel).unwrap();

    let mut updated_settings = local_client.runtime_settings();
    updated_settings.confirm_before_dispatch = true;
    local_client
        .update_runtime_settings(updated_settings.clone(), Some(&external_target))
        .unwrap();
    local_client
        .update_engines(engines.clone(), Some(&external_target))
        .unwrap();
    local_client
        .update_settings_and_engines(
            updated_settings.clone(),
            engines.clone(),
            Some(&external_target),
        )
        .unwrap();
    local_client
        .update_all_settings(
            updated_settings.clone(),
            workspaces.clone(),
            engines.clone(),
            &external_target,
        )
        .unwrap();
    local_client
        .update_full_settings(
            updated_settings.clone(),
            workspaces.clone(),
            engines.clone(),
            profiles.clone(),
            &external_target,
        )
        .unwrap();
    local_client
        .update_full_settings_with_descriptions(
            updated_settings,
            workspaces,
            engines,
            profiles,
            descriptions,
            &external_target,
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(&external_target).unwrap(),
        external_sentinel,
        "local admin settings RPC must never write to an arbitrary external path"
    );
    assert!(
        fs::read_to_string(&fixture.config_path)
            .unwrap()
            .contains("confirm_before_dispatch = true"),
        "daemon's bound config path should receive the update"
    );

    // 3. Revoking the paired client MUST immediately sever both its active event stream and its
    // live lease without waiting for any new session event or client detach.
    assert!(revoke_paired_client(&fixture.data_dir, &bundle.client_id).unwrap());

    let stream_closed = Instant::now() + Duration::from_secs(3);
    loop {
        match rx.recv_timeout(Duration::from_millis(25)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                assert!(
                    Instant::now() < stream_closed,
                    "revoked TLS client subscription stream was not disconnected promptly"
                );
            }
        }
    }
    wait_until("revoked TLS lease severed", Duration::from_secs(3), || {
        query_status(&fixture.config_path, &fixture.data_dir)
            .is_ok_and(|st| st.connected_clients == 0)
    });
    assert!(
        tls_client.overview_status().is_err(),
        "revoked TLS client must be rejected on subsequent RPCs"
    );

    local_client.kill_session(&session).unwrap();
    local_client.detach();
    tls_client.detach();
    stop_daemon(
        &fixture.config_path,
        &fixture.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle.join().unwrap();
}

trait TlsShutdownTestExt {
    fn call_shutdown_for_test_or_raw(
        &self,
        _listen: &str,
        _cert_fp: &str,
        _token: &str,
    ) -> Result<(), HostError>;
}

impl TlsShutdownTestExt for DaemonClient {
    fn call_shutdown_for_test_or_raw(
        &self,
        listen: &str,
        cert_fp: &str,
        token: &str,
    ) -> Result<(), HostError> {
        // Use a dedicated temporary TLS client so calling shutdown_daemon() does not detach
        // the caller's live subscription/lease client before revocation is tested.
        let tmp_dir = tempfile::tempdir().unwrap();
        let tok = tmp_dir.path().join("t.tok");
        fs::write(&tok, token).unwrap();
        let cfg = Config::parse(
            &format!(
                r#"
[level1]
id = "root"
path = "root"
[engines.e]
program = "true"
protocol = "acp"
[profiles]
general = [{{ engine = "e" }}]
[peers.tmp]
transport = "tls"
address = "{listen}"
cert_sha256 = "{cert_fp}"
token_file = {:?}
"#,
                tok
            ),
            tmp_dir.path(),
            tmp_dir.path(),
        )
        .unwrap();
        let probe = DaemonClient::connect_peer("tmp", &cfg, None)?;
        probe.shutdown_daemon()
    }
}

#[test]
fn persistent_rpc_reuses_single_connection_for_ssh_bridge_and_tls_and_reconnects_after_drop() {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::{Mutex, atomic::AtomicUsize};

    let fixture = FederationFixture::new("node-persist", true);
    let (_stop, handle) = fixture.start_daemon();

    let key = instance_key(&fixture.config_path, &fixture.data_dir).unwrap();
    let ep_path = fixture.data_dir.join(format!("daemon/endpoint-{key}.json"));
    let spawn_count_file = fixture.root.join("bridge_spawns.txt");
    let pid_file = fixture.root.join("bridge_pid.txt");
    let bridge_script = fixture.root.join("counting_bridge.py");
    fs::write(
        &bridge_script,
        format!(
            r#"#!/usr/bin/env python3
import json, os, socket, sys, threading
with open({spawn_count_file:?}, "a", encoding="utf-8") as f:
    f.write("1\n")
with open({pid_file:?}, "w", encoding="utf-8") as f:
    f.write(str(os.getpid()))
ep = json.load(open({ep_path:?}, "r", encoding="utf-8"))
sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.connect(ep["socket_path"])
def pump_in():
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            try:
                sock.shutdown(socket.SHUT_WR)
            except OSError:
                pass
            break
        env = json.loads(line.decode("utf-8"))
        env["token"] = ep["token"]
        sock.sendall((json.dumps(env) + "\n").encode("utf-8"))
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
    fs::set_permissions(&bridge_script, fs::Permissions::from_mode(0o755)).unwrap();

    let count_spawns = || {
        fs::read_to_string(&spawn_count_file)
            .map(|raw| raw.lines().count())
            .unwrap_or(0)
    };

    // 1. SshBridge: attach_transport (Hello) + 6 regular RPCs must spawn the bridge process once.
    let ssh_client = DaemonClient::attach_transport(
        DaemonTransport::local_bridge(bridge_script, Vec::new()),
        fixture.root.clone(),
        false,
    )
    .unwrap();
    for _ in 0..3 {
        let h = ssh_client.hello().unwrap();
        assert_eq!(h.host_id, "node-persist");
        let ov = ssh_client.overview_status().unwrap();
        assert!(ov.workspaces.iter().any(|w| w.id == "domain"));
    }
    let _ = ssh_client.federation_overview().unwrap();
    assert_eq!(
        count_spawns(),
        1,
        "SshBridge should reuse a single spawned bridge process across consecutive RPCs"
    );

    // Actively kill the cached bridge subprocess, then confirm transparent reconnect + reuse.
    let bridge_pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let kill_status = Command::new("kill")
        .args(["-9", &bridge_pid.to_string()])
        .status()
        .unwrap();
    assert!(kill_status.success());
    // Wait briefly so the killed child exits cleanly before the next RPC triggers reconnect.
    thread::sleep(Duration::from_millis(50));

    for _ in 0..3 {
        let h = ssh_client.hello().unwrap();
        assert_eq!(h.host_id, "node-persist");
    }
    assert_eq!(
        count_spawns(),
        2,
        "SshBridge should transparently reconnect once after forced disconnect and reuse the new child"
    );
    ssh_client.detach();

    // 2. TLS: raw TCP proxy counting accepted TCP/TLS handshakes + forced mid-session cut.
    let status = query_status(&fixture.config_path, &fixture.data_dir).unwrap();
    let real_tls_addr = status.tls_listen_addr.clone().unwrap();
    let cert_fp = status.tls_cert_sha256.clone().unwrap();
    let bundle = pair_client(
        &fixture.config_path,
        &fixture.load_config(),
        &fixture.data_dir,
        "fallback",
        "persist-tls",
    )
    .unwrap();

    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let accept_count = Arc::new(AtomicUsize::new(0));
    let active_sockets: Arc<Mutex<Vec<TcpStream>>> = Arc::new(Mutex::new(Vec::new()));
    let proxy_stop = Arc::new(AtomicBool::new(false));

    let p_accepts = accept_count.clone();
    let p_sockets = active_sockets.clone();
    let p_stop = proxy_stop.clone();
    let p_target = real_tls_addr.clone();
    let proxy_thread = thread::spawn(move || {
        let mut workers = Vec::new();
        while !p_stop.load(Ordering::Acquire) {
            let Ok((client_sock, _)) = proxy_listener.accept() else {
                break;
            };
            if p_stop.load(Ordering::Acquire) {
                let _ = client_sock.shutdown(Shutdown::Both);
                break;
            }
            p_accepts.fetch_add(1, Ordering::AcqRel);
            let Ok(server_sock) = TcpStream::connect(&p_target) else {
                let _ = client_sock.shutdown(Shutdown::Both);
                continue;
            };
            {
                let mut guard = p_sockets.lock().unwrap();
                if let Ok(c) = client_sock.try_clone() {
                    guard.push(c);
                }
                if let Ok(s) = server_sock.try_clone() {
                    guard.push(s);
                }
            }
            let mut c_read = client_sock.try_clone().unwrap();
            let mut s_write = server_sock.try_clone().unwrap();
            let t1 = thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match c_read.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if s_write.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = s_write.shutdown(Shutdown::Both);
            });
            let mut s_read = server_sock;
            let mut c_write = client_sock;
            let t2 = thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match s_read.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if c_write.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = c_write.shutdown(Shutdown::Both);
            });
            workers.push(t1);
            workers.push(t2);
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let tls_cfg = fixture.write_tls_peer_config(&proxy_addr.to_string(), &cert_fp, &bundle.token);
    let tls_client =
        DaemonClient::connect_peer("remote", &tls_cfg, Some(&fixture.data_dir)).unwrap();
    for _ in 0..3 {
        let h = tls_client.hello().unwrap();
        assert_eq!(h.host_id, "node-persist");
        assert!(
            h.capabilities
                .iter()
                .any(|cap| cap == CAPABILITY_FEDERATION_OVERVIEW)
        );
        let ov = tls_client.overview_status().unwrap();
        assert!(ov.workspaces.iter().any(|w| w.id == "domain"));
    }
    assert_eq!(
        accept_count.load(Ordering::Acquire),
        1,
        "TLS client should reuse a single TCP/TLS connection across consecutive RPCs"
    );

    // Actively sever the proxied TCP/TLS connection, then confirm transparent reconnect + reuse.
    for sock in active_sockets.lock().unwrap().drain(..) {
        let _ = sock.shutdown(Shutdown::Both);
    }
    thread::sleep(Duration::from_millis(50));

    for _ in 0..3 {
        let h = tls_client.hello().unwrap();
        assert_eq!(h.host_id, "node-persist");
    }
    assert_eq!(
        accept_count.load(Ordering::Acquire),
        2,
        "TLS client should transparently reconnect once after forced drop and reuse the new session"
    );

    tls_client.detach();
    proxy_stop.store(true, Ordering::Release);
    for sock in active_sockets.lock().unwrap().drain(..) {
        let _ = sock.shutdown(Shutdown::Both);
    }
    let _ = TcpStream::connect(proxy_addr);
    proxy_thread.join().unwrap();
    stop_daemon(
        &fixture.config_path,
        &fixture.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle.join().unwrap();
}

#[test]
fn legacy_v052_hello_without_federation_overview_returns_empty_without_sending_unknown_frame() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::Mutex;

    let tmp = tempfile::tempdir().unwrap();
    let sock_path = tmp.path().join("legacy.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let recorded_ops: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));

    let srv_ops = recorded_ops.clone();
    let srv_stop = stop.clone();
    let server = thread::spawn(move || {
        while !srv_stop.load(Ordering::Acquire) {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            if srv_stop.load(Ordering::Acquire) {
                break;
            }
            let mut reader = BufReader::new(stream);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let env: Value = serde_json::from_str(&line).unwrap();
                        let op = env["request"]["op"]
                            .as_str()
                            .unwrap_or("unknown")
                            .to_owned();
                        srv_ops.lock().unwrap().push(op.clone());
                        let reply = match op.as_str() {
                            "hello" => json!({
                                "type": "hello",
                                "value": {
                                    "protocol_version": 1,
                                    "app_version": "0.5.2",
                                    "host_id": "legacy-v052",
                                    "os": "linux",
                                    "arch": "x86_64",
                                    "capabilities": ["remote_fs_read"],
                                    "workspaces": ["root"],
                                    "repos": []
                                }
                            }),
                            _ => {
                                // Simulate v0.5.2 server closing immediately on unknown RPC variants.
                                break;
                            }
                        };
                        let mut out = serde_json::to_vec(&reply).unwrap();
                        out.push(b'\n');
                        if reader.get_mut().write_all(&out).is_err()
                            || reader.get_mut().flush().is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
    });

    let client = DaemonClient::attach_transport(
        DaemonTransport::unix(sock_path.clone(), "legacy-token".into()),
        tmp.path().to_path_buf(),
        false,
    )
    .unwrap();
    assert_eq!(
        client.has_capability(CAPABILITY_FEDERATION_OVERVIEW),
        Some(false)
    );
    let fed1 = client.federation_overview().unwrap();
    let fed2 = client.federation_overview().unwrap();
    assert_eq!(fed1, FederationOverview::default());
    assert_eq!(fed2, FederationOverview::default());

    let ops = recorded_ops.lock().unwrap().clone();
    assert_eq!(
        ops,
        vec!["hello".to_owned()],
        "client must never send FederationOverview when peer Hello omitted federation_overview"
    );

    client.detach();
    stop.store(true, Ordering::Release);
    let _ = UnixStream::connect(&sock_path);
    server.join().unwrap();
}
