use anulus_core::{
    AnulusHost, BriefVersion, Config, Event, EventKind, Role,
    bus::{Credentials, invoke},
    daemon::{DaemonServeOptions, pair_client, query_status, serve_daemon, stop_daemon},
    guardrails::Tool,
    ledger::append_event,
    orchestrator::{HostOptions, SessionRequest},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const MOCK_FEDERATION_ENGINE: &str = r##"#!/usr/bin/env python3
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

ENGINE_NAME = sys.argv[1]
MODEL_ID = sys.argv[2]
CRED_DIR = Path(sys.argv[3])
STATE_DIR = Path(sys.argv[4])

env = {}
session = ""
active = None
serial = 0
gap_reported = False
did_commit = False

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
        "modelId": MODEL_ID,
        "usage": {"inputTokens": 12, "outputTokens": 4},
    })
    active = None

def bus_call(tool_name, arguments):
    addr = env["ANULUS_BUS_ADDR"]
    assert addr.startswith("unix://"), addr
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

def log_outcome(text):
    STATE_DIR.mkdir(parents=True, exist_ok=True)
    with (STATE_DIR / "outcomes.jsonl").open("a", encoding="utf-8") as handle:
        handle.write(json.dumps({"session_id": env["ANULUS_SESSION_ID"], "text": text}) + "\n")

def handle_start(text):
    global gap_reported, did_commit
    role = env.get("ANULUS_ROLE", "")
    job_id = env.get("ANULUS_JOB_ID", "")
    if not job_id or role in ("L1", "L2_INTERACTIVE"):
        say("READY")
        finish()
        return

    brief_path = Path(env["ANULUS_BRIEF_PATH"])
    brief_text = brief_path.read_text(encoding="utf-8")
    evidence_dir = Path(env["ANULUS_EVIDENCE_DIR"])
    evidence_dir.mkdir(parents=True, exist_ok=True)

    if role == "VERIFY":
        report_path = Path(env["ANULUS_VERIFY_REPORT_PATH"])
        report_path.parent.mkdir(parents=True, exist_ok=True)
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        marker_exists = Path("feature.txt").exists()
        marker_val = Path("feature.txt").read_text(encoding="utf-8") if marker_exists else ""
        # Write evidence without touching the checked-out worktree.
        (evidence_dir / "verify-check.txt").write_text(
            f"engine={ENGINE_NAME}\nmodel={MODEL_ID}\nhead={head}\nfeature={marker_val!r}\n",
            encoding="utf-8",
        )
        # Ensure L3 report was staged when verifying an L3 job.
        l3_report_env = env.get("ANULUS_REPORT_PATH", "")
        has_l3_report = bool(l3_report_env and Path(l3_report_env).is_file())
        report_path.write_text(
            f"# Verify Report\n\nVerified head={head} engine={ENGINE_NAME} model={MODEL_ID} has_l3_report={has_l3_report} feature={marker_val!r}\n",
            encoding="utf-8",
        )
        res = bus_call("anulus_report_outcome", {
            "job_id": job_id,
            "status": "passed",
            "reason_code": "ok",
            "report_path": str(report_path),
            "artifact_version": head[:7],
            "summary": f"VERIFY passed on {head[:7]} via {ENGINE_NAME}",
        })
        assert res["ok"], res
        say(f"VERIFIED {head}")
        finish()
        return

    if role == "L3":
        if "GAP_FIRST" in brief_text and not gap_reported:
            gap_reported = True
            res = bus_call("anulus_report_outcome", {
                "job_id": job_id,
                "status": "gap_blocked",
                "reason_code": "spec_gap",
                "summary": "Need confirmation before modifying feature.txt",
                "details": {"missing_items": ["feature.txt confirmation"]},
            })
            assert res["ok"], res
            say("GAP_BLOCKED")
            finish()
            return

        if "WAIT_FILE:" in brief_text:
            for line in brief_text.splitlines():
                if line.startswith("WAIT_FILE:"):
                    wait_path = Path(line.split("WAIT_FILE:", 1)[1].strip())
                    while not wait_path.exists():
                        time.sleep(0.02)
                    break

        commit_and_deliver(job_id, evidence_dir)
        return

def commit_and_deliver(job_id, evidence_dir):
    global did_commit
    did_commit = True
    report_path = Path(env["ANULUS_REPORT_PATH"])
    report_path.parent.mkdir(parents=True, exist_ok=True)
    Path("feature.txt").write_text("implemented-on-remote\n", encoding="utf-8")
    subprocess.run(["git", "add", "feature.txt"], check=True)
    subprocess.run([
        "git", "-c", "user.name=Remote Worker", "-c", "user.email=remote@example.invalid",
        "commit", "-qm", "Implement feature on remote host",
    ], check=True)
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    (evidence_dir / "l3-evidence.txt").write_text(f"commit={head}\n", encoding="utf-8")
    report_path.write_text(
        f"# L3 Delivery Report\n\nCommitted {head} via {ENGINE_NAME} ({MODEL_ID}).\n",
        encoding="utf-8",
    )
    res = bus_call("anulus_report_outcome", {
        "job_id": job_id,
        "status": "delivered",
        "reason_code": "ok",
        "report_path": str(report_path),
        "artifact_version": head[:7],
        "summary": f"Delivered {head[:7]} via {ENGINE_NAME}",
    })
    assert res["ok"], res
    say(f"DELIVERED {head}")
    finish()

for raw in sys.stdin:
    frame = json.loads(raw)
    method = frame.get("method")
    params = frame.get("params", {})
    if method == "initialize":
        reply(frame, {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}},
        })
    elif method == "session/new":
        mount = params["mcpServers"][0]
        env = {entry["name"]: entry["value"] for entry in mount["env"]}
        session = "mock-" + env["ANULUS_SESSION_ID"]
        dump_creds()
        reply(frame, {"sessionId": session, "models": {"currentModelId": MODEL_ID}})
    elif method == "session/prompt":
        active = frame
        serial += 1
        text = params["prompt"][0]["text"]
        if text.startswith("[ANULUS OUTCOME]") or text.startswith("[ANULUS BATCH OUTCOME]"):
            log_outcome(text)
            say("OUTCOME_LOGGED")
            finish()
        elif text.startswith("[ANULUS CLARIFICATION]"):
            evidence_dir = Path(env["ANULUS_EVIDENCE_DIR"])
            evidence_dir.mkdir(parents=True, exist_ok=True)
            commit_and_deliver(env["ANULUS_JOB_ID"], evidence_dir)
        elif text.startswith("[ANULUS START]"):
            handle_start(text)
        else:
            say("ECHO " + text)
            finish()
    elif method == "session/cancel":
        if active is not None:
            finish()
    elif method == "session/close":
        reply(frame, {})
"##;

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()
        .expect("invoke git");
    assert!(
        output.status.success(),
        "git {:?} failed in {}: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_repo(dir: &Path) -> String {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("README.md"), "base readme\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(
        dir,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Base commit",
        ],
    );
    git(dir, &["rev-parse", "HEAD"])
}

fn clone_repo(src: &Path, dst: &Path) {
    let out = Command::new("git")
        .args(["clone", "--quiet"])
        .arg(src)
        .arg(dst)
        .output()
        .expect("git clone");
    assert!(
        out.status.success(),
        "git clone failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write_brief(path: &Path, task_id: &str, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let content = format!(
        "## 1. 现状与材料指针\n\nTask {task_id}.\n\n## 2. 交付物与可改白名单\n\n- `feature.txt`\n\n## 3. 唯一验收清单\n\n- A1: {body}\n"
    );
    fs::write(path, content).unwrap();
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

struct NodeFixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    skills_dir: PathBuf,
    domain_dir: PathBuf,
    repo_dir: PathBuf,
    cred_dir: PathBuf,
    state_dir: PathBuf,
}

impl NodeFixture {
    fn new(host_id: &str, repo_id: &str, repo_subdir: &str, tls_enabled: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let l1_dir = root.join("l1");
        let domain_dir = root.join("domain");
        let repo_dir = root.join(repo_subdir);
        let data_dir = root.join("data");
        let skills_dir = root.join("skills");
        let cred_dir = root.join("creds");
        let state_dir = root.join("state");
        for dir in [
            &l1_dir,
            &domain_dir,
            &repo_dir,
            &data_dir,
            &skills_dir,
            &cred_dir,
            &state_dir,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let mock = root.join("mock_fed_engine.py");
        fs::write(&mock, MOCK_FEDERATION_ENGINE).unwrap();
        fs::set_permissions(&mock, fs::Permissions::from_mode(0o755)).unwrap();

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
id = "{repo_id}"
path = "{repo_subdir}"
level2 = "domain"

[engines.engine_a]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "engine_a", "alpha-1", {cred_dir:?}, {state_dir:?}]
default_family = "alpha"
enforce_landlock = false

[engines.engine_b]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "engine_b", "beta-1", {cred_dir:?}, {state_dir:?}]
default_family = "beta"
enforce_landlock = false

[profiles]
general = [{{ engine = "engine_a", model = "alpha-1", model_family = "alpha" }}]
verify = [{{ engine = "engine_a", model = "alpha-1", model_family = "alpha" }}, {{ engine = "engine_b", model = "beta-1", model_family = "beta" }}]

[host]
shared_daemon = true
idle_timeout_sec = 60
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
            repo_dir,
            cred_dir,
            state_dir,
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
                    idle_timeout: Duration::from_secs(120),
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

    fn add_tls_peer(&self, peer_id: &str, address: &str, cert_sha256: &str, token: &str) {
        let token_dir = self.data_dir.join("daemon/peer-tokens");
        fs::create_dir_all(&token_dir).unwrap();
        let token_path = token_dir.join(format!("{peer_id}.token"));
        fs::write(&token_path, token).unwrap();
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
        let extra = format!(
            "\n[peers.{peer_id}]\ntransport = \"tls\"\naddress = \"{address}\"\ncert_sha256 = \"{cert_sha256}\"\ntoken_file = \"daemon/peer-tokens/{peer_id}.token\"\n"
        );
        let current = fs::read_to_string(&self.config_path).unwrap();
        fs::write(&self.config_path, format!("{current}{extra}")).unwrap();
    }

    fn wait_creds(&self, session_id: &str) -> Credentials {
        let path = self.cred_dir.join(format!("{session_id}.cred"));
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

    fn read_outcomes(&self) -> Vec<String> {
        let path = self.state_dir.join("outcomes.jsonl");
        let Ok(raw) = fs::read_to_string(path) else {
            return Vec::new();
        };
        raw.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|val| val["text"].as_str().map(str::to_owned))
            .collect()
    }
}

fn assert_target_cleaned(target: &NodeFixture) {
    wait_until(
        "target temp worktree and refs cleaned",
        Duration::from_secs(10),
        || {
            let wt_list = git(&target.repo_dir, &["worktree", "list", "--porcelain"]);
            let wt_count = wt_list
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count();
            let incoming = git(&target.repo_dir, &["for-each-ref", "refs/anulus/incoming"]);
            let remote_branches = git(&target.repo_dir, &["for-each-ref", "refs/heads/remote"]);
            let jobs_dir = target.data_dir.join("daemon/remote-jobs");
            let job_entries = fs::read_dir(&jobs_dir)
                .map(|iter| iter.flatten().count())
                .unwrap_or(0);
            wt_count == 1 && incoming.is_empty() && remote_branches.is_empty() && job_entries == 0
        },
    );
}

fn pair_origin_to_target(
    origin: &NodeFixture,
    target: &NodeFixture,
    peer_id: &str,
) -> (String, String, String) {
    let status = query_status(&target.config_path, &target.data_dir).unwrap();
    let listen = status.tls_listen_addr.unwrap();
    let fp = status.tls_cert_sha256.unwrap();
    let bundle = pair_client(
        &target.config_path,
        &target.load_config(),
        &target.data_dir,
        "target",
        "origin-peer",
    )
    .unwrap();
    origin.add_tls_peer(peer_id, &listen, &fp, &bundle.token);
    (listen, fp, bundle.token)
}

#[test]
fn cross_host_read_only_verify_syncs_bundle_returns_report_and_cleans_up() {
    let target = NodeFixture::new("target-nixos", "repo", "nixos-checkout", true);
    let origin = NodeFixture::new("origin-macos", "repo", "macos-checkout", false);
    init_repo(&target.repo_dir);
    clone_repo(&target.repo_dir, &origin.repo_dir);
    // Add a new local commit on origin that target does not yet have.
    fs::write(origin.repo_dir.join("feature.txt"), "origin-only-change\n").unwrap();
    git(&origin.repo_dir, &["add", "feature.txt"]);
    git(
        &origin.repo_dir,
        &[
            "-c",
            "user.name=Origin",
            "-c",
            "user.email=origin@example.invalid",
            "commit",
            "-qm",
            "Add origin feature",
        ],
    );
    let origin_head = git(&origin.repo_dir, &["rev-parse", "HEAD"]);
    assert_ne!(origin_head, git(&target.repo_dir, &["rev-parse", "HEAD"]));

    let (_stop_target, target_handle) = target.start_daemon();
    pair_origin_to_target(&origin, &target, "peer-nixos");

    let origin_host = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let bus_addr = origin_host.bus_address();
    let l2 = origin_host
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_creds = origin.wait_creds(&l2);

    let brief = origin.domain_dir.join("prompts/FED-VER-01-v1.md");
    write_brief(
        &brief,
        "FED-VER-01",
        "Verify feature.txt exists on remote detached worktree",
    );
    let l3_report_path = origin.domain_dir.join("reports/FED-VER-01-v1.md");
    fs::create_dir_all(l3_report_path.parent().unwrap()).unwrap();
    fs::write(
        &l3_report_path,
        "# Prior L3 Report\n\nOrigin local commit ready.\n",
    )
    .unwrap();
    let ledger_path = origin.domain_dir.join("runs/origin-macos.jsonl");
    let mut disp_evt = Event::new(
        "origin-macos".into(),
        "FED-VER-01".into(),
        Role::L3,
        EventKind::Dispatched,
    )
    .unwrap();
    disp_evt.job_id = Some("job_prior_fed_ver_l3".into());
    disp_evt.brief_version = Some(BriefVersion::FIRST);
    disp_evt.report_path = Some(PathBuf::from("reports/FED-VER-01-v1.md"));
    disp_evt.engine = Some("engine_a".into());
    disp_evt.model_family = Some("alpha".into());
    let mut del_evt = Event::new(
        "origin-macos".into(),
        "FED-VER-01".into(),
        Role::L3,
        EventKind::Delivered,
    )
    .unwrap();
    del_evt.job_id = Some("job_prior_fed_ver_l3".into());
    del_evt.brief_version = Some(BriefVersion::FIRST);
    del_evt.report_path = Some(PathBuf::from("reports/FED-VER-01-v1.md"));
    del_evt.engine = Some("engine_a".into());
    del_evt.model_family = Some("alpha".into());
    append_event(&ledger_path, &disp_evt).unwrap();
    append_event(&ledger_path, &del_evt).unwrap();
    let dispatched = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "VERIFY",
            "task_id": "FED-VER-01",
            "brief_version": "v1",
            "brief_path": "prompts/FED-VER-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "profile": "verify",
            "parent_job_id": "job_prior_fed_ver_l3",
        }),
    )
    .unwrap();
    assert_eq!(dispatched["ok"], true, "{dispatched}");
    assert_eq!(dispatched["target_host"], "peer-nixos");

    wait_until(
        "origin L2 received verify passed outcome",
        Duration::from_secs(20),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("status=passed") && msg.contains("FED-VER-01"))
        },
    );

    let verify_report = origin.domain_dir.join("reports/FED-VER-01-v1-verify.md");
    let report_body = fs::read_to_string(&verify_report).unwrap();
    assert!(
        report_body.contains(&origin_head),
        "unexpected verify report: {report_body}"
    );
    assert!(
        report_body.contains("origin-only-change"),
        "unexpected verify report: {report_body}"
    );
    assert!(
        report_body.contains("engine=engine_b"),
        "expected heterogeneous engine_b: {report_body}"
    );
    assert!(
        report_body.contains("has_l3_report=True"),
        "expected staged l3 report: {report_body}"
    );

    let evidence_file = origin
        .domain_dir
        .join("evidence/FED-VER-01-v1/verify-check.txt");
    let evidence_body = fs::read_to_string(&evidence_file).unwrap();
    assert!(
        evidence_body.contains(&origin_head),
        "unexpected evidence: {evidence_body}"
    );

    assert_target_cleaned(&target);

    drop(origin_host);
    stop_daemon(
        &target.config_path,
        &target.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    target_handle.join().unwrap();
}

#[test]
fn cross_host_write_l3_auto_verifies_on_same_peer_and_imports_remote_branch() {
    let target = NodeFixture::new("target-nixos", "repo", "nixos-checkout", true);
    let origin = NodeFixture::new("origin-macos", "repo", "macos-checkout", false);
    let base_commit = init_repo(&target.repo_dir);
    clone_repo(&target.repo_dir, &origin.repo_dir);

    let (_stop_target, target_handle) = target.start_daemon();
    pair_origin_to_target(&origin, &target, "peer-nixos");

    let origin_host = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let bus_addr = origin_host.bus_address();
    let l2 = origin_host
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_creds = origin.wait_creds(&l2);

    let brief = origin.domain_dir.join("prompts/FED-L3-01-v1.md");
    write_brief(
        &brief,
        "FED-L3-01",
        "Create feature.txt and commit on remote host",
    );
    let dispatched = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "FED-L3-01",
            "brief_version": "v1",
            "brief_path": "prompts/FED-L3-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": true,
            "profile": "general",
            "verify_profile": "verify",
        }),
    )
    .unwrap();
    assert_eq!(dispatched["ok"], true, "{dispatched}");

    wait_until(
        "origin L2 received final auto_verify passed outcome",
        Duration::from_secs(25),
        || {
            origin.read_outcomes().iter().any(|msg| {
                msg.contains("role=VERIFY")
                    && msg.contains("status=passed")
                    && msg.contains("FED-L3-01")
            })
        },
    );

    // Origin main must remain untouched at base_commit.
    assert_eq!(git(&origin.repo_dir, &["rev-parse", "main"]), base_commit);
    assert!(!origin.repo_dir.join("feature.txt").exists());

    // Local flowback branch refs/heads/remote/FED-L3-01-v1 must exist with the committed file.
    let imported_sha = git(
        &origin.repo_dir,
        &["rev-parse", "--verify", "refs/heads/remote/FED-L3-01-v1"],
    );
    assert_ne!(imported_sha, base_commit);
    let file_content = git(
        &origin.repo_dir,
        &["show", "refs/heads/remote/FED-L3-01-v1:feature.txt"],
    );
    assert_eq!(file_content, "implemented-on-remote");

    let l3_report = fs::read_to_string(origin.domain_dir.join("reports/FED-L3-01-v1.md")).unwrap();
    assert!(
        l3_report.contains(&imported_sha),
        "unexpected l3 report: {l3_report}"
    );
    let verify_report =
        fs::read_to_string(origin.domain_dir.join("reports/FED-L3-01-v1-verify.md")).unwrap();
    assert!(
        verify_report.contains(&imported_sha),
        "unexpected verify report: {verify_report}"
    );
    // Target VERIFY must have selected heterogeneous engine_b / beta-1 (different from L3 engine_a / alpha-1).
    assert!(
        verify_report.contains("engine=engine_b"),
        "expected heterogeneous engine_b: {verify_report}"
    );
    assert!(
        verify_report.contains("has_l3_report=True"),
        "expected staged l3 report: {verify_report}"
    );

    let l3_evidence = fs::read_to_string(
        origin
            .domain_dir
            .join("evidence/FED-L3-01-v1/l3-evidence.txt"),
    )
    .unwrap();
    assert!(l3_evidence.contains(&imported_sha));

    assert_target_cleaned(&target);

    drop(origin_host);
    stop_daemon(
        &target.config_path,
        &target.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    target_handle.join().unwrap();
}

struct TcpProxy {
    local_addr: String,
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl TcpProxy {
    fn start(target_addr: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let local_addr = listener.local_addr().unwrap().to_string();
        listener.set_nonblocking(true).unwrap();
        let active = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let active_flag = active.clone();
        let stop_flag = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((client, _)) => {
                        if !active_flag.load(Ordering::Acquire) {
                            let _ = client.shutdown(Shutdown::Both);
                            continue;
                        }
                        let target_addr = target_addr.clone();
                        thread::spawn(move || {
                            let Ok(upstream) = TcpStream::connect(&target_addr) else {
                                let _ = client.shutdown(Shutdown::Both);
                                return;
                            };
                            let _ = client.set_nonblocking(false);
                            let _ = upstream.set_nonblocking(false);
                            let _ = client.set_nodelay(true);
                            let _ = upstream.set_nodelay(true);
                            let Ok(mut c_read) = client.try_clone() else {
                                return;
                            };
                            let Ok(mut u_write) = upstream.try_clone() else {
                                return;
                            };
                            let Ok(mut u_read) = upstream.try_clone() else {
                                return;
                            };
                            let mut c_write = client;
                            let t1 = thread::spawn(move || {
                                let mut buf = [0u8; 8192];
                                while let Ok(n) = c_read.read(&mut buf) {
                                    if n == 0 || u_write.write_all(&buf[..n]).is_err() {
                                        break;
                                    }
                                }
                                let _ = u_write.shutdown(Shutdown::Write);
                            });
                            let mut buf = [0u8; 8192];
                            while let Ok(n) = u_read.read(&mut buf) {
                                if n == 0 || c_write.write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                            let _ = c_write.shutdown(Shutdown::Write);
                            let _ = t1.join();
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            local_addr,
            active,
            stop,
            handle: Some(handle),
        }
    }

    fn set_active(&self, online: bool) {
        self.active.store(online, Ordering::Release);
    }
}

impl Drop for TcpProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn cross_host_gap_blocked_reply_resume_and_disconnect_recovery() {
    let target = NodeFixture::new("target-nixos", "repo", "nixos-checkout", true);
    let origin = NodeFixture::new("origin-macos", "repo", "macos-checkout", false);
    let base_commit = init_repo(&target.repo_dir);
    clone_repo(&target.repo_dir, &origin.repo_dir);

    let (_stop_target, target_handle) = target.start_daemon();
    let status = query_status(&target.config_path, &target.data_dir).unwrap();
    let target_listen = status.tls_listen_addr.unwrap();
    let fp = status.tls_cert_sha256.unwrap();
    let bundle = pair_client(
        &target.config_path,
        &target.load_config(),
        &target.data_dir,
        "target",
        "origin-peer",
    )
    .unwrap();
    let proxy = TcpProxy::start(target_listen);
    origin.add_tls_peer("peer-nixos", &proxy.local_addr, &fp, &bundle.token);

    let origin_host = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let bus_addr = origin_host.bus_address();
    let l2 = origin_host
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_creds = origin.wait_creds(&l2);

    // Part A: gap_blocked -> anulus_reply(resume) -> delivered with remote branch flowback.
    let gap_brief = origin.domain_dir.join("prompts/FED-GAP-01-v1.md");
    write_brief(
        &gap_brief,
        "FED-GAP-01",
        "GAP_FIRST wait for L2 reply then commit feature.txt",
    );
    let gap_dispatch = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "FED-GAP-01",
            "brief_version": "v1",
            "brief_path": "prompts/FED-GAP-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(gap_dispatch["ok"], true, "{gap_dispatch}");
    let gap_job_id = gap_dispatch["job_id"].as_str().unwrap().to_owned();

    wait_until(
        "origin L2 received gap_blocked",
        Duration::from_secs(15),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("FED-GAP-01") && msg.contains("status=gap_blocked"))
        },
    );

    let resumed = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusReply,
        json!({
            "job_id": gap_job_id,
            "action": "resume",
            "message": "Approved to write feature.txt",
            "whitelist_additions": ["feature.txt"],
        }),
    )
    .unwrap();
    assert_eq!(resumed["ok"], true, "{resumed}");
    assert_eq!(resumed["status"], "running");

    wait_until(
        "origin L2 received resumed delivered",
        Duration::from_secs(20),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("FED-GAP-01") && msg.contains("status=delivered"))
        },
    );
    let gap_sha = git(
        &origin.repo_dir,
        &["rev-parse", "--verify", "refs/heads/remote/FED-GAP-01-v1"],
    );
    assert_ne!(gap_sha, base_commit);
    assert_eq!(git(&origin.repo_dir, &["rev-parse", "main"]), base_commit);
    assert_target_cleaned(&target);

    // Part B: transient link drop mid-flight; target finishes and persists state, origin reconnects and retrieves result.
    let gate_file = target.root.join("release-disconnect-job");
    let drop_brief = origin.domain_dir.join("prompts/FED-NET-01-v1.md");
    write_brief(
        &drop_brief,
        "FED-NET-01",
        &format!(
            "WAIT_FILE:{}\nCommit feature.txt after release",
            gate_file.display()
        ),
    );
    let drop_dispatch = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "FED-NET-01",
            "brief_version": "v1",
            "brief_path": "prompts/FED-NET-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(drop_dispatch["ok"], true, "{drop_dispatch}");
    let drop_job_id = drop_dispatch["job_id"].as_str().unwrap().to_owned();

    // Wait until target has created the remote job directory and started execution.
    let target_job_state = target
        .data_dir
        .join("daemon/remote-jobs")
        .join(&drop_job_id)
        .join("state.json");
    wait_until("target job started", Duration::from_secs(10), || {
        target_job_state.exists()
    });

    // Simulate network outage while target completes and persists final state + result bundle.
    proxy.set_active(false);
    fs::write(&gate_file, "go\n").unwrap();
    wait_until(
        "target persisted complete state while offline",
        Duration::from_secs(15),
        || {
            fs::read_to_string(&target_job_state)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .is_some_and(|val| val["phase"] == "complete")
        },
    );

    // Restore connectivity; origin must reconnect, pull result + bundle, and deliver outcome.
    proxy.set_active(true);
    wait_until(
        "origin L2 received outcome after reconnect",
        Duration::from_secs(20),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("FED-NET-01") && msg.contains("status=delivered"))
        },
    );
    let net_sha = git(
        &origin.repo_dir,
        &["rev-parse", "--verify", "refs/heads/remote/FED-NET-01-v1"],
    );
    assert_ne!(net_sha, base_commit);
    assert_eq!(git(&origin.repo_dir, &["rev-parse", "main"]), base_commit);
    assert_target_cleaned(&target);

    drop(origin_host);
    stop_daemon(
        &target.config_path,
        &target.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    target_handle.join().unwrap();
}

#[test]
fn cross_host_guardrails_and_available_peers_discovery() {
    let target = NodeFixture::new("target-nixos", "other-repo", "nixos-checkout", true);
    let origin = NodeFixture::new("origin-macos", "repo", "macos-checkout", false);
    init_repo(&target.repo_dir);
    init_repo(&origin.repo_dir);

    let (_stop_target, target_handle) = target.start_daemon();
    pair_origin_to_target(&origin, &target, "peer-nixos");
    // Also add an offline peer pointing at an unused localhost port.
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_addr = closed_listener.local_addr().unwrap().to_string();
    drop(closed_listener);
    origin.add_tls_peer(
        "peer-offline",
        &closed_addr,
        &"a".repeat(64),
        &"b".repeat(64),
    );

    let origin_host = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let bus_addr = origin_host.bus_address();
    let l1 = origin_host
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();
    let l1_creds = origin.wait_creds(&l1);
    let l2 = origin_host
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_creds = origin.wait_creds(&l2);
    let leaf = origin_host
        .open_session(SessionRequest::new(Role::L3, "repo", "general"))
        .unwrap();
    let leaf_creds = origin.wait_creds(&leaf);

    // Non-leaf anulus_status returns available_peers without blocking on offline peer.
    let started = Instant::now();
    let status = invoke(
        &bus_addr,
        l1_creds,
        Tool::AnulusStatus,
        json!({"events_limit": 0}),
    )
    .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "status blocked too long: {:?}",
        started.elapsed()
    );
    let peers = status["available_peers"].as_array().unwrap();
    assert_eq!(peers.len(), 2, "{peers:?}");
    let online_peer = peers.iter().find(|p| p["peer_id"] == "peer-nixos").unwrap();
    assert_eq!(online_peer["online"], true);
    assert_eq!(online_peer["host_id"], "target-nixos");
    assert_eq!(online_peer["transport"], "tls");
    assert!(
        online_peer["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == "federated_dispatch_verify")
    );
    assert!(
        online_peer["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == "federated_dispatch_l3")
    );
    assert_eq!(online_peer["repos"], json!(["other-repo"]));
    let offline_peer = peers
        .iter()
        .find(|p| p["peer_id"] == "peer-offline")
        .unwrap();
    assert_eq!(offline_peer["online"], false);
    assert!(
        offline_peer["error"]
            .as_str()
            .is_some_and(|e| !e.is_empty())
    );

    // Leaf role omits available_peers.
    let leaf_status = invoke(
        &bus_addr,
        leaf_creds,
        Tool::AnulusStatus,
        json!({"events_limit": 0}),
    )
    .unwrap();
    assert!(leaf_status.get("available_peers").is_none());

    // 1. Unknown target_host fails cleanly with zero locks.
    let brief = origin.domain_dir.join("prompts/FED-GRD-01-v1.md");
    write_brief(&brief, "FED-GRD-01", "Guardrail check");
    let unknown = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "FED-GRD-01",
            "brief_version": "v1",
            "brief_path": "prompts/FED-GRD-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "no-such-peer",
            "access_mode": "write",
        }),
    )
    .unwrap();
    assert_eq!(unknown["ok"], false, "{unknown}");
    assert!(origin_host.overview_status().unwrap().locks.is_empty());

    // 2. Missing repo_id on target fails cleanly with zero locks.
    let missing_repo = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "FED-GRD-01",
            "brief_version": "v1",
            "brief_path": "prompts/FED-GRD-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
        }),
    )
    .unwrap();
    assert_eq!(missing_repo["ok"], false, "{missing_repo}");
    assert!(
        missing_repo["message"]
            .as_str()
            .unwrap_or_default()
            .contains("not configured"),
        "{missing_repo}"
    );
    assert!(origin_host.overview_status().unwrap().locks.is_empty());

    // 3. Dirty local worktree returns ERR_DIRTY_WORKTREE immediately with zero locks.
    fs::write(origin.repo_dir.join("dirty.txt"), "uncommitted\n").unwrap();
    let dirty = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "FED-GRD-01",
            "brief_version": "v1",
            "brief_path": "prompts/FED-GRD-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
        }),
    )
    .unwrap();
    assert_eq!(dirty["ok"], false, "{dirty}");
    assert_eq!(dirty["error_code"], "ERR_DIRTY_WORKTREE", "{dirty}");
    assert!(origin_host.overview_status().unwrap().locks.is_empty());

    drop(origin_host);
    stop_daemon(
        &target.config_path,
        &target.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    target_handle.join().unwrap();
}
