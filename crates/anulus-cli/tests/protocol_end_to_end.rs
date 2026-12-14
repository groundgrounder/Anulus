use anulus_core::{
    AnulusHost, Config, HostSessionEvent, Role,
    agent::{
        AgentEvent, ApprovalDecision, ApprovalDisposition, EngineSessionId, SessionState,
        TurnStatus,
    },
    orchestrator::{HostOptions, SessionRequest},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_anulus");
const MOCK: &str = include_str!("fixtures/mock_protocol_engine.py");

fn wait<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "protocol fixture timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

struct Fixture {
    host: Option<AnulusHost>,
    directory: tempfile::TempDir,
    parent: String,
    initial_head: String,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for dir in [
            "root",
            "area/prompts",
            "area/reports",
            "area/handoffs",
            "target/prompts",
            "target/reports",
            "checkout",
            "target-repo",
            "skills",
            "evidence",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for repo in [root.join("checkout"), root.join("target-repo")] {
            git(&repo, &["init", "-b", "main"]);
            fs::write(repo.join("result.txt"), "broken\n").unwrap();
            git(&repo, &["add", "result.txt"]);
            git(
                &repo,
                &[
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "-qm",
                    "Base",
                ],
            );
        }
        let initial_head = git(&root.join("target-repo"), &["rev-parse", "HEAD"]);
        for (area, tasks) in [
            (
                "area",
                &[
                    "SINGLE", "BATCH", "LOCK", "ABORT", "GAP", "READY", "EXIT", "FAIL", "READ",
                ][..],
            ),
            ("target", &["HAND", "CHILD"][..]),
        ] {
            for task in tasks {
                fs::write(
                    root.join(format!("{area}/prompts/{task}-v1.md")),
                    "# Mock brief\n",
                )
                .unwrap();
            }
        }
        let mock = root.join("mock_protocol_engine.py");
        fs::write(&mock, MOCK).unwrap();
        let source = format!(
            r#"
home_mode = "isolated"
evidence_root = "evidence"

[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[[level2]]
id = "target"
path = "target"

[[level3]]
id = "area/checkout"
path = "checkout"
level2 = "area"

[[level3]]
id = "target/repo"
path = "target-repo"
level2 = "target"

[engines.acp]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "normal"]
protocol_read_only_args = ["--readonly"]
default_family = "other"

[engines.codex]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {mock:?}, "codex", "slow"]
default_family = "mock"

[engines.fail]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "fail"]

[profiles]
general = [{{engine = "acp"}}]
build = [{{engine = "codex", model = "requested-codex"}}]
verify_strict = [{{engine = "acp"}}]
verify_standard = [{{engine = "acp"}}]
fail = [{{engine = "fail"}}]
"#
        );
        let config = root.join("config.toml");
        fs::write(&config, &source).unwrap();
        let host = AnulusHost::new(
            Config::load(&config, root).unwrap(),
            HostOptions::new("offline", BIN.into(), root.join("skills")),
        )
        .unwrap();
        let parent = host
            .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
            .unwrap();
        let fixture = Self {
            host: Some(host),
            directory,
            parent,
            initial_head,
        };
        fixture.state(&fixture.parent, SessionState::Ready);
        fixture
    }

    fn host(&self) -> &AnulusHost {
        self.host.as_ref().unwrap()
    }
    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn state(&self, id: &str, state: SessionState) {
        wait(|| {
            self.host()
                .overview_status()
                .unwrap()
                .sessions
                .into_iter()
                .find(|session| {
                    session.session_id == id
                        && session.protocol.as_ref().is_some_and(|p| p.state == state)
                })
        });
    }

    fn events(&self, id: &str) -> Vec<HostSessionEvent> {
        self.host()
            .subscribe_session_events(id)
            .map(|(events, _)| events)
            .unwrap_or_default()
    }

    fn text(&self, id: &str) -> Vec<String> {
        self.events(id)
            .into_iter()
            .filter_map(|event| match event {
                HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) => Some(text),
                _ => None,
            })
            .collect()
    }

    fn has_text(&self, id: &str, text: &str) -> bool {
        self.text(id).iter().any(|item| item.contains(text))
    }

    fn response(&self, name: &str, args: Value) -> Value {
        let (history, stream) = self.host().subscribe_session_events(&self.parent).unwrap();
        self.host()
            .submit_turn(&self.parent, format!("MCP {}", json!([name, args])))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let event = stream
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("{name}: {error}; history={history:?}"));
            if let HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) = event
                && let Some(result) = text.strip_prefix("RESULT ")
            {
                return serde_json::from_str(result).unwrap();
            }
        }
    }

    fn dispatch(&self, task: &str, extra: Value) -> Value {
        let mut arguments = self.dispatch_args(task, self.root().join("checkout"), "build");
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.response("anulus_dispatch", arguments)
    }

    fn dispatch_args(&self, task: &str, cwd: PathBuf, profile: &str) -> Value {
        json!({"role":"L3","task_id":task,"brief_version":"v1","tier":"strict",
               "execution_cwd":cwd,"profile":profile,"summary":"offline dispatch"})
    }

    fn status(&self) -> Value {
        self.response("anulus_status", json!({}))
    }
    fn ledger(&self, workspace: &str) -> Vec<Value> {
        fs::read_to_string(self.root().join(format!("{workspace}/runs/offline.jsonl")))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn outcome(&self, workspace: &str, task: &str, event: &str) -> Value {
        wait(|| {
            self.ledger(workspace)
                .into_iter()
                .find(|row| row["task_id"] == task && row["event"] == event)
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let host = self.host.take().unwrap();
        let address = host.bus_address();
        drop(host);
        assert!(!Path::new(address.strip_prefix("unix://").unwrap()).exists());
        let script = self.root().join("mock_protocol_engine.py");
        assert!(!fs::read_dir("/proc").unwrap().flatten().any(|entry| {
            fs::read(entry.path().join("cmdline")).is_ok_and(|cmd| {
                cmd.split(|byte| *byte == 0)
                    .any(|arg| arg == script.as_os_str().as_encoded_bytes())
            })
        }));
    }
}

fn id(value: &Value, key: &str) -> String {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("missing {key}: {value}"))
        .into()
}

#[test]
fn single_dispatch_is_nonblocking_and_accounts_after_final_usage() {
    let fixture = Fixture::new();
    let started = Instant::now();
    let receipt = fixture.dispatch("SINGLE", json!({"auto_verify":true}));
    assert!(started.elapsed() < Duration::from_millis(500), "{receipt}");
    assert_eq!(receipt["model"], Value::Null);
    let session = id(&receipt, "session_id");
    let delivered = fixture.outcome("area", "SINGLE", "delivered");
    assert_eq!(delivered["engine_session_id"], format!("engine-{session}"));
    assert_eq!(delivered["model"], "confirmed-codex-turn");
    assert_eq!(delivered["usage"]["input_tokens"], 10);
    assert_eq!(delivered["usage"]["cache_write_tokens"], 1);
    let verified = fixture.outcome("area", "SINGLE", "verify_passed");
    assert_eq!(verified["model"], "confirmed-acp");
    assert_eq!(verified["usage"]["input_tokens"], 10);
    wait(|| {
        fixture
            .has_text(&fixture.parent, "[ANULUS OUTCOME]")
            .then_some(())
    });
    assert_eq!(
        fixture
            .text(&fixture.parent)
            .iter()
            .filter(|text| text.contains("[ANULUS OUTCOME]"))
            .count(),
        1
    );
    assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(fixture.root().join("checkout/result.txt")).unwrap(),
        "fixed\n"
    );
    assert!(!fixture.root().join("checkout/write-must-fail").exists());
    let stats = Command::new(BIN)
        .arg("stats")
        .arg(fixture.root().join("config.toml"))
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert!(
        stats.status.success(),
        "{}",
        String::from_utf8_lossy(&stats.stderr)
    );
    let stats: Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(stats["overall"]["total_runs"], 2);
    assert_eq!(stats["overall"]["tokens"]["cache_write"], 2);
}

#[test]
fn parallel_reads_block_writes_and_emit_one_batch_summary() {
    let fixture = Fixture::new();
    let mut jobs = Vec::new();
    for suffix in ["one", "two"] {
        let receipt = fixture.dispatch("BATCH", json!({
            "profile":"general","access_mode":"read_only","auto_verify":false,"batch_id":"batch",
            "notify_mode":"on_batch_complete","report_path":format!("reports/BATCH-v1-{suffix}.md"),
        }));
        jobs.push((id(&receipt, "job_id"), id(&receipt, "session_id")));
    }
    assert_eq!(fixture.status()["locks"].as_array().unwrap().len(), 2);
    assert_eq!(
        fixture.dispatch("LOCK", json!({}))["error_code"],
        "ERR_WORKSPACE_LOCKED"
    );
    for (job, session) in &jobs {
        wait(|| fixture.has_text(session, "STARTED").then_some(()));
        fs::write(
            fixture
                .root()
                .join(format!("evidence/BATCH-v1/release-{job}")),
            "",
        )
        .unwrap();
    }
    wait(|| {
        fixture
            .has_text(&fixture.parent, "[ANULUS BATCH OUTCOME]")
            .then_some(())
    });
    assert_eq!(
        fixture
            .text(&fixture.parent)
            .iter()
            .filter(|text| text.contains("[ANULUS BATCH OUTCOME]"))
            .count(),
        1
    );
    assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
}

#[test]
fn hot_reply_queues_when_busy_and_abort_revokes_and_reaps() {
    let fixture = Fixture::new();
    for task in ["GAP", "READY", "ABORT"] {
        let receipt = fixture.dispatch(task, json!({"auto_verify":false}));
        let session = id(&receipt, "session_id");
        fixture.outcome("area", task, "gap_blocked");
        if task == "READY" {
            fixture.state(&session, SessionState::Ready);
        }
        if task == "ABORT" {
            fixture
                .host()
                .submit_turn(&session, "must be discarded".into())
                .unwrap();
            assert_eq!(
                fixture.response(
                    "anulus_reply",
                    json!({
                        "job_id":receipt["job_id"],"action":"abort","message":"abort fixture",
                    })
                )["ok"],
                true
            );
            fixture.outcome("area", task, "aborted");
            fixture.state(&session, SessionState::Exited);
            assert!(!fixture.has_text(&session, "must be discarded"));
        } else {
            assert_eq!(
                fixture.response(
                    "anulus_reply",
                    json!({
                        "job_id":receipt["job_id"],"action":"resume","message":"continue fixture",
                    })
                )["ok"],
                true
            );
            if task == "GAP" {
                assert_eq!(
                    fixture
                        .host()
                        .session_snapshot(&session)
                        .unwrap()
                        .pending_inbox_count,
                    1
                );
                assert!(!fixture.has_text(&session, "CLARIFICATION"));
                fs::write(fixture.root().join("evidence/GAP-v1/release"), "").unwrap();
            }
            fixture.outcome("area", task, "delivered");
            assert!(fixture.has_text(&session, "CLARIFICATION"));
        }
        assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
    }
}

#[test]
fn native_approval_cancel_and_cold_resume_through_host_api() {
    let fixture = Fixture::new();
    let session = fixture
        .host()
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "build"))
        .unwrap();
    let (history, stream) = fixture.host().subscribe_session_events(&session).unwrap();
    fixture.state(&session, SessionState::Ready);
    let mut observed = history;
    observed.extend(stream.try_iter());
    assert_eq!(
        observed
            .iter()
            .filter(|event| matches!(event, HostSessionEvent::Agent(AgentEvent::Ready { .. })))
            .count(),
        1
    );
    for (decision, disposition) in [
        (ApprovalDecision::AllowOnce, ApprovalDisposition::Allowed),
        (ApprovalDecision::Deny, ApprovalDisposition::Denied),
    ] {
        let (_, stream) = fixture.host().subscribe_session_events(&session).unwrap();
        fixture
            .host()
            .submit_turn(&session, "approval".into())
            .unwrap();
        let request = loop {
            if let HostSessionEvent::Agent(AgentEvent::ApprovalRequested(request)) =
                stream.recv_timeout(Duration::from_secs(3)).unwrap()
            {
                break request;
            }
        };
        assert!(
            fixture
                .host()
                .session_snapshot(&session)
                .unwrap()
                .awaiting_approval
        );
        fixture
            .host()
            .decide_approval(&session, request.id, decision)
            .unwrap();
        wait(|| {
            fixture
                .events(&session)
                .contains(&HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
                    id: request.id,
                    disposition,
                }))
                .then_some(())
        });
        fixture.state(&session, SessionState::Ready);
    }
    fixture.host().submit_turn(&session, "hold".into()).unwrap();
    wait(|| fixture.has_text(&session, "HELD").then_some(()));
    fixture.host().cancel_turn(&session).unwrap();
    wait(|| {
        fixture
            .events(&session)
            .iter()
            .any(|event| {
                matches!(
                    event,
                    HostSessionEvent::Agent(AgentEvent::TurnFinished {
                        status: TurnStatus::Cancelled,
                        ..
                    })
                )
            })
            .then_some(())
    });
    fixture
        .host()
        .submit_turn(&session, "after cancellation".into())
        .unwrap();
    wait(|| {
        fixture
            .has_text(&session, "after cancellation")
            .then_some(())
    });
    let identity = fixture
        .host()
        .session_observability(&session)
        .unwrap()
        .engine_session_id
        .unwrap();
    fixture.host().kill_session(&session).unwrap();
    fixture.state(&session, SessionState::Exited);
    let resumed = fixture
        .host()
        .resume_session(
            SessionRequest::new(Role::L2Interactive, "area", "build"),
            EngineSessionId(identity.clone()),
        )
        .unwrap();
    fixture.state(&resumed, SessionState::Ready);
    assert_eq!(
        fixture
            .host()
            .session_observability(&resumed)
            .unwrap()
            .engine_session_id,
        Some(identity)
    );
    fixture
        .host()
        .submit_turn(&resumed, "resumed".into())
        .unwrap();
    wait(|| fixture.has_text(&resumed, "ECHO resumed").then_some(()));
}

#[test]
fn handoff_uses_linked_worktree_and_cascades_on_unreceipted_exit() {
    let fixture = Fixture::new();
    for (task, exit) in [("HAND", false), ("CHILD", true)] {
        let cwd = fixture.root().join("target-repo");
        let mut dispatch = fixture.dispatch_args(task, cwd.clone(), "build");
        dispatch["auto_verify"] = json!(!exit);
        let report = fixture.root().join("area/handoffs/issue.md");
        fs::write(
            &report,
            json!({"dispatch":dispatch,"exit":exit}).to_string(),
        )
        .unwrap();
        let receipt = fixture.response(
            "anulus_handoff",
            json!({
                "target_workspace":"target","handoff_path":"handoffs/issue.md","kind":"bug_report",
            }),
        );
        let handoff = id(&receipt, "task_id");
        let session = id(&receipt, "session_id");
        wait(|| fixture.has_text(&session, "CHILD ").then_some(()));
        if exit {
            let failed = fixture.outcome("target", &handoff, "failed");
            assert_eq!(failed["exit_code"], 0);
            assert_eq!(failed["reason_code"], "env_issue");
            fixture.outcome("target", task, "aborted");
        } else {
            fixture.outcome("target", task, "verify_passed");
            fixture.outcome("target", &handoff, "handoff_delivered");
            let child = fixture
                .text(&session)
                .into_iter()
                .find_map(|text| {
                    text.strip_prefix("CHILD ")
                        .map(|text| serde_json::from_str::<Value>(text).unwrap())
                })
                .unwrap();
            let worktree = PathBuf::from(id(&child, "execution_cwd"));
            assert_ne!(worktree, cwd);
            assert_eq!(
                fs::read_to_string(worktree.join("result.txt")).unwrap(),
                "fixed\n"
            );
            assert!(git(&worktree, &["status", "--porcelain"]).is_empty());
        }
        assert_eq!(git(&cwd, &["rev-parse", "HEAD"]), fixture.initial_head);
    }
    for (task, profile) in [("EXIT", "build"), ("FAIL", "fail")] {
        let receipt = fixture.dispatch(task, json!({"profile":profile,"auto_verify":false}));
        assert_eq!(receipt["ok"], true, "{receipt}");
        let failed = fixture.outcome("area", task, "failed");
        assert_eq!(failed["exit_code"], 0);
        assert_eq!(failed["reason_code"], "env_issue");
        assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
    }
}

#[test]
fn isolated_acp_read_only_allows_the_reserved_report_but_denies_checkout_writes() {
    let fixture = Fixture::new();
    let receipt = fixture.dispatch(
        "READ",
        json!({"profile":"general","access_mode":"read_only","auto_verify":false}),
    );
    let session = id(&receipt, "session_id");
    fixture.outcome("area", "READ", "delivered");
    assert!(fixture.has_text(&session, "WRITE_BLOCKED"));
    assert!(fixture.root().join("area/reports/READ-v1.md").exists());
    assert!(!fixture.root().join("checkout/write-must-fail").exists());
}
