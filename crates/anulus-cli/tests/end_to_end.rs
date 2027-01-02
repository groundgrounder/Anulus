use anulus_core::{
    AnulusHost, Config, HostSessionEvent, Role,
    agent::{AgentEvent, SessionState},
    orchestrator::{HostOptions, SessionRequest},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
fn wait(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !check() {
        assert!(Instant::now() < deadline, "mock condition timed out");
        thread::sleep(Duration::from_millis(15));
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

// Dispatched mock agents execute test commands in the running protocol turn.
// Use numbered read-only-safe files so Landlock-sandboxed children only need read access.
fn engine_command(directory: &Path, session: &str, text: &str) {
    let mut seq = 0usize;
    let path = loop {
        let candidate = directory.join(format!("{session}.command.{seq}"));
        if !candidate.exists() {
            break candidate;
        }
        seq += 1;
    };
    let temporary = directory.join(format!("{session}.command.{seq}.tmp"));
    fs::write(&temporary, text).unwrap();
    fs::rename(temporary, path).unwrap();
}

fn find_session_artifact(root: &Path, primary: &Path, filename: &str) -> Option<PathBuf> {
    let direct = primary.join(filename);
    if direct.is_file() {
        return Some(direct);
    }
    let mut stack = vec![root.join("evidence")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|n| n.to_str()) == Some(filename) {
                return Some(path);
            }
        }
    }
    None
}

fn rpc(env: &BTreeMap<String, String>, requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(BIN)
        .arg("mcp")
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in requests {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
    String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn call(env: &BTreeMap<String, String>, name: &str, args: Value) -> Value {
    let response = rpc(
        env,
        &[json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}
        })],
    );
    let result: Value = serde_json::from_str(
        response[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(response[0]["result"]["isError"], result["ok"] != true);
    result
}

fn assert_caller(
    credentials: &BTreeMap<String, String>,
    skills: &Path,
    role: &str,
    workspace: &str,
    skill: &str,
    job: Option<&str>,
) {
    let status = call(credentials, "anulus_status", json!({}));
    assert_eq!(status["ok"], true, "{status}");
    let caller = &status["caller"];
    assert_eq!(
        *caller,
        json!({
            "session_id": credentials["ANULUS_SESSION_ID"],
            "role": role,
            "workspace": workspace,
            "skill_path": skills.join(skill).join("SKILL.md"),
            "job_id": job,
        })
    );
    for key in ["ANULUS_SESSION_TOKEN", "ANULUS_BUS_ADDR"] {
        assert!(!caller.to_string().contains(&credentials[key]));
    }
}

struct Fixture {
    host: Option<AnulusHost>,
    l2: String,
    config: PathBuf,
    directory: tempfile::TempDir,
}

impl Fixture {
    fn new(confirm: bool) -> Self {
        let directory = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let root = directory.path();
        for path in [
            "root",
            "workspace/prompts",
            "workspace/reports",
            "checkout",
            "skills",
        ] {
            fs::create_dir_all(root.join(path)).unwrap();
        }
        let mock = root.join("mock_protocol_engine.py");
        let credentials = root.join("workspace/reports");
        fs::write(&mock, MOCK).unwrap();
        let config = root.join("config.toml");
        fs::write(
            root.join("workspace/plan.yaml"),
            "tasks:\n  - id: TASK\n    title: Example task\nopen_questions:\n",
        )
        .unwrap();
        for task in ["TASK", "LOCK", "PENDING", "EXIT", "ABORT"] {
            fs::write(
                root.join(format!("workspace/prompts/{task}-v1.md")),
                "# Example brief\n\nScope: fixture checkout.\nA1: run the mock protocol.\n",
            )
            .unwrap();
        }
        let source = format!(
            r#"
confirm_before_dispatch = {confirm}

[level1]
id = "global"
path = "root"

[[level2]]
id = "workspace"
path = "workspace"

[[level3]]
id = "workspace/checkout"
path = "checkout"
level2 = "workspace"

[engines.engine-a]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--cred-dir", {credentials:?}, "--model", "family-a-pro"]
default_family = "family-a"

[engines.engine-b]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--cred-dir", {credentials:?}, "--model", "family-b-mini"]
default_family = "family-b"

[profiles]
general = [{{engine = "engine-a"}}]
verify_cross = [{{engine = "engine-a"}}, {{engine = "engine-b"}}]
"#
        );
        fs::write(&config, &source).unwrap();
        let config_data = Config::load(&config, root).unwrap();
        let options = HostOptions::new("host-example", PathBuf::from(BIN), root.join("skills"));
        let host = AnulusHost::new(config_data, options).unwrap();
        let l2 = host
            .open_session(SessionRequest::new(
                Role::L2Interactive,
                "workspace",
                "general",
            ))
            .unwrap();
        let fixture = Self {
            host: Some(host),
            l2,
            config,
            directory,
        };
        fixture.wait_ready(&fixture.l2);
        fixture
    }

    fn host(&self) -> &AnulusHost {
        self.host.as_ref().unwrap()
    }
    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn credentials(&self, session: &str) -> BTreeMap<String, String> {
        let filename = format!("{session}.cred");
        let primary = self.root().join("workspace/reports");
        let mut credentials = None;
        wait(|| {
            credentials =
                find_session_artifact(&self.root().join("workspace"), &primary, &filename)
                    .and_then(|path| fs::read(&path).ok())
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok());
            credentials.is_some()
        });
        credentials.unwrap()
    }

    fn l2(&self, tool: &str, args: Value) -> Value {
        call(&self.credentials(&self.l2), tool, args)
    }

    fn status(&self) -> Value {
        self.l2("anulus_status", json!({}))
    }

    fn dispatch(&self, task: &str, overrides: Value) -> Value {
        let mut args = json!({
            "role":"L3","task_id":task,"brief_version":"v1","execution_cwd": self.root().join("checkout"),
            "tier":"strict","summary":"example dispatch"
        });
        args.as_object_mut()
            .unwrap()
            .extend(overrides.as_object().unwrap().clone());
        self.l2("anulus_dispatch", args)
    }

    fn transcript(&self, session: &str) -> String {
        self.host()
            .subscribe_session_events(session)
            .map(|(events, _)| {
                events
                    .into_iter()
                    .filter_map(|event| match event {
                        HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) => Some(text),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    fn wait_ready(&self, session: &str) {
        wait(|| {
            self.host()
                .session_protocol(session)
                .is_some_and(|proto| proto.state == SessionState::Ready)
        });
    }

    fn wait_exited(&self, session: &str) {
        wait(|| {
            self.host()
                .session_protocol(session)
                .is_some_and(|proto| proto.state == SessionState::Exited)
        });
    }

    fn wait_for(&self, session: &str, text: &str) {
        wait(|| self.transcript(session).contains(text));
    }

    fn key(&self, session: &str, key: &str) {
        if session == self.l2 {
            self.host().submit_turn(session, key.into()).unwrap();
        } else {
            engine_command(&self.root().join("workspace/reports"), session, key);
        }
    }

    fn run_job(&self, receipt: &Value) -> (String, String) {
        assert_eq!(receipt["ok"], true, "{receipt}");
        let job = receipt["job_id"].as_str().unwrap().to_owned();
        let session = receipt["session_id"].as_str().unwrap().to_owned();
        self.wait_for(&session, "MOCK INPUT [ANULUS START]");
        (job, session)
    }

    fn ledger(&self) -> String {
        read_locked_ledger(&self.root().join("workspace/runs/host-example.jsonl")).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let host = self.host.take().unwrap();
        let address = host.bus_address();
        let socket = Path::new(address.strip_prefix("unix://").unwrap());
        drop(host);
        assert!(!socket.exists() && !socket.parent().unwrap().exists());
        let marker = self.root().join("mock_protocol_engine.py");
        wait(|| !process_has_argument(&marker));
    }
}

#[test]
fn a7_authentication_rejects_missing_wrong_and_tampered_identity() {
    let fixture = Fixture::new(false);
    let address = fixture.host().bus_address();
    let socket = Path::new(address.strip_prefix("unix://").unwrap());
    assert_eq!(
        socket.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        socket
            .parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let credentials = fixture.credentials(&fixture.l2);
    let token = &credentials["ANULUS_SESSION_TOKEN"];
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let mut missing = credentials.clone();
    missing.remove("ANULUS_SESSION_TOKEN");
    assert_eq!(
        call(&missing, "anulus_status", json!({}))["error_code"],
        "ERR_UNAUTHORIZED"
    );
    for (key, value) in [
        ("ANULUS_SESSION_TOKEN", "wrong"),
        ("ANULUS_ROLE", "L1"),
        ("ANULUS_WORKSPACE", "foreign"),
        ("ANULUS_SESSION_ID", "fake"),
    ] {
        let mut forged = credentials.clone();
        forged.insert(key.into(), value.into());
        let result = call(&forged, "anulus_status", json!({}));
        assert_eq!(result["error_code"], "ERR_UNAUTHORIZED");
        assert!(!result.to_string().contains(token));
    }
    fixture.key(&fixture.l2, "ECHO TOKEN");
    fixture.wait_for(&fixture.l2, "[redacted] ECHO TOKEN COMPLETE");
    assert!(!fixture.transcript(&fixture.l2).contains(token));
    let record = fixture.l2(
        "anulus_record_event",
        json!({"task_id":"TASK","event":"light_done","summary":token}),
    );
    assert_eq!(record["ok"], true);
    assert!(fixture.ledger().contains("[redacted]"));
    assert!(!fixture.ledger().contains(token));
}

#[test]
fn a7_l1_reads_locks_and_denies_control_tools_before_argument_validation() {
    let fixture = Fixture::new(false);
    let l1 = fixture
        .host()
        .open_session(SessionRequest::new(Role::L1, "global", "general"))
        .unwrap();
    let cred = fixture.credentials(&l1);
    let (job, _) = fixture.run_job(&fixture.dispatch("TASK", json!({"auto_verify":false})));
    assert_caller(
        &cred,
        &fixture.root().join("skills"),
        "L1",
        "global",
        "level1-core",
        None,
    );
    assert_caller(
        &fixture.credentials(&fixture.l2),
        &fixture.root().join("skills"),
        "L2_INTERACTIVE",
        "workspace",
        "level2-core",
        None,
    );
    let status = call(&cred, "anulus_status", json!({"stats":true}));
    assert_eq!(status["ok"], true, "{status}");
    assert_eq!(status["locks"][0]["job_id"], job);
    for tool in [
        "anulus_dispatch",
        "anulus_reply",
        "anulus_record_event",
        "anulus_handoff",
    ] {
        assert_eq!(
            call(&cred, tool, json!({"incompatible":"arguments"}))["error_code"],
            "ERR_ROLE_FORBIDDEN"
        );
    }
    assert_eq!(
        fixture.l2("anulus_handoff", json!({}))["error_code"],
        "ERR_INVALID_ARGUMENT"
    );
}

#[test]
fn automatic_codex_verification_remains_read_only_after_parent_auto_approval() {
    let fixture = Fixture::new(false);
    let host = fixture.host();
    let mut engines = host.configured_engines();
    let review = engines.get_mut("engine-b").unwrap();
    review.protocol = Some(anulus_core::ProtocolKind::Codex);
    let args = &mut review.protocol_args;
    args[2] = "codex".into();
    args.push("--expect-reserved-writes".into());
    host.update_engines(engines, None).unwrap();
    host.set_session_permission_mode(
        &fixture.l2,
        anulus_core::ProtocolPermissionMode::AutoApprove,
    )
    .unwrap();
    let (job, session) = fixture.run_job(&fixture.dispatch("TASK", json!({})));
    fixture.key(&session, "DELIVER");
    let mut verify = None;
    wait(|| {
        verify = host
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|row| row.role == Role::Verify && row.parent_job_id.as_deref() == Some(&job));
        verify.is_some()
    });
    let verify = verify.unwrap();
    assert_eq!(verify.brief_version.as_deref(), Some("v1"));
    assert_eq!(verify.protocol.protocol, anulus_core::ProtocolKind::Codex);
    assert!(!verify.protocol.permission_locked);
    assert_eq!(
        verify.protocol.access_mode,
        anulus_core::AccessMode::ReadOnly
    );
    assert_eq!(
        verify.protocol.permission_mode,
        anulus_core::agent::PermissionMode::AutoApprove
    );
    fixture.wait_for(&verify.session_id, "[ANULUS START]");
}

#[test]
fn a7_single_dispatch_auto_verifies_and_wakes_l2_once() {
    let fixture = Fixture::new(false);
    fixture
        .host()
        .set_session_permission_mode(
            &fixture.l2,
            anulus_core::ProtocolPermissionMode::AutoApprove,
        )
        .unwrap();
    let (job, session) = fixture.run_job(&fixture.dispatch("TASK", json!({})));
    assert_caller(
        &fixture.credentials(&session),
        &fixture.root().join("skills"),
        "L3",
        "workspace/checkout",
        "level3-core",
        Some(&job),
    );
    fixture.key(&session, "DELIVER");
    let mut verify = Value::Null;
    wait(|| {
        verify = fixture.status()["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["role"] == "VERIFY")
            .cloned()
            .unwrap_or(Value::Null);
        !verify.is_null()
    });
    let verify_session = verify["session_id"].as_str().unwrap();
    let verify_view = fixture
        .host()
        .overview_status()
        .unwrap()
        .sessions
        .into_iter()
        .find(|row| row.session_id == verify_session)
        .unwrap();
    assert_eq!(verify_view.brief_version.as_deref(), Some("v1"));
    assert!(!verify_view.protocol.permission_locked);
    assert_eq!(
        verify_view.protocol.access_mode,
        anulus_core::AccessMode::ReadOnly
    );
    assert_eq!(
        verify_view.protocol.permission_mode,
        anulus_core::agent::PermissionMode::AutoApprove
    );
    assert_eq!(verify["engine"], "engine-b");
    assert_eq!(verify["parent_job_id"], job);
    #[cfg(target_os = "linux")]
    fixture.wait_for(verify_session, "CHECKOUT READ ONLY");
    #[cfg(not(target_os = "linux"))]
    fixture.wait_for(verify_session, "READONLY_ARG_ENFORCED");
    fixture.wait_for(verify_session, "[ANULUS START]");
    assert_caller(
        &fixture.credentials(verify_session),
        &fixture.root().join("skills"),
        "VERIFY",
        "workspace/checkout",
        "verify-core",
        verify["job_id"].as_str(),
    );
    assert_eq!(fixture.status()["locks"][0]["access_mode"], "read_only");
    assert!(!fixture.transcript(&fixture.l2).contains("[ANULUS OUTCOME]"));
    fixture.key(verify_session, "PASS");
    fixture.wait_for(&fixture.l2, "[ANULUS OUTCOME]");
    let notification = fixture.transcript(&fixture.l2);
    assert_eq!(notification.matches("[ANULUS OUTCOME]").count(), 1);
    assert!(notification.contains("l3_report=") && notification.contains("TASK-v1.md"));
    assert!(notification.contains("verify_report=") && notification.contains("TASK-v1-verify.md"));
    assert!(!notification.contains("Next step:"));
    let status = fixture.status();
    assert!(status["locks"].as_array().unwrap().is_empty());
    let parent = status["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["job_id"] == job)
        .unwrap();
    assert_eq!(parent["model"], "family-a-pro");
    assert_eq!(parent["engine_session_id"], format!("engine-{session}"));
    for (path, suffix) in [
        ("workspace/prompts/TASK-v1.md", "strict"),
        ("workspace/reports/TASK-v1.md", "sample-artifact"),
        ("workspace/reports/TASK-v1-verify.md", "sample-artifact"),
    ] {
        assert!(
            fs::read_to_string(fixture.root().join(path))
                .unwrap()
                .lines()
                .next()
                .unwrap()
                .starts_with(&format!("> TASK · v1 · {suffix}"))
        );
    }
    assert!(fixture.ledger().contains("\"event\":\"verify_passed\""));
    assert!(!fixture.root().join("checkout/unexpected-write").exists());
}

#[test]
fn rework_receipt_keeps_the_header_and_guides_the_dispatching_session() {
    let fixture = Fixture::new(false);
    let (parent_job, l3) = fixture.run_job(&fixture.dispatch("TASK", json!({})));
    fixture.key(&l3, "DELIVER");
    let mut verification = Value::Null;
    wait(|| {
        if let Some(job) = fixture.status()["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["role"] == "VERIFY" && job["parent_job_id"] == parent_job)
        {
            verification = job.clone();
        }
        !verification.is_null()
    });
    let session = verification["session_id"].as_str().unwrap();
    fixture.wait_for(session, "[ANULUS START]");
    let report = fixture.root().join("workspace/reports/TASK-v1-verify.md");
    let delivery = fixture.root().join("workspace/reports/TASK-v1.md");
    let skill = fixture.root().join("skills/level2-core/SKILL.md");
    fs::write(&report, "# Verification found a failed check\n").unwrap();
    fixture.key(
        session,
        &format!(
            "MCP {}",
            json!(["anulus_report_outcome", {
                "job_id":verification["job_id"],
                "status":"rework", "reason_code":"tech_bug", "report_path":report,
                "artifact_version":"sample-artifact", "summary":"Output differs",
                "details":{"failed_checks":["A1"]}
            }])
        ),
    );
    fixture.wait_for(&fixture.l2, "Next step:");
    let transcript = fixture.transcript(&fixture.l2);
    let receipt = &transcript[transcript.find("[ANULUS OUTCOME]").unwrap()..];
    let (head, summary) = receipt.split_once(" | 摘要：").unwrap();
    assert_eq!(
        head,
        format!(
            "[ANULUS OUTCOME] job={} role=VERIFY task=TASK brief=v1 status=rework reason=tech_bug engine=engine-b model=\"family-b-mini\" report={} artifact=\"sample-artifact\" l3_report={} verify_report={} details={{\"failed_checks\":[\"A1\"]}}",
            verification["job_id"].as_str().unwrap(),
            json!(&report),
            json!(delivery),
            json!(&report)
        )
    );
    assert_eq!(
        summary.trim_end(),
        format!(
            "Output differs\nNext step: Increment brief_version, save a short incremental brief, and call anulus_dispatch(kind=\"rework\"). Reread {}.",
            json!(skill)
        )
    );
}

#[test]
fn a7_parallel_reads_and_one_batch_notification_with_writer_conflict() {
    let fixture = Fixture::new(false);
    let mut sessions = Vec::new();
    for suffix in ["a", "b"] {
        let receipt = fixture.dispatch("TASK",json!({
            "access_mode":"read_only","auto_verify":false,"batch_id":"batch-test","notify_mode":"on_batch_complete",
            "report_path":format!("reports/TASK-v1-{suffix}.md")
        }));
        sessions.push(fixture.run_job(&receipt));
    }
    assert_eq!(fixture.status()["locks"].as_array().unwrap().len(), 2);
    assert_eq!(
        fixture.dispatch("LOCK", json!({}))["error_code"],
        "ERR_WORKSPACE_LOCKED"
    );
    fixture.key(&sessions[0].1, "GAP");
    fixture.wait_for(&fixture.l2, "status=gap_blocked");
    assert!(
        !fixture
            .transcript(&fixture.l2)
            .contains("[ANULUS BATCH OUTCOME]")
    );
    assert_eq!(
        fixture.l2(
            "anulus_reply",
            json!({"job_id":sessions[0].0,"message":"continue batch"})
        )["ok"],
        true
    );
    fixture.wait_for(&sessions[0].1, "[ANULUS CLARIFICATION]");
    fixture.key(&sessions[0].1, "DELIVER");
    wait(|| fixture.status()["batches"][0]["complete"] == 1);
    assert!(
        !fixture
            .transcript(&fixture.l2)
            .contains("[ANULUS BATCH OUTCOME]")
    );
    fixture.key(&sessions[1].1, "DELIVER");
    fixture.wait_for(&fixture.l2, "[ANULUS BATCH OUTCOME]");
    let output = fixture.transcript(&fixture.l2);
    assert_eq!(output.matches("[ANULUS BATCH OUTCOME]").count(), 1);
    assert!(output.contains("total=2 passed=2 failed=0"));
    assert!(output.contains("TASK-v1-a.md") && output.contains("TASK-v1-b.md"));
    assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
}

#[test]
fn a7_gap_hot_reply_and_abort_revoke_correct_sessions() {
    let fixture = Fixture::new(false);
    let (job, session) = fixture.run_job(&fixture.dispatch("TASK", json!({"auto_verify":false})));
    fixture.key(&session, "GAP");
    fixture.wait_for(&fixture.l2, "status=gap_blocked");
    assert_eq!(fixture.status()["locks"][0]["job_id"], job);
    let reply = fixture.l2(
        "anulus_reply",
        json!({"job_id":job,"message":"补充范围","whitelist_additions":["test.txt"]}),
    );
    assert_eq!(reply["session_id"], session);
    fixture.wait_for(&session, "[ANULUS CLARIFICATION]");
    fixture.wait_for(&session, "补充范围");
    fixture.key(&session, "DELIVER");
    fixture.wait_for(&fixture.l2, "status=delivered");
    let (job, session) = fixture.run_job(&fixture.dispatch("ABORT", json!({"auto_verify":false})));
    let credential = fixture.credentials(&session);
    fixture.key(&session, "GAP");
    wait(|| {
        fixture.status()["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["job_id"] == job && entry["status"] == "gap_blocked")
    });
    let abort = fixture.l2(
        "anulus_reply",
        json!({"job_id":job,"action":"abort","message":"halt"}),
    );
    assert_eq!(abort["status"], "aborted");
    fixture.wait_exited(&session);
    assert_eq!(
        call(&credential, "anulus_status", json!({}))["error_code"],
        "ERR_UNAUTHORIZED"
    );
    assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
    assert!(fixture.ledger().contains("\"event\":\"replied\""));
    assert!(fixture.ledger().contains("\"event\":\"aborted\""));
}

#[test]
fn a7_dispatch_confirmation_and_zero_exit_without_receipt() {
    let fixture = Fixture::new(true);
    let pending = fixture.dispatch("PENDING", json!({}));
    assert_eq!(pending["status"], "awaiting_approval");
    assert!(
        fixture
            .host()
            .session_protocol(pending["session_id"].as_str().unwrap())
            .is_none()
    );
    let rejected = fixture
        .host()
        .confirm_dispatch(pending["job_id"].as_str().unwrap(), false)
        .unwrap();
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(
        fixture.l2("anulus_status", json!({"task_id":"PENDING"}))["next_brief_version"],
        "v1"
    );
    let pending = fixture.dispatch("EXIT", json!({}));
    assert_eq!(pending["status"], "awaiting_approval");
    let approved = fixture
        .host()
        .confirm_dispatch(pending["job_id"].as_str().unwrap(), true)
        .unwrap();
    let (_, session) = fixture.run_job(&approved);
    let credential = fixture.credentials(&session);
    fixture.key(&session, "EXIT0");
    fixture.wait_for(&fixture.l2, "without a valid terminal outcome");
    let events: Vec<Value> = fixture
        .ledger()
        .lines()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    let failed = events.iter().find(|row| row["event"] == "failed").unwrap();
    assert_eq!(failed["exit_code"], 0);
    assert_eq!(failed["signal"], Value::Null);
    assert_eq!(
        call(&credential, "anulus_status", json!({}))["error_code"],
        "ERR_UNAUTHORIZED"
    );
    assert!(fixture.status()["locks"].as_array().unwrap().is_empty());
}

#[test]
fn brief_gate_accepts_bilingual_initial_and_rework_and_base_only_verify() {
    for confirm in [false, true] {
        let fixture = Fixture::new(confirm);
        let prompts = fixture.root().join("workspace/prompts");
        let skill = fixture.root().join("skills/level2-core/SKILL.md");
        let launch = |receipt: Value| {
            assert_eq!(receipt["ok"], true, "{receipt}");
            let receipt = if confirm {
                assert_eq!(receipt["status"], "awaiting_approval");
                fixture
                    .host()
                    .confirm_dispatch(receipt["job_id"].as_str().unwrap(), true)
                    .unwrap()
            } else {
                receipt
            };
            fixture.run_job(&receipt)
        };
        let brief = prompts.join("TASK-v1.md");
        let initial = if confirm {
            "> TASK · v1 · strict · 2026-05-12\n\n范围：测试目录。\n验收：运行检查。\n"
        } else {
            "EDITABLE files: fixture checkout.\nACCEPTANCE: run the recorded checks.\n"
        };
        fs::write(&brief, initial).unwrap();
        let (_, l3) = launch(fixture.dispatch("TASK", json!({"auto_verify":false})));
        let prepared = fs::read_to_string(&brief).unwrap();
        assert_eq!(
            prepared
                .lines()
                .filter(|line| line.starts_with("> TASK · v1"))
                .count(),
            1
        );
        assert!(prepared.ends_with(initial));
        fixture.key(&l3, "DELIVER");
        fixture.wait_for(&fixture.l2, "status=delivered");
        fixture.wait_ready(&fixture.l2);

        fs::write(
            prompts.join("verify.md"),
            "# Compare output\n\nCompare both recorded results.\n",
        )
        .unwrap();
        let (_, verify) = launch(fixture.dispatch(
            "TASK",
            json!({"role":"VERIFY","brief_path":"prompts/verify.md"}),
        ));
        fixture.key(&verify, "PASS");
        fixture.wait_for(&fixture.l2, "status=passed");
        fixture.wait_ready(&fixture.l2);

        let rework = prompts.join("TASK-v2.md");
        let dispatch_rework = || {
            fixture.dispatch(
                "TASK",
                json!({
                    "brief_version":"v2", "kind":"rework", "auto_verify":false
                }),
            )
        };
        let ledger_before = fixture.ledger();
        let jobs_before = fixture.status()["jobs"].as_array().unwrap().len();
        for (text, error) in [("", "empty brief body"), ("# Rework\n", "empty brief body")] {
            fs::write(&rework, text).unwrap();
            let result = dispatch_rework();
            assert_eq!(result["error_code"], "ERR_INVALID_ARGUMENT", "{result}");
            let message = result["message"].as_str().unwrap();
            assert!(
                message.contains(error) && message.contains(skill.to_str().unwrap()),
                "{message}"
            );
            let status = fixture.status();
            assert_eq!(status["jobs"].as_array().unwrap().len(), jobs_before);
            assert_eq!(status["locks"], json!([]));
            assert_eq!(fixture.ledger(), ledger_before);
        }
        let delta = if confirm {
            "> TASK · v2 · strict · 2026-05-12\n\n差距：回执不完整。\n继承：已有检查。\n"
        } else {
            "REPRODUCTION: run a complete turn.\nREGRESSION: compare the output.\n"
        };
        fs::write(&rework, delta).unwrap();
        let (_, rework_session) = launch(dispatch_rework());
        let rework_view = fixture
            .host()
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|row| row.session_id == rework_session)
            .unwrap();
        assert_eq!(rework_view.brief_version.as_deref(), Some("v2"));
        let prepared = fs::read_to_string(&rework).unwrap();
        assert_eq!(
            prepared
                .lines()
                .filter(|line| line.starts_with("> TASK · v2"))
                .count(),
            1
        );
        assert!(prepared.ends_with(delta));
    }
}

#[test]
fn a8_cli_protocol_configuration_and_deterministic_statistics() {
    let fixture = Fixture::new(false);
    let creds = fixture.credentials(&fixture.l2);
    let mut requests = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    ];
    for (index, version) in [
        "2024-11-05",
        "2025-03-26",
        "2025-06-18",
        "2025-11-25",
        "future",
    ]
    .into_iter()
    .enumerate()
    {
        requests.push(json!({"jsonrpc":"2.0","id":index+3,"method":"initialize","params":{"protocolVersion":version}}));
    }
    let response = rpc(&creds, &requests);
    assert_eq!(response.len(), 7);
    assert_eq!(response[0]["result"], json!({}));
    let tools = response[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 8);
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "anulus_ack_receipt")
    );
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "anulus_open_session")
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool["inputSchema"]["properties"].is_object())
    );
    for (index, version) in [
        "2024-11-05",
        "2025-03-26",
        "2025-06-18",
        "2025-11-25",
        "2025-11-25",
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(response[index + 2]["result"]["protocolVersion"], version);
    }
    assert_eq!(call(&creds, "anulus_status", json!({}))["ok"], true);
    assert!(
        Command::new(BIN)
            .arg("check-config")
            .arg(&fixture.config)
            .output()
            .unwrap()
            .status
            .success()
    );
    let invalid = fixture.root().join("invalid.toml");
    fs::write(&invalid, "invalid [").unwrap();
    let result = Command::new(BIN)
        .arg("check-config")
        .arg(invalid)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("invalid TOML"));
    for (format, marker) in [
        ("json", "\"overall\""),
        ("csv", "view,"),
        ("markdown", "# 运行统计"),
    ] {
        let command = || {
            Command::new(BIN)
                .arg("stats")
                .arg(&fixture.config)
                .args([
                    "--format",
                    format,
                    "--workspace",
                    "workspace",
                    "--host",
                    "host-example",
                ])
                .output()
                .unwrap()
        };
        let result = command();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let text = String::from_utf8_lossy(&result.stdout);
        assert!(text.contains(marker), "{text}");
        assert_eq!(result.stdout, command().stdout);
    }
}

#[test]
fn a3_mcp_external_silent_mode_returns_empty_tools_and_rejects_calls() {
    for env in [
        BTreeMap::new(),
        BTreeMap::from([("ANULUS_BUS_ADDR".into(), "   ".into())]),
    ] {
        let response = rpc(
            &env,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
                json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"anulus_status","arguments":{}}}),
            ],
        );
        assert_eq!(response.len(), 4);
        assert_eq!(response[0]["result"]["protocolVersion"], "2025-11-25");
        assert!(response[0]["result"].get("instructions").is_none());
        assert_eq!(response[1]["result"], json!({}));
        assert_eq!(response[2]["result"]["tools"], json!([]));
        assert_eq!(response[3]["result"]["isError"], true);
        let payload: Value = serde_json::from_str(
            response[3]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(payload["error_code"], "ERR_UNAUTHORIZED");
    }
}

#[test]
fn mcp_initialize_exposes_role_contracts_without_credentials() {
    let root = tempfile::tempdir().unwrap();
    let bus_sentinel = "unix:///synthetic-bus-sentinel";
    let token_sentinel = "synthetic-token-sentinel";
    for (role, skill, contract) in [
        (
            "L1",
            "level1-core",
            &["active write locks", "Never dispatch"][..],
        ),
        (
            "L2_INTERACTIVE",
            "level2-core",
            &[
                "before drafting a brief or dispatching",
                "without pre-seeding checklists",
                "module-level scope boundaries",
                "Delegate implementation to L3",
                "increment vN",
                "reproduction",
                "re-verification",
                "anulus_reply only for gap_blocked",
                "mid-execution pauses",
                "one hop maximum",
                "anulus_record_event",
                "Pause for the user only on hard boundaries",
                "VERIFY needs_human as objective unverified facts",
                "next_brief_version",
                "plan.yaml",
            ][..],
        ),
        (
            "L2_HANDOFF",
            "level2-core",
            &[
                "handoff_path: handoff.md",
                "original handoff as read-only",
                "Never call anulus_handoff again",
                "lightweight L2 documents, briefs, or production orders",
                "anulus_record_event(event=\"light_done\")",
                "L2_HANDOFF is limited to light_done",
                "auto_verify=true",
                "guards non-git level3 directories with a write lock",
                "ERR_DIRTY_WORKTREE",
                "clean isolated worktree",
                "anulus_report_outcome (delivered or escalated)",
            ][..],
        ),
        (
            "L3",
            "level3-core",
            &[
                "scope boundary",
                "access_mode: write",
                "brief_path: brief.md",
                "report_path: report.md",
                "before starting or mid-execution",
                "keep the current worktree intact",
                "report gap_blocked to L2",
                "options with trade-offs",
                "current worktree state",
                "Collaborate only with L2",
                "anulus_report_outcome",
            ][..],
        ),
        (
            "VERIFY",
            "verify-core",
            &[
                "read-only",
                "Never modify target code",
                "brief_path: brief.md",
                "report_path: report.md",
                "verify_report_path: verify.md",
                "independent acceptance record",
                "anulus_report_outcome",
                "objective marker",
                "do not instruct L2 to stop immediately",
            ][..],
        ),
        (
            "unrecognized",
            "fallback",
            &["role: unknown", "Use only tools authorized"][..],
        ),
        (
            "",
            "fallback",
            &["role: unknown", "Use only tools authorized"][..],
        ),
    ] {
        let path = root.path().join(skill).join("SKILL.md");
        let env = BTreeMap::from([
            ("ANULUS_BUS_ADDR".into(), bus_sentinel.into()),
            ("ANULUS_SESSION_TOKEN".into(), token_sentinel.into()),
            ("ANULUS_ROLE".into(), role.into()),
            ("ANULUS_WORKSPACE".into(), "example".into()),
            ("ANULUS_SKILL_PATH".into(), path.to_str().unwrap().into()),
            ("ANULUS_JOB_ID".into(), "job-example".into()),
            ("ANULUS_BRIEF_PATH".into(), "brief.md".into()),
            ("ANULUS_REPORT_PATH".into(), "report.md".into()),
            ("ANULUS_VERIFY_REPORT_PATH".into(), "verify.md".into()),
            ("ANULUS_HANDOFF_PATH".into(), "handoff.md".into()),
            ("ANULUS_ACCESS_MODE".into(), "write".into()),
        ]);
        let response = rpc(
            &env,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
            ],
        );
        let instructions = response[0]["result"]["instructions"].as_str().unwrap();
        let role_label = if role == "unrecognized" || role.is_empty() {
            "unknown"
        } else {
            role
        };
        assert!(instructions.starts_with(&format!("Anulus role: {role_label}\n")));
        assert!(instructions.contains(&format!("skill_path: {}", path.display())));
        assert!(instructions.contains("workspace: example"));
        assert!(instructions.contains("context compaction"));
        for required in contract {
            assert!(
                instructions.contains(required),
                "{role}: missing {required}"
            );
        }
        if matches!(role, "L2_HANDOFF" | "L3" | "VERIFY") {
            assert!(instructions.contains("job_id: job-example"));
        }
        for forbidden in [
            token_sentinel,
            bus_sentinel,
            "ANULUS_SESSION_TOKEN",
            "ANULUS_BUS_ADDR",
            "change nothing and report gap_blocked",
            "before edits",
        ] {
            assert!(
                !instructions.contains(forbidden),
                "{role}: leaked {forbidden}"
            );
        }
    }
}

#[test]
fn mcp_tools_list_retains_six_tools_and_describes_their_contracts() {
    let response = rpc(
        &BTreeMap::from([("ANULUS_BUS_ADDR".into(), "synthetic-bus".into())]),
        &[json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})],
    );
    let tools = response[0]["result"]["tools"].as_array().unwrap();
    let expected: &[(_, &[_], _, &[_])] = &[
        (
            "anulus_dispatch",
            &[
                "brief_path",
                "brief_version",
                "kind",
                "target_host",
                "verify_host",
            ],
            "caller.skill_path",
            &["role", "task_id", "brief_version", "execution_cwd"],
        ),
        ("anulus_reply", &["action"], "gap_blocked", &["job_id"]),
        (
            "anulus_report_outcome",
            &["status", "reason_code"],
            "their own job",
            &["job_id", "status", "reason_code"],
        ),
        (
            "anulus_record_event",
            &[],
            "L2_HANDOFF may only record light_done",
            &["task_id", "event"],
        ),
        ("anulus_status", &[], "caller.skill_path", &[]),
        (
            "anulus_handoff",
            &["handoff_path"],
            "one hop",
            &["target_workspace", "handoff_path", "kind"],
        ),
        (
            "anulus_ack_receipt",
            &[],
            "acknowledge an undelivered receipt",
            &["receipt_id"],
        ),
        (
            "anulus_open_session",
            &["initial_prompt", "target_host", "auto_submit"],
            "L2_INTERACTIVE",
            &["target_workspace", "initial_prompt"],
        ),
    ];
    assert_eq!(tools.len(), expected.len());
    for (tool, (name, fields, description, required)) in tools.iter().zip(expected) {
        assert_eq!(tool["name"], *name);
        assert!(tool["description"].as_str().unwrap().contains(description));
        assert_eq!(tool["inputSchema"]["required"], json!(required));
        for field in *fields {
            let property = &tool["inputSchema"]["properties"][field];
            let expected_type = if *field == "auto_submit" {
                "boolean"
            } else {
                "string"
            };
            assert_eq!(property["type"], expected_type);
            assert!(!property["description"].as_str().unwrap().is_empty());
        }
    }
    let stack = &tools[0]["inputSchema"]["properties"]["stack_override"]["items"];
    assert_eq!(stack["required"], json!(["engine"]));
    assert_eq!(
        stack["properties"]["thought_level"]["type"],
        json!(["string", "null"])
    );
    let outcome_status_desc = tools[2]["inputSchema"]["properties"]["status"]["description"]
        .as_str()
        .unwrap();
    assert!(!outcome_status_desc.contains("before edits"));
    assert!(outcome_status_desc.contains("mid-execution"));
    assert!(outcome_status_desc.contains("keeping the current worktree intact"));
    assert!(outcome_status_desc.contains("objective marker"));
}

#[test]
fn a3_native_read_only_skips_landlock_while_passing_read_only_args() {
    let directory = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let root = directory.path();
    for path in [
        "root",
        "workspace/prompts",
        "workspace/reports",
        "checkout",
        "skills",
    ] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    let mock = root.join("mock_protocol_engine.py");
    let credentials = root.join("workspace/reports");
    fs::write(&mock, MOCK).unwrap();
    fs::write(
        root.join("workspace/prompts/RO-v1.md"),
        "# Native read only\n\nScope: fixture checkout.\nA1: check read-only arguments.\n",
    )
    .unwrap();
    let config_path = root.join("config.toml");
    let source = format!(
        r#"
home_mode = "native"

[level1]
id = "global"
path = "root"

[[level2]]
id = "workspace"
path = "workspace"

[[level3]]
id = "workspace/checkout"
path = "checkout"
level2 = "workspace"

[engines.native-ro]
program = "python3"
adapter = "generic"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--native", "--cred-dir", {credentials:?}, "--model", "family-a-pro"]
read_only_args = ["--read-only-marker"]
default_family = "family-a"

[profiles]
general = [{{engine = "native-ro"}}]
"#
    );
    fs::write(&config_path, source).unwrap();
    let config = Config::load(&config_path, root).unwrap();
    let host = AnulusHost::new(
        config,
        HostOptions::new("host-native", PathBuf::from(BIN), root.join("skills")),
    )
    .unwrap();
    let l2 = host
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "workspace",
            "general",
        ))
        .unwrap();
    let cred_path = root.join(format!("workspace/reports/{l2}.cred"));
    wait(|| cred_path.is_file());
    let l2_cred: BTreeMap<String, String> =
        serde_json::from_slice(&fs::read(&cred_path).unwrap()).unwrap();
    let receipt = call(
        &l2_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "RO",
            "brief_version": "v1",
            "tier": "standard",
            "access_mode": "read_only",
            "auto_verify": false,
            "execution_cwd": root.join("checkout"),
            "summary": "native read only test"
        }),
    );
    assert_eq!(receipt["ok"], true, "{receipt}");
    let session = receipt["session_id"].as_str().unwrap().to_owned();
    // Without Landlock in native mode, the mock script sees CHECKOUT WRITABLE instead of Landlock EACCES.
    wait(|| {
        host.subscribe_session_events(&session)
            .is_some_and(|(events, _)| {
                events.iter().any(|event| {
                    matches!(
                        event,
                        HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. })
                            if text.contains("CHECKOUT WRITABLE")
                    )
                })
            })
    });
    assert!(root.join("checkout/unexpected-write").exists());
}

fn git_cmd(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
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

fn init_git_repo(dir: &Path) -> String {
    fs::create_dir_all(dir).unwrap();
    git_cmd(dir, &["init", "-b", "main"]);
    git_cmd(dir, &["config", "user.name", "Anulus Test"]);
    git_cmd(dir, &["config", "user.email", "test@example.invalid"]);
    fs::write(dir.join(".gitignore"), "*.ignored\n").unwrap();
    fs::write(dir.join("app.txt"), "v1\n").unwrap();
    git_cmd(dir, &["add", ".gitignore", "app.txt"]);
    git_cmd(dir, &["commit", "-m", "initial commit"]);
    git_cmd(dir, &["rev-parse", "HEAD"])
}

fn sibling_worktrees(repo: &Path) -> Vec<PathBuf> {
    let parent = repo.parent().unwrap();
    let prefix = format!("{}-handoff-", repo.file_name().unwrap().to_str().unwrap());
    let mut found: Vec<_> = fs::read_dir(parent)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .collect();
    found.sort();
    found
}

struct HandoffFixture {
    host: Option<AnulusHost>,
    origin_l2: String,
    target_l2: String,
    config: PathBuf,
    repo: PathBuf,
    initial_head: String,
    directory: tempfile::TempDir,
}

impl HandoffFixture {
    fn new(confirm: bool, handoff_retry_limit: u32) -> Self {
        let directory = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let root = directory.path();
        for path in [
            "root",
            "origin/handoffs",
            "origin/prompts",
            "origin/reports",
            "target/prompts",
            "target/reports",
            "plain",
            "unborn",
            "skills/level1-core",
            "skills/level2-core",
            "skills/level3-core",
            "skills/verify-core",
        ] {
            fs::create_dir_all(root.join(path)).unwrap();
        }
        for skill in ["level1-core", "level2-core", "level3-core", "verify-core"] {
            fs::write(root.join(format!("skills/{skill}/SKILL.md")), "# skill\n").unwrap();
        }
        let repo = root.join("target-repo");
        let initial_head = init_git_repo(&repo);
        git_cmd(&root.join("unborn"), &["init", "-b", "main"]);
        fs::write(
            root.join("origin/handoffs/2026-12-14-to-target-bug.md"),
            "# Handoff phenomenon\n\nObserved issue without root cause.\n",
        )
        .unwrap();
        fs::write(root.join("origin/handoffs/note.txt"), "not markdown\n").unwrap();
        fs::write(
            root.join("origin/prompts/ORIG-v1.md"),
            "# Origin brief\n\nScope: origin fixture.\nA1: check origin state.\n",
        )
        .unwrap();
        for task in [
            "FIX-01",
            "REWORK-01",
            "W1",
            "W2",
            "W3",
            "W4",
            "R1",
            "GAP-01",
            "PRIVATE",
            "DIRTY",
            "CLEAN",
            "PLAIN",
            "UNBORN",
            "FAIL-START",
        ] {
            fs::write(
                root.join(format!("target/prompts/{task}-v1.md")),
                format!(
                    "# Brief {task} v1\n\nScope: fixture checkout.\nA1: run the mock protocol.\n"
                ),
            )
            .unwrap();
        }
        for task in ["REWORK-01", "R1"] {
            fs::write(
                root.join(format!("target/prompts/{task}-v2.md")),
                format!(
                    "# Brief {task} v2\n\nGap: repeat the failed scenario.\nR1: verify the fix.\n"
                ),
            )
            .unwrap();
        }
        fs::write(
            root.join("target/prompts/R1-v3.md"),
            "# Brief R1 v3\n\nGap: repeat the failed scenario.\nR1: verify the fix.\n",
        )
        .unwrap();
        let mock = root.join("mock_protocol_engine.py");
        let creds_dir = root.join("target/reports");
        fs::write(&mock, MOCK).unwrap();
        let config = root.join("config.toml");
        let source = format!(
            r#"
confirm_before_dispatch = {confirm}
handoff_retry_limit = {handoff_retry_limit}

[level1]
id = "global"
path = "root"

[[level2]]
id = "origin"
path = "origin"

[[level2]]
id = "target"
path = "target"

[[level3]]
id = "target/repo"
path = "target-repo"
level2 = "target"

[[level3]]
id = "target/plain"
path = "plain"
level2 = "target"

[[level3]]
id = "target/unborn"
path = "unborn"
level2 = "target"

[engines.engine-a]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--cred-dir", {creds_dir:?}, "--model", "family-a-pro"]
default_family = "family-a"

[engines.engine-b]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--cred-dir", {creds_dir:?}, "--model", "family-b-mini"]
default_family = "family-b"

[engines.broken]
program = "/nonexistent/anulus-missing-binary"
protocol = "acp"
default_family = "family-c"

[profiles]
general = [{{engine = "engine-a"}}]
handoff = [{{engine = "engine-a"}}]
broken = [{{engine = "broken"}}]
verify_cross = [{{engine = "engine-a"}}, {{engine = "engine-b"}}]
"#
        );
        fs::write(&config, &source).unwrap();
        let config_data = Config::load(&config, root).unwrap();
        let options = HostOptions::new("host-example", PathBuf::from(BIN), root.join("skills"));
        let host = AnulusHost::new(config_data, options).unwrap();
        let origin_l2 = host
            .open_session(SessionRequest::new(
                Role::L2Interactive,
                "origin",
                "general",
            ))
            .unwrap();
        let target_l2 = host
            .open_session(SessionRequest::new(
                Role::L2Interactive,
                "target",
                "general",
            ))
            .unwrap();
        let fixture = Self {
            host: Some(host),
            origin_l2,
            target_l2,
            config,
            repo,
            initial_head,
            directory,
        };
        fixture.wait_ready(&fixture.origin_l2);
        fixture.wait_ready(&fixture.target_l2);
        fixture
    }

    fn host(&self) -> &AnulusHost {
        self.host.as_ref().unwrap()
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn credentials(&self, session: &str) -> BTreeMap<String, String> {
        let filename = format!("{session}.cred");
        let primary = self.root().join("target/reports");
        let mut credentials = None;
        wait(|| {
            credentials = find_session_artifact(&self.root().join("target"), &primary, &filename)
                .and_then(|path| fs::read(&path).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok());
            credentials.is_some()
        });
        credentials.unwrap()
    }

    fn env_snapshot(&self, session: &str) -> BTreeMap<String, String> {
        let filename = format!("{session}.env");
        let primary = self.root().join("target/reports");
        let mut snapshot = None;
        wait(|| {
            snapshot = find_session_artifact(&self.root().join("target"), &primary, &filename)
                .and_then(|path| fs::read(&path).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok());
            snapshot.is_some()
        });
        snapshot.unwrap()
    }

    fn transcript(&self, session: &str) -> String {
        self.host()
            .subscribe_session_events(session)
            .map(|(events, _)| {
                events
                    .into_iter()
                    .filter_map(|event| match event {
                        HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) => Some(text),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    fn wait_ready(&self, session: &str) {
        wait(|| {
            self.host()
                .session_protocol(session)
                .is_some_and(|proto| proto.state == SessionState::Ready)
        });
    }

    fn wait_exited(&self, session: &str) {
        wait(|| {
            self.host()
                .session_protocol(session)
                .is_some_and(|proto| proto.state == SessionState::Exited)
        });
    }

    fn wait_for(&self, session: &str, text: &str) {
        wait(|| self.transcript(session).contains(text));
    }

    fn key(&self, session: &str, key: &str) {
        if session == self.origin_l2 || session == self.target_l2 {
            self.host().submit_turn(session, key.into()).unwrap();
        } else {
            engine_command(&self.root().join("target/reports"), session, key);
        }
    }

    fn wait_for_handoff_receipt(&self, session: &str, text: &str) {
        let mut released = self.host().session_protocol(session).unwrap().active_turn;
        self.key(session, "FINISH");
        wait(|| {
            if self.transcript(session).contains(text) {
                return true;
            }
            if let Some(protocol) = self.host().session_protocol(session)
                && protocol.active_turn.is_some()
                && protocol.active_turn != released
                && protocol.pending_inbox_count > 0
            {
                released = protocol.active_turn;
                self.key(session, "FINISH");
            }
            false
        });
    }

    fn origin(&self, tool: &str, args: Value) -> Value {
        call(&self.credentials(&self.origin_l2), tool, args)
    }

    fn target(&self, tool: &str, args: Value) -> Value {
        call(&self.credentials(&self.target_l2), tool, args)
    }

    fn target_ledger(&self) -> String {
        read_locked_ledger(&self.root().join("target/runs/host-example.jsonl")).unwrap()
    }
}

impl Drop for HandoffFixture {
    fn drop(&mut self) {
        let host = self.host.take().unwrap();
        let address = host.bus_address();
        let socket = Path::new(address.strip_prefix("unix://").unwrap());
        drop(host);
        assert!(!socket.exists() && !socket.parent().unwrap().exists());
        let marker = self.root().join("mock_protocol_engine.py");
        wait(|| !process_has_argument(&marker));
    }
}

#[test]
fn brief_gate_rejects_invalid_handoff_dispatches_before_side_effects() {
    for confirm in [false, true] {
        let fixture = HandoffFixture::new(confirm, 2);
        let handoff = fixture.origin(
            "anulus_handoff",
            json!({
                "target_workspace":"target", "kind":"bug_report",
                "handoff_path":"handoffs/2026-12-14-to-target-bug.md"
            }),
        );
        assert_eq!(handoff["ok"], true, "{handoff}");
        if confirm {
            fixture
                .host()
                .confirm_dispatch(handoff["job_id"].as_str().unwrap(), true)
                .unwrap();
        }
        let session = handoff["session_id"].as_str().unwrap();
        let cred = fixture.credentials(session);
        let skill = fixture.root().join("skills/level2-core/SKILL.md");
        let ledger_before = fixture.target_ledger();
        let branches_before = git_cmd(&fixture.repo, &["branch", "--list"]);
        let dispatch = || {
            call(
                &cred,
                "anulus_dispatch",
                json!({
                    "role":"L3", "task_id":"GATE", "brief_version":"v1",
                    "execution_cwd": fixture.repo, "auto_verify":true,
                    "batch_id":"brief-gate"
                }),
            )
        };
        let assert_no_effects = |expected_jobs: usize| {
            let status = call(&cred, "anulus_status", json!({}));
            assert_eq!(status["ok"], true, "{status}");
            assert_eq!(
                status["jobs"].as_array().unwrap().len(),
                expected_jobs,
                "{status}"
            );
            assert_eq!(status["locks"], json!([]));
            assert!(sibling_worktrees(&fixture.repo).is_empty());
            assert_eq!(
                git_cmd(&fixture.repo, &["branch", "--list"]),
                branches_before
            );
            assert_eq!(fixture.target_ledger(), ledger_before);
            assert!(!fixture.root().join("target/evidence/GATE-v1").exists());
            if expected_jobs == 1 {
                assert_eq!(status["batches"], json!([]));
            }
        };
        let assert_rejected = |message: &str, expected: &str| {
            assert!(
                message.contains(expected) && message.contains(skill.to_str().unwrap()),
                "{message}"
            );
        };
        let brief = fixture.root().join("target/prompts/GATE-v1.md");
        for (case, body, expected) in [
            ("missing", None, "regular file"),
            ("directory", None, "regular file"),
            ("dangling", None, "regular workspace file"),
            ("invalid UTF-8", Some(&b"\xff"[..]), "valid UTF-8"),
            ("empty", Some(&b""[..]), "empty brief body"),
            (
                "header",
                Some(&b"> GATE \xc2\xb7 v1 \xc2\xb7 standard \xc2\xb7 2026-05-12\n"[..]),
                "empty brief body",
            ),
            ("title", Some(&b"# Title\n"[..]), "empty brief body"),
        ] {
            match (case, body) {
                ("directory", _) => fs::create_dir(&brief).unwrap(),
                ("dangling", _) => {
                    std::os::unix::fs::symlink(brief.with_extension("missing"), &brief).unwrap()
                }
                (_, Some(body)) => fs::write(&brief, body).unwrap(),
                _ => (),
            }
            let rejected = dispatch();
            assert_eq!(
                rejected["error_code"], "ERR_INVALID_ARGUMENT",
                "{case}: {rejected}"
            );
            assert_rejected(rejected["message"].as_str().unwrap(), expected);
            assert_no_effects(1);
            match case {
                "directory" => fs::remove_dir(&brief).unwrap(),
                "missing" => (),
                _ => fs::remove_file(&brief).unwrap(),
            }
        }
        if confirm {
            fs::write(&brief, "Scope: fixture checkout.\nA1: check output.\n").unwrap();
            let pending = dispatch();
            assert_eq!(pending["status"], "awaiting_approval", "{pending}");
            let job = pending["job_id"].as_str().unwrap();
            fs::write(&brief, "# Title\n").unwrap();
            let error = fixture.host().confirm_dispatch(job, true).unwrap_err();
            assert!(matches!(
                error,
                anulus_core::orchestrator::HostError::Invalid(_)
            ));
            assert_rejected(&error.to_string(), "empty brief body");
            assert_no_effects(2);
            fs::write(&brief, "Scope: fixture checkout.\nA1: check output.\n").unwrap();
            let approved = fixture.host().confirm_dispatch(job, true).unwrap();
            assert_eq!(approved["status"], "running");
            assert_eq!(sibling_worktrees(&fixture.repo).len(), 1);
        }
    }
}

#[test]
fn a3_handoff_full_positive_loop_auto_worktree_verify_and_single_ledger() {
    let fixture = HandoffFixture::new(false, 2);
    let handoff_file = fixture
        .root()
        .join("origin/handoffs/2026-12-14-to-target-bug.md");
    let handoff_before = fs::read(&handoff_file).unwrap();

    let receipt = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report",
            "summary": "repro bug from origin"
        }),
    );
    assert_eq!(receipt["ok"], true, "{receipt}");
    assert_eq!(receipt["status"], "running");
    assert_eq!(receipt["origin_workspace"], "origin");
    assert_eq!(receipt["target_workspace"], "target");
    assert!(receipt["task_id"].as_str().unwrap().starts_with("HO-"));
    let handoff_job = receipt["job_id"].as_str().unwrap().to_owned();
    let handoff_session = receipt["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&handoff_session, "MOCK INPUT [ANULUS START]");
    assert!(
        fixture
            .transcript(&handoff_session)
            .contains("role=L2_HANDOFF")
    );

    let env = fixture.env_snapshot(&handoff_session);
    assert_caller(
        &fixture.credentials(&handoff_session),
        &fixture.root().join("skills"),
        "L2_HANDOFF",
        "target",
        "level2-core",
        Some(&handoff_job),
    );
    assert_eq!(env["ANULUS_ROLE"], "L2_HANDOFF");
    assert_eq!(env["ANULUS_WORKSPACE"], "target");
    assert_eq!(env["ANULUS_JOB_ID"], handoff_job);
    assert_eq!(env["ANULUS_CALL_CHAIN"], "[\"origin\",\"target\"]");
    assert_eq!(env["ANULUS_HANDOFF_ORIGIN"], "origin");
    assert_eq!(env["ANULUS_HANDOFF_KIND"], "bug_report");
    assert_eq!(
        PathBuf::from(&env["ANULUS_HANDOFF_PATH"]),
        handoff_file.canonicalize().unwrap()
    );
    assert!(env["ANULUS_SKILL_PATH"].ends_with("level2-core/SKILL.md"));
    assert!(env["ANULUS_BRIEF_PATH"].is_empty());

    // Foreground L2_INTERACTIVE(target) stays uninterrupted.
    fixture.key(&fixture.target_l2, "PING-TARGET-FG");
    fixture.wait_for(&fixture.target_l2, "MOCK INPUT PING-TARGET-FG");

    // L2_HANDOFF dispatches write L3 targeting main checkout -> auto sibling linked worktree.
    let handoff_cred = fixture.credentials(&handoff_session);
    let l3_receipt = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "FIX-01",
            "brief_version": "v1",
            "tier": "strict",
            "execution_cwd": fixture.repo,
            "access_mode": "write",
            "auto_verify": true,
            "summary": "fix issue in isolated worktree"
        }),
    );
    assert_eq!(l3_receipt["ok"], true, "{l3_receipt}");
    let l3_job = l3_receipt["job_id"].as_str().unwrap().to_owned();
    let l3_session = l3_receipt["session_id"].as_str().unwrap().to_owned();
    let wt_cwd = PathBuf::from(l3_receipt["execution_cwd"].as_str().unwrap());
    let wt_branch = l3_receipt["worktree_branch"].as_str().unwrap().to_owned();
    assert_ne!(wt_cwd, fixture.repo.canonicalize().unwrap());
    assert!(
        wt_cwd
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("target-repo-handoff-")
    );
    assert!(wt_branch.starts_with("handoff/"));
    fixture.wait_for(&l3_session, "MOCK INPUT [ANULUS START]");
    let l3_env = fixture.env_snapshot(&l3_session);
    assert_eq!(
        l3_env["ANULUS_CALL_CHAIN"],
        "[\"origin\",\"target\",\"target/repo\"]"
    );

    // L3 commits a real fix inside the isolated worktree.
    fs::write(wt_cwd.join("app.txt"), "v2 fixed\n").unwrap();
    git_cmd(&wt_cwd, &["add", "app.txt"]);
    git_cmd(&wt_cwd, &["commit", "-m", "fix bug in isolated worktree"]);
    let fix_sha = git_cmd(&wt_cwd, &["rev-parse", "HEAD"]);
    assert_ne!(fix_sha, fixture.initial_head);

    fixture.key(&l3_session, "DELIVER");
    let mut verify = Value::Null;
    wait(|| {
        let status = call(&handoff_cred, "anulus_status", json!({}));
        assert_eq!(status["ok"], true, "{status}");
        verify = status["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["role"] == "VERIFY")
            .cloned()
            .unwrap_or(Value::Null);
        !verify.is_null()
    });
    let verify_session = verify["session_id"].as_str().unwrap().to_owned();
    assert_eq!(verify["engine"], "engine-b");
    assert_eq!(verify["parent_job_id"], l3_job);
    assert_eq!(
        PathBuf::from(verify["execution_cwd"].as_str().unwrap()),
        wt_cwd
    );
    #[cfg(target_os = "linux")]
    fixture.wait_for(&verify_session, "CHECKOUT READ ONLY");
    #[cfg(not(target_os = "linux"))]
    fixture.wait_for(&verify_session, "READONLY_ARG_ENFORCED");
    assert!(!wt_cwd.join("unexpected-write").exists());
    assert_eq!(
        fixture.target("anulus_status", json!({}))["locks"][0]["access_mode"],
        "read_only"
    );
    fixture.wait_for(&verify_session, "MOCK INPUT [ANULUS START]");
    fixture.key(&verify_session, "PASS");
    fixture.wait_for_handoff_receipt(&handoff_session, "[ANULUS OUTCOME]");
    assert!(
        fixture
            .transcript(&handoff_session)
            .contains("status=passed")
    );

    // L2_HANDOFF delivers back to origin referencing the verification report in target.
    let deliver = call(
        &handoff_cred,
        "anulus_report_outcome",
        json!({
            "job_id": handoff_job,
            "status": "delivered",
            "reason_code": "ok",
            "report_path": "reports/FIX-01-v1-verify.md",
            "artifact_version": fix_sha,
            "summary": "fixed and verified in isolated worktree"
        }),
    );
    assert_eq!(deliver["ok"], true, "{deliver}");
    fixture.key(&handoff_session, "FINISH");

    fixture.wait_for(&fixture.origin_l2, "[ANULUS OUTCOME]");
    let origin_out = fixture.transcript(&fixture.origin_l2);
    assert_eq!(origin_out.matches("[ANULUS OUTCOME]").count(), 1);
    assert!(origin_out.contains("role=L2_HANDOFF"));
    assert!(origin_out.contains("target_workspace=target"));
    assert!(origin_out.contains("status=delivered"));
    assert!(origin_out.contains(&fix_sha));
    assert!(!origin_out.contains("Next step:"));

    // Main repo untouched; isolated worktree and commit preserved; origin handoff file untouched.
    assert_eq!(
        git_cmd(&fixture.repo, &["rev-parse", "HEAD"]),
        fixture.initial_head
    );
    assert!(git_cmd(&fixture.repo, &["status", "--porcelain=v1"]).is_empty());
    assert!(wt_cwd.is_dir());
    assert_eq!(git_cmd(&wt_cwd, &["rev-parse", "HEAD"]), fix_sha);
    assert_eq!(
        git_cmd(&wt_cwd, &["symbolic-ref", "--short", "HEAD"]),
        wt_branch
    );
    assert_eq!(fs::read(&handoff_file).unwrap(), handoff_before);

    // Single-ledger discipline: origin may record its own L2 interactive turns,
    // but zero dispatch/handoff/verify events leak into origin; target has full chain.
    let origin_ledger_path = fixture.root().join("origin/runs/host-example.jsonl");
    if origin_ledger_path.exists() {
        let origin_ledger = read_locked_ledger(&origin_ledger_path).unwrap();
        for line in origin_ledger.lines().filter(|line| !line.trim().is_empty()) {
            let record: Value = serde_json::from_str(line).unwrap();
            assert_eq!(record["event"], "interactive_turn", "{record}");
            assert_eq!(record["role"], "L2_INTERACTIVE", "{record}");
            assert!(record["job_id"].is_null(), "{record}");
        }
    }
    let ledger = fixture.target_ledger();
    for kind in [
        "handoff_started",
        "dispatched",
        "delivered",
        "verify_started",
        "verify_passed",
        "handoff_delivered",
    ] {
        assert!(
            ledger.contains(&format!("\"event\":\"{kind}\"")),
            "missing {kind} in {ledger}"
        );
    }
    let stats_output = Command::new(BIN)
        .args([
            "stats",
            fixture.config.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(stats_output.status.success());
    let stats: Value = serde_json::from_slice(&stats_output.stdout).unwrap();
    assert_eq!(stats["overall"]["total_runs"], 3); // L2_HANDOFF + L3 + VERIFY, no duplicate origin row
    assert!(
        fixture.target("anulus_status", json!({}))["locks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a3_handoff_reuses_prebuilt_linked_worktree_for_rework_v2() {
    let fixture = HandoffFixture::new(false, 2);
    let handoff = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "delivery_request"
        }),
    );
    let handoff_session = handoff["session_id"].as_str().unwrap().to_owned();
    let handoff_cred = fixture.credentials(&handoff_session);

    let v1 = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "REWORK-01",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(v1["ok"], true, "{v1}");
    let wt_cwd = PathBuf::from(v1["execution_cwd"].as_str().unwrap());
    let wt_branch = v1["worktree_branch"].as_str().unwrap().to_owned();
    let v1_session = v1["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&v1_session, "MOCK INPUT [ANULUS START]");
    assert_eq!(sibling_worktrees(&fixture.repo).len(), 1);
    fixture.key(&v1_session, "DELIVER");
    fixture.wait_for_handoff_receipt(&handoff_session, "status=delivered");

    // Rework v2 passes the existing clean linked worktree -> Track 2 reuses without creating a second worktree.
    let v2 = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "kind": "rework",
            "task_id": "REWORK-01",
            "brief_version": "v2",
            "tier": "standard",
            "execution_cwd": wt_cwd,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(v2["ok"], true, "{v2}");
    assert_eq!(PathBuf::from(v2["execution_cwd"].as_str().unwrap()), wt_cwd);
    assert_eq!(v2["worktree_branch"].as_str().unwrap(), wt_branch);
    assert_eq!(sibling_worktrees(&fixture.repo).len(), 1);
}

#[test]
fn a3_handoff_escalation_and_unreceipted_exit_cascade_cleanup() {
    let fixture = HandoffFixture::new(false, 2);

    // 1. Escalation without report_path.
    let h1 = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report"
        }),
    );
    let h1_job = h1["job_id"].as_str().unwrap().to_owned();
    let h1_session = h1["session_id"].as_str().unwrap().to_owned();
    let h1_cred = fixture.credentials(&h1_session);
    fixture.wait_for(&h1_session, "MOCK INPUT [ANULUS START]");
    let esc = call(
        &h1_cred,
        "anulus_report_outcome",
        json!({
            "job_id": h1_job,
            "status": "escalated",
            "reason_code": "scope_conflict",
            "summary": "conflicts with active milestone"
        }),
    );
    assert_eq!(esc["ok"], true, "{esc}");
    fixture.key(&h1_session, "FINISH");
    fixture.wait_for(&fixture.origin_l2, "status=escalated");
    assert!(
        fixture
            .transcript(&fixture.origin_l2)
            .contains("reason=scope_conflict")
    );
    assert!(
        fixture
            .target_ledger()
            .contains("\"event\":\"handoff_escalated\"")
    );

    // 2. Unreceipted exit code 0 aborts live child L3, releases locks, revokes tokens, and wakes origin.
    let h2 = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report"
        }),
    );
    let h2_job = h2["job_id"].as_str().unwrap().to_owned();
    let h2_session = h2["session_id"].as_str().unwrap().to_owned();
    let h2_cred = fixture.credentials(&h2_session);
    fixture.wait_for(&h2_session, "MOCK INPUT [ANULUS START]");

    let child = call(
        &h2_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "FIX-01",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(child["ok"], true, "{child}");
    let child_session = child["session_id"].as_str().unwrap().to_owned();
    let child_wt = PathBuf::from(child["execution_cwd"].as_str().unwrap());
    let child_cred = fixture.credentials(&child_session);
    fixture.wait_for(&child_session, "MOCK INPUT [ANULUS START]");
    assert_eq!(
        fixture.target("anulus_status", json!({}))["locks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Exit L2_HANDOFF with code 0 without calling anulus_report_outcome.
    fixture.key(&h2_session, "EXIT0");
    fixture.wait_for(&fixture.origin_l2, "without a valid terminal outcome");
    wait(|| {
        fixture.target("anulus_status", json!({}))["locks"]
            .as_array()
            .is_some_and(Vec::is_empty)
    });
    fixture.wait_exited(&child_session);
    assert_eq!(
        call(&h2_cred, "anulus_status", json!({}))["error_code"],
        "ERR_UNAUTHORIZED"
    );
    assert_eq!(
        call(&child_cred, "anulus_status", json!({}))["error_code"],
        "ERR_UNAUTHORIZED"
    );
    let events: Vec<Value> = fixture
        .target_ledger()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let failed = events
        .iter()
        .find(|row| row["job_id"] == h2_job && row["event"] == "failed")
        .unwrap();
    assert_eq!(failed["exit_code"], 0);
    // Worktree is preserved on failure, never auto-deleted.
    assert!(child_wt.is_dir());
}

#[test]
fn a3_handoff_guardrails_roles_cycle_paths_limits_confirm_status_and_rollback() {
    // Part A: Roles, cycle, path validation, total write cap, status isolation, and rollback.
    let fixture = HandoffFixture::new(false, 2);
    let l1 = fixture
        .host()
        .open_session(SessionRequest::new(Role::L1, "global", "general"))
        .unwrap();
    let l1_cred = fixture.credentials(&l1);

    // L1 denied before argument validation.
    assert_eq!(
        call(&l1_cred, "anulus_handoff", json!({"bad": 1}))["error_code"],
        "ERR_ROLE_FORBIDDEN"
    );

    // Cycle A -> A returns ERR_CYCLE_DETECTED.
    assert_eq!(
        fixture.origin(
            "anulus_handoff",
            json!({
                "target_workspace": "origin",
                "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
                "kind": "bug_report"
            }),
        )["error_code"],
        "ERR_CYCLE_DETECTED"
    );

    // Invalid paths and target workspaces return ERR_INVALID_ARGUMENT.
    for (target, path) in [
        ("target", "prompts/ORIG-v1.md"),
        ("target", "handoffs/note.txt"),
        ("target", "handoffs"),
        ("target", "handoffs/missing.md"),
        ("target", "../target/prompts/FIX-01-v1.md"),
        ("target", "handoffs/../prompts/ORIG-v1.md"),
        ("global", "handoffs/2026-12-14-to-target-bug.md"),
        ("unknown-ws", "handoffs/2026-12-14-to-target-bug.md"),
    ] {
        assert_eq!(
            fixture.origin(
                "anulus_handoff",
                json!({
                    "target_workspace": target,
                    "handoff_path": path,
                    "kind": "bug_report"
                }),
            )["error_code"],
            "ERR_INVALID_ARGUMENT",
            "expected invalid argument for ({target}, {path})"
        );
    }

    // Start an unrelated job in target so we can verify origin cannot snoop on target.
    let private_l3 = fixture.target(
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "PRIVATE",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "read_only",
            "auto_verify": false
        }),
    );
    assert_eq!(private_l3["ok"], true, "{private_l3}");
    let private_job = private_l3["job_id"].as_str().unwrap().to_owned();
    let private_session = private_l3["session_id"].as_str().unwrap().to_owned();
    let private_cred = fixture.credentials(&private_session);

    // L3 denied anulus_handoff before argument validation.
    assert_eq!(
        call(&private_cred, "anulus_handoff", json!({"bad": 1}))["error_code"],
        "ERR_ROLE_FORBIDDEN"
    );

    // Start a real L2_HANDOFF from origin -> target.
    let handoff = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report"
        }),
    );
    assert_eq!(handoff["ok"], true, "{handoff}");
    let handoff_job = handoff["job_id"].as_str().unwrap().to_owned();
    let handoff_session = handoff["session_id"].as_str().unwrap().to_owned();
    let handoff_cred = fixture.credentials(&handoff_session);

    // L2_HANDOFF denied second hop before argument validation.
    assert_eq!(
        call(&handoff_cred, "anulus_handoff", json!({"bad": 1}))["error_code"],
        "ERR_ROLE_FORBIDDEN"
    );

    // Verify VERIFY role is also denied anulus_handoff before argument validation.
    let v_target = fixture.target(
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "FIX-01",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "read_only",
            "auto_verify": true
        }),
    );
    let v_l3_session = v_target["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&v_l3_session, "MOCK INPUT [ANULUS START]");
    fixture.key(&v_l3_session, "DELIVER");
    let mut verify_session = String::new();
    wait(|| {
        let status = fixture.target("anulus_status", json!({}));
        assert_eq!(status["ok"], true, "{status}");
        if let Some(row) = status["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["role"] == "VERIFY")
        {
            verify_session = row["session_id"].as_str().unwrap().to_owned();
            true
        } else {
            false
        }
    });
    let verify_cred = fixture.credentials(&verify_session);
    assert_eq!(
        call(&verify_cred, "anulus_handoff", json!({"bad": 1}))["error_code"],
        "ERR_ROLE_FORBIDDEN"
    );
    fixture.key(&verify_session, "PASS");
    fixture.wait_for(&fixture.target_l2, "[ANULUS OUTCOME]");

    // Origin can query its outbound handoff via anulus_status, but cannot see target's private jobs/sessions/locks.
    let origin_status = fixture.origin("anulus_status", json!({}));
    assert_eq!(origin_status["ok"], true);
    let origin_jobs = origin_status["jobs"].as_array().unwrap();
    assert!(
        origin_jobs
            .iter()
            .any(|j| j["job_id"] == handoff_job && j["role"] == "L2_HANDOFF")
    );
    assert!(!origin_jobs.iter().any(|j| j["job_id"] == private_job));
    assert!(origin_status["locks"].as_array().unwrap().is_empty());
    let single = fixture.origin("anulus_status", json!({"job_id": handoff_job}));
    assert_eq!(single["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(single["jobs"][0]["target_workspace"], "target");
    assert_eq!(
        fixture.origin("anulus_status", json!({"workspace": "target"}))["error_code"],
        "ERR_ROLE_FORBIDDEN"
    );

    // Pre-launch rollback: failing engine spawn cleans up the newly created empty worktree and branch.
    let before_wt = sibling_worktrees(&fixture.repo);
    let failed_start = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "FAIL-START",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "write",
            "profile": "broken",
            "auto_verify": false
        }),
    );
    assert_eq!(failed_start["ok"], false);
    assert_eq!(sibling_worktrees(&fixture.repo), before_wt);
    assert!(git_cmd(&fixture.repo, &["branch", "--list", "handoff/fail-start-*"]).is_empty());

    // Total L3 write dispatch cap (handoff_retry_limit = 2 -> max 3 total L3 writes even across distinct task_ids).
    for task in ["W1", "W2", "W3"] {
        let ok = call(
            &handoff_cred,
            "anulus_dispatch",
            json!({
                "role": "L3",
                "task_id": task,
                "brief_version": "v1",
                "tier": "standard",
                "execution_cwd": fixture.repo,
                "access_mode": "write",
                "auto_verify": false
            }),
        );
        assert_eq!(ok["ok"], true, "{task}: {ok}");
        let s = ok["session_id"].as_str().unwrap().to_owned();
        fixture.wait_for(&s, "MOCK INPUT [ANULUS START]");
        fixture.key(&s, "DELIVER");
        fixture.wait_for_handoff_receipt(&handoff_session, &format!("task={task}"));
    }
    let fourth = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "W4",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(fourth["error_code"], "ERR_RETRY_LIMIT", "{fourth}");
    drop(fixture);

    // Part B: Per-task rework limit & gap_blocked hot-reply limit (handoff_retry_limit = 1).
    let fixture = HandoffFixture::new(false, 1);
    let h = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report"
        }),
    );
    let h_session = h["session_id"].as_str().unwrap().to_owned();
    let h_cred = fixture.credentials(&h_session);
    let r1_v1 = call(
        &h_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "R1",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(r1_v1["ok"], true, "{r1_v1}");
    let r1_job = r1_v1["job_id"].as_str().unwrap().to_owned();
    let r1_session = r1_v1["session_id"].as_str().unwrap().to_owned();
    let r1_wt = PathBuf::from(r1_v1["execution_cwd"].as_str().unwrap());
    fixture.wait_for(&r1_session, "MOCK INPUT [ANULUS START]");

    // Gap hot-reply #1 allowed, #2 hits ERR_RETRY_LIMIT.
    fixture.key(&r1_session, "GAP");
    fixture.wait_for_handoff_receipt(&h_session, "status=gap_blocked");
    let reply1 = call(
        &h_cred,
        "anulus_reply",
        json!({"job_id": r1_job, "message": "clarify 1"}),
    );
    assert_eq!(reply1["ok"], true, "{reply1}");
    fixture.wait_for(&r1_session, "clarify 1");
    fixture.key(&r1_session, "GAP");
    wait(|| {
        call(&h_cred, "anulus_status", json!({"job_id": r1_job}))["jobs"][0]["status"]
            == "gap_blocked"
    });
    let reply2 = call(
        &h_cred,
        "anulus_reply",
        json!({"job_id": r1_job, "message": "clarify 2"}),
    );
    assert_eq!(reply2["error_code"], "ERR_RETRY_LIMIT", "{reply2}");
    let aborted = call(
        &h_cred,
        "anulus_reply",
        json!({"job_id": r1_job, "action": "abort", "message": "stop"}),
    );
    assert_eq!(aborted["ok"], true);
    fixture.wait_exited(&r1_session);

    // Rework v2 allowed (1st rework), v3 hits ERR_RETRY_LIMIT.
    let r1_v2 = call(
        &h_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "kind": "rework",
            "task_id": "R1",
            "brief_version": "v2",
            "tier": "standard",
            "execution_cwd": r1_wt,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(r1_v2["ok"], true, "{r1_v2}");
    let r1_v2_session = r1_v2["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&r1_v2_session, "MOCK INPUT [ANULUS START]");
    fixture.key(&r1_v2_session, "DELIVER");
    fixture.wait_for_handoff_receipt(&h_session, "brief=v2 status=delivered");
    let r1_v3 = call(
        &h_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "kind": "rework",
            "task_id": "R1",
            "brief_version": "v3",
            "tier": "standard",
            "execution_cwd": r1_wt,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(r1_v3["error_code"], "ERR_RETRY_LIMIT", "{r1_v3}");
    drop(fixture);

    // Part C: confirm_before_dispatch = true gates handoff before starting.
    let fixture = HandoffFixture::new(true, 2);
    let pending = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report"
        }),
    );
    assert_eq!(pending["ok"], true, "{pending}");
    assert_eq!(pending["status"], "awaiting_approval");
    assert!(
        fixture
            .host()
            .session_protocol(pending["session_id"].as_str().unwrap())
            .is_none()
    );
    let rejected = fixture
        .host()
        .confirm_dispatch(pending["job_id"].as_str().unwrap(), false)
        .unwrap();
    assert_eq!(rejected["status"], "rejected");
    assert!(fixture.target_ledger().contains("\"event\":\"aborted\""));
    assert!(sibling_worktrees(&fixture.repo).is_empty());

    let pending2 = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "delivery_request"
        }),
    );
    let approved = fixture
        .host()
        .confirm_dispatch(pending2["job_id"].as_str().unwrap(), true)
        .unwrap();
    assert_eq!(approved["status"], "running");
    let approved_session = approved["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&approved_session, "MOCK INPUT [ANULUS START]");
}

#[test]
fn a4_global_dirty_worktree_gate_and_clean_or_readonly_allowances() {
    let fixture = HandoffFixture::new(false, 2);
    let handoff = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report"
        }),
    );
    let handoff_session = handoff["session_id"].as_str().unwrap().to_owned();
    let handoff_cred = fixture.credentials(&handoff_session);

    let assert_both_dirty_blocked = |label: &str| {
        let interactive = fixture.target(
            "anulus_dispatch",
            json!({
                "role": "L3",
                "task_id": "DIRTY",
                "brief_version": "v1",
                "tier": "standard",
                "execution_cwd": fixture.repo,
                "access_mode": "write",
                "auto_verify": false
            }),
        );
        assert_eq!(
            interactive["error_code"], "ERR_DIRTY_WORKTREE",
            "L2_INTERACTIVE ({label}): {interactive}"
        );
        let ho = call(
            &handoff_cred,
            "anulus_dispatch",
            json!({
                "role": "L3",
                "task_id": "DIRTY",
                "brief_version": "v1",
                "tier": "standard",
                "execution_cwd": fixture.repo,
                "access_mode": "write",
                "auto_verify": false
            }),
        );
        assert_eq!(
            ho["error_code"], "ERR_DIRTY_WORKTREE",
            "L2_HANDOFF ({label}): {ho}"
        );
        assert!(
            fixture.target("anulus_status", json!({}))["locks"]
                .as_array()
                .unwrap()
                .is_empty(),
            "locks leaked on {label}"
        );
        assert!(
            sibling_worktrees(&fixture.repo).is_empty(),
            "worktree leaked on {label}"
        );
    };

    // 1. Modified tracked file.
    fs::write(fixture.repo.join("app.txt"), "dirty tracked\n").unwrap();
    assert_both_dirty_blocked("modified tracked file");

    // 2. Staged file.
    git_cmd(&fixture.repo, &["add", "app.txt"]);
    assert_both_dirty_blocked("staged file");

    // Read-only dispatch on dirty repo is allowed.
    let ro_on_dirty = fixture.target(
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "PRIVATE",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "read_only",
            "auto_verify": false
        }),
    );
    assert_eq!(ro_on_dirty["ok"], true, "{ro_on_dirty}");
    let ro_session = ro_on_dirty["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&ro_session, "MOCK INPUT [ANULUS START]");
    fixture.key(&ro_session, "DELIVER");
    fixture.wait_for(&fixture.target_l2, "task=PRIVATE");

    // Restore clean HEAD.
    git_cmd(&fixture.repo, &["reset", "--hard", "HEAD"]);

    // 3. Unignored untracked new file.
    fs::write(fixture.repo.join("untracked.txt"), "new file\n").unwrap();
    assert_both_dirty_blocked("untracked unignored file");
    fs::remove_file(fixture.repo.join("untracked.txt")).unwrap();

    // 4. Clean repo with only .gitignore-ignored file -> allowed for both roles.
    fs::write(fixture.repo.join("local.ignored"), "ignored cache\n").unwrap();
    let clean_interactive = fixture.target(
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "CLEAN",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(clean_interactive["ok"], true, "{clean_interactive}");
    let clean_session = clean_interactive["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&clean_session, "MOCK INPUT [ANULUS START]");
    fixture.key(&clean_session, "DELIVER");
    fixture.wait_for(&fixture.target_l2, "task=CLEAN");

    let clean_handoff = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "FIX-01",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.repo,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(clean_handoff["ok"], true, "{clean_handoff}");
    let clean_ho_session = clean_handoff["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&clean_ho_session, "MOCK INPUT [ANULUS START]");
    fixture.key(&clean_ho_session, "DELIVER");
    fixture.wait_for_handoff_receipt(&handoff_session, "task=FIX-01");

    // 5. Non-Git level3 directory: both L2_INTERACTIVE and L2_HANDOFF write dispatches succeed
    // without creating a worktree, protected by directory write locks and handoff retry caps.
    let plain_dir = fixture.root().join("plain");
    let plain_interactive = fixture.target(
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "PLAIN",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": plain_dir,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(plain_interactive["ok"], true, "{plain_interactive}");
    let plain_session = plain_interactive["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&plain_session, "MOCK INPUT [ANULUS START]");
    fixture.key(&plain_session, "DELIVER");
    fixture.wait_for(&fixture.target_l2, "task=PLAIN");

    let plain_canonical = plain_dir.canonicalize().unwrap();
    let plain_handoff = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "W1",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": plain_dir,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(plain_handoff["ok"], true, "{plain_handoff}");
    assert_eq!(plain_handoff["worktree_branch"], Value::Null);
    assert_eq!(
        PathBuf::from(plain_handoff["execution_cwd"].as_str().unwrap()),
        plain_canonical
    );
    assert!(sibling_worktrees(&plain_dir).is_empty());
    let plain_ho_session = plain_handoff["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&plain_ho_session, "MOCK INPUT [ANULUS START]");

    // Exclusive directory write lock blocks a concurrent write dispatch to the same non-Git directory.
    let locked_plain = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "W2",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": plain_dir,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(locked_plain["error_code"], "ERR_WORKSPACE_LOCKED");

    fixture.key(&plain_ho_session, "DELIVER");
    fixture.wait_for_handoff_receipt(&handoff_session, "task=W1");

    // 6. Unborn Git repo (no HEAD commit): L2_HANDOFF write rejected with ERR_DIRTY_WORKTREE.
    let unborn_handoff = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "UNBORN",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.root().join("unborn"),
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(unborn_handoff["error_code"], "ERR_DIRTY_WORKTREE");

    // Non-Git write dispatches still count toward handoff_retry_limit + 1 (FIX-01 + W1 + W2 = 3; W3 hits limit).
    let plain_handoff_2 = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "W2",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": plain_dir,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(plain_handoff_2["ok"], true, "{plain_handoff_2}");
    let plain_ho_session_2 = plain_handoff_2["session_id"].as_str().unwrap().to_owned();
    fixture.wait_for(&plain_ho_session_2, "MOCK INPUT [ANULUS START]");
    fixture.key(&plain_ho_session_2, "DELIVER");
    fixture.wait_for_handoff_receipt(&handoff_session, "task=W2");

    let plain_handoff_3 = call(
        &handoff_cred,
        "anulus_dispatch",
        json!({
            "role": "L3",
            "task_id": "W3",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": plain_dir,
            "access_mode": "write",
            "auto_verify": false
        }),
    );
    assert_eq!(plain_handoff_3["error_code"], "ERR_RETRY_LIMIT");
}

#[test]
fn l2_handoff_lightweight_doc_direct_delivery_and_event_guardrails() {
    let fixture = HandoffFixture::new(false, 2);
    let origin_handoff_file = fixture
        .root()
        .join("origin/handoffs/2026-12-14-to-target-bug.md");
    let origin_before = fs::read(&origin_handoff_file).unwrap();

    let handoff = fixture.origin(
        "anulus_handoff",
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "delivery_request",
            "summary": "issue a lightweight production brief in target L2"
        }),
    );
    assert_eq!(handoff["ok"], true, "{handoff}");
    let handoff_job = handoff["job_id"].as_str().unwrap().to_owned();
    let handoff_session = handoff["session_id"].as_str().unwrap().to_owned();
    let handoff_cred = fixture.credentials(&handoff_session);
    fixture.wait_for(&handoff_session, "MOCK INPUT [ANULUS START]");

    // L2_HANDOFF writes the lightweight delivery doc directly in the target L2 directory.
    let target_handoffs = fixture.root().join("target/handoffs");
    fs::create_dir_all(&target_handoffs).unwrap();
    let delivery_rel = "handoffs/2026-12-23-to-origin-brief.md";
    let delivery_file = fixture.root().join("target").join(delivery_rel);
    let delivery_body = "# Lightweight Production Brief\n\nApproved schedule and deliverables.\n";
    fs::write(&delivery_file, delivery_body).unwrap();

    // L2_HANDOFF cannot forge human_signed_off or manual_override events.
    for forbidden in ["human_signed_off", "manual_override"] {
        let denied = call(
            &handoff_cred,
            "anulus_record_event",
            json!({
                "task_id": "DOC-01",
                "event": forbidden,
                "report_path": delivery_rel,
                "artifact_version": "v2",
                "summary": "must be denied"
            }),
        );
        assert_eq!(
            denied["error_code"], "ERR_ROLE_FORBIDDEN",
            "{forbidden}: {denied}"
        );
    }

    // L2_HANDOFF may record light_done in the target ledger.
    let light = call(
        &handoff_cred,
        "anulus_record_event",
        json!({
            "task_id": "DOC-01",
            "event": "light_done",
            "report_path": delivery_rel,
            "artifact_version": "v2",
            "summary": "lightweight brief drafted and checked"
        }),
    );
    assert_eq!(light["ok"], true, "{light}");

    // Deliver referencing the target L2 doc with artifact_version: must NOT rewrite file body.
    let delivered = call(
        &handoff_cred,
        "anulus_report_outcome",
        json!({
            "job_id": handoff_job,
            "status": "delivered",
            "reason_code": "ok",
            "report_path": delivery_rel,
            "artifact_version": "v2",
            "summary": "production brief delivered directly"
        }),
    );
    assert_eq!(delivered["ok"], true, "{delivered}");
    fixture.key(&handoff_session, "FINISH");

    fixture.wait_for(&fixture.origin_l2, "[ANULUS OUTCOME]");
    let origin_out = fixture.transcript(&fixture.origin_l2);
    assert_eq!(origin_out.matches("[ANULUS OUTCOME]").count(), 1);
    assert!(origin_out.contains("role=L2_HANDOFF"));
    assert!(origin_out.contains("status=delivered"));
    assert!(origin_out.contains("artifact=\"v2\""));
    assert!(origin_out.contains(delivery_rel));

    // Both origin handoff and target delivery doc remain byte-for-byte intact.
    assert_eq!(fs::read(&origin_handoff_file).unwrap(), origin_before);
    assert_eq!(fs::read_to_string(&delivery_file).unwrap(), delivery_body);
    assert!(
        !fs::read_to_string(&delivery_file)
            .unwrap()
            .contains("> HO-")
    );

    // Target ledger contains handoff_started, light_done, and handoff_delivered with accurate role/counts.
    let events: Vec<Value> = fixture
        .target_ledger()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        events
            .iter()
            .any(|row| row["event"] == "handoff_started" && row["job_id"] == handoff_job)
    );
    assert!(events.iter().any(|row| {
        row["event"] == "light_done"
            && row["task_id"] == "DOC-01"
            && row["role"] == "L2_HANDOFF"
            && row["report_path"] == delivery_rel
            && row["artifact_version"] == "v2"
    }));
    assert!(
        events
            .iter()
            .any(|row| row["event"] == "handoff_delivered" && row["job_id"] == handoff_job)
    );
    assert!(!events.iter().any(|row| {
        matches!(
            row["event"].as_str(),
            Some("human_signed_off" | "manual_override")
        )
    }));

    let stats_output = Command::new(BIN)
        .args([
            "stats",
            fixture.config.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(stats_output.status.success());
    let stats: Value = serde_json::from_slice(&stats_output.stdout).unwrap();
    assert_eq!(stats["overall"]["total_runs"], 1, "{stats}");
}

#[test]
fn mcp_oversized_frame_returns_error_and_serves_subsequent_status() {
    let fixture = Fixture::new(false);
    let creds = fixture.credentials(&fixture.l2);

    let mut child = Command::new(BIN)
        .arg("mcp")
        .env_clear()
        .envs(&creds)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();

    // Send a >1 MiB single line, immediately followed by a valid anulus_status call.
    let mut huge = vec![b'a'; 1024 * 1024 + 4096];
    huge.push(b'\n');
    stdin.write_all(&huge).unwrap();
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 42,
            "method": "tools/call",
            "params": {"name": "anulus_status", "arguments": {}}
        })
    )
    .unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "anulus mcp must stay alive after oversized line; stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(responses.len(), 2, "{responses:?}");
    assert_eq!(responses[0]["error"]["code"], -32600, "{responses:?}");
    assert_eq!(responses[1]["id"], 42, "{responses:?}");
    assert_eq!(responses[1]["result"]["isError"], false, "{responses:?}");
    let status: Value = serde_json::from_str(
        responses[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status["ok"], true, "{status}");
    assert_eq!(status["caller"]["session_id"], fixture.l2);
}

#[test]
fn cli_valued_options_accept_double_dash_prefixed_values() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for dir in ["root", "area", "data"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let config_path = root.join("config.toml");
    fs::write(
        &config_path,
        r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.demo]
program = "true"
protocol = "acp"

[profiles]
general = [{ engine = "demo" }]

[host.network]
enabled = true
listen = "127.0.0.1:42424"
"#,
    )
    .unwrap();

    // `anulus record` accepts `--`-prefixed summary values.
    let record_out = Command::new(BIN)
        .arg("record")
        .arg(&config_path)
        .args([
            "--workspace",
            "area",
            "--task",
            "DASH-01",
            "--event",
            "light_done",
            "--summary",
            "-- WIP note --",
        ])
        .env("HOME", &root)
        .output()
        .unwrap();
    assert!(
        record_out.status.success(),
        "record stderr: {}",
        String::from_utf8_lossy(&record_out.stderr)
    );

    // `anulus daemon pair` accepts `--`-prefixed label values.
    let pair_out = Command::new(BIN)
        .args(["daemon", "pair"])
        .arg(&config_path)
        .args(["--label", "-- WIP device --", "--json"])
        .arg("--data-dir")
        .arg(root.join("data"))
        .arg("--home-dir")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        pair_out.status.success(),
        "pair stderr: {}",
        String::from_utf8_lossy(&pair_out.stderr)
    );
    let bundle: Value = serde_json::from_slice(&pair_out.stdout).unwrap();
    assert_eq!(bundle["label"], "-- WIP device --");
}
