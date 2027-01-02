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

    if role == "L2_HANDOFF":
        handoff_path = Path(env["ANULUS_HANDOFF_PATH"])
        handoff_text = handoff_path.read_text(encoding="utf-8")
        target_cwd = ""
        target_host = ""
        brief_rel = ""
        wait_file = ""
        abort_file = ""
        for line in handoff_text.splitlines():
            if line.startswith("DISPATCH_CWD:"):
                target_cwd = line.split("DISPATCH_CWD:", 1)[1].strip()
            elif line.startswith("DISPATCH_HOST:"):
                target_host = line.split("DISPATCH_HOST:", 1)[1].strip()
            elif line.startswith("DISPATCH_BRIEF:"):
                brief_rel = line.split("DISPATCH_BRIEF:", 1)[1].strip()
            elif line.startswith("ABORT_AFTER_FILE:"):
                abort_file = line.split("ABORT_AFTER_FILE:", 1)[1].strip()
            elif line.startswith("CHILD_STARTED_FILE:"):
                wait_file = line.split("CHILD_STARTED_FILE:", 1)[1].strip()
        disp = bus_call("anulus_dispatch", {
            "role": "L3",
            "task_id": "HO-REM-01",
            "brief_version": "v1",
            "brief_path": brief_rel,
            "execution_cwd": target_cwd,
            "target_host": target_host,
            "access_mode": "write",
            "auto_verify": True,
            "profile": "general",
            "verify_profile": "verify",
        })
        assert disp["ok"], disp
        if wait_file:
            Path(wait_file).write_text(json.dumps(disp), encoding="utf-8")
        if abort_file:
            p = Path(abort_file)
            while not p.exists():
                time.sleep(0.02)
        res = bus_call("anulus_report_outcome", {
            "job_id": job_id,
            "status": "escalated",
            "reason_code": "human_gate",
            "summary": "Handoff escalated with active remote child",
        })
        assert res["ok"], res
        say("HANDOFF_ESCALATED")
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

        if "EMIT_BURST_EVENTS" in brief_text:
            for i in range(600):
                say(f"EV_{i} ")
            say("TAIL_SENTINEL")

        if "WAIT_FILE:" in brief_text:
            for line in brief_text.splitlines():
                if line.startswith("WAIT_FILE:"):
                    wait_path = Path(line.split("WAIT_FILE:", 1)[1].strip())
                    while not wait_path.exists():
                        time.sleep(0.02)
                    break

        if "UNCOMMITTED_DIRTY" in brief_text:
            report_path = Path(env["ANULUS_REPORT_PATH"])
            report_path.parent.mkdir(parents=True, exist_ok=True)
            Path("feature.txt").write_text("unsaved-dirty-work\n", encoding="utf-8")
            report_path.write_text("# Dirty Report\n\nForgot to git commit.\n", encoding="utf-8")
            res = bus_call("anulus_report_outcome", {
                "job_id": job_id,
                "status": "delivered",
                "reason_code": "ok",
                "report_path": str(report_path),
                "artifact_version": "dirty01",
                "summary": "Attempted delivery with dirty tree",
            })
            say(f"DIRTY_OUTCOME_OK={res.get('ok')}")
            finish()
            return

        if "POST_OUTCOME_DIRTY" in brief_text:
            commit_and_deliver(job_id, evidence_dir, post_dirty=True)
            return

        if "OVERSIZE_BUNDLE" in brief_text:
            report_path = Path(env["ANULUS_REPORT_PATH"])
            report_path.parent.mkdir(parents=True, exist_ok=True)
            Path("big_blob.bin").write_bytes(os.urandom(65 * 1024 * 1024))
            subprocess.run(["git", "add", "big_blob.bin"], check=True)
            subprocess.run([
                "git", "-c", "user.name=Remote Worker", "-c", "user.email=remote@example.invalid",
                "commit", "-qm", "Commit oversized blob",
            ], check=True)
            head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
            report_path.write_text(f"# Oversize Bundle Report\n\nHead {head}\n", encoding="utf-8")
            res = bus_call("anulus_report_outcome", {
                "job_id": job_id,
                "status": "delivered",
                "reason_code": "ok",
                "report_path": str(report_path),
                "artifact_version": head[:7],
                "summary": f"Delivered {head[:7]} with huge blob",
            })
            assert res["ok"], res
            say(f"OVERSIZE_DELIVERED {head}")
            finish()
            return

        if "OVERSIZE_REPORT_4M" in brief_text:
            report_path = Path(env["ANULUS_REPORT_PATH"])
            report_path.parent.mkdir(parents=True, exist_ok=True)
            Path("feature.txt").write_text("implemented-with-4m-report\n", encoding="utf-8")
            subprocess.run(["git", "add", "feature.txt"], check=True)
            subprocess.run([
                "git", "-c", "user.name=Remote Worker", "-c", "user.email=remote@example.invalid",
                "commit", "-qm", "Commit feature with 4MiB report",
            ], check=True)
            head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
            # Exactly 4 MiB without light header: prepending light header pushes it over 4 MiB.
            report_path.write_text("r" * (4 * 1024 * 1024), encoding="utf-8")
            res = bus_call("anulus_report_outcome", {
                "job_id": job_id,
                "status": "delivered",
                "reason_code": "ok",
                "report_path": str(report_path),
                "artifact_version": head[:7],
                "summary": f"Delivered {head[:7]} with 4MiB report",
            })
            say(f"REPORT_4M_OK={res.get('ok')}")
            finish()
            return

        commit_and_deliver(job_id, evidence_dir)
        return

def commit_and_deliver(job_id, evidence_dir, post_dirty=False):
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
    if post_dirty:
        Path("post_outcome_untracked.txt").write_text("dirty-after-outcome\n", encoding="utf-8")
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

#[test]
fn two_phase_sealing_preserves_artifacts_on_dirty_worktree_oversize_and_branch_conflict() {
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

    // 1. Uncommitted dirty file before anulus_report_outcome -> rejected & paused in gap_blocked,
    // never falsely Delivered/ok, target worktree & feature.txt preserved!
    let dirty_brief = origin.domain_dir.join("prompts/SEAL-DIRTY-01-v1.md");
    write_brief(&dirty_brief, "SEAL-DIRTY-01", "UNCOMMITTED_DIRTY");
    let dirty_disp = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "SEAL-DIRTY-01",
            "brief_version": "v1",
            "brief_path": "prompts/SEAL-DIRTY-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(dirty_disp["ok"], true, "{dirty_disp}");
    let dirty_job_id = dirty_disp["job_id"].as_str().unwrap().to_owned();
    wait_until(
        "dirty job blocked without false delivered",
        Duration::from_secs(15),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("SEAL-DIRTY-01") && !msg.contains("status=delivered"))
        },
    );
    assert!(
        !origin
            .read_outcomes()
            .iter()
            .any(|msg| msg.contains("SEAL-DIRTY-01") && msg.contains("status=delivered")),
        "uncommitted dirty worktree must never report delivered/ok"
    );
    let dirty_wt_file = target
        .data_dir
        .join("daemon/remote-jobs")
        .join(&dirty_job_id)
        .join("worktree/feature.txt");
    assert!(
        dirty_wt_file.is_file(),
        "unsaved feature.txt must be preserved on target worktree"
    );
    let aborted = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusReply,
        json!({
            "job_id": dirty_job_id,
            "action": "abort",
            "message": "Aborted after inspecting preserved dirty worktree",
        }),
    )
    .unwrap();
    assert_eq!(aborted["ok"], true, "{aborted}");
    wait_until("dirty job lock released", Duration::from_secs(10), || {
        origin_host.overview_status().unwrap().locks.is_empty()
    });

    // 2. Dirty file introduced after anulus_report_outcome (before turn finish) -> off-lock seal
    // downgrades to Failed, forbids cleanup ACK, and preserves target worktree + dirty file!
    let post_dirty_brief = origin.domain_dir.join("prompts/SEAL-PDIRTY-01-v1.md");
    write_brief(&post_dirty_brief, "SEAL-PDIRTY-01", "POST_OUTCOME_DIRTY");
    let post_disp = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "SEAL-PDIRTY-01",
            "brief_version": "v1",
            "brief_path": "prompts/SEAL-PDIRTY-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(post_disp["ok"], true, "{post_disp}");
    let post_job_id = post_disp["job_id"].as_str().unwrap().to_owned();
    wait_until(
        "post-outcome dirty job failed",
        Duration::from_secs(15),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("SEAL-PDIRTY-01") && msg.contains("status=failed"))
        },
    );
    assert!(
        target
            .data_dir
            .join("daemon/remote-jobs")
            .join(&post_job_id)
            .join("worktree/post_outcome_untracked.txt")
            .is_file(),
        "post-outcome dirty file must NOT be wiped by ACK"
    );

    // 3. Result bundle > 64 MiB -> downgraded to Failed, no cleanup ACK, target worktree preserved!
    let big_brief = origin.domain_dir.join("prompts/SEAL-BIG-01-v1.md");
    write_brief(&big_brief, "SEAL-BIG-01", "OVERSIZE_BUNDLE");
    let big_disp = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "SEAL-BIG-01",
            "brief_version": "v1",
            "brief_path": "prompts/SEAL-BIG-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(big_disp["ok"], true, "{big_disp}");
    let big_job_id = big_disp["job_id"].as_str().unwrap().to_owned();
    wait_until(
        "oversize bundle job failed",
        Duration::from_secs(30),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("SEAL-BIG-01") && msg.contains("status=failed"))
        },
    );
    assert!(
        !origin
            .read_outcomes()
            .iter()
            .any(|msg| msg.contains("SEAL-BIG-01") && msg.contains("status=delivered"))
    );
    assert!(
        target
            .data_dir
            .join("daemon/remote-jobs")
            .join(&big_job_id)
            .join("worktree/big_blob.bin")
            .is_file(),
        "oversize bundle commit worktree must remain preserved on target"
    );

    // 4. Report crossing 4 MiB after light-header prepend -> rejected (never Delivered/ok) and
    // original report file preserved on target!
    let rep4m_brief = origin.domain_dir.join("prompts/SEAL-REP4M-01-v1.md");
    write_brief(&rep4m_brief, "SEAL-REP4M-01", "OVERSIZE_REPORT_4M");
    let rep4m_disp = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "SEAL-REP4M-01",
            "brief_version": "v1",
            "brief_path": "prompts/SEAL-REP4M-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(rep4m_disp["ok"], true, "{rep4m_disp}");
    let rep4m_job_id = rep4m_disp["job_id"].as_str().unwrap().to_owned();
    wait_until(
        "4MiB report job blocked/failed",
        Duration::from_secs(20),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("SEAL-REP4M-01") && !msg.contains("status=delivered"))
        },
    );
    assert!(
        !origin
            .read_outcomes()
            .iter()
            .any(|msg| msg.contains("SEAL-REP4M-01") && msg.contains("status=delivered"))
    );
    let preserved_rep = target
        .data_dir
        .join("daemon/remote-jobs")
        .join(&rep4m_job_id)
        .join("report/SEAL-REP4M-01-v1.md");
    assert_eq!(
        fs::metadata(&preserved_rep).unwrap().len(),
        4 * 1024 * 1024,
        "4 MiB report must remain intact on target"
    );
    let _ = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusReply,
        json!({
            "job_id": rep4m_job_id,
            "action": "abort",
            "message": "Aborted oversize report job",
        }),
    );
    wait_until("rep4m lock released", Duration::from_secs(10), || {
        origin_host.overview_status().unwrap().locks.is_empty()
    });

    // 5. Local branch named `remote` blocks refs/heads/remote/<task>-<vN> import -> origin reports
    // Failed and FORBIDS sending cleanup ACK so target keeps state.json, result.bundle, & worktree!
    git(&origin.repo_dir, &["branch", "remote", &base_commit]);
    let conflict_brief = origin.domain_dir.join("prompts/SEAL-CONF-01-v1.md");
    write_brief(&conflict_brief, "SEAL-CONF-01", "Commit feature.txt");
    let conf_disp = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "SEAL-CONF-01",
            "brief_version": "v1",
            "brief_path": "prompts/SEAL-CONF-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(conf_disp["ok"], true, "{conf_disp}");
    let conf_job_id = conf_disp["job_id"].as_str().unwrap().to_owned();
    wait_until(
        "branch conflict job failed",
        Duration::from_secs(20),
        || {
            origin
                .read_outcomes()
                .iter()
                .any(|msg| msg.contains("SEAL-CONF-01") && msg.contains("status=failed"))
        },
    );
    let conf_job_dir = target
        .data_dir
        .join("daemon/remote-jobs")
        .join(&conf_job_id);
    assert!(
        conf_job_dir.join("state.json").is_file(),
        "state.json must remain on target when local branch import fails"
    );
    assert!(
        conf_job_dir.join("result.bundle").is_file(),
        "result.bundle must remain on target when local branch import fails"
    );
    assert!(
        conf_job_dir.join("worktree/feature.txt").is_file(),
        "worktree must remain on target when local branch import fails"
    );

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
fn mixed_host_topologies_verify_immutable_commit_and_preserve_remote_branch_in_receipt() {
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

    // Part A: Remote L3 -> Local verify_host, with pre-existing remote/MIX-R2L-01-v1 branch to
    // force a collision suffix and prove the final receipt carries the exact suffixed branch name!
    git(
        &origin.repo_dir,
        &["branch", "remote/MIX-R2L-01-v1", &base_commit],
    );
    let r2l_brief = origin.domain_dir.join("prompts/MIX-R2L-01-v1.md");
    write_brief(
        &r2l_brief,
        "MIX-R2L-01",
        "Remote commit verified locally on detached immutable commit worktree",
    );
    let r2l_disp = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "MIX-R2L-01",
            "brief_version": "v1",
            "brief_path": "prompts/MIX-R2L-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "verify_host": "origin-macos",
            "access_mode": "write",
            "auto_verify": true,
            "profile": "general",
            "verify_profile": "verify",
        }),
    )
    .unwrap();
    assert_eq!(r2l_disp["ok"], true, "{r2l_disp}");

    wait_until(
        "remote->local auto_verify passed",
        Duration::from_secs(25),
        || {
            origin.read_outcomes().iter().any(|msg| {
                msg.contains("MIX-R2L-01")
                    && msg.contains("role=VERIFY")
                    && msg.contains("status=passed")
            })
        },
    );

    assert_eq!(git(&origin.repo_dir, &["rev-parse", "HEAD"]), base_commit);
    assert!(!origin.repo_dir.join("feature.txt").exists());

    let branches = git(
        &origin.repo_dir,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads/remote",
        ],
    );
    let suffixed_branch = branches
        .lines()
        .find(|b| b.starts_with("remote/MIX-R2L-01-v1-"))
        .unwrap_or_else(|| panic!("expected suffixed remote branch in: {branches}"))
        .to_owned();
    let imported_sha = git(
        &origin.repo_dir,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{suffixed_branch}"),
        ],
    );
    assert_ne!(imported_sha, base_commit);

    let r2l_verify_report =
        fs::read_to_string(origin.domain_dir.join("reports/MIX-R2L-01-v1-verify.md")).unwrap();
    assert!(
        r2l_verify_report.contains(&imported_sha),
        "local verify did not check imported_sha: {r2l_verify_report}"
    );
    assert!(
        r2l_verify_report.contains("implemented-on-remote"),
        "local verify did not see remote feature.txt: {r2l_verify_report}"
    );

    let r2l_outcome = origin
        .read_outcomes()
        .into_iter()
        .find(|msg| msg.contains("MIX-R2L-01") && msg.contains("role=VERIFY"))
        .unwrap();
    assert!(
        r2l_outcome.contains(&format!("\"remote_branch\":\"{suffixed_branch}\"")),
        "missing exact suffixed remote_branch in outcome: {r2l_outcome}"
    );
    assert!(
        r2l_outcome.contains("\"delivery_host\":\"peer-nixos\""),
        "missing delivery_host in outcome: {r2l_outcome}"
    );
    assert!(
        r2l_outcome.contains(&format!("\"delivery_commit\":\"{imported_sha}\"")),
        "missing delivery_commit in outcome: {r2l_outcome}"
    );
    assert!(
        r2l_outcome.contains("\"verify_host\":\"origin-macos\""),
        "missing verify_host in outcome: {r2l_outcome}"
    );
    assert!(
        r2l_outcome.contains(&format!("\"verified_commit\":\"{imported_sha}\"")),
        "missing verified_commit in outcome: {r2l_outcome}"
    );

    wait_until(
        "local verify worktree cleaned",
        Duration::from_secs(10),
        || {
            let wt_list = git(&origin.repo_dir, &["worktree", "list", "--porcelain"]);
            wt_list
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count()
                == 1
        },
    );
    assert_target_cleaned(&target);

    // Part B: Local L3 -> Remote verify_host!
    let l2r_brief = origin.domain_dir.join("prompts/MIX-L2R-01-v1.md");
    write_brief(
        &l2r_brief,
        "MIX-L2R-01",
        "Local commit verified on remote peer-nixos detached worktree",
    );
    let l2r_disp = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "MIX-L2R-01",
            "brief_version": "v1",
            "brief_path": "prompts/MIX-L2R-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "verify_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": true,
            "profile": "general",
            "verify_profile": "verify",
        }),
    )
    .unwrap();
    assert_eq!(l2r_disp["ok"], true, "{l2r_disp}");

    wait_until(
        "local->remote auto_verify passed",
        Duration::from_secs(25),
        || {
            origin.read_outcomes().iter().any(|msg| {
                msg.contains("MIX-L2R-01")
                    && msg.contains("role=VERIFY")
                    && msg.contains("status=passed")
            })
        },
    );

    let local_new_sha = git(&origin.repo_dir, &["rev-parse", "HEAD"]);
    assert_ne!(local_new_sha, base_commit);
    let l2r_verify_report =
        fs::read_to_string(origin.domain_dir.join("reports/MIX-L2R-01-v1-verify.md")).unwrap();
    assert!(
        l2r_verify_report.contains(&local_new_sha),
        "remote verify did not check local_new_sha: {l2r_verify_report}"
    );
    assert!(
        l2r_verify_report.contains("implemented-on-remote"),
        "remote verify did not read committed feature.txt: {l2r_verify_report}"
    );
    assert!(
        l2r_verify_report.contains("engine=engine_b"),
        "remote verify must use heterogeneous engine_b: {l2r_verify_report}"
    );
    let l2r_outcome = origin
        .read_outcomes()
        .into_iter()
        .find(|msg| msg.contains("MIX-L2R-01") && msg.contains("role=VERIFY"))
        .unwrap();
    assert!(
        l2r_outcome.contains("\"delivery_host\":\"origin-macos\""),
        "missing delivery_host: {l2r_outcome}"
    );
    assert!(
        l2r_outcome.contains("\"verify_host\":\"peer-nixos\""),
        "missing verify_host: {l2r_outcome}"
    );
    assert!(
        l2r_outcome.contains(&format!("\"verified_commit\":\"{local_new_sha}\"")),
        "missing verified_commit: {l2r_outcome}"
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
fn remote_proxy_history_event_drain_handoff_abort_confirm_drift_and_batch_total() {
    let target = NodeFixture::new("target-nixos", "repo", "nixos-checkout", true);
    let origin = NodeFixture::new("origin-macos", "repo", "macos-checkout", false);
    init_repo(&target.repo_dir);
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

    // Part A: Proxy session transcript save + multi-page (>256) event drain + exited/HistoryStore.
    let gate_a = target.root.join("release-part-a");
    let brief_a = origin.domain_dir.join("prompts/LIFE-01-v1.md");
    write_brief(
        &brief_a,
        "LIFE-01",
        &format!("EMIT_BURST_EVENTS\nWAIT_FILE:{}", gate_a.display()),
    );
    let disp_a = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "LIFE-01",
            "brief_version": "v1",
            "brief_path": "prompts/LIFE-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(disp_a["ok"], true, "{disp_a}");
    let proxy_sid = disp_a["session_id"].as_str().unwrap().to_owned();

    let (initial_events, rx) = origin_host
        .subscribe_session_events(&proxy_sid)
        .expect("subscribe remote proxy events");

    let sample_transcript =
        json!({"version": 1, "entries": [{"kind": "user", "text": "start"}]}).to_string();
    origin_host
        .save_session_transcript_bounded(&proxy_sid, &sample_transcript)
        .expect("save_session_transcript_bounded must succeed on remote proxy");

    fs::write(&gate_a, "go\n").unwrap();
    wait_until("LIFE-01 delivered", Duration::from_secs(20), || {
        origin
            .read_outcomes()
            .iter()
            .any(|msg| msg.contains("LIFE-01") && msg.contains("status=delivered"))
    });

    let mut collected_text = String::new();
    for ev in initial_events.into_iter().chain(rx.try_iter()) {
        if let anulus_core::HostSessionEvent::Agent(anulus_core::agent::AgentEvent::TextDelta {
            text,
            ..
        }) = ev
        {
            collected_text.push_str(&text);
        }
    }
    assert!(
        collected_text.contains("TAIL_SENTINEL"),
        "expected full multi-page event drain including TAIL_SENTINEL, got {} bytes",
        collected_text.len()
    );

    let proto = origin_host
        .session_protocol(&proxy_sid)
        .expect("completed remote proxy must remain queryable via exited");
    assert_eq!(proto.state, anulus_core::agent::SessionState::Exited);
    let hist = origin_host.list_session_history(Some("repo")).unwrap();
    let entry = hist
        .iter()
        .find(|e| e.session_id == proxy_sid)
        .expect("completed remote proxy must appear in HistoryStore");
    assert_eq!(entry.status, anulus_core::HistorySessionStatus::Exited);
    assert!(entry.has_transcript);
    assert!(
        origin_host
            .load_session_transcript(&proxy_sid)
            .unwrap()
            .is_some()
    );
    assert_target_cleaned(&target);
    drop(origin_host);

    // Part B: confirm_before_dispatch drift interception + single-member batch_id (total == 1)
    // with BOTH confirm_before_dispatch=true AND auto_verify=true!
    let current_cfg = fs::read_to_string(&origin.config_path).unwrap();
    fs::write(
        &origin.config_path,
        format!("confirm_before_dispatch = true\n{current_cfg}"),
    )
    .unwrap();
    let origin_host_c = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let bus_c = origin_host_c.bus_address();
    let l2_c = origin_host_c
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_c_creds = origin.wait_creds(&l2_c);

    let drift_brief = origin.domain_dir.join("prompts/DRIFT-01-v1.md");
    write_brief(&drift_brief, "DRIFT-01", "Check confirm drift");
    let drift_disp = invoke(
        &bus_c,
        l2_c_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "DRIFT-01",
            "brief_version": "v1",
            "brief_path": "prompts/DRIFT-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(drift_disp["status"], "awaiting_approval", "{drift_disp}");
    let drift_job_id = drift_disp["job_id"].as_str().unwrap().to_owned();
    fs::write(
        origin.repo_dir.join("README.md"),
        "drifted during confirm\n",
    )
    .unwrap();
    let drift_confirm = origin_host_c.confirm_dispatch(&drift_job_id, true);
    assert!(
        drift_confirm.is_err(),
        "confirming a drifted dirty worktree must fail: {drift_confirm:?}"
    );
    git(&origin.repo_dir, &["checkout", "--", "README.md"]);

    let batch_brief = origin.domain_dir.join("prompts/BATCH-01-v1.md");
    write_brief(&batch_brief, "BATCH-01", "Single-member batch test");
    let batch_disp = invoke(
        &bus_c,
        l2_c_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "BATCH-01",
            "brief_version": "v1",
            "brief_path": "prompts/BATCH-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": true,
            "batch_id": "batch-single",
            "notify_mode": "on_batch_complete",
            "profile": "general",
            "verify_profile": "verify",
        }),
    )
    .unwrap();
    assert_eq!(batch_disp["status"], "awaiting_approval", "{batch_disp}");
    let batch_job_id = batch_disp["job_id"].as_str().unwrap().to_owned();
    let confirmed = origin_host_c.confirm_dispatch(&batch_job_id, true).unwrap();
    assert_eq!(confirmed["status"], "running", "{confirmed}");

    wait_until(
        "single-member batch completed",
        Duration::from_secs(25),
        || {
            origin.read_outcomes().iter().any(|msg| {
                msg.contains("[ANULUS BATCH OUTCOME]") && msg.contains("batch=batch-single")
            })
        },
    );
    let batch_msg = origin
        .read_outcomes()
        .into_iter()
        .find(|msg| msg.contains("[ANULUS BATCH OUTCOME]") && msg.contains("batch=batch-single"))
        .unwrap();
    assert!(
        batch_msg.contains("total=1 passed=1 failed=0"),
        "expected total=1 passed=1 failed=0, got: {batch_msg}"
    );
    assert_target_cleaned(&target);
    drop(origin_host_c);

    // Part C: L2_HANDOFF abort cancels remote child with strictly one terminal ledger event!
    let ho_child_wait = target.root.join("never-release-ho-child");
    let ho_child_started = origin.root.join("ho-child-started.json");
    let ho_abort_gate = origin.root.join("ho-abort-now");
    let ho_child_brief = origin.domain_dir.join("prompts/HO-REM-01-v1.md");
    write_brief(
        &ho_child_brief,
        "HO-REM-01",
        &format!("WAIT_FILE:{}", ho_child_wait.display()),
    );
    let caller_ws_dir = origin.root.join("caller_domain");
    fs::create_dir_all(&caller_ws_dir).unwrap();
    let cfg_with_caller_l2 =
        format!("{current_cfg}\n[[level2]]\nid = \"caller_domain\"\npath = \"caller_domain\"\n");
    fs::write(&origin.config_path, cfg_with_caller_l2).unwrap();
    let origin_host_d = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let bus_d = origin_host_d.bus_address();
    let caller_l2 = origin_host_d
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "caller_domain",
            "general",
        ))
        .unwrap();
    let caller_creds = origin.wait_creds(&caller_l2);
    let handoff_src = caller_ws_dir.join("handoffs/handoff-remote.md");
    fs::create_dir_all(handoff_src.parent().unwrap()).unwrap();
    fs::write(
        &handoff_src,
        format!(
            "DISPATCH_CWD:{}\nDISPATCH_HOST:peer-nixos\nDISPATCH_BRIEF:prompts/HO-REM-01-v1.md\nCHILD_STARTED_FILE:{}\nABORT_AFTER_FILE:{}\n",
            origin.repo_dir.display(),
            ho_child_started.display(),
            ho_abort_gate.display()
        ),
    )
    .unwrap();
    let ho_res = invoke(
        &bus_d,
        caller_creds,
        Tool::AnulusHandoff,
        json!({
            "target_workspace": "domain",
            "handoff_path": "handoffs/handoff-remote.md",
            "kind": "delivery_request",
            "summary": "Handoff launching remote child",
        }),
    )
    .unwrap();
    assert_eq!(ho_res["ok"], true, "{ho_res}");

    wait_until(
        "handoff dispatched remote child",
        Duration::from_secs(15),
        || ho_child_started.is_file(),
    );
    let child_disp: Value =
        serde_json::from_str(&fs::read_to_string(&ho_child_started).unwrap()).unwrap();
    let child_job_id = child_disp["job_id"].as_str().unwrap().to_owned();
    let target_child_state = target
        .data_dir
        .join("daemon/remote-jobs")
        .join(&child_job_id)
        .join("state.json");
    wait_until(
        "target started handoff child",
        Duration::from_secs(10),
        || target_child_state.is_file(),
    );

    fs::write(&ho_abort_gate, "abort\n").unwrap();
    wait_until("handoff escalated outcome", Duration::from_secs(15), || {
        origin
            .read_outcomes()
            .iter()
            .any(|msg| msg.contains("role=L2_HANDOFF") && msg.contains("status=escalated"))
    });
    assert_target_cleaned(&target);

    let runs_dir = origin.domain_dir.join("runs");
    let mut ledger_raw = String::new();
    for entry in fs::read_dir(&runs_dir).unwrap().flatten() {
        if entry.path().extension().and_then(|s| s.to_str()) == Some("jsonl") {
            ledger_raw.push_str(&fs::read_to_string(entry.path()).unwrap());
        }
    }
    let child_terminal_events: Vec<String> = ledger_raw
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|ev| ev["job_id"].as_str() == Some(child_job_id.as_str()))
        .filter_map(|ev| ev["event"].as_str().map(str::to_owned))
        .filter(|kind| {
            matches!(
                kind.as_str(),
                "aborted" | "delivered" | "failed" | "verify_passed" | "verify_rework"
            )
        })
        .collect();
    assert_eq!(
        child_terminal_events,
        vec!["aborted".to_owned()],
        "expected strictly single terminal aborted event for handoff remote child"
    );

    drop(origin_host_d);
    stop_daemon(
        &target.config_path,
        &target.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    target_handle.join().unwrap();
}

#[test]
fn restart_reconciliation_offline_kill_and_periodic_gc_idle_exit() {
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

    // Part A: Long disconnect (>5 min simulated) + full origin restart reconciles terminal state,
    // imports remote branch, writes report, and ACKs target!
    let gate = target.root.join("release-restart-job");
    let brief = origin.domain_dir.join("prompts/REC-01-v1.md");
    write_brief(
        &brief,
        "REC-01",
        &format!("WAIT_FILE:{}\nCommit feature.txt", gate.display()),
    );
    let origin_host_1 = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    let bus_1 = origin_host_1.bus_address();
    let l2_1 = origin_host_1
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_1_creds = origin.wait_creds(&l2_1);
    let disp = invoke(
        &bus_1,
        l2_1_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "REC-01",
            "brief_version": "v1",
            "brief_path": "prompts/REC-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(disp["ok"], true, "{disp}");
    let rec_job_id = disp["job_id"].as_str().unwrap().to_owned();
    let target_state = target
        .data_dir
        .join("daemon/remote-jobs")
        .join(&rec_job_id)
        .join("state.json");
    wait_until("target started REC-01", Duration::from_secs(10), || {
        target_state.is_file()
    });

    proxy.set_active(false);
    drop(origin_host_1);

    let origin_record_path = origin
        .data_dir
        .join("daemon/origin-remote-jobs")
        .join(format!("{rec_job_id}.json"));
    assert!(
        origin_record_path.is_file(),
        "outbound remote job index must be persisted across restart"
    );
    let mut rec_val: Value =
        serde_json::from_str(&fs::read_to_string(&origin_record_path).unwrap()).unwrap();
    let old_ts = rec_val["updated_at_epoch_sec"]
        .as_u64()
        .unwrap()
        .saturating_sub(600);
    rec_val["updated_at_epoch_sec"] = json!(old_ts);
    fs::write(&origin_record_path, serde_json::to_vec(&rec_val).unwrap()).unwrap();

    fs::write(&gate, "go\n").unwrap();
    wait_until(
        "target sealed REC-01 complete",
        Duration::from_secs(15),
        || {
            fs::read_to_string(&target_state)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .is_some_and(|val| val["phase"] == "complete")
        },
    );

    proxy.set_active(true);
    let origin_host_2 = AnulusHost::new(origin.load_config(), origin.options()).unwrap();
    wait_until(
        "restarted origin imported remote branch for REC-01",
        Duration::from_secs(20),
        || {
            Command::new("git")
                .arg("-C")
                .arg(&origin.repo_dir)
                .args(["rev-parse", "--verify", "refs/heads/remote/REC-01-v1"])
                .output()
                .is_ok_and(|o| o.status.success())
        },
    );
    let rec_sha = git(
        &origin.repo_dir,
        &["rev-parse", "--verify", "refs/heads/remote/REC-01-v1"],
    );
    assert_ne!(rec_sha, base_commit);
    assert!(origin.domain_dir.join("reports/REC-01-v1.md").is_file());
    assert_target_cleaned(&target);
    wait_until(
        "origin outbound index cleaned after ACK",
        Duration::from_secs(10),
        || !origin_record_path.exists(),
    );

    // Part B: Offline local kill_session clears local proxy immediately and cancels target upon reconnect!
    let kill_gate = target.root.join("never-release-kill");
    let kill_brief = origin.domain_dir.join("prompts/KILL-01-v1.md");
    write_brief(
        &kill_brief,
        "KILL-01",
        &format!("WAIT_FILE:{}", kill_gate.display()),
    );
    let bus_2 = origin_host_2.bus_address();
    let l2_2 = origin_host_2
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_2_creds = origin.wait_creds(&l2_2);
    let kill_disp = invoke(
        &bus_2,
        l2_2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "KILL-01",
            "brief_version": "v1",
            "brief_path": "prompts/KILL-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(kill_disp["ok"], true, "{kill_disp}");
    let kill_job_id = kill_disp["job_id"].as_str().unwrap().to_owned();
    let kill_sid = kill_disp["session_id"].as_str().unwrap().to_owned();
    wait_until("target started KILL-01", Duration::from_secs(10), || {
        target
            .data_dir
            .join("daemon/remote-jobs")
            .join(&kill_job_id)
            .join("state.json")
            .is_file()
    });
    proxy.set_active(false);
    let kill_start = Instant::now();
    origin_host_2.kill_session(&kill_sid).unwrap();
    assert!(
        kill_start.elapsed() < Duration::from_secs(2),
        "offline kill_session must clear local session promptly"
    );
    assert!(
        !origin_host_2
            .overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.session_id == kill_sid)
    );
    proxy.set_active(true);
    assert_target_cleaned(&target);

    drop(origin_host_2);
    stop_daemon(
        &target.config_path,
        &target.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    target_handle.join().unwrap();

    // Part C: Periodic daemon tick self-driven GC cleans up interrupted uploads, orphan
    // refs/anulus/incoming/* refs, AND expired unacked worktrees WITHOUT any new dispatch,
    // allowing the target daemon to idle-exit cleanly!
    let gc_target = NodeFixture::new("gc-target", "repo", "gc-checkout", true);
    let gc_origin = NodeFixture::new("gc-origin", "repo", "gc-origin-checkout", false);
    let gc_base = init_repo(&gc_target.repo_dir);
    clone_repo(&gc_target.repo_dir, &gc_origin.repo_dir);
    fs::write(gc_origin.repo_dir.join("gc_file.txt"), "gc payload\n").unwrap();
    git(&gc_origin.repo_dir, &["add", "gc_file.txt"]);
    git(
        &gc_origin.repo_dir,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "GC bundle commit",
        ],
    );
    let bundle_file = gc_origin.root.join("upload.bundle");
    git(
        &gc_origin.repo_dir,
        &[
            "bundle",
            "create",
            bundle_file.to_str().unwrap(),
            "HEAD",
            &format!("^{gc_base}"),
        ],
    );

    // Pre-create an unacked completed job worktree + state.json to also verify completed worktree TTL GC.
    let expired_job_dir = gc_target
        .data_dir
        .join("daemon/remote-jobs/job_expired_unacked");
    let expired_wt = expired_job_dir.join("worktree");
    fs::create_dir_all(&expired_job_dir).unwrap();
    git(
        &gc_target.repo_dir,
        &[
            "worktree",
            "add",
            "-b",
            "remote/gc-expired-test",
            expired_wt.to_str().unwrap(),
            &gc_base,
        ],
    );
    let expired_state = json!({
        "job_id": "job_expired_unacked",
        "repo_id": "repo",
        "repo_root": gc_target.repo_dir,
        "worktree_dir": expired_wt,
        "worktree_branch": "remote/gc-expired-test",
        "incoming_ref": Value::Null,
        "remote_session_id": "sess_expired",
        "engine": "engine_a",
        "requested_model": Value::Null,
        "base_commit": gc_base,
        "execution_cwd": expired_wt.to_str().unwrap(),
        "phase": "complete",
        "updated_at_epoch_sec": 1,
        "result": Value::Null,
        "result_bundle_path": Value::Null
    });
    fs::write(
        expired_job_dir.join("state.json"),
        serde_json::to_vec(&expired_state).unwrap(),
    )
    .unwrap();

    // Start gc_target daemon with 1s job/staging TTL, 100ms GC interval, and 400ms idle_timeout!
    let gc_stop = Arc::new(AtomicBool::new(false));
    let gc_stop_flag = gc_stop.clone();
    let gc_config_path = gc_target.config_path.clone();
    let gc_home = gc_target.root.clone();
    let gc_cfg = gc_target.load_config();
    let gc_opts = gc_target.options().with_remote_job_gc_tuning(
        Duration::from_secs(1),
        Duration::from_secs(1),
        Duration::from_millis(100),
    );
    let gc_handle = thread::spawn(move || {
        serve_daemon(
            DaemonServeOptions {
                config_path: gc_config_path,
                home_dir: gc_home,
                config: gc_cfg,
                options: gc_opts,
                idle_timeout: Duration::from_millis(400),
            },
            || gc_stop_flag.load(Ordering::Acquire),
        )
        .unwrap();
    });
    wait_until("gc_target daemon ready", Duration::from_secs(5), || {
        query_status(&gc_target.config_path, &gc_target.data_dir).is_ok_and(|s| s.running)
    });
    pair_origin_to_target(&gc_origin, &gc_target, "peer-gc");

    let client = anulus_core::daemon::DaemonClient::connect_peer(
        "peer-gc",
        &gc_origin.load_config(),
        Some(&gc_origin.data_dir),
    )
    .unwrap();

    // 1) Interrupted upload (chunk 0 of 2, never sends chunk 1).
    let fake_sha = "a".repeat(64);
    let done_partial = client
        .peer_upload_git_bundle(
            "job_interrupted_upload",
            "repo",
            0,
            2,
            "YWJjZA==".into(),
            &fake_sha,
        )
        .unwrap();
    assert!(!done_partial);
    assert!(
        gc_target
            .data_dir
            .join("daemon/remote-jobs/job_interrupted_upload/staging.json")
            .is_file()
    );

    // 2) Completed upload whose PeerStartRemoteJob never arrives (creates refs/anulus/incoming/*).
    let b64_bundle = {
        let out = Command::new("python3")
            .args([
                "-c",
                "import base64, sys; print(base64.b64encode(open(sys.argv[1],'rb').read()).decode())",
                bundle_file.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let bundle_sha = {
        let out = Command::new("python3")
            .args([
                "-c",
                "import hashlib, sys; print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())",
                bundle_file.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let done_orphan_ref = client
        .peer_upload_git_bundle("job_orphan_ref", "repo", 0, 1, b64_bundle, &bundle_sha)
        .unwrap();
    assert!(done_orphan_ref);
    let incoming_before = git(
        &gc_target.repo_dir,
        &["for-each-ref", "refs/anulus/incoming"],
    );
    assert!(
        incoming_before.contains("refs/anulus/incoming/job_orphan_ref"),
        "expected incoming ref before GC: {incoming_before}"
    );
    client.detach();

    // Send ZERO new dispatches! Periodic daemon tick GC must reclaim:
    // - expired unacked worktree + remote/gc-expired-test branch
    // - interrupted upload staging + part file
    // - orphan refs/anulus/incoming/job_orphan_ref
    // AND allow gc_target daemon to idle-exit on its own!
    assert_target_cleaned(&gc_target);
    wait_until(
        "gc_target daemon exited via idle_timeout after periodic GC",
        Duration::from_secs(10),
        || gc_handle.is_finished(),
    );
    gc_handle.join().unwrap();
}

#[test]
fn stale_gap_epoch_reply_and_repo_subdir_local_verify_and_brief_drift() {
    let target = NodeFixture::new("target-nixos", "repo", "nixos-checkout", true);
    let origin = NodeFixture::new("origin-macos", "repo", "macos-checkout", false);
    init_repo(&target.repo_dir);
    fs::create_dir_all(target.repo_dir.join("subpkg")).unwrap();
    fs::write(target.repo_dir.join("subpkg/keep.txt"), "subdir\n").unwrap();
    git(&target.repo_dir, &["add", "subpkg/keep.txt"]);
    git(
        &target.repo_dir,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Add subpkg",
        ],
    );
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

    // 1. Remote L3 in repo_subdir -> Local verify_host restores repo_subdir in detached worktree!
    let subdir_brief = origin.domain_dir.join("prompts/SUB-R2L-01-v1.md");
    write_brief(
        &subdir_brief,
        "SUB-R2L-01",
        "Remote subdir commit verified locally with repo_subdir restored",
    );
    let sub_disp = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "SUB-R2L-01",
            "brief_version": "v1",
            "brief_path": "prompts/SUB-R2L-01-v1.md",
            "execution_cwd": origin.repo_dir.join("subpkg"),
            "target_host": "peer-nixos",
            "verify_host": "origin-macos",
            "access_mode": "write",
            "auto_verify": true,
            "profile": "general",
            "verify_profile": "verify",
        }),
    )
    .unwrap();
    assert_eq!(sub_disp["ok"], true, "{sub_disp}");
    wait_until(
        "subdir remote->local verify passed",
        Duration::from_secs(25),
        || {
            origin.read_outcomes().iter().any(|msg| {
                msg.contains("SUB-R2L-01")
                    && msg.contains("role=VERIFY")
                    && msg.contains("status=passed")
            })
        },
    );
    let sub_verify_report =
        fs::read_to_string(origin.domain_dir.join("reports/SUB-R2L-01-v1-verify.md")).unwrap();
    assert!(
        sub_verify_report.contains("implemented-on-remote"),
        "local verify inside restored repo_subdir must see subpkg/feature.txt: {sub_verify_report}"
    );
    assert_target_cleaned(&target);

    // 2. Stale block_epoch rejected on target & completed job cannot be reverted back to running!
    let ep_brief = origin.domain_dir.join("prompts/EPOCH-01-v1.md");
    write_brief(&ep_brief, "EPOCH-01", "GAP_FIRST epoch test");
    let ep_disp = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "EPOCH-01",
            "brief_version": "v1",
            "brief_path": "prompts/EPOCH-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    let ep_job_id = ep_disp["job_id"].as_str().unwrap().to_owned();
    wait_until("EPOCH-01 gap_blocked", Duration::from_secs(15), || {
        origin
            .read_outcomes()
            .iter()
            .any(|msg| msg.contains("EPOCH-01") && msg.contains("status=gap_blocked"))
    });
    // Direct RPC with stale epoch 99 must be rejected by target.
    let direct_peer = anulus_core::daemon::DaemonClient::connect_peer(
        "peer-nixos",
        &origin.load_config(),
        Some(&origin.data_dir),
    )
    .unwrap();
    let stale_err = direct_peer.peer_remote_job_reply_with_epoch(
        &ep_job_id,
        "resume",
        "stale epoch",
        Vec::new(),
        Some(99),
        Some("reply_stale_99".into()),
    );
    assert!(
        stale_err.is_err(),
        "stale gap_blocked epoch must be rejected: {stale_err:?}"
    );
    // Resume normally and wait for Complete.
    let resumed = invoke(
        &bus_addr,
        l2_creds.clone(),
        Tool::AnulusReply,
        json!({
            "job_id": ep_job_id,
            "action": "resume",
            "message": "Proceed",
        }),
    )
    .unwrap();
    assert_eq!(resumed["ok"], true, "{resumed}");
    wait_until("EPOCH-01 delivered", Duration::from_secs(20), || {
        origin
            .read_outcomes()
            .iter()
            .any(|msg| msg.contains("EPOCH-01") && msg.contains("status=delivered"))
    });
    // A late resume attempt after Complete must NOT revert job back to running!
    let late_reply = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusReply,
        json!({
            "job_id": ep_job_id,
            "action": "resume",
            "message": "Too late",
        }),
    )
    .unwrap();
    assert_eq!(late_reply["ok"], false, "{late_reply}");
    direct_peer.detach();
    assert_target_cleaned(&target);
    wait_until(
        "completed remote job stays terminal with no running work after late reply",
        Duration::from_secs(5),
        || !origin_host.has_running_work(),
    );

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
fn remote_proxy_reentrant_wake_callback_queries_protocol_and_overview_without_deadlock() {
    let target = NodeFixture::new("peer-nixos", "repo", "target-checkout", true);
    let origin = NodeFixture::new("origin-mac", "repo", "origin-checkout", false);
    let _base = init_repo(&target.repo_dir);
    clone_repo(&target.repo_dir, &origin.repo_dir);

    let (_stop, target_handle) = target.start_daemon();
    pair_origin_to_target(&origin, &target, "peer-nixos");

    let origin_host = Arc::new(AnulusHost::new(origin.load_config(), origin.options()).unwrap());
    let bus_addr = origin_host.bus_address();
    let l2 = origin_host
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "domain",
            "general",
        ))
        .unwrap();
    let l2_creds = origin.wait_creds(&l2);

    let gate = target.root.join("release-wake-test");
    let brief_path = origin.domain_dir.join("prompts/WAKE-01-v1.md");
    write_brief(
        &brief_path,
        "WAKE-01",
        &format!("WAIT_FILE:{}", gate.display()),
    );
    let disp = invoke(
        &bus_addr,
        l2_creds,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "WAKE-01",
            "brief_version": "v1",
            "brief_path": "prompts/WAKE-01-v1.md",
            "execution_cwd": origin.repo_dir,
            "target_host": "peer-nixos",
            "access_mode": "write",
            "auto_verify": false,
        }),
    )
    .unwrap();
    assert_eq!(disp["ok"], true, "{disp}");
    let proxy_sid = disp["session_id"].as_str().unwrap().to_owned();

    let wake_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wake_host = origin_host.clone();
    let wake_sid = proxy_sid.clone();
    let wake_counter = wake_hits.clone();
    let (_initial, rx) = origin_host
        .subscribe_session_events_with_wake(
            &proxy_sid,
            Some(Arc::new(move || {
                // Synchronously re-enter read-only host APIs from cross-host proxy wake!
                let _ = wake_host.session_protocol(&wake_sid);
                let overview = wake_host.overview_status().unwrap();
                assert!(!overview.workspaces.is_empty());
                wake_counter.fetch_add(1, Ordering::AcqRel);
            })),
        )
        .expect("subscribe to cross-host remote proxy session");

    fs::write(&gate, "go\n").unwrap();
    wait_until("WAKE-01 delivered", Duration::from_secs(20), || {
        origin
            .read_outcomes()
            .iter()
            .any(|msg| msg.contains("WAKE-01") && msg.contains("status=delivered"))
    });
    let _ = rx.try_iter().count();
    assert!(
        wake_hits.load(Ordering::Acquire) >= 1,
        "expected cross-host proxy wake callback to fire without deadlocking"
    );

    drop(origin_host);
    stop_daemon(
        &target.config_path,
        &target.data_dir,
        Duration::from_secs(5),
    )
    .unwrap();
    target_handle.join().unwrap();
}
