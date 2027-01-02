use anulus_core::{
    AccessMode, AnulusHost, Config, Event, EventKind, HistorySessionStatus, HostSessionEvent,
    ProtocolPermissionMode, Role,
    agent::{
        AgentEvent, ApprovalDecision, ApprovalDisposition, EngineSessionId, PermissionMode,
        SessionState, TurnStatus,
    },
    ledger::append_event,
    orchestrator::{HostOptions, SessionRequest, TurnOrigin},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Barrier, mpsc},
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_anulus");
const MOCK: &str = include_str!("fixtures/mock_protocol_engine.py");

#[cfg(target_os = "linux")]
fn process_has_argument(marker: &Path) -> bool {
    fs::read_dir("/proc").unwrap().flatten().any(|entry| {
        fs::read(entry.path().join("cmdline")).is_ok_and(|cmd| {
            cmd.split(|byte| *byte == 0)
                .any(|arg| arg == marker.as_os_str().as_encoded_bytes())
        })
    })
}

#[cfg(not(target_os = "linux"))]
fn process_has_argument(marker: &Path) -> bool {
    let output = Command::new("/bin/ps")
        .args(["-axo", "args="])
        .output()
        .unwrap();
    assert!(output.status.success(), "process table query failed");
    let marker = marker.as_os_str().as_encoded_bytes();
    output.stdout.split(|byte| *byte == b'\n').any(|line| {
        line.windows(marker.len()).enumerate().any(|(index, arg)| {
            arg == marker
                && (index == 0 || line[index - 1] == b' ')
                && line
                    .get(index + marker.len())
                    .is_none_or(|byte| *byte == b' ')
        })
    })
}

#[track_caller]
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

fn read_locked_ledger(path: &Path) -> io::Result<String> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    file.lock_shared()?;
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    Ok(contents)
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

struct Terminal {
    child: Child,
    output: mpsc::Receiver<String>,
    seen: String,
}

impl Terminal {
    fn start(fixture: &Fixture) -> Self {
        let mut child = Command::new(BIN)
            .arg("run")
            .arg(fixture.root().join("config.toml"))
            .args([
                "--workspace",
                "area",
                "--permission",
                "interactive",
                "--skills-root",
            ])
            .arg(fixture.root().join("skills"))
            .env("ANULUS_DATA_DIR", fixture.root().join("terminal"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, output) = mpsc::channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        thread::spawn(move || {
            for line in stdout.lines() {
                if send.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            output,
            seen: String::new(),
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
    }

    fn read_through(&mut self, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let line = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("waiting for {expected}: {error}\n{}", self.seen));
            self.seen.push_str(&line);
            self.seen.push('\n');
            if line.contains(expected) {
                return;
            }
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn run_terminal_streams_approves_dispatches_verifies_and_closes() {
    let mut fixture = Fixture::new();
    drop(fixture.host.take());
    fixture.host = None;
    let config = fixture.root().join("config.toml");
    let source = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("confirm_before_dispatch = true\n{source}")).unwrap();
    let mut terminal = Terminal::start(&fixture);
    terminal.read_through("[ready]");
    terminal.send("offline terminal conversation");
    terminal.read_through("ECHO offline terminal conversation");
    terminal.send("approval");
    terminal.read_through("[approval] Offline approval");
    terminal.send("y");
    terminal.read_through("[turn Completed]");
    let mut args = fixture.dispatch_args("SINGLE", fixture.root().join("checkout"), "build");
    args["auto_verify"] = json!(true);
    terminal.send(&format!("MCP {}", json!(["anulus_dispatch", args])));
    terminal.read_through("[approval] Dispatch L3 SINGLE");
    terminal.send("/status");
    terminal.read_through("\"awaiting_approval\"");
    terminal.send("y");
    terminal.read_through("status=passed");
    terminal.send("/status");
    terminal.read_through("\"undelivered_receipts\":[]");
    terminal.send("/quit");
    terminal.read_through("Session closed.");
    assert!(wait(|| terminal.child.try_wait().unwrap()).success());
    let events = anulus_core::orchestrator::read_configured_ledgers(
        &Config::load(&config, fixture.root()).unwrap(),
        Some("area"),
    )
    .unwrap();
    let (interactive_events, dispatch_events): (Vec<_>, Vec<_>) = events
        .into_iter()
        .map(|row| row.event.event)
        .partition(|kind| *kind == anulus_core::EventKind::InteractiveTurn);
    assert!(!interactive_events.is_empty());
    assert_eq!(
        dispatch_events,
        [
            anulus_core::EventKind::Dispatched,
            anulus_core::EventKind::Delivered,
            anulus_core::EventKind::VerifyStarted,
            anulus_core::EventKind::VerifyPassed
        ],
    );
    let mut eof = Terminal::start(&fixture);
    eof.read_through("[ready]");
    drop(eof.child.stdin.take());
    eof.read_through("Session closed.");
    assert!(wait(|| eof.child.try_wait().unwrap()).success());
}

#[test]
fn run_terminal_prompts_for_answers_and_can_decline_a_form() {
    let mut fixture = Fixture::new();
    drop(fixture.host.take());
    let mut terminal = Terminal::start(&fixture);
    terminal.read_through("[ready]");
    terminal.send("DEMO_INPUT");
    terminal.read_through("[input] Preferences");
    terminal.read_through("2. Blue");
    terminal.send("/status");
    terminal.read_through("\"pending_user_inputs\":1");
    terminal.send("9");
    terminal.read_through("Choose one of the numbered options.");
    terminal.send("2");
    terminal.read_through("Enter the passphrase");
    terminal.send("terminal-fixture-answer");
    terminal.read_through("[turn Completed]");
    assert!(
        terminal
            .seen
            .contains("INPUT received blue. Echo: [redacted].")
    );
    assert!(!terminal.seen.contains("terminal-fixture-answer"));
    terminal.send("DEMO_INPUT");
    terminal.read_through("[input] Preferences");
    terminal.send("/skip");
    terminal.read_through("INPUT decline");
    terminal.read_through("[turn Completed]");
    terminal.send("/status");
    terminal.read_through("\"pending_user_inputs\":0");
    terminal.send("/quit");
    terminal.read_through("Session closed.");
    assert!(wait(|| terminal.child.try_wait().unwrap()).success());
}

#[test]
fn undelivered_verify_batch_receipt_is_recovered_and_acknowledged_in_scope() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = Fixture::with_history(true);
    let result = fixture.dispatch(
        "RECEIPT",
        json!({
            "auto_verify":true, "batch_id":"closed-parent", "notify_mode":"on_batch_complete",
        }),
    );
    assert_eq!(result["ok"], true, "{result}");
    let job = id(&result, "job_id");
    let child = id(&result, "session_id");
    wait(|| fixture.has_text(&child, "STARTED").then_some(()));
    fixture.host().kill_session(&fixture.parent).unwrap();
    fixture.state(&fixture.parent, SessionState::Exited);
    fs::write(
        fixture
            .root()
            .join(format!("evidence/RECEIPT-v1/release-{job}")),
        "",
    )
    .unwrap();
    let receipt = wait(|| {
        fixture
            .host()
            .overview_status()
            .unwrap()
            .undelivered_receipts
            .into_iter()
            .next()
    });
    assert_eq!(receipt.role, Role::Verify);
    assert_eq!(receipt.batch_id.as_deref(), Some("closed-parent"));
    assert_eq!(receipt.status, "passed");
    assert_eq!(receipt.workspace, "area");
    assert_eq!(receipt.caller_session_id, fixture.parent);
    assert!(receipt.envelope.contains("[ANULUS BATCH OUTCOME]"));
    let path = fixture.root().join("history/undelivered_receipts.json");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    drop(fixture.host.take());
    let reopened = AnulusHost::new(
        Config::load(&fixture.root().join("config.toml"), fixture.root()).unwrap(),
        HostOptions::new("offline", BIN.into(), fixture.root().join("skills"))
            .with_data_dir(fixture.root().join("history")),
    )
    .unwrap();
    let new_parent = reopened
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    let other = reopened
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "target",
            "general",
        ))
        .unwrap();
    let l1 = reopened
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();
    fixture.host = Some(reopened);
    fixture.parent = new_parent;
    for session in [&fixture.parent, &other, &l1] {
        fixture.state(session, SessionState::Ready);
    }
    let args = json!({"receipt_id":receipt.receipt_id});
    fixture
        .host()
        .submit_turn(&fixture.parent, "inspect host context".into())
        .unwrap();
    wait(|| {
        fixture
            .has_text(&fixture.parent, args["receipt_id"].as_str().unwrap())
            .then_some(())
    });
    assert!(fixture.has_text(&fixture.parent, "anulus_ack_receipt"));
    fixture
        .host()
        .submit_turn(&fixture.parent, "inspect host context".into())
        .unwrap();
    wait(|| {
        fixture
            .has_text(&fixture.parent, "HOST CONTEXT []")
            .then_some(())
    });
    let entry = fixture
        .host()
        .list_session_history(Some("area"))
        .unwrap()
        .into_iter()
        .find(|entry| entry.session_id == fixture.parent)
        .unwrap();
    assert_eq!(entry.title, "inspect host context");
    assert!(fixture.events(&fixture.parent).iter().all(|event| !matches!(
        event, HostSessionEvent::TurnSubmitted { text, .. } if text.contains("[Anulus host context]")
    )));
    assert_eq!(
        fixture.status()["undelivered_receipts"][0]["receipt_id"],
        args["receipt_id"]
    );
    assert_eq!(
        fixture.response_from(&other, "anulus_status", json!({}))["undelivered_receipts"],
        json!([])
    );
    assert_eq!(
        fixture.response_from(&other, "anulus_ack_receipt", args.clone())["error_code"],
        "ERR_UNAUTHORIZED"
    );
    assert_eq!(
        fixture.response_from(&l1, "anulus_ack_receipt", args.clone())["error_code"],
        "ERR_ROLE_FORBIDDEN"
    );
    assert_eq!(fixture.response("anulus_ack_receipt", args)["ok"], true);
    assert_eq!(fixture.status()["undelivered_receipts"], json!([]));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        json!([])
    );
}

#[test]
fn single_outcome_is_retained_and_l1_receives_first_turn_context() {
    let fixture = Fixture::with_history(true);
    let result = fixture.dispatch("RECEIPT", json!({"auto_verify": false}));
    assert_eq!(result["ok"], true, "{result}");
    let child = id(&result, "session_id");
    let job = id(&result, "job_id");
    wait(|| fixture.has_text(&child, "STARTED").then_some(()));
    fixture.host().kill_session(&fixture.parent).unwrap();
    fixture.state(&fixture.parent, SessionState::Exited);
    fs::write(
        fixture
            .root()
            .join(format!("evidence/RECEIPT-v1/release-{job}")),
        "",
    )
    .unwrap();
    let receipt = wait(|| {
        fixture
            .host()
            .overview_status()
            .unwrap()
            .undelivered_receipts
            .into_iter()
            .next()
    });
    assert_eq!(receipt.batch_id, None);
    assert_eq!(receipt.role, Role::L3);
    assert_eq!(receipt.task_id, "RECEIPT");
    assert_eq!(receipt.status, "delivered");

    let l1 = fixture
        .host()
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();
    fixture.state(&l1, SessionState::Ready);
    fixture
        .host()
        .submit_turn(&l1, "inspect host context".into())
        .unwrap();
    wait(|| fixture.has_text(&l1, "HOST CONTEXT").then_some(()));
    assert!(fixture.has_text(&l1, "Role: L1"));
    assert!(fixture.has_text(&l1, "anulus_status"));
    assert!(!fixture.has_text(&l1, "anulus_ack_receipt"));
}

impl Fixture {
    fn new() -> Self {
        Self::with_history(false)
    }

    fn with_history(enabled: bool) -> Self {
        Self::with_config(enabled, "")
    }

    fn with_config(enabled: bool, acp_settings: &str) -> Self {
        let directory = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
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
            "skills/level2-core",
            "evidence",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("skills/level2-core/SKILL.md"), "# skill\n").unwrap();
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
                    "CONTROL", "STOP", "ERROR", "CHECK", "CRASH", "RECEIPT",
                ][..],
            ),
            ("target", &["HAND", "CHILD"][..]),
        ] {
            for task in tasks {
                fs::write(
                    root.join(format!("{area}/prompts/{task}-v1.md")),
                    "# Mock brief\n\nScope: fixture checkout.\nA1: run the mock protocol.\n",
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
{acp_settings}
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
        let mut options = HostOptions::new("offline", BIN.into(), root.join("skills"));
        if enabled {
            options = options.with_data_dir(root.join("history"));
        }
        let host = AnulusHost::new(Config::load(&config, root).unwrap(), options).unwrap();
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
                .session_protocol(id)
                .filter(|session| session.state == state)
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
        self.text(id).concat().contains(text)
    }

    fn response(&self, name: &str, args: Value) -> Value {
        self.response_from(&self.parent, name, args)
    }

    fn response_from(&self, session: &str, name: &str, args: Value) -> Value {
        let (history, stream) = self.host().subscribe_session_events(session).unwrap();
        self.host()
            .submit_turn(session, format!("MCP {}", json!([name, args])))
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

    fn child_credentials(&self, session: &str) -> Value {
        let path = self.root().join(format!("{session}.cred"));
        wait(|| {
            fs::read_to_string(&path)
                .ok()
                .map(|text| serde_json::from_str(&text).unwrap())
        })
    }

    fn record_codex_credentials(&self, protocol_env: &[(&str, &str)]) {
        let mut engines = self.host().configured_engines();
        let engine = engines.get_mut("codex").unwrap();
        engine
            .protocol_args
            .extend(["--cred-dir".into(), self.root().to_string_lossy().into()]);
        engine.protocol_env.extend(
            protocol_env
                .iter()
                .map(|&(key, value)| (key.into(), value.into())),
        );
        self.host().update_engines(engines, None).unwrap();
    }

    fn assert_revoked(&self, credentials: &Value) {
        let mut mcp = Command::new(BIN)
            .arg("mcp")
            .env_clear()
            .envs(
                credentials
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(key, value)| (key, value.as_str().unwrap())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            mcp.stdin.take().unwrap(),
            "{}",
            json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"anulus_status","arguments":{}}
            })
        )
        .unwrap();
        let response = mcp.wait_with_output().unwrap();
        let frame: Value = serde_json::from_slice(&response.stdout).unwrap();
        let result: Value =
            serde_json::from_str(frame["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(result["error_code"], "ERR_UNAUTHORIZED", "{result}");
    }

    fn receipt(&self, task: &str, status: &str, text: &str) -> String {
        wait(|| {
            self.events(&self.parent)
                .into_iter()
                .find_map(|event| match event {
                    HostSessionEvent::TurnSubmitted {
                        origin: TurnOrigin::Receipt,
                        text: output,
                        ..
                    } if output.starts_with("[ANULUS OUTCOME]")
                        && output.contains(&format!("task={task} "))
                        && output.contains(&format!("status={status} "))
                        && output.contains(text) =>
                    {
                        Some(output)
                    }
                    _ => None,
                })
        })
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
        read_locked_ledger(&self.root().join(format!("{workspace}/runs/offline.jsonl")))
            .unwrap()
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
        let Some(host) = self.host.take() else { return };
        let address = host.bus_address();
        drop(host);
        assert!(!Path::new(address.strip_prefix("unix://").unwrap()).exists());
        let script = self.root().join("mock_protocol_engine.py");
        assert!(!process_has_argument(&script));
    }
}

fn id(value: &Value, key: &str) -> String {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("missing {key}: {value}"))
        .into()
}

#[test]
fn l3_completed_without_receipt_waits_for_reply_and_resumes() {
    let fixture = Fixture::new();
    let job = fixture.dispatch("STOP", json!({"profile":"general","auto_verify":false}));
    let session = id(&job, "session_id");
    let job_id = id(&job, "job_id");
    fixture.state(&session, SessionState::Ready);
    let outcome = fixture.outcome("area", "STOP", "gap_blocked");
    assert_eq!(outcome["reason_code"], "spec_gap");
    assert!(
        outcome["summary"]
            .as_str()
            .unwrap()
            .contains("Need the release criteria")
    );
    let receipt = fixture.receipt("STOP", "gap_blocked", "Need the release criteria");
    assert!(receipt.contains(r#""output":"#), "{receipt}");
    let (header, summary) = receipt.split_once(" | 摘要：").unwrap();
    let details = header.split_once(" details=").unwrap().1;
    assert_eq!(
        header,
        format!(
            "[ANULUS OUTCOME] job={job_id} role=L3 task=STOP brief=v1 status=gap_blocked reason=spec_gap engine=acp model=\"confirmed-acp\" report=null artifact=null l3_report=null verify_report=null details={details}"
        )
    );
    assert!(summary.contains("Need the release criteria"));
    assert_eq!(
        summary.lines().last().unwrap(),
        format!(
            "Next step: Inspect the retained worktree and blocker package, then call anulus_reply(action=\"resume\" or \"abort\"). Reread {}.",
            json!(fixture.root().join("skills/level2-core/SKILL.md"))
        )
    );
    let overview = fixture.host().overview_status().unwrap();
    assert!(
        overview
            .sessions
            .iter()
            .any(|row| row.session_id == session && row.waiting_reply)
    );
    let status = fixture.status();
    assert_eq!(status["locks"][0]["job_id"], job_id);
    assert_eq!(status["locks"][0]["access_mode"], "write");
    let reply = fixture.response(
        "anulus_reply",
        json!({
            "job_id":job_id,"action":"resume","message":"Use the standard criteria"
        }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    fixture.outcome("area", "STOP", "delivered");
    fixture.state(&session, SessionState::Exited);
}

#[test]
fn l3_remote_error_is_redacted_through_abort() {
    let fixture = Fixture::new();
    let api_token = "example-provider-credential\nexample-provider-suffix";
    let proxy_user = "example-proxy-account";
    let proxy_password = "example-proxy-password";
    let proxy_url = format!("http://{proxy_user}:{proxy_password}@proxy.invalid:9080");
    fixture
        .record_codex_credentials(&[("EXAMPLE_API_TOKEN", api_token), ("HTTP_PROXY", &proxy_url)]);
    let job = fixture.dispatch("ERROR", json!({"auto_verify":false}));
    let session = id(&job, "session_id");
    let credentials = fixture.child_credentials(&session);
    let token = credentials["ANULUS_SESSION_TOKEN"].as_str().unwrap();
    let (history, stream) = fixture.host().subscribe_session_events(&session).unwrap();
    let event = fixture.outcome("area", "ERROR", "gap_blocked");
    assert_eq!(event["reason_code"], "env_issue");
    let receipt = fixture.receipt("ERROR", "gap_blocked", "Quota exhausted");
    assert!(receipt.contains("End of provider output"));
    assert!(receipt.contains(
        r#""error":"ProtocolError (codex_network): Quota exhausted: [redacted] [redacted] [redacted]""#
    ));
    let details = receipt
        .split_once(" details=")
        .unwrap()
        .1
        .split_once(" | 摘要")
        .unwrap()
        .0;
    let details: Value = serde_json::from_str(details).unwrap();
    let tail = details["output"].as_str().unwrap();
    assert!(tail.len() <= 2048);
    assert!(tail.ends_with("End of provider output"));
    let events: Vec<_> = history.into_iter().chain(stream.try_iter()).collect();
    assert!(events.iter().any(|event| matches!(event,
        HostSessionEvent::Agent(AgentEvent::Error(error))
            if error.detail.as_deref() == Some("Quota exhausted: [redacted] [redacted] [redacted]"))));
    assert!(
        fixture
            .text(&session)
            .join("")
            .contains("[redacted] [redacted] [redacted]")
    );
    let summary = event["summary"].as_str().unwrap();
    assert!(summary.starts_with("Protocol turn failed"));
    assert!(summary.ends_with("End of provider output"));
    assert!(!summary.contains("Provider context"));
    assert!(summary.matches('界').count() * '界'.len_utf8() <= 2048);
    let published = format!("{events:?} {receipt} {:?}", fixture.ledger("area"));
    for secret in [
        token,
        &token[..16],
        &token[16..],
        api_token,
        "example-provider-credential example-provider-suffix",
        "example-provider-credential",
        "example-provider-suffix",
        proxy_user,
        proxy_password,
        &proxy_url,
    ] {
        assert!(!published.contains(secret), "credential leaked");
    }
    let abort = fixture.response(
        "anulus_reply",
        json!({
            "job_id":job["job_id"],"action":"abort","message":"stop after quota"
        }),
    );
    assert_eq!(abort["ok"], true, "{abort}");
    fixture.outcome("area", "ERROR", "aborted");
    fixture.state(&session, SessionState::Exited);
    fixture.assert_revoked(&credentials);
    assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
}

#[test]
fn l3_user_can_switch_models_and_resume_after_remote_error() {
    let fixture = Fixture::new();
    let job = fixture.dispatch("ERROR", json!({"auto_verify":false}));
    let session = id(&job, "session_id");
    fixture.outcome("area", "ERROR", "gap_blocked");
    let host = fixture.host();
    host.set_session_model(&session, "selected-live".into())
        .unwrap();
    host.submit_turn(&session, "recover after quota".into())
        .unwrap();
    let replied = fixture.outcome("area", "ERROR", "replied");
    wait(|| {
        fixture
            .has_text(&session, "Running after model change")
            .then_some(())
    });
    let status = fixture.status();
    let resumed = status["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["job_id"] == job["job_id"])
        .unwrap();
    assert_eq!(resumed["status"], "running");
    assert!(resumed["outcome"].is_null());
    fs::write(fixture.root().join("evidence/ERROR-v1/recover"), "").unwrap();
    let delivered = fixture.outcome("area", "ERROR", "delivered");
    assert_eq!(replied["job_id"], delivered["job_id"]);
    assert_eq!(delivered["model"], "actual-live");
    fixture.receipt("ERROR", "delivered", "mock delivered");
    fixture.state(&session, SessionState::Exited);
    assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
}

#[test]
fn unattended_verification_closes_the_parent_and_batch_on_completion_or_failure() {
    for failed in [false, true] {
        let fixture = Fixture::with_config(false, "");
        if failed {
            let mut engines = fixture.host().configured_engines();
            engines
                .get_mut("acp")
                .unwrap()
                .protocol_read_only_args
                .push("--verify-error".into());
            fixture.host().update_engines(engines, None).unwrap();
        }
        let job = fixture.dispatch(
            "CHECK",
            json!({
                "auto_verify":true,"batch_id":"verify-batch","notify_mode":"on_batch_complete"
            }),
        );
        assert_eq!(job["ok"], true, "{job}");
        wait(|| {
            let status = fixture.status();
            status["locks"]
                .as_array()?
                .iter()
                .find(|lock| lock["access_mode"] == "read_only")
                .cloned()
        });
        fs::write(fixture.root().join("evidence/CHECK-v1/verify-stop"), "").unwrap();
        let event = fixture.outcome("area", "CHECK", "failed");
        assert_eq!(event["role"], "VERIFY");
        assert_eq!(event["reason_code"], "env_issue");
        let marker = if failed {
            "Verifier unavailable"
        } else {
            "Verification was unable to finish"
        };
        fixture.receipt("CHECK", "failed", marker);
        wait(|| {
            fixture
                .has_text(
                    &fixture.parent,
                    "batch=verify-batch task=CHECK total=1 passed=0 failed=1",
                )
                .then_some(())
        });
        let status = fixture.status();
        let parent = status["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["job_id"] == job["job_id"])
            .unwrap();
        assert_eq!(parent["status"], "complete");
        assert_eq!(parent["outcome"]["status"], "failed");
        assert!(status["locks"].as_array().unwrap().is_empty());
    }
}

#[test]
fn handoff_waits_for_a_child_but_reports_an_unattended_or_failed_turn() {
    for scenario in ["wait", "empty", "failed"] {
        let fixture = Fixture::new();
        let cwd = fixture.root().join("target-repo");
        let recipe = match scenario {
            "wait" => json!({"dispatch":fixture.dispatch_args("CHILD", cwd, "build")}),
            "failed" => json!({
                "dispatch": fixture.dispatch_args("CHILD", cwd, "build"),
                "error":"Handoff provider unavailable"
            }),
            _ => json!({}),
        };
        fs::write(
            fixture.root().join("area/handoffs/issue.md"),
            recipe.to_string(),
        )
        .unwrap();
        let handoff = fixture.response(
            "anulus_handoff",
            json!({
                "target_workspace":"target","handoff_path":"handoffs/issue.md","kind":"bug_report"
            }),
        );
        let task = id(&handoff, "task_id");
        let session = id(&handoff, "session_id");
        if scenario == "wait" {
            let child = wait(|| {
                fixture.text(&session).into_iter().find_map(|text| {
                    text.strip_prefix("CHILD ")
                        .map(|json| serde_json::from_str::<Value>(json).unwrap())
                })
            });
            fixture.state(&session, SessionState::Ready);
            assert!(
                !fixture
                    .ledger("target")
                    .iter()
                    .any(|row| row["task_id"] == task && row["event"] == "failed")
            );
            let child_job = id(&child, "job_id");
            fs::write(
                fixture
                    .root()
                    .join(format!("evidence/CHILD-v1/release-{child_job}")),
                "",
            )
            .unwrap();
            fixture.outcome("target", "CHILD", "verify_passed");
            fixture.outcome("target", &task, "handoff_delivered");
            fixture.receipt(&task, "delivered", "mock delivered");
        } else {
            let failure = fixture.outcome("target", &task, "failed");
            assert_eq!(failure["reason_code"], "env_issue");
            let marker = if scenario == "failed" {
                fixture.outcome("target", "CHILD", "aborted");
                "Handoff provider unavailable"
            } else {
                "Cannot route this handoff"
            };
            fixture.receipt(&task, "failed", marker);
        }
        fixture.state(&session, SessionState::Exited);
    }
}

#[test]
fn abnormal_exit_reports_provider_error_and_tail_and_reclaims_the_session() {
    let fixture = Fixture::new();
    fixture.record_codex_credentials(&[]);
    let job = fixture.dispatch("CRASH", json!({"auto_verify":false}));
    let session = id(&job, "session_id");
    let credentials = fixture.child_credentials(&session);
    let event = fixture.outcome("area", "CRASH", "failed");
    assert_eq!(event["exit_code"], 7);
    assert_eq!(event["reason_code"], "env_issue");
    let anchor = "Protocol session exited without a valid terminal outcome";
    let receipt = fixture.receipt("CRASH", "failed", anchor);
    for text in [
        anchor,
        "Provider connection lost",
        "Last output before process exit",
    ] {
        assert!(event["summary"].as_str().unwrap().contains(text));
        assert!(receipt.contains(text));
    }
    assert_eq!(
        fixture
            .ledger("area")
            .iter()
            .filter(|row| row["task_id"] == "CRASH" && row["event"] == "gap_blocked")
            .count(),
        0
    );
    fixture.state(&session, SessionState::Exited);
    fixture.assert_revoked(&credentials);
    assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
}

#[test]
fn single_dispatch_is_nonblocking_and_accounts_after_final_usage() {
    let fixture = Fixture::new();
    let started = Instant::now();
    let receipt = fixture.dispatch(
        "SINGLE",
        json!({
            "auto_verify": true,
            "stack_override": [{"engine":"codex","model":"requested-codex","thought_level":"high"}]
        }),
    );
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
    assert_eq!(verified["profile"], "verify_strict");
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
    let (_, events) = fixture
        .host()
        .subscribe_session_events(&fixture.parent)
        .unwrap();
    for turn in 0..2 {
        fixture
            .host()
            .submit_turn(&fixture.parent, format!("interactive turn {turn}"))
            .unwrap();
        loop {
            if let HostSessionEvent::Agent(AgentEvent::TurnFinished { .. }) =
                events.recv_timeout(Duration::from_secs(5)).unwrap()
            {
                break;
            }
        }
    }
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
    let runs = stats["runs"].as_array().unwrap();
    let interactive = runs
        .iter()
        .filter(|run| run["latest_event"] == "interactive_turn")
        .collect::<Vec<_>>();
    assert!(interactive.len() >= 2);
    assert!(interactive.iter().all(|run| {
        run["role"] == "L2_INTERACTIVE"
            && run["task_id"] == fixture.parent
            && run["usage"]["input_tokens"] == 10
            && run["usage"]["cache_write_tokens"] == 1
    }));
    assert_eq!(
        stats["overall"]["tokens"]["cache_write"],
        2 + interactive.len()
    );
    assert_eq!(
        stats["overall"]["tokens"]["input"],
        20 + 10 * interactive.len()
    );
    let rejected = Command::new(BIN)
        .arg("record")
        .arg(fixture.root().join("config.toml"))
        .args([
            "--workspace",
            "area",
            "--task",
            "SINGLE",
            "--event",
            "interactive_turn",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("only be recorded by the host"));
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
        let mode = fixture.host().session_protocol(session).unwrap();
        assert!(!mode.permission_locked);
        assert!(mode.can_switch_permission_live);
        assert_eq!(mode.access_mode, AccessMode::ReadOnly);
        assert_eq!(mode.permission_mode, PermissionMode::Interactive);
        fixture
            .host()
            .set_session_permission_mode(session, ProtocolPermissionMode::AutoApprove)
            .unwrap();
        assert!(fixture.host().has_running_work());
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
        if task == "ABORT" {
            wait(|| fixture.has_text(&session, "STARTED").then_some(()));
            fixture
                .host()
                .submit_turn(&session, "must be discarded".into())
                .unwrap();
            fs::write(fixture.root().join("evidence/ABORT-v1/gap"), "").unwrap();
        }
        fixture.outcome("area", task, "gap_blocked");
        if task == "READY" {
            fixture.state(&session, SessionState::Ready);
            assert!(fixture.host().has_running_work());
        }
        if task == "ABORT" {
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
                        .session_protocol(&session)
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
            !fixture
                .host()
                .session_protocol(&session)
                .unwrap()
                .pending_approvals
                .is_empty()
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

#[cfg(target_os = "linux")]
#[test]
fn isolated_acp_read_only_allows_the_reserved_report_but_denies_checkout_writes() {
    let fixture = Fixture::new();
    let sibling = fixture.root().join("area/reports/SIBLING-PROTECTED.md");
    fs::write(&sibling, "untouched sibling report\n").unwrap();
    let receipt = fixture.dispatch(
        "READ",
        json!({"profile":"general","access_mode":"read_only","auto_verify":false}),
    );
    let session = id(&receipt, "session_id");
    fixture.outcome("area", "READ", "delivered");
    assert!(fixture.has_text(&session, "WRITE_BLOCKED"));
    assert!(fixture.has_text(&session, "SIBLING_REPORT_BLOCKED"));
    assert!(fixture.root().join("area/reports/READ-v1.md").exists());
    assert_eq!(
        fs::read_to_string(&sibling).unwrap(),
        "untouched sibling report\n"
    );
    assert!(!fixture.root().join("checkout/write-must-fail").exists());
}

#[cfg(not(target_os = "linux"))]
#[test]
fn read_only_launcher_reports_unsupported_platform() {
    let output = Command::new(BIN).arg("__exec-read-only").output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("read-only landlock launcher is only supported on Linux")
    );
}

#[cfg(not(target_os = "linux"))]
#[test]
fn explicitly_enforced_landlock_refuses_read_only_acp_dispatch() {
    let fixture = Fixture::with_config(false, "enforce_landlock = true");
    let result = fixture.dispatch(
        "READ",
        json!({"profile":"general","access_mode":"read_only","auto_verify":false}),
    );
    assert_eq!(result["ok"], false, "{result}");
    assert!(
        result
            .to_string()
            .contains("enforce_landlock is only supported on Linux")
    );
    assert_eq!(fixture.host().overview_status().unwrap().sessions.len(), 1);
    assert!(fixture.host().overview_status().unwrap().locks.is_empty());
}

#[cfg(not(target_os = "linux"))]
#[test]
fn default_read_only_acp_dispatch_passes_arguments_and_reports() {
    let fixture = Fixture::new();
    let result = fixture.dispatch(
        "READ",
        json!({"profile":"general","access_mode":"read_only","auto_verify":false}),
    );
    let session = id(&result, "session_id");
    fixture.outcome("area", "READ", "delivered");
    assert!(fixture.has_text(&session, "READONLY_ARG_ENFORCED"));
    assert!(fixture.root().join("area/reports/READ-v1.md").exists());
    assert!(!fixture.root().join("checkout/write-must-fail").exists());
}

fn scope_fixture() -> Fixture {
    let fixture = Fixture::new();
    let mut engines = fixture.host().configured_engines();
    for name in ["acp", "codex"] {
        engines.get_mut(name).unwrap().protocol_args[3] = "scope".into();
    }
    fixture.host().update_engines(engines, None).unwrap();
    let cwd = fixture.root().join("checkout");
    fs::write(cwd.join(".gitignore"), "target/\n.build/\n").unwrap();
    git(&cwd, &["add", ".gitignore"]);
    git(
        &cwd,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Ignore builds",
        ],
    );
    fixture
}

fn scope_start(fixture: &Fixture, verify: bool) -> (String, String) {
    let host = fixture.host();
    host.set_session_permission_mode(&fixture.parent, ProtocolPermissionMode::AutoApprove)
        .unwrap();
    let l3 = fixture.dispatch(
        "CONTROL",
        if verify {
            json!({"auto_verify":true})
        } else {
            json!({"access_mode":"read_only","auto_verify":false})
        },
    );
    let session = id(&l3, "session_id");
    wait(|| fixture.has_text(&session, "STARTED").then_some(()));
    if !verify {
        return (id(&l3, "job_id"), session);
    }
    assert_eq!(scope_request(fixture, &session)["ok"], true);
    scope_finish(fixture);
    let verify = wait(|| {
        host.overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|row| row.role == Role::Verify)
    });
    wait(|| {
        fixture
            .has_text(&verify.session_id, "STARTED")
            .then_some(())
    });
    assert_eq!(verify.protocol.access_mode, AccessMode::ReadOnly);
    assert_eq!(verify.protocol.permission_mode, PermissionMode::AutoApprove);
    assert!(!verify.protocol.permission_locked);
    (verify.job_id.unwrap(), verify.session_id)
}

fn scope_request(fixture: &Fixture, session: &str) -> Value {
    fs::write(
        fixture.root().join("evidence/CONTROL-v1/request-outcome"),
        "",
    )
    .unwrap();
    wait(|| {
        fixture.text(session).iter().find_map(|text| {
            text.strip_prefix("SCOPE ")
                .and_then(|json| serde_json::from_str(json).ok())
        })
    })
}

fn scope_finish(fixture: &Fixture) {
    fs::write(fixture.root().join("evidence/CONTROL-v1/finish-turn"), "").unwrap();
}

#[test]
fn read_only_outcomes_allow_reserved_files_and_ignored_builds() {
    for verify in [false, true] {
        let fixture = scope_fixture();
        let (_, session) = scope_start(&fixture, verify);
        for dir in ["target", ".build"] {
            let build = fixture.root().join("checkout").join(dir);
            fs::create_dir(&build).unwrap();
            fs::write(build.join("build-output"), "sample").unwrap();
        }
        let outcome = scope_request(&fixture, &session);
        assert_eq!(outcome["ok"], true, "{outcome}");
        scope_finish(&fixture);
        if verify {
            fixture.outcome("area", "CONTROL", "verify_passed");
        } else {
            fixture.outcome("area", "CONTROL", "delivered");
        }
    }
}

#[test]
fn read_only_outcomes_reject_tracked_untracked_and_head_changes_at_intake() {
    for (verify, change) in [
        (false, "tracked"),
        (true, "added"),
        (false, "deleted"),
        (true, "head"),
    ] {
        let fixture = scope_fixture();
        let (_, session) = scope_start(&fixture, verify);
        let cwd = fixture.root().join("checkout");
        match change {
            "tracked" => fs::write(cwd.join("result.txt"), "changed").unwrap(),
            "added" => fs::write(cwd.join("new-untracked"), "added").unwrap(),
            "deleted" => fs::remove_file(cwd.join("result.txt")).unwrap(),
            "head" => {
                git(&cwd, &["reset", "--hard", "HEAD^"]);
            }
            _ => unreachable!(),
        }
        let outcome = scope_request(&fixture, &session);
        assert_eq!(outcome["error_code"], "ERR_DIRTY_WORKTREE", "{outcome}");
        assert!(
            !fixture
                .ledger("area")
                .iter()
                .any(|entry| entry["event"] == "verify_passed")
        );
    }
}

#[test]
fn a_verify_change_between_intake_and_settlement_forces_scope_conflict() {
    let fixture = scope_fixture();
    let (job, session) = scope_start(&fixture, true);
    let outcome = scope_request(&fixture, &session);
    assert_eq!(outcome["status"], "passed", "{outcome}");
    assert!(
        !fixture
            .ledger("area")
            .iter()
            .any(|entry| entry["event"] == "verify_passed")
    );
    fs::write(fixture.root().join("checkout/result.txt"), "late change").unwrap();
    scope_finish(&fixture);
    let event = fixture.outcome("area", "CONTROL", "failed");
    assert_eq!(event["job_id"], job);
    assert_eq!(event["reason_code"], "scope_conflict");
    assert!(event["summary"].as_str().unwrap().contains("result.txt"));
    let receipt = fixture.receipt("CONTROL", "failed", "scope_conflict");
    assert!(
        receipt.contains("scope_violation") && receipt.contains("result.txt"),
        "{receipt}"
    );
    assert!(
        !fixture
            .ledger("area")
            .iter()
            .any(|entry| entry["event"] == "verify_passed")
    );
    let report = fs::read_to_string(
        fixture
            .root()
            .join("area")
            .join(event["report_path"].as_str().unwrap()),
    )
    .unwrap();
    assert!(report.lines().next().unwrap().ends_with(" · failed"));
}

#[test]
fn user_turns_can_be_withdrawn_during_opening_and_running() {
    let fixture = Fixture::new();
    let host = fixture.host();
    assert!(host.has_active_sessions());
    assert!(!host.has_running_work());
    let session = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "build"))
        .unwrap();
    fixture.state(&session, SessionState::Opening);
    let (_, stream) = host.subscribe_session_events(&session).unwrap();
    for text in ["hold", "withdraw opening middle", "withdraw opening last"] {
        host.submit_turn(&session, text.into()).unwrap();
    }
    assert!(host.has_running_work());
    let queued = host.session_protocol(&session).unwrap().queued_user_turns;
    assert_eq!(queued.len(), 3);
    for item in &queued[1..] {
        assert_eq!(
            host.cancel_queued_turn(&session, item.id).unwrap().as_ref(),
            Some(&item.text)
        );
    }
    wait(|| fixture.has_text(&session, "HELD").then_some(()));
    assert!(host.has_running_work());
    assert_eq!(
        host.cancel_queued_turn(&session, queued[0].id).unwrap(),
        None
    );
    for text in ["survives", "withdraw busy middle", "withdraw busy last"] {
        host.submit_turn(&session, text.into()).unwrap();
    }
    let queued = host.session_protocol(&session).unwrap().queued_user_turns;
    for item in &queued[1..] {
        assert_eq!(
            host.cancel_queued_turn(&session, item.id).unwrap().as_ref(),
            Some(&item.text)
        );
        assert_eq!(host.cancel_queued_turn(&session, item.id).unwrap(), None);
    }
    host.cancel_turn(&session).unwrap();
    wait(|| fixture.has_text(&session, "ECHO survives").then_some(()));
    fixture.state(&session, SessionState::Ready);
    assert!(!host.has_running_work());
    assert!(
        stream
            .try_iter()
            .any(|event| event == HostSessionEvent::QueueUpdated(Vec::new()))
    );
    assert!(
        !fixture
            .text(&session)
            .iter()
            .any(|text| text.contains("withdraw"))
    );
    assert!(host.list_session_history(None).unwrap().is_empty());
    host.save_session_transcript(&session, "[]").unwrap();
    assert!(host.load_session_transcript(&session).unwrap().is_none());
    assert!(!fixture.root().join("history").exists());
    assert!(!fixture.root().join(".local/share/anulus").exists());
}

#[test]
fn permission_overrides_and_live_controls_follow_engine_and_governance() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let mut engines = host.configured_engines();
    let codex = engines.get_mut("codex").unwrap();
    codex.codex_approval_policy = Some("never".into());
    codex
        .protocol_args
        .extend(["--expect-approval".into(), "never".into()]);
    host.update_engines(engines.clone(), None).unwrap();
    let locked = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "build"))
        .unwrap();
    fixture.state(&locked, SessionState::Ready);
    assert!(
        !host
            .session_protocol(&locked)
            .unwrap()
            .can_switch_permission_live
    );
    assert!(
        host.set_session_permission_mode(&locked, ProtocolPermissionMode::Interactive)
            .unwrap_err()
            .to_string()
            .contains("never")
    );

    let codex = engines.get_mut("codex").unwrap();
    *codex.protocol_args.last_mut().unwrap() = "on-request".into();
    host.update_engines(engines.clone(), None).unwrap();
    let mut request = SessionRequest::new(Role::L2Interactive, "area", "build");
    request.permission_mode = Some(ProtocolPermissionMode::Interactive);
    let session = host.open_session(request).unwrap();
    fixture.state(&session, SessionState::Ready);
    assert!(
        host.session_protocol(&session)
            .unwrap()
            .can_switch_permission_live
    );
    wait(|| (host.session_controls(&session)?.models.len() == 2).then_some(()));
    host.set_session_model(&session, "selected-live".into())
        .unwrap();
    host.set_session_thought_level(&session, "high".into())
        .unwrap();
    wait(|| {
        (host
            .session_controls(&session)?
            .current_thought_level_id
            .as_deref()
            == Some("high"))
        .then_some(())
    });
    assert!(fixture.events(&session).iter().any(|event| matches!(event,
        HostSessionEvent::Agent(AgentEvent::ControlsUpdated(controls))
        if controls.current_model_id.as_deref() == Some("selected-live")
    )));
    host.submit_turn(&session, "approval".into()).unwrap();
    fixture.state(&session, SessionState::AwaitingApproval);
    assert!(host.has_running_work());
    host.set_session_permission_mode(&session, ProtocolPermissionMode::AutoApprove)
        .unwrap();
    assert_eq!(
        host.session_protocol(&session).unwrap().permission_mode,
        PermissionMode::AutoApprove
    );
    wait(|| fixture.has_text(&session, "accept").then_some(()));
    fixture.state(&session, SessionState::Ready);
    host.set_session_permission_mode(&session, ProtocolPermissionMode::Interactive)
        .unwrap();
    assert!(!host.has_running_work());

    let mut request = SessionRequest::new(Role::Verify, "area/checkout", "general");
    request.permission_mode = Some(ProtocolPermissionMode::AutoApprove);
    let verify = host.open_session(request).unwrap();
    fixture.state(&verify, SessionState::Ready);
    let permissions = host.session_protocol(&verify).unwrap();
    assert_eq!(permissions.access_mode, AccessMode::ReadOnly);
    assert!(!permissions.permission_locked);
    assert!(permissions.can_switch_permission_live);
    assert_eq!(permissions.permission_mode, PermissionMode::AutoApprove);
    host.set_session_permission_mode(&verify, ProtocolPermissionMode::Interactive)
        .unwrap();
    assert_eq!(
        host.session_protocol(&verify).unwrap().access_mode,
        AccessMode::ReadOnly
    );
    let (_, verify_stream) = host.subscribe_session_events(&verify).unwrap();
    host.submit_turn(&verify, "approval".into()).unwrap();
    let verify_request = loop {
        if let HostSessionEvent::Agent(AgentEvent::ApprovalRequested(request)) =
            verify_stream.recv_timeout(Duration::from_secs(3)).unwrap()
        {
            break request;
        }
    };
    host.decide_approval(&verify, verify_request.id, ApprovalDecision::AllowOnce)
        .unwrap();
    wait(|| {
        fixture
            .events(&verify)
            .contains(&HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
                id: verify_request.id,
                disposition: ApprovalDisposition::Allowed,
            }))
            .then_some(())
    });
    wait(|| {
        fixture
            .text(&verify)
            .iter()
            .any(|text| {
                text.contains("APPROVAL ") && text.contains("selected") && text.contains("yes")
            })
            .then_some(())
    });
    fixture.state(&verify, SessionState::Ready);

    engines.get_mut("acp").unwrap().protocol_permission_mode =
        Some(ProtocolPermissionMode::AutoApprove);
    host.update_engines(engines.clone(), None).unwrap();
    let mut request = SessionRequest::new(Role::Verify, "area/checkout", "general");
    request.permission_mode = Some(ProtocolPermissionMode::Interactive);
    let auto_verify = host.open_session(request).unwrap();
    fixture.state(&auto_verify, SessionState::Ready);
    let auto_permissions = host.session_protocol(&auto_verify).unwrap();
    assert!(!auto_permissions.permission_locked);
    assert!(auto_permissions.can_switch_permission_live);
    assert_eq!(auto_permissions.access_mode, AccessMode::ReadOnly);
    assert_eq!(
        auto_permissions.permission_mode,
        PermissionMode::Interactive
    );
    host.set_session_permission_mode(&auto_verify, ProtocolPermissionMode::AutoApprove)
        .unwrap();
    host.submit_turn(&auto_verify, "approval".into()).unwrap();
    wait(|| {
        fixture
            .text(&auto_verify)
            .iter()
            .any(|text| {
                text.contains("APPROVAL ") && text.contains("selected") && text.contains("yes")
            })
            .then_some(())
    });
    fixture.state(&auto_verify, SessionState::Ready);
    engines.get_mut("acp").unwrap().protocol_permission_mode = None;

    let saved_codex_args = engines["codex"].protocol_args.clone();
    for (mode, policy) in [
        (ProtocolPermissionMode::AutoApprove, "never"),
        (ProtocolPermissionMode::Interactive, "on-request"),
    ] {
        let codex = engines.get_mut("codex").unwrap();
        codex.protocol_args.clone_from(&saved_codex_args);
        codex.protocol_args[3] = "interactive".into();
        *codex.protocol_args.last_mut().unwrap() = policy.into();
        codex.protocol_args.push("--expect-read-only".into());
        codex.codex_sandbox = Some("workspace-write".into());
        codex.codex_approval_policy = Some("never".into());
        host.update_engines(engines.clone(), None).unwrap();
        let mut request = SessionRequest::new(Role::Verify, "area/checkout", "build");
        request.permission_mode = Some(mode);
        let verify = host.open_session(request).unwrap();
        fixture.state(&verify, SessionState::Ready);
        let permissions = host.session_protocol(&verify).unwrap();
        assert!(!permissions.permission_locked);
        assert_eq!(permissions.access_mode, AccessMode::ReadOnly);
        assert_eq!(permissions.permission_mode, mode.into());
        assert_eq!(permissions.can_switch_permission_live, policy != "never");
    }

    let codex = engines.get_mut("codex").unwrap();
    codex.protocol_args = saved_codex_args;
    codex.codex_approval_policy = None;
    host.update_engines(engines, None).unwrap();
    let receipt = fixture.dispatch("CONTROL", json!({"auto_verify":false}));
    let job_session = id(&receipt, "session_id");
    fixture.state(&job_session, SessionState::Ready);
    wait(|| fixture.has_text(&job_session, "STARTED").then_some(()));
    assert!(host.has_running_work());
    wait(|| (host.session_controls(&job_session)?.models.len() == 2).then_some(()));
    host.set_session_permission_mode(&job_session, ProtocolPermissionMode::AutoApprove)
        .unwrap();
    host.set_session_permission_mode(&job_session, ProtocolPermissionMode::Interactive)
        .unwrap();
    host.set_session_model(&job_session, "selected-live".into())
        .unwrap();
    host.set_session_thought_level(&job_session, "high".into())
        .unwrap();
    host.submit_turn(&job_session, "deliver with selected controls".into())
        .unwrap();
    let ledger = fixture.outcome("area", "CONTROL", "delivered");
    assert_eq!(ledger["model"], "actual-live");
    fixture.state(&fixture.parent, SessionState::Ready);
    wait(|| (!host.has_running_work()).then_some(()));
}

#[test]
fn persistent_history_resumes_the_same_directory_across_host_restarts() {
    let mut fixture = Fixture::with_history(true);
    let session = fixture.parent.clone();
    let request = || SessionRequest::new(Role::L2Interactive, "area", "general");
    fixture
        .host()
        .submit_turn(&session, "First question\nsecond line".into())
        .unwrap();
    wait(|| {
        fixture
            .has_text(&session, "ECHO First question")
            .then_some(())
    });
    assert_eq!(
        fixture.host().list_session_history(Some("area")).unwrap()[0].title,
        "First question"
    );
    fixture
        .host()
        .save_session_transcript(&session, r#"[{"text":"Remember this"}]"#)
        .unwrap();
    let directory = fixture.root().join("history/sessions");
    for _ in 0..2 {
        drop(fixture.host.take());
        let host = AnulusHost::new(
            Config::load(&fixture.root().join("config.toml"), fixture.root()).unwrap(),
            HostOptions::new("offline", BIN.into(), fixture.root().join("skills"))
                .with_data_dir(fixture.root().join("history")),
        )
        .unwrap();
        assert_eq!(
            host.list_session_history(None).unwrap()[0].status,
            HistorySessionStatus::Exited
        );
        assert_eq!(
            host.resume_history_session(&session, request()).unwrap(),
            session
        );
        assert!(host.resume_history_session(&session, request()).is_err());
        fixture.host = Some(host);
        fixture.state(&session, SessionState::Ready);
        let host = fixture.host();
        assert_eq!(host.session_replayed_entries(&session).len(), 2);
        assert_eq!(
            host.load_session_transcript(&session).unwrap().unwrap(),
            r#"[{"text":"Remember this"}]"#
        );
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        assert_eq!(
            host.list_session_history(None).unwrap()[0].status,
            HistorySessionStatus::Running
        );
    }
}

#[test]
fn relative_ledger_paths_support_verify_and_rework_after_moving_workspaces() {
    let source = Fixture::new();
    let target = Fixture::new();
    assert_ne!(source.root(), target.root());
    let receipt = source.dispatch("SINGLE", json!({"auto_verify":false}));
    let job = id(&receipt, "job_id");
    let delivery = source.outcome("area", "SINGLE", "delivered");
    assert_eq!(delivery["report_path"], "reports/SINGLE-v1.md");
    assert_eq!(
        source.outcome("area", "SINGLE", "dispatched")["report_path"],
        delivery["report_path"]
    );
    fs::create_dir_all(target.root().join("area/runs")).unwrap();
    fs::copy(
        source.root().join("area/runs/offline.jsonl"),
        target.root().join("area/runs/host-a.jsonl"),
    )
    .unwrap();
    fs::copy(
        source.root().join("area/reports/SINGLE-v1.md"),
        target.root().join("area/reports/SINGLE-v1.md"),
    )
    .unwrap();
    fs::write(
        target.root().join("checkout/result.txt"),
        "different fixture commit\n",
    )
    .unwrap();
    git(&target.root().join("checkout"), &["add", "result.txt"]);
    git(
        &target.root().join("checkout"),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Different fixture base",
        ],
    );
    let verify = target.response(
        "anulus_dispatch",
        json!({
            "role":"VERIFY","task_id":"SINGLE","brief_version":"v1","tier":"strict",
            "execution_cwd":target.root().join("checkout"),"parent_job_id":job
        }),
    );
    assert_eq!(verify["ok"], true, "{verify}");
    let verification = target.outcome("area", "SINGLE", "verify_passed");
    assert_eq!(verification["report_path"], "reports/SINGLE-v1-verify.md");
    fs::write(
        target.root().join("area/prompts/SINGLE-v2.md"),
        "Reproduction: run the old tests.\nR1: rerun the full suite.\n",
    )
    .unwrap();
    let rework = target.dispatch(
        "SINGLE",
        json!({"kind":"rework","brief_version":"v2","auto_verify":false}),
    );
    assert_eq!(rework["ok"], true, "{rework}");
    let new_report = wait(|| {
        target
            .ledger("area")
            .into_iter()
            .find(|row| row["job_id"] == rework["job_id"] && row["event"] == "delivered")
    });
    assert_eq!(new_report["report_path"], "reports/SINGLE-v2.md");
}

#[test]
fn handoff_aborts_gap_blocked_child_and_releases_its_checkout_lock() {
    let fixture = Fixture::new();
    fs::copy(
        fixture.root().join("area/prompts/GAP-v1.md"),
        fixture.root().join("target/prompts/GAP-v1.md"),
    )
    .unwrap();
    fs::write(
        fixture.root().join("area/handoffs/issue.md"),
        json!({
            "dispatch":fixture.dispatch_args("GAP", fixture.root().join("target-repo"), "build")
        })
        .to_string(),
    )
    .unwrap();
    let handoff = fixture.response(
        "anulus_handoff",
        json!({
            "target_workspace":"target","handoff_path":"handoffs/issue.md","kind":"bug_report"
        }),
    );
    let task = id(&handoff, "task_id");
    fixture.outcome("target", "GAP", "gap_blocked");
    fixture.outcome("target", &task, "failed");
    fixture.outcome("target", "GAP", "aborted");
    wait(|| {
        fixture
            .host()
            .overview_status()
            .unwrap()
            .locks
            .is_empty()
            .then_some(())
    });
}

#[test]
fn failed_async_handoff_child_removes_created_worktree_and_branch() {
    let fixture = Fixture::new();
    let repo = fixture.root().join("target-repo");
    fs::write(
        fixture.root().join("area/handoffs/issue.md"),
        json!({
            "dispatch":fixture.dispatch_args("CHILD", repo.clone(), "fail"),
            "error":"Fixture handoff finished"
        })
        .to_string(),
    )
    .unwrap();
    let handoff = fixture.response(
        "anulus_handoff",
        json!({
            "target_workspace":"target","handoff_path":"handoffs/issue.md","kind":"bug_report"
        }),
    );
    let session = id(&handoff, "session_id");
    let child = wait(|| {
        fixture.text(&session).into_iter().find_map(|text| {
            text.strip_prefix("CHILD ")
                .map(|value| serde_json::from_str::<Value>(value).unwrap())
        })
    });
    let branch = id(&child, "worktree_branch");
    let checkout = PathBuf::from(id(&child, "execution_cwd"));
    fixture.state(&id(&child, "session_id"), SessionState::Exited);
    wait(|| {
        (!checkout.exists() && git(&repo, &["branch", "--list", &branch]).is_empty()).then_some(())
    });
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), fixture.initial_head);
    assert!(fixture.host().overview_status().unwrap().locks.is_empty());
}

#[test]
fn locked_ledger_reads_never_observe_partial_lines_during_concurrent_appends() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = directory.path().join("runs/offline.jsonl");
    let writes = 64;
    let summary = "x".repeat(5000);
    let barrier = Arc::new(Barrier::new(2));
    let writer_barrier = Arc::clone(&barrier);
    let writer_ledger = ledger.clone();
    let writer_summary = summary.clone();
    let writer = thread::spawn(move || {
        writer_barrier.wait();
        for index in 0..writes {
            let mut event = Event::new(
                "test-host".into(),
                format!("TASK-{index}"),
                Role::L2Interactive,
                EventKind::InteractiveTurn,
            )
            .unwrap();
            event.summary = Some(writer_summary.clone());
            assert!(serde_json::to_vec(&event).unwrap().len() > 4096);
            append_event(&writer_ledger, &event).unwrap();
        }
    });
    barrier.wait();
    while !writer.is_finished() {
        let contents = read_locked_ledger(&ledger).unwrap();
        for line in contents.lines() {
            serde_json::from_str::<Value>(line)
                .unwrap_or_else(|error| panic!("partial ledger line observed: {error}"));
        }
    }
    writer.join().unwrap();
    let contents = read_locked_ledger(&ledger).unwrap();
    let rows: Vec<Value> = contents
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), writes);
    assert_eq!(
        read_locked_ledger(&directory.path().join("missing.jsonl")).unwrap(),
        ""
    );
}

#[cfg(unix)]
#[test]
fn run_terminal_signal_reaps_engine_process_group_and_eof_waits_for_running_turn() {
    let mut fixture = Fixture::new();
    drop(fixture.host.take());

    for signal in ["INT", "TERM"] {
        let mut terminal = Terminal::start(&fixture);
        terminal.read_through("[ready]");
        let marker = fixture.root().join(format!("grandchild-{signal}.marker"));
        terminal.send(&format!("SPAWN_MARKER {}", marker.display()));
        terminal.read_through("MARKER_SPAWNED");
        assert!(
            process_has_argument(&marker),
            "expected spawned grandchild process to be running before SIG{signal}"
        );
        let status = Command::new("kill")
            .args([format!("-{signal}"), terminal.child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success(), "kill -{signal} failed");
        terminal.read_through("Session closed.");
        let exit = wait(|| terminal.child.try_wait().unwrap());
        assert!(
            exit.success(),
            "anulus run did not exit gracefully on SIG{signal}: {exit:?}"
        );
        wait(|| (!process_has_argument(&marker)).then_some(()));
    }

    // Piped stdin EOF while a turn is running waits for the turn to complete before closing.
    let mut piped = Terminal::start(&fixture);
    piped.read_through("[ready]");
    piped.send("DELAY_ECHO pipeline-eof");
    drop(piped.child.stdin.take());
    piped.read_through("DELAYED pipeline-eof");
    piped.read_through("[turn Completed]");
    piped.read_through("Session closed.");
    assert!(wait(|| piped.child.try_wait().unwrap()).success());
}

#[cfg(target_os = "linux")]
#[test]
fn landlock_read_only_allows_dev_null_truncate_and_blocks_target_and_tty() {
    let dir = tempfile::tempdir().unwrap();
    let writable = dir.path().join("writable");
    let blocked = dir.path().join("blocked");
    let symlink_dir = dir.path().join("writable-link");
    fs::create_dir_all(&writable).unwrap();
    fs::create_dir_all(&blocked).unwrap();
    std::os::unix::fs::symlink(&writable, &symlink_dir).unwrap();

    // Reject root, parent-dir traversal, and symlink writable roots before exec.
    for invalid in [
        PathBuf::from("/"),
        writable.join("..").join("writable"),
        symlink_dir,
    ] {
        let output = Command::new(BIN)
            .arg("__exec-read-only")
            .arg(&invalid)
            .args(["--", "/bin/sh", "-c", "exit 0"])
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "expected __exec-read-only to reject {}",
            invalid.display()
        );
    }

    // Inside Landlock: >/dev/null (O_TRUNC) and explicit O_WRONLY|O_TRUNC on /dev/null succeed,
    // writing to the allowed directory succeeds, and writing to the target directory fails.
    let output = Command::new(BIN)
        .arg("__exec-read-only")
        .arg(&writable)
        .args([
            "--",
            "python3",
            "-c",
            r#"
import errno, os, pathlib, subprocess, sys
writable, blocked = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
subprocess.run(["sh", "-c", "printf ok >/dev/null"], check=True)
fd = os.open("/dev/null", os.O_WRONLY | os.O_TRUNC)
os.write(fd, b"ok")
os.close(fd)
(writable / "allowed.txt").write_text("ok", encoding="utf-8")
try:
    (blocked / "denied.txt").write_text("no", encoding="utf-8")
except PermissionError:
    pass
else:
    sys.exit("write outside writable root unexpectedly succeeded")
"#,
        ])
        .arg(&writable)
        .arg(&blocked)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "landlock /dev/null + target test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(writable.join("allowed.txt")).unwrap(),
        "ok"
    );
    assert!(!blocked.join("denied.txt").exists());

    // Under a real controlling terminal (/dev/tty), Landlock blocks writing to /dev/tty.
    let tty_check = Command::new("python3")
        .args([
            "-c",
            r#"
import errno, fcntl, os, pty, subprocess, sys, termios
bin_path, writable = sys.argv[1], sys.argv[2]
master, slave = pty.openpty()
def setup_ctty():
    os.setsid()
    fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
proc = subprocess.run(
    [
        bin_path, "__exec-read-only", writable, "--", "python3", "-c",
        "import errno, os, sys\n"
        "try:\n"
        "    fd = os.open('/dev/tty', os.O_WRONLY)\n"
        "    os.close(fd)\n"
        "    sys.exit(2)\n"
        "except PermissionError:\n"
        "    sys.exit(0)\n"
        "except OSError as exc:\n"
        "    sys.exit(f'unexpected errno {exc.errno}')\n"
    ],
    stdin=slave,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    preexec_fn=setup_ctty,
)
os.close(master)
os.close(slave)
if proc.returncode != 0:
    sys.stderr.write(proc.stderr.decode("utf-8", "replace"))
    sys.exit(proc.returncode)
"#,
            BIN,
        ])
        .arg(&writable)
        .output()
        .unwrap();
    assert!(
        tty_check.status.success(),
        "landlock /dev/tty write block failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&tty_check.stdout),
        String::from_utf8_lossy(&tty_check.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn landlock_single_report_file_allows_self_write_and_blocks_sibling_modify_unlink_and_symlink_parent()
 {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let reports = root.join("reports");
    let evidence = root.join("evidence");
    fs::create_dir_all(&reports).unwrap();
    fs::create_dir_all(&evidence).unwrap();

    let own_report = reports.join("TASK-A-v1.md");
    let sibling_report = reports.join("TASK-B-v1.md");
    fs::write(&own_report, "").unwrap();
    fs::write(&sibling_report, "sibling original content\n").unwrap();

    // Intermediate symlink component in --file or directory argument must be rejected before exec.
    let link_parent = root.join("reports-link");
    std::os::unix::fs::symlink(&reports, &link_parent).unwrap();
    for bad_args in [
        vec![link_parent.join("TASK-A-v1.md")],
        vec![PathBuf::from("--file"), link_parent.join("TASK-A-v1.md")],
    ] {
        let output = Command::new(BIN)
            .arg("__exec-read-only")
            .args(&bad_args)
            .args(["--", "/bin/sh", "-c", "exit 0"])
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "expected __exec-read-only to reject intermediate symlink {bad_args:?}"
        );
    }

    // Grant write/truncate ONLY to own_report (--file) and write access to evidence dir.
    let output = Command::new(BIN)
        .arg("__exec-read-only")
        .arg(&evidence)
        .arg("--file")
        .arg(&own_report)
        .args([
            "--",
            "python3",
            "-c",
            r##"
import errno, os, pathlib, sys
own, sibling, reports, evidence = (pathlib.Path(a) for a in sys.argv[1:5])

# 1. Writing & truncating own pre-created report succeeds.
own.write_text("# My report\nverified\n", encoding="utf-8")

# 2. Modifying sibling report in the same reports/ directory MUST fail with EACCES.
try:
    sibling.write_text("tampered\n", encoding="utf-8")
except PermissionError as exc:
    assert exc.errno == errno.EACCES, f"expected EACCES on modify, got {exc.errno}"
else:
    sys.exit("modifying sibling report unexpectedly succeeded")

# 3. Deleting sibling report in the same reports/ directory MUST fail with EACCES.
try:
    os.unlink(sibling)
except PermissionError as exc:
    assert exc.errno == errno.EACCES, f"expected EACCES on unlink, got {exc.errno}"
else:
    sys.exit("unlinking sibling report unexpectedly succeeded")

# 4. Creating a new file in reports/ MUST fail with EACCES.
try:
    (reports / "rogue.md").write_text("rogue", encoding="utf-8")
except PermissionError as exc:
    assert exc.errno == errno.EACCES, f"expected EACCES on create, got {exc.errno}"
else:
    sys.exit("creating new file in reports/ unexpectedly succeeded")

# 5. Writing inside evidence directory succeeds.
(evidence / "log.txt").write_text("evidence ok", encoding="utf-8")
"##,
        ])
        .arg(&own_report)
        .arg(&sibling_report)
        .arg(&reports)
        .arg(&evidence)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "single-file Landlock test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(&own_report).unwrap(),
        "# My report\nverified\n"
    );
    assert_eq!(
        fs::read_to_string(&sibling_report).unwrap(),
        "sibling original content\n"
    );
    assert!(!reports.join("rogue.md").exists());
    assert_eq!(
        fs::read_to_string(evidence.join("log.txt")).unwrap(),
        "evidence ok"
    );
}
