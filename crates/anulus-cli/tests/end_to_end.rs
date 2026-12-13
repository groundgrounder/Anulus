use anulus_core::{
    AnulusHost, Config, Role,
    orchestrator::{HostOptions, SessionRequest},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_anulus");
const MOCK: &str = include_str!("fixtures/mock_engine.py");

fn wait(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !check() {
        assert!(Instant::now() < deadline, "mock condition timed out");
        thread::sleep(Duration::from_millis(15));
    }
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

struct Fixture {
    host: Option<AnulusHost>,
    l2: String,
    config: PathBuf,
    directory: tempfile::TempDir,
}

impl Fixture {
    fn new(confirm: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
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
        let mock = root.join("mock_engine.py");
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
                "# Example brief\n",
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
tui_args = ["-u", {mock:?}, {credentials:?}, "family-a-pro"]
default_family = "family-a"

[engines.engine-b]
program = "python3"
tui_args = ["-u", {mock:?}, {credentials:?}, "family-b-mini"]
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
        fixture.wait_for(&fixture.l2, "MOCK READY");
        fixture
    }

    fn host(&self) -> &AnulusHost {
        self.host.as_ref().unwrap()
    }
    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn credentials(&self, session: &str) -> BTreeMap<String, String> {
        let path = self
            .root()
            .join(format!("workspace/reports/{session}.cred"));
        let mut credentials = None;
        wait(|| {
            credentials = fs::read(&path)
                .ok()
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
        String::from_utf8_lossy(&self.host().terminal_output(session).unwrap_or_default()).into()
    }

    fn wait_for(&self, session: &str, text: &str) {
        wait(|| self.transcript(session).contains(text));
    }

    fn key(&self, session: &str, key: &str) {
        self.host()
            .write_user(session, format!("{key}\r").as_bytes())
            .unwrap();
    }

    fn run_job(&self, receipt: &Value) -> (String, String) {
        assert_eq!(receipt["ok"], true, "{receipt}");
        let job = receipt["job_id"].as_str().unwrap().to_owned();
        let session = receipt["session_id"].as_str().unwrap().to_owned();
        self.wait_for(&session, "MOCK INPUT [ANULUS START]");
        (job, session)
    }

    fn ledger(&self) -> String {
        fs::read_to_string(self.root().join("workspace/runs/host-example.jsonl"))
            .unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let host = self.host.take().unwrap();
        let address = host.bus_address();
        let socket = Path::new(address.strip_prefix("unix://").unwrap());
        drop(host);
        assert!(!socket.exists() && !socket.parent().unwrap().exists());
        let marker = self.root().join("mock_engine.py");
        wait(|| {
            !fs::read_dir("/proc")
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter_map(|entry| fs::read(entry.path().join("cmdline")).ok())
                .any(|cmdline| {
                    cmdline
                        .split(|byte| *byte == 0)
                        .any(|arg| arg == marker.as_os_str().as_encoded_bytes())
                })
        });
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
    let status = call(&cred, "anulus_status", json!({"stats":true}));
    assert_eq!(status["ok"], true);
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
        "ERR_NOT_IMPLEMENTED"
    );
}

#[test]
fn a7_single_dispatch_auto_verifies_and_wakes_l2_once() {
    let fixture = Fixture::new(false);
    let (job, session) = fixture.run_job(&fixture.dispatch("TASK", json!({})));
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
    assert_eq!(verify["engine"], "engine-b");
    assert_eq!(verify["parent_job_id"], job);
    fixture.wait_for(verify_session, "CHECKOUT READ ONLY");
    fixture.wait_for(verify_session, "[ANULUS START]");
    assert_eq!(fixture.status()["locks"][0]["access_mode"], "read_only");
    assert!(!fixture.transcript(&fixture.l2).contains("[ANULUS OUTCOME]"));
    fixture.key(verify_session, "PASS");
    fixture.wait_for(&fixture.l2, "[ANULUS OUTCOME]");
    let notification = fixture.transcript(&fixture.l2);
    assert_eq!(notification.matches("[ANULUS OUTCOME]").count(), 1);
    assert!(notification.contains("l3_report=") && notification.contains("TASK-v1.md"));
    assert!(notification.contains("verify_report=") && notification.contains("TASK-v1-verify.md"));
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
    wait(|| fixture.host().session_snapshot(&session).is_none());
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
            .session_snapshot(pending["session_id"].as_str().unwrap())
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
    assert_eq!(tools.len(), 6);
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
fn a3_native_read_only_skips_landlock_while_passing_read_only_args() {
    let directory = tempfile::tempdir().unwrap();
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
    let mock = root.join("mock_engine.py");
    let credentials = root.join("workspace/reports");
    fs::write(&mock, MOCK).unwrap();
    fs::write(
        root.join("workspace/prompts/RO-v1.md"),
        "# Native read only\n",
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
tui_args = ["-u", {mock:?}, {credentials:?}, "family-a-pro"]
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
        host.terminal_output(&session)
            .is_some_and(|out| String::from_utf8_lossy(&out).contains("CHECKOUT WRITABLE"))
    });
    assert!(root.join("checkout/unexpected-write").exists());
}
