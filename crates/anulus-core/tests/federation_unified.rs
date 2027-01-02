use anulus_core::{
    AnulusHost, Config, HostSessionEvent, PeerTransport, Role,
    agent::{AgentEvent, SessionState},
    bus::{Credentials, invoke},
    daemon::{
        DaemonServeOptions, MAX_REMOTE_DIR_ENTRIES, MAX_REMOTE_FILE_BYTES, RemoteEntryKind,
        pair_client, query_status, serve_daemon, stop_daemon,
    },
    format_peer_session_id, format_role_workspace_key,
    guardrails::Tool,
    orchestrator::{HostOptions, SessionRequest},
    parse_peer_session_id,
};
use serde_json::{Value, json};
use std::{
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const MOCK_UNIFIED_DISPATCH_ENGINE: &str = r##"#!/usr/bin/env python3
import json
from pathlib import Path
import socket
import subprocess
import sys
import time

CRED_DIR = Path(sys.argv[1])
env = {}
session = ""
active = None
serial = 0

def emit(frame):
    frame["jsonrpc"] = "2.0"
    print(json.dumps(frame), flush=True)

def reply(req, result):
    emit({"id": req["id"], "result": result})

def say(text):
    emit({
        "method": "session/update",
        "params": {
            "sessionId": session,
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}},
        },
    })

def finish():
    global active
    reply(active, {
        "stopReason": "end_turn",
        "modelId": "mock-m1",
        "usage": {"inputTokens": 10, "outputTokens": 4},
    })
    active = None

def bus_call(tool_name, arguments):
    addr = env["ANULUS_BUS_ADDR"]
    sock_path = addr[len("unix://"):]
    req = {
        "session_id": env["ANULUS_SESSION_ID"],
        "role": env["ANULUS_ROLE"],
        "workspace": env["ANULUS_WORKSPACE"],
        "token": env["ANULUS_SESSION_TOKEN"],
        "tool": tool_name,
        "arguments": arguments,
    }
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(10.0)
    sock.connect(sock_path)
    sock.sendall((json.dumps(req) + "\n").encode("utf-8"))
    sock.shutdown(socket.SHUT_WR)
    chunks = []
    while True:
        part = sock.recv(65536)
        if not part:
            break
        chunks.append(part)
        if b"\n" in part:
            break
    sock.close()
    raw = b"".join(chunks).split(b"\n", 1)[0].decode("utf-8")
    return json.loads(raw)

def dump_creds():
    CRED_DIR.mkdir(parents=True, exist_ok=True)
    sid = env["ANULUS_SESSION_ID"]
    payload = {k: env[k] for k in ("ANULUS_BUS_ADDR", "ANULUS_SESSION_ID", "ANULUS_ROLE", "ANULUS_WORKSPACE", "ANULUS_SESSION_TOKEN") if k in env}
    tmp = CRED_DIR / f"{sid}.tmp"
    tmp.write_text(json.dumps(payload), encoding="utf-8")
    tmp.replace(CRED_DIR / f"{sid}.cred")

def handle_prompt(text):
    role = env.get("ANULUS_ROLE", "")
    job_id = env.get("ANULUS_JOB_ID", "")
    if role == "L3" and job_id:
        brief_text = Path(env["ANULUS_BRIEF_PATH"]).read_text(encoding="utf-8")
        Path("remote_worktree_marker.txt").write_text("from-remote-worktree\n", encoding="utf-8")
        for line in brief_text.splitlines():
            if line.startswith("WAIT_FILE:"):
                wait_path = Path(line.split("WAIT_FILE:", 1)[1].strip())
                while not wait_path.exists():
                    time.sleep(0.02)
                break
        subprocess.run(["git", "add", "remote_worktree_marker.txt"], check=True)
        subprocess.run(
            ["git", "-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "remote marker"],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        report_path = Path(env["ANULUS_REPORT_PATH"])
        report_path.parent.mkdir(parents=True, exist_ok=True)
        report_path.write_text(f"# Delivered {head}\n", encoding="utf-8")
        res = bus_call("anulus_report_outcome", {
            "job_id": job_id,
            "status": "delivered",
            "reason_code": "ok",
            "report_path": str(report_path),
            "artifact_version": head[:7],
            "summary": "remote L3 delivered",
        })
        assert res["ok"], res
        say("DELIVERED")
        finish()
        return
    say(f"ECHO:{text}")
    finish()

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    if method == "initialize":
        reply(msg, {"protocolVersion": 1, "agentCapabilities": {}, "agentInfo": {"name": "mock", "version": "1.0"}})
    elif method == "session/new":
        serial += 1
        session = f"mock-sess-{serial}"
        for server in msg["params"].get("mcpServers", []):
            for item in server.get("env", []):
                env[item["name"]] = item["value"]
        dump_creds()
        reply(msg, {
            "sessionId": session,
            "models": {"availableModels": [{"modelId": "mock-m1", "name": "Mock M1"}], "currentModelId": "mock-m1"},
            "configOptions": [],
        })
    elif method == "session/prompt":
        active = msg
        prompt_text = "\n".join(part.get("text", "") for part in msg["params"].get("prompt", []) if part.get("type") == "text")
        handle_prompt(prompt_text)
    elif method == "session/cancel":
        if active is not None:
            reply(active, {"stopReason": "cancelled"})
            active = None
"##;

struct UnifiedNode {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    skills_dir: PathBuf,
    domain_dir: PathBuf,
    repo_dir: PathBuf,
    host_id: String,
    listen_addr: String,
    extra_level2: Vec<String>,
    use_dispatch_engine: bool,
}

impl UnifiedNode {
    fn new(
        host_id: &str,
        listen_addr: &str,
        extra_level2: &[&str],
        use_dispatch_engine: bool,
    ) -> Self {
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
        for skill in ["level1-core", "level2-core", "level3-core", "verify-core"] {
            let sdir = skills_dir.join(skill);
            fs::create_dir_all(&sdir).unwrap();
            fs::write(sdir.join("SKILL.md"), format!("# {skill}\n")).unwrap();
        }
        let mut extra = Vec::new();
        for ws in extra_level2 {
            fs::create_dir_all(root.join(ws)).unwrap();
            extra.push((*ws).to_owned());
        }
        if use_dispatch_engine {
            let script = root.join("mock_dispatch_engine.py");
            fs::write(&script, MOCK_UNIFIED_DISPATCH_ENGINE).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        } else {
            let mock = root.join("mock_protocol_engine.py");
            fs::write(
                &mock,
                include_str!("../../anulus-cli/tests/fixtures/mock_protocol_engine.py")
                    .replace("EXAMPLE_ENGINE_VALUE", "EXAMPLE_API_KEY"),
            )
            .unwrap();
        }

        let node = Self {
            _tmp: tmp,
            root: root.clone(),
            config_path: root.join("config.toml"),
            data_dir,
            skills_dir,
            domain_dir,
            repo_dir,
            host_id: host_id.to_owned(),
            listen_addr: listen_addr.to_owned(),
            extra_level2: extra,
            use_dispatch_engine,
        };
        node.write_config(&[]);
        node
    }

    fn init_git_repo(&self) -> String {
        run_git(&self.repo_dir, &["init", "-b", "main"]);
        run_git(&self.repo_dir, &["config", "user.name", "Anulus Test"]);
        run_git(&self.repo_dir, &["config", "user.email", "test@anulus.dev"]);
        fs::write(
            self.repo_dir.join("README.md"),
            "# Unified Federation Repo\n",
        )
        .unwrap();
        run_git(&self.repo_dir, &["add", "README.md"]);
        run_git(&self.repo_dir, &["commit", "-m", "init"]);
        run_git(&self.repo_dir, &["rev-parse", "HEAD"])
    }

    fn write_config(&self, peers: &[(&str, &str, &str, &str)]) {
        let cred_dir = self.root.join("creds");
        let engine_args = if self.use_dispatch_engine {
            let script = self.root.join("mock_dispatch_engine.py");
            format!(r#"["-u", {script:?}, {cred_dir:?}]"#)
        } else {
            let mock = self.root.join("mock_protocol_engine.py");
            format!(r#"["-u", {mock:?}, "acp", "interactive", "--cred-dir", {cred_dir:?}]"#)
        };
        let mut extra_ws_toml = String::new();
        for ws in &self.extra_level2 {
            extra_ws_toml.push_str(&format!("\n[[level2]]\nid = \"{ws}\"\npath = \"{ws}\"\n"));
        }
        let mut peers_toml = String::new();
        let token_dir = self.data_dir.join("daemon/peer-tokens");
        if !peers.is_empty() {
            fs::create_dir_all(&token_dir).unwrap();
        }
        for (peer_id, listen, cert_sha256, token) in peers {
            let tok_path = token_dir.join(format!("{peer_id}.token"));
            fs::write(&tok_path, token).unwrap();
            fs::set_permissions(&tok_path, fs::Permissions::from_mode(0o600)).unwrap();
            peers_toml.push_str(&format!(
                "\n[peers.{peer_id}]\ntransport = \"tls\"\naddress = \"{listen}\"\ncert_sha256 = \"{cert_sha256}\"\ntoken_file = \"daemon/peer-tokens/{peer_id}.token\"\n"
            ));
        }

        let config = format!(
            r#"
[level1]
id = "root"
path = "l1"

[[level2]]
id = "domain"
path = "domain"
{extra_ws_toml}
[[level3]]
id = "repo"
path = "repo"
level2 = "domain"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = {engine_args}
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = true
idle_timeout_sec = 30
on_ui_close = "detach"
id = "{host_id}"

[host.network]
enabled = true
listen = "{listen_addr}"
{peers_toml}
"#,
            host_id = self.host_id,
            listen_addr = self.listen_addr,
        );
        fs::write(&self.config_path, config).unwrap();
    }

    fn load_config(&self) -> Config {
        Config::load(&self.config_path, &self.root).unwrap()
    }

    fn options(&self) -> HostOptions {
        HostOptions::new(
            self.host_id.clone(),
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
            query_status(&self.config_path, &self.data_dir)
                .is_ok_and(|s| s.running && s.tls_listen_addr.is_some())
        });
        (stop, handle)
    }

    fn tls_info(&self) -> (String, String) {
        let status = query_status(&self.config_path, &self.data_dir).unwrap();
        (
            status.tls_listen_addr.unwrap(),
            status.tls_cert_sha256.unwrap(),
        )
    }

    fn pair(&self, label: &str) -> String {
        pair_client(
            &self.config_path,
            &self.load_config(),
            &self.data_dir,
            &self.host_id,
            label,
        )
        .unwrap()
        .token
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

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn wait_until(label: &str, timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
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
fn bidirectional_peer_loop_prevention_workspace_merge_and_reload() {
    let node_a = UnifiedNode::new("host_a", "127.0.0.1:0", &[], false);
    let node_b = UnifiedNode::new("host_b", "127.0.0.1:0", &["gpu_lab"], false);

    let (_stop_a, handle_a) = node_a.start_daemon();
    let (_stop_b, handle_b) = node_b.start_daemon();

    let (listen_a, fp_a) = node_a.tls_info();
    let (listen_b, fp_b) = node_b.tls_info();
    let tok_a_for_b = node_a.pair("from-b");
    let tok_b_for_a = node_b.pair("from-a");

    // Mutually configure A <-> B and hot-reload both daemons!
    node_a.write_config(&[("host_b", &listen_b, &fp_b, &tok_b_for_a)]);
    node_b.write_config(&[("host_a", &listen_a, &fp_a, &tok_a_for_b)]);

    let client_a = AnulusHost::attach_or_spawn(
        &node_a.config_path,
        &node_a.root,
        node_a.load_config(),
        node_a.options(),
    )
    .unwrap();
    let client_b = AnulusHost::attach_or_spawn(
        &node_b.config_path,
        &node_b.root,
        node_b.load_config(),
        node_b.options(),
    )
    .unwrap();
    client_a.reload_config(&node_a.config_path).unwrap();
    client_b.reload_config(&node_b.config_path).unwrap();

    // Create native sessions on both hosts (including B's remote-only workspace).
    let sess_a = client_a
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let sess_b_domain = client_b
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let sess_b_gpu = client_b
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "gpu_lab",
            "general",
        ))
        .unwrap();

    let expected_b_domain = format_peer_session_id("host_b", &sess_b_domain);
    let expected_b_gpu = format_peer_session_id("host_b", &sess_b_gpu);
    let expected_a_on_b = format_peer_session_id("host_a", &sess_a);

    wait_until(
        "A sees B sessions and gpu_lab",
        Duration::from_secs(8),
        || {
            let ov = client_a.overview_status().unwrap();
            ov.sessions
                .iter()
                .any(|s| s.session_id == expected_b_domain)
                && ov.sessions.iter().any(|s| s.session_id == expected_b_gpu)
                && ov.workspaces.iter().any(|w| w.id == "gpu_lab")
        },
    );
    wait_until("B sees A session", Duration::from_secs(8), || {
        let ov = client_b.overview_status().unwrap();
        ov.sessions.iter().any(|s| s.session_id == expected_a_on_b)
    });

    // Wait a couple poll ticks to ensure no two-hop mirror ever bounces back!
    thread::sleep(Duration::from_millis(700));

    let ov_a = client_a.overview_status().unwrap();
    let fed_a = client_a.federation_overview().unwrap();
    assert_eq!(ov_a.sessions.len(), 3, "A sessions: {:?}", ov_a.sessions);
    assert!(ov_a.sessions.iter().any(|s| s.session_id == sess_a));
    assert!(
        ov_a.sessions
            .iter()
            .any(|s| s.session_id == expected_b_domain)
    );
    assert!(ov_a.sessions.iter().any(|s| s.session_id == expected_b_gpu));
    for s in &ov_a.sessions {
        if let Some((_, raw)) = parse_peer_session_id(&s.session_id) {
            assert!(
                parse_peer_session_id(raw).is_none(),
                "two-hop mirrored session detected on A: {}",
                s.session_id
            );
        }
    }
    assert!(!fed_a.session_peers.contains_key(&sess_a));
    assert_eq!(
        fed_a
            .session_peers
            .get(&expected_b_domain)
            .map(String::as_str),
        Some("host_b")
    );
    assert_eq!(
        fed_a.session_peers.get(&expected_b_gpu).map(String::as_str),
        Some("host_b")
    );
    assert_eq!(
        fed_a
            .remote_only_workspaces
            .get("gpu_lab")
            .map(String::as_str),
        Some("host_b")
    );
    assert!(!fed_a.remote_only_workspaces.contains_key("domain"));
    assert!(!fed_a.remote_only_workspaces.contains_key("root"));
    assert_eq!(
        fed_a.workspace_online_peers.get("domain"),
        Some(&vec!["host_b".to_owned()])
    );
    assert_eq!(
        fed_a.workspace_online_peers.get("gpu_lab"),
        Some(&vec!["host_b".to_owned()])
    );
    assert_eq!(fed_a.peers.len(), 1);
    assert_eq!(fed_a.peers[0].peer_id, "host_b");
    assert_eq!(fed_a.peers[0].transport, PeerTransport::Tls);
    assert!(fed_a.peers[0].online);
    assert_eq!(fed_a.peers[0].active_sessions, 2);
    assert_eq!(fed_a.peers[0].last_error, None);

    // Pure local overview on A contains ONLY local native workspaces and sessions.
    let local_a = client_a
        .local_overview_if_changed(None)
        .unwrap()
        .overview
        .unwrap();
    assert_eq!(local_a.sessions.len(), 1);
    assert_eq!(local_a.sessions[0].session_id, sess_a);
    assert!(!local_a.workspaces.iter().any(|w| w.id == "gpu_lab"));

    // Verify B also has zero two-hop echoes.
    let ov_b = client_b.overview_status().unwrap();
    assert_eq!(ov_b.sessions.len(), 3, "B sessions: {:?}", ov_b.sessions);
    for s in &ov_b.sessions {
        if let Some((_, raw)) = parse_peer_session_id(&s.session_id) {
            assert!(
                parse_peer_session_id(raw).is_none(),
                "two-hop mirrored session detected on B: {}",
                s.session_id
            );
        }
    }

    // Dynamic reload removing host_b removes its poller, remote workspaces, and remote sessions.
    let rev_before_reload = client_a.overview_if_changed(None).unwrap().revision;
    node_a.write_config(&[]);
    client_a.reload_config(&node_a.config_path).unwrap();
    let after_reload = client_a
        .overview_if_changed(Some(rev_before_reload))
        .unwrap();
    assert!(after_reload.revision > rev_before_reload);
    let ov_after = after_reload.overview.unwrap();
    assert_eq!(ov_after.sessions.len(), 1);
    assert!(!ov_after.workspaces.iter().any(|w| w.id == "gpu_lab"));
    assert!(client_a.federation_overview().unwrap().peers.is_empty());

    drop(client_a);
    drop(client_b);
    stop_daemon(
        &node_a.config_path,
        &node_a.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_a.join().unwrap();
    handle_b.join().unwrap();
}

#[test]
fn cross_host_dispatch_job_id_dedup_and_remote_proxy_fs_browse() {
    let node_a = UnifiedNode::new("host_a", "127.0.0.1:0", &[], true);
    let node_b = UnifiedNode::new("host_b", "127.0.0.1:0", &[], true);
    node_a.init_git_repo();
    node_b.init_git_repo();

    let (_stop_b, handle_b) = node_b.start_daemon();
    let (listen_b, fp_b) = node_b.tls_info();
    let tok_b = node_b.pair("from-a");
    node_a.write_config(&[("host_b", &listen_b, &fp_b, &tok_b)]);

    // Prepare governance files for an L3 dispatch from A -> B with a WAIT_FILE gate.
    fs::write(
        node_a.domain_dir.join("plan.yaml"),
        "tasks:\n  - id: DEDUP-1\n    title: Cross-host dedup test\n",
    )
    .unwrap();
    let wait_file = node_a.root.join("release_l3.flag");
    let brief_dir = node_a.domain_dir.join("prompts");
    fs::create_dir_all(&brief_dir).unwrap();
    let brief_path = brief_dir.join("DEDUP-1-v1.md");
    fs::write(
        &brief_path,
        format!(
            "## 1. 现状与材料指针\n\nTask DEDUP-1.\n\nWAIT_FILE:{}\n\n## 2. 交付物与可改白名单\n\n- `remote_worktree_marker.txt`\n\n## 3. 唯一验收清单\n\n- A1: Write marker and wait for release flag.\n",
            wait_file.display()
        ),
    )
    .unwrap();

    let host_a = AnulusHost::new(node_a.load_config(), node_a.options()).unwrap();
    wait_until("A sees host_b online", Duration::from_secs(5), || {
        host_a
            .federation_overview()
            .unwrap()
            .peers
            .iter()
            .any(|p| p.peer_id == "host_b" && p.online)
    });

    let l2_sess = host_a
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_creds = node_a.wait_creds(&l2_sess);

    let dispatched = invoke(
        &host_a.bus_address(),
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "DEDUP-1",
            "brief_version": "v1",
            "target_workspace": "repo",
            "execution_cwd": node_a.repo_dir.to_string_lossy(),
            "brief_path": brief_path.to_string_lossy(),
            "target_host": "host_b",
            "auto_verify": false,
            "profile": "general",
        }),
    )
    .unwrap();
    assert_eq!(dispatched["ok"], true, "{dispatched}");
    let job_id = dispatched["job_id"].as_str().unwrap().to_owned();

    // Wait until the remote L3 session is running on B and has written remote_worktree_marker.txt.
    let mut proxy_session_id = String::new();
    wait_until(
        "remote proxy session running with marker",
        Duration::from_secs(10),
        || {
            let ov = host_a.overview_status().unwrap();
            let matching: Vec<_> = ov
                .sessions
                .iter()
                .filter(|s| s.job_id.as_deref() == Some(job_id.as_str()))
                .collect();
            if matching.len() != 1 {
                return false;
            }
            proxy_session_id = matching[0].session_id.clone();
            host_a
                .read_session_file(
                    &proxy_session_id,
                    "remote_worktree_marker.txt",
                    MAX_REMOTE_FILE_BYTES,
                )
                .is_ok_and(|f| f.content.as_deref() == Some("from-remote-worktree\n"))
        },
    );

    // Give PeerFederation time to poll B while the hosted L3 session is active on B.
    thread::sleep(Duration::from_millis(700));

    let ov = host_a.overview_status().unwrap();
    let matching: Vec<_> = ov
        .sessions
        .iter()
        .filter(|s| s.job_id.as_deref() == Some(job_id.as_str()))
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "cross-host L3 job must not be duplicated by PeerFederation: {:?}",
        ov.sessions
    );
    assert_eq!(matching[0].session_id, proxy_session_id);
    assert!(parse_peer_session_id(&proxy_session_id).is_none());

    let fed = host_a.federation_overview().unwrap();
    assert_eq!(
        fed.session_peers.get(&proxy_session_id).map(String::as_str),
        Some("host_b")
    );

    // Local pure overview must exclude the cross-host remote_sessions proxy.
    let local_ov = host_a
        .local_overview_if_changed(None)
        .unwrap()
        .overview
        .unwrap();
    assert!(
        !local_ov
            .sessions
            .iter()
            .any(|s| s.session_id == proxy_session_id)
    );

    // Directory listing on the local remote_sessions proxy reads B's isolated worktree.
    let listing = host_a
        .list_session_dir(&proxy_session_id, ".", MAX_REMOTE_DIR_ENTRIES)
        .unwrap();
    assert_eq!(listing.session_id, proxy_session_id);
    assert!(
        listing
            .entries
            .iter()
            .any(|e| e.name == "remote_worktree_marker.txt" && e.kind == RemoteEntryKind::File)
    );

    // Release WAIT_FILE so the cross-host L3 job completes cleanly.
    fs::write(&wait_file, "go\n").unwrap();
    wait_until("remote L3 job finished", Duration::from_secs(12), || {
        !host_a
            .overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.job_id.as_deref() == Some(job_id.as_str()))
    });

    drop(host_a);
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_b.join().unwrap();
}

#[test]
fn open_session_on_peer_anulus_open_session_and_transparent_routing() {
    let node_a = UnifiedNode::new("host_a", "127.0.0.1:0", &[], false);
    let node_b = UnifiedNode::new("host_b", "127.0.0.1:0", &[], false);
    fs::write(node_b.domain_dir.join("remote_note.txt"), "hello from B\n").unwrap();

    let (_stop_b, handle_b) = node_b.start_daemon();
    let (listen_b, fp_b) = node_b.tls_info();
    let tok_b = node_b.pair("from-a");
    node_a.write_config(&[("host_b", &listen_b, &fp_b, &tok_b)]);

    let host_a = AnulusHost::new(node_a.load_config(), node_a.options()).unwrap();
    wait_until("host_b online", Duration::from_secs(5), || {
        host_a
            .federation_overview()
            .unwrap()
            .peers
            .iter()
            .any(|p| p.peer_id == "host_b" && p.online)
    });

    // 1. open_session_on_peer returns namespaced ID and immediately refreshes overview.
    let peer_sess = host_a
        .open_session_on_peer(
            "host_b",
            SessionRequest::new(Role::L2Interactive, "domain", "general"),
        )
        .unwrap();
    let (parsed_peer, raw_id) = parse_peer_session_id(&peer_sess).expect("namespaced peer ID");
    assert_eq!(parsed_peer, "host_b");
    assert!(!raw_id.is_empty());

    let ov_immediate = host_a.overview_status().unwrap();
    assert!(
        ov_immediate
            .sessions
            .iter()
            .any(|s| s.session_id == peer_sess),
        "open_session_on_peer must immediately refresh peer overview"
    );
    assert_eq!(
        host_a
            .federation_overview()
            .unwrap()
            .session_peers
            .get(&peer_sess)
            .map(String::as_str),
        Some("host_b")
    );

    // Wait until remote protocol session is Ready, then exercise transparent routing!
    wait_until("remote peer session ready", Duration::from_secs(5), || {
        host_a
            .session_protocol(&peer_sess)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    assert!(host_a.session_controls(&peer_sess).is_some());
    assert!(host_a.pending_user_inputs(&peer_sess).unwrap().is_empty());

    let (_, rx) = host_a.subscribe_session_events(&peer_sess).unwrap();
    host_a.submit_turn(&peer_sess, "PING".into()).unwrap();
    let events = drain_until(&rx, "transparent turn finished", |ev| {
        matches!(ev, HostSessionEvent::Agent(AgentEvent::TurnFinished { .. }))
    });
    assert!(!events.is_empty());

    // Transparent remote read-only FS browsing.
    let dir = host_a
        .list_session_dir(&peer_sess, ".", MAX_REMOTE_DIR_ENTRIES)
        .unwrap();
    assert_eq!(dir.session_id, peer_sess);
    assert!(
        dir.entries
            .iter()
            .any(|e| e.name == "remote_note.txt" && e.kind == RemoteEntryKind::File)
    );
    let file = host_a
        .read_session_file(&peer_sess, "remote_note.txt", MAX_REMOTE_FILE_BYTES)
        .unwrap();
    assert_eq!(file.session_id, peer_sess);
    assert_eq!(file.content.as_deref(), Some("hello from B\n"));

    // Kill via transparent routing and confirm it disappears from unified overview.
    drop(rx);
    host_a.kill_session(&peer_sess).unwrap();
    wait_until(
        "killed peer session removed",
        Duration::from_secs(5),
        || {
            !host_a
                .overview_status()
                .unwrap()
                .sessions
                .iter()
                .any(|s| s.session_id == peer_sess)
        },
    );

    // 2. L1 anulus_open_session(target_host="host_b") returns namespaced ID and refreshes overview.
    let l1_sess = host_a
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();
    let l1_creds = node_a.wait_creds(&l1_sess);
    let opened = invoke(
        &host_a.bus_address(),
        l1_creds,
        Tool::AnulusOpenSession,
        json!({
            "target_host": "host_b",
            "target_workspace": "domain",
            "initial_prompt": "PING via unified L1",
            "title": "Unified L1 Handoff",
            "auto_submit": true
        }),
    )
    .unwrap();
    assert_eq!(opened["ok"], true, "{opened}");
    let l1_peer_sess = opened["session_id"].as_str().unwrap().to_owned();
    let l1_raw_sess = opened["raw_session_id"].as_str().unwrap().to_owned();
    assert_eq!(
        parse_peer_session_id(&l1_peer_sess),
        Some(("host_b", l1_raw_sess.as_str()))
    );
    assert!(
        host_a
            .overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.session_id == l1_peer_sess)
    );
    wait_until(
        "L1 opened peer session received turn via A",
        Duration::from_secs(8),
        || {
            host_a
                .subscribe_session_events(&l1_peer_sess)
                .is_some_and(|(evs, _)| {
                    evs.iter().any(|ev| {
                        matches!(
                            ev,
                            HostSessionEvent::TurnSubmitted { text, .. }
                                if text == "PING via unified L1"
                        )
                    })
                })
        },
    );
    host_a.kill_session(&l1_peer_sess).unwrap();

    drop(host_a);
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_b.join().unwrap();
}

#[test]
fn offline_peer_nonblocking_startup_and_auto_recovery() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let fixed_addr = listener.local_addr().unwrap().to_string();
    drop(listener);

    let node_b = UnifiedNode::new("host_b", &fixed_addr, &["offline_ws"], false);
    // Start B briefly to generate its TLS identity and pair token, then stop B so the port is closed.
    let (_stop_b1, handle_b1) = node_b.start_daemon();
    let (listen_b, fp_b) = node_b.tls_info();
    assert_eq!(listen_b, fixed_addr);
    let tok_b = node_b.pair("from-a");
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_b1.join().unwrap();

    let node_a = UnifiedNode::new("host_a", "127.0.0.1:0", &[], false);
    node_a.write_config(&[("delayed", &fixed_addr, &fp_b, &tok_b)]);

    // 1. AnulusHost::new and overview_status must not block on unreachable peer.
    let start_new = Instant::now();
    let host_a = AnulusHost::new(node_a.load_config(), node_a.options()).unwrap();
    let new_elapsed = start_new.elapsed();
    assert!(
        new_elapsed < Duration::from_millis(500),
        "AnulusHost::new blocked on offline peer: {new_elapsed:?}"
    );

    let start_ov = Instant::now();
    let ov_offline = host_a.overview_status().unwrap();
    let ov_elapsed = start_ov.elapsed();
    assert!(
        ov_elapsed < Duration::from_millis(200),
        "overview_status blocked on offline peer: {ov_elapsed:?}"
    );
    assert!(!ov_offline.workspaces.iter().any(|w| w.id == "offline_ws"));

    let fed_offline = host_a.federation_overview().unwrap();
    assert_eq!(fed_offline.peers.len(), 1);
    assert_eq!(fed_offline.peers[0].peer_id, "delayed");
    assert!(!fed_offline.peers[0].online);
    // Wait briefly for the first failed attempt to populate last_error and verify token scrubbing.
    wait_until(
        "offline last_error populated",
        Duration::from_secs(3),
        || {
            host_a
                .federation_overview()
                .unwrap()
                .peers
                .first()
                .and_then(|p| p.last_error.as_ref())
                .is_some()
        },
    );
    let fed_err = host_a.federation_overview().unwrap();
    let last_err = fed_err.peers[0].last_error.as_deref().unwrap();
    assert!(
        !last_err.contains(&tok_b),
        "peer token leaked into last_error: {last_err}"
    );

    let rev_offline = host_a.overview_if_changed(None).unwrap().revision;

    // 2. Start node B daemon and open a session on offline_ws; A should auto-recover to online == true.
    let (_stop_b2, handle_b2) = node_b.start_daemon();
    let client_b = AnulusHost::attach_or_spawn(
        &node_b.config_path,
        &node_b.root,
        node_b.load_config(),
        node_b.options(),
    )
    .unwrap();
    let remote_sess = client_b
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "offline_ws",
            "general",
        ))
        .unwrap();
    let expected_namespaced = format_peer_session_id("delayed", &remote_sess);

    wait_until(
        "delayed peer recovers online",
        Duration::from_secs(10),
        || {
            let fed = host_a.federation_overview().unwrap();
            fed.peers
                .iter()
                .any(|p| p.peer_id == "delayed" && p.online && p.active_sessions == 1)
        },
    );

    let update_online = host_a.overview_if_changed(Some(rev_offline)).unwrap();
    assert!(update_online.revision > rev_offline);
    let ov_online = update_online.overview.unwrap();
    assert!(ov_online.workspaces.iter().any(|w| w.id == "offline_ws"));
    assert!(
        ov_online
            .sessions
            .iter()
            .any(|s| s.session_id == expected_namespaced)
    );
    let fed_online = host_a.federation_overview().unwrap();
    assert_eq!(
        fed_online
            .remote_only_workspaces
            .get("offline_ws")
            .map(String::as_str),
        Some("delayed")
    );
    assert_eq!(fed_online.peers[0].last_error, None);

    drop(client_b);
    let start_drop = Instant::now();
    drop(host_a);
    assert!(
        start_drop.elapsed() < Duration::from_secs(3),
        "AnulusHost::drop took too long"
    );
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_b2.join().unwrap();
}

#[test]
fn remote_pending_dispatches_batches_confirm_and_reject_over_peer_namespace() {
    let node_a = UnifiedNode::new("host_a", "127.0.0.1:0", &[], false);
    let node_b = UnifiedNode::new("host_b", "127.0.0.1:0", &[], true);
    node_b.init_git_repo();

    // Prepare governance files on B for a 2-member batch with confirm_before_dispatch = true.
    fs::write(
        node_b.domain_dir.join("plan.yaml"),
        "tasks:\n  - id: FED-BATCH-1\n    title: Federated batch confirm test\n",
    )
    .unwrap();
    let brief_dir = node_b.domain_dir.join("prompts");
    fs::create_dir_all(&brief_dir).unwrap();
    let wait_file = node_b.root.join("release_batch_l3.flag");
    let brief_path = brief_dir.join("FED-BATCH-1-v1.md");
    fs::write(
        &brief_path,
        format!(
            "## 1. 现状与材料指针\n\nTask FED-BATCH-1.\n\nWAIT_FILE:{}\n\n## 2. 交付物与可改白名单\n\n- `remote_worktree_marker.txt`\n\n## 3. 唯一验收清单\n\n- A1: Wait and deliver.\n",
            wait_file.display()
        ),
    )
    .unwrap();

    let (_stop_b, handle_b) = node_b.start_daemon();
    let (listen_b, fp_b) = node_b.tls_info();
    let tok_b = node_b.pair("from-a");
    node_a.write_config(&[("host_b", &listen_b, &fp_b, &tok_b)]);

    // Enable confirm_before_dispatch on B and open a remote L2 session directly on B.
    let client_b = AnulusHost::attach_or_spawn(
        &node_b.config_path,
        &node_b.root,
        node_b.load_config(),
        node_b.options(),
    )
    .unwrap();
    let mut settings_b = client_b.runtime_settings();
    settings_b.confirm_before_dispatch = true;
    client_b.update_runtime_settings(settings_b, None).unwrap();

    let b_l2_sess = client_b
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let b_l2_creds = node_b.wait_creds(&b_l2_sess);

    // Dispatch two read-only L3 jobs in the same batch on B (both await approval).
    let d1 = invoke(
        &client_b.bus_address(),
        b_l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "FED-BATCH-1",
            "brief_version": "v1",
            "target_workspace": "repo",
            "execution_cwd": node_b.repo_dir.to_string_lossy(),
            "brief_path": brief_path.to_string_lossy(),
            "report_path": node_b.domain_dir.join("reports/FED-BATCH-1-a.md").to_string_lossy(),
            "access_mode": "read_only",
            "batch_id": "batch-fed-1",
            "auto_verify": false,
            "profile": "general",
        }),
    )
    .unwrap();
    assert_eq!(d1["status"], "awaiting_approval", "{d1}");
    let raw_job_1 = d1["job_id"].as_str().unwrap().to_owned();

    let d2 = invoke(
        &client_b.bus_address(),
        b_l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "FED-BATCH-1",
            "brief_version": "v1",
            "target_workspace": "repo",
            "execution_cwd": node_b.repo_dir.to_string_lossy(),
            "brief_path": brief_path.to_string_lossy(),
            "report_path": node_b.domain_dir.join("reports/FED-BATCH-1-b.md").to_string_lossy(),
            "access_mode": "read_only",
            "batch_id": "batch-fed-1",
            "auto_verify": false,
            "profile": "general",
        }),
    )
    .unwrap();
    assert_eq!(d2["status"], "awaiting_approval", "{d2}");
    let raw_job_2 = d2["job_id"].as_str().unwrap().to_owned();

    let expected_job_1 = format_peer_session_id("host_b", &raw_job_1);
    let expected_job_2 = format_peer_session_id("host_b", &raw_job_2);
    let expected_parent = format_peer_session_id("host_b", &b_l2_sess);

    // Host A should aggregate B's pending_dispatches and batches under peer:host_b:... namespace.
    let host_a = AnulusHost::new(node_a.load_config(), node_a.options()).unwrap();
    wait_until(
        "A aggregates B pending_dispatches",
        Duration::from_secs(6),
        || {
            let ov = host_a.overview_status().unwrap();
            ov.pending_dispatches
                .iter()
                .any(|pd| pd.job_id == expected_job_1 && pd.parent_session_id == expected_parent)
                && ov.pending_dispatches.iter().any(|pd| {
                    pd.job_id == expected_job_2 && pd.parent_session_id == expected_parent
                })
        },
    );

    // Approve first pending dispatch through Host A using its namespaced peer ID.
    let approved = host_a.confirm_dispatch(&expected_job_1, true).unwrap();
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(approved["job_id"], expected_job_1);
    let approved_sess = approved["session_id"].as_str().unwrap().to_owned();
    assert!(
        parse_peer_session_id(&approved_sess).is_some_and(|(p, _)| p == "host_b"),
        "confirm_dispatch must return namespaced peer session_id: {approved}"
    );

    // Immediate overview refresh on A should drop job_1 from pending_dispatches, show the running
    // remote member session, and aggregate the remote batch with rewritten parent_session_id.
    let ov_after_approve = host_a.overview_status().unwrap();
    assert!(
        !ov_after_approve
            .pending_dispatches
            .iter()
            .any(|pd| pd.job_id == expected_job_1)
    );
    assert!(
        ov_after_approve
            .sessions
            .iter()
            .any(|s| s.session_id == approved_sess
                && s.parent_session_id.as_deref() == Some(expected_parent.as_str())
                && s.batch_id.as_deref() == Some("batch-fed-1")),
        "expected remote batch member session in A overview: {:?}",
        ov_after_approve.sessions
    );
    assert!(
        ov_after_approve.batches.iter().any(|b| {
            b.batch_id == "batch-fed-1" && b.parent_session_id == expected_parent && b.total == 2
        }),
        "expected remote batch aggregated into A overview: {:?}",
        ov_after_approve.batches
    );

    // Reject second pending dispatch through Host A.
    let rejected = host_a.confirm_dispatch(&expected_job_2, false).unwrap();
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(rejected["job_id"], expected_job_2);
    let ov_after_reject = host_a.overview_status().unwrap();
    assert!(
        !ov_after_reject
            .pending_dispatches
            .iter()
            .any(|pd| pd.job_id == expected_job_2)
    );

    fs::write(&wait_file, "go\n").unwrap();
    drop(host_a);
    drop(client_b);
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_b.join().unwrap();
}

#[test]
fn federated_history_merge_offline_nonblocking_and_peer_resume() {
    // Allocate a closed port for a second offline peer to verify offline peers never block history.
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let offline_addr = closed_listener.local_addr().unwrap().to_string();
    drop(closed_listener);

    let node_a = UnifiedNode::new("host_a", "127.0.0.1:0", &[], false);
    let node_b = UnifiedNode::new("host_b", "127.0.0.1:0", &[], false);

    let (_stop_b, handle_b) = node_b.start_daemon();
    let (listen_b, fp_b) = node_b.tls_info();
    let tok_b = node_b.pair("from-a");
    node_a.write_config(&[
        ("host_b", &listen_b, &fp_b, &tok_b),
        ("offline_peer", &offline_addr, &fp_b, &tok_b),
    ]);

    let host_a = AnulusHost::new(node_a.load_config(), node_a.options()).unwrap();
    wait_until("A sees host_b online", Duration::from_secs(6), || {
        host_a
            .federation_overview()
            .unwrap()
            .peers
            .iter()
            .any(|p| p.peer_id == "host_b" && p.online)
    });

    // Create a local history session on A's "domain".
    let local_sess = host_a
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    wait_until("local session ready", Duration::from_secs(5), || {
        host_a
            .session_protocol(&local_sess)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (_, rx_local) = host_a.subscribe_session_events(&local_sess).unwrap();
    host_a
        .submit_turn(&local_sess, "PING local".into())
        .unwrap();
    drain_until(&rx_local, "local turn finished", |ev| {
        matches!(ev, HostSessionEvent::Agent(AgentEvent::TurnFinished { .. }))
    });
    drop(rx_local);

    // Create and then close a remote history session on B's "domain".
    let peer_sess = host_a
        .open_session_on_peer(
            "host_b",
            SessionRequest::new(Role::L2Interactive, "domain", "general"),
        )
        .unwrap();
    wait_until("remote session ready", Duration::from_secs(5), || {
        host_a
            .session_protocol(&peer_sess)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (_, rx_remote) = host_a.subscribe_session_events(&peer_sess).unwrap();
    host_a
        .submit_turn(&peer_sess, "PING remote".into())
        .unwrap();
    drain_until(&rx_remote, "remote turn finished", |ev| {
        matches!(ev, HostSessionEvent::Agent(AgentEvent::TurnFinished { .. }))
    });
    drop(rx_remote);
    host_a.kill_session(&peer_sess).unwrap();
    wait_until("remote session exited", Duration::from_secs(5), || {
        !host_a
            .overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.session_id == peer_sess)
    });

    // list_session_history merges local + online peer entries without blocking on offline_peer.
    let start_hist = Instant::now();
    let history = host_a.list_session_history(Some("domain")).unwrap();
    let hist_elapsed = start_hist.elapsed();
    assert!(
        hist_elapsed < Duration::from_secs(2),
        "list_session_history blocked on offline peer: {hist_elapsed:?}"
    );
    assert!(
        history.iter().any(|e| e.session_id == local_sess),
        "local session missing from merged history: {history:?}"
    );
    assert!(
        history.iter().any(|e| e.session_id == peer_sess),
        "namespaced remote session missing from merged history: {history:?}"
    );

    // resume_history_session transparently forwards peer:host_b:<raw> and refreshes overview.
    let resumed = host_a
        .resume_history_session(
            &peer_sess,
            SessionRequest::new(Role::L2Interactive, "domain", "general"),
        )
        .unwrap();
    assert_eq!(resumed, peer_sess);
    assert!(
        host_a
            .overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.session_id == resumed),
        "resumed remote history session must appear immediately in unified overview"
    );
    wait_until(
        "resumed remote session ready",
        Duration::from_secs(5),
        || {
            host_a
                .session_protocol(&resumed)
                .is_some_and(|p| p.state == SessionState::Ready)
        },
    );

    drop(host_a);
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_b.join().unwrap();
}

#[test]
fn same_name_different_role_workspace_ownership_and_routing() {
    // Host A has L2 workspace "shared" (no L3 "shared").
    // Host B has L3 workspace "shared" (no L2 "shared").
    let node_a = UnifiedNode::new("host_a", "127.0.0.1:0", &["shared"], false);
    let node_b = UnifiedNode::new("host_b", "127.0.0.1:0", &[], false);
    let b_shared_l3 = node_b.root.join("shared_l3");
    fs::create_dir_all(&b_shared_l3).unwrap();
    let mut cfg_b = fs::read_to_string(&node_b.config_path).unwrap();
    cfg_b.push_str("\n[[level3]]\nid = \"shared\"\npath = \"shared_l3\"\nlevel2 = \"domain\"\n");
    fs::write(&node_b.config_path, cfg_b).unwrap();

    let (_stop_b, handle_b) = node_b.start_daemon();
    let (listen_b, fp_b) = node_b.tls_info();
    let tok_b = node_b.pair("from-a");
    node_a.write_config(&[("host_b", &listen_b, &fp_b, &tok_b)]);

    let host_a = AnulusHost::new(node_a.load_config(), node_a.options()).unwrap();
    wait_until(
        "A sees B's L3 shared workspace",
        Duration::from_secs(6),
        || {
            host_a
                .overview_status()
                .unwrap()
                .workspaces
                .iter()
                .any(|w| w.id == "shared" && w.role == Role::L3)
        },
    );

    let ov = host_a.overview_status().unwrap();
    assert!(
        ov.workspaces
            .iter()
            .any(|w| w.id == "shared" && w.role == Role::L2Interactive)
    );
    assert!(
        ov.workspaces
            .iter()
            .any(|w| w.id == "shared" && w.role == Role::L3)
    );

    let fed = host_a.federation_overview().unwrap();
    assert_eq!(fed.remote_only_peer(Role::L2Interactive, "shared"), None);
    assert_eq!(fed.remote_only_peer(Role::L3, "shared"), Some("host_b"));
    assert_eq!(
        fed.remote_only_workspaces
            .get(&format_role_workspace_key(Role::L3, "shared"))
            .map(String::as_str),
        Some("host_b")
    );
    assert!(
        !fed.remote_only_workspaces.contains_key("shared"),
        "local L2 workspace must not be shadowed as bare remote-only: {:?}",
        fed.remote_only_workspaces
    );
    assert!(
        fed.online_peers_for(Role::L2Interactive, "shared")
            .is_empty()
    );
    assert_eq!(
        fed.online_peers_for(Role::L3, "shared"),
        &["host_b".to_owned()]
    );

    // Opening L2 "shared" routes locally; opening L3 "shared" routes transparently to host_b.
    let local_l2 = host_a
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "shared",
            "general",
        ))
        .unwrap();
    assert!(parse_peer_session_id(&local_l2).is_none());

    let remote_l3 = host_a
        .open_session(SessionRequest::new(Role::L3, "shared", "general"))
        .unwrap();
    assert!(
        parse_peer_session_id(&remote_l3).is_some_and(|(peer, _)| peer == "host_b"),
        "expected remote-only L3 'shared' to route to host_b, got {remote_l3}"
    );

    drop(host_a);
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_b.join().unwrap();
}

#[test]
fn update_settings_tables_hot_reconciles_disk_peers_added_and_removed() {
    let node_a = UnifiedNode::new("host_a", "127.0.0.1:0", &[], false);
    let node_b = UnifiedNode::new("host_b", "127.0.0.1:0", &["hot_ws"], false);

    let (_stop_b, handle_b) = node_b.start_daemon();
    let (listen_b, fp_b) = node_b.tls_info();
    let tok_b = node_b.pair("from-a");

    // Start Host A with zero peers.
    let host_a = AnulusHost::new(node_a.load_config(), node_a.options()).unwrap();
    assert!(host_a.federation_overview().unwrap().peers.is_empty());

    // Add [peers.host_b] on disk, then invoke update_all_settings (three-way merge via
    // update_settings_tables) WITHOUT calling reload_config.
    node_a.write_config(&[("host_b", &listen_b, &fp_b, &tok_b)]);
    host_a
        .update_all_settings(
            host_a.runtime_settings(),
            host_a.configured_workspaces(),
            host_a.configured_engines(),
            &node_a.config_path,
        )
        .unwrap();

    wait_until(
        "update_settings_tables reconciled newly added peer on disk",
        Duration::from_secs(6),
        || {
            host_a
                .federation_overview()
                .unwrap()
                .peers
                .iter()
                .any(|p| p.peer_id == "host_b" && p.online)
        },
    );
    assert!(
        host_a
            .overview_status()
            .unwrap()
            .workspaces
            .iter()
            .any(|w| w.id == "hot_ws")
    );

    // Remove [peers.host_b] on disk, then invoke update_full_settings WITHOUT reload_config.
    node_a.write_config(&[]);
    host_a
        .update_full_settings(
            host_a.runtime_settings(),
            host_a.configured_workspaces(),
            host_a.configured_engines(),
            host_a.configured_profiles(),
            &node_a.config_path,
        )
        .unwrap();

    assert!(host_a.federation_overview().unwrap().peers.is_empty());
    assert!(
        !host_a
            .overview_status()
            .unwrap()
            .workspaces
            .iter()
            .any(|w| w.id == "hot_ws")
    );

    drop(host_a);
    stop_daemon(
        &node_b.config_path,
        &node_b.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    handle_b.join().unwrap();
}
