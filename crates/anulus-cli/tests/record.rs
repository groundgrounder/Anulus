use anulus_core::ledger::{LedgerDirectory, read_workspace_ledgers};
use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn explicit_record_appends_validates_and_merges_cli_shards() {
    let fixture = tempfile::tempdir().unwrap();
    fs::create_dir(fixture.path().join("project")).unwrap();
    let config = fixture.path().join("config.toml");
    fs::write(
        &config,
        r#"
[level1]
id = "project"
path = "project"
[paths]
ledger = "custom/{host}.jsonl"
"#,
    )
    .unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_anulus"))
            .arg("record")
            .arg(&config)
            .args(args)
            .output()
            .unwrap()
    };
    let valid = [
        "--workspace",
        "project",
        "--task",
        "API-01",
        "--event",
        "verify_passed",
        "--model",
        "vendor/gpt-6",
        "--engine",
        "mock",
        "--brief",
        "v2",
        "--duration",
        "5",
        "--job",
        "job_fixture",
        "--parent-job",
        "job_parent",
        "--profile",
        "verify",
        "--report",
        "reports/task.md",
        "--artifact",
        "version-a",
        "--reason",
        "ok",
        "--input-tokens",
        "14",
        "--output-tokens",
        "7",
        "--cache-read-tokens",
        "3",
        "--cache-write-tokens",
        "2",
        "--reasoning-tokens",
        "1",
        "--cost-usd",
        "0.25",
        "--cost-estimated",
        "--host",
        "offline host",
        "--ts",
        "2026-01-02T03:04:05Z",
        "--summary",
        "Fixture result",
    ];
    let output = invoke(&valid);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    let runs = fixture.path().join("project/runs");
    let path = runs.join("offline_host.cli.jsonl");
    assert_eq!(reply["ok"], true);
    assert!(
        reply["ledger"]
            .as_str()
            .unwrap()
            .ends_with("/runs/offline_host.cli.jsonl")
    );
    let before = fs::read(&path).unwrap();
    let event: Value = serde_json::from_slice(&before).unwrap();
    assert_eq!(event["event_id"], reply["event_id"]);
    assert_eq!(event["model_family"], "gpt");
    assert_eq!(event["role"], "VERIFY");
    assert_eq!(event["usage"]["cache_write_tokens"], 2);
    assert_eq!(event["usage"]["cost_estimated"], true);
    assert_eq!(event["usage"]["cost_usd"], 0.25);
    assert_eq!(event["ts"], "2026-01-02T03:04:05Z");
    for (flag, bad) in [
        ("--workspace", "unknown"),
        ("--task", "../outside"),
        ("--event", "invented"),
        ("--cost-usd", "NaN"),
        ("--cost-usd", "inf"),
        ("--cost-usd", "-1"),
        ("--ts", "2026-01-02 03:04:05"),
        ("--brief", "v0"),
    ] {
        let mut args = valid;
        let index = args.iter().position(|arg| *arg == flag).unwrap();
        args[index + 1] = bad;
        assert!(!invoke(&args).status.success(), "{flag} {bad}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    let custom = fixture.path().join("project/custom");
    fs::create_dir(&custom).unwrap();
    fs::write(custom.join("offline_host.jsonl"), &before).unwrap();
    let merged = read_workspace_ledgers(&[
        LedgerDirectory {
            workspace: "project",
            directory: &runs,
        },
        LedgerDirectory {
            workspace: "project",
            directory: &custom,
        },
    ])
    .unwrap();
    assert_eq!(merged.len(), 1);
    let stats = Command::new(env!("CARGO_BIN_EXE_anulus"))
        .arg("stats")
        .arg(&config)
        .args(["--workspace", "project"])
        .output()
        .unwrap();
    assert!(
        stats.status.success(),
        "{}",
        String::from_utf8_lossy(&stats.stderr)
    );
    let stats: Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(stats["overall"]["total_runs"], 1, "{stats}");
    assert_eq!(stats["runs"][0]["model_family"], "gpt");
}
