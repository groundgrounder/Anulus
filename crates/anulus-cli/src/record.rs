use anulus_core::{
    Event, EventKind, Usage,
    ledger::{Timestamp, append_cli_event},
};
use serde_json::{Value, json};
use std::{error::Error, ffi::OsString, path::Path};

const VALUE_OPTIONS: &[&str] = &[
    "--workspace",
    "--task",
    "--event",
    "--role",
    "--brief",
    "--engine",
    "--model",
    "--model-family",
    "--profile",
    "--reason",
    "--duration",
    "--report",
    "--artifact",
    "--job",
    "--parent-job",
    "--input-tokens",
    "--output-tokens",
    "--cache-read-tokens",
    "--cache-write-tokens",
    "--reasoning-tokens",
    "--cost-usd",
    "--host",
    "--ts",
    "--summary",
];

pub(super) fn execute(mut args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let path = args.next().ok_or("record needs a configuration path")?;
    if path == "--help" {
        println!(
            "Usage: anulus record <config.toml> --workspace <id> --task <task_id> --event <kind>\nOptions: {}, --cost-estimated",
            VALUE_OPTIONS.join(", ")
        );
        return Ok(());
    }
    let mut options = super::options(args, VALUE_OPTIONS, &["--cost-estimated"])?;
    let workspace = options
        .remove("--workspace")
        .ok_or("required: --workspace")?;
    let task = options.remove("--task").ok_or("required: --task")?;
    let kind: EventKind = serde_json::from_value(Value::String(
        options.remove("--event").ok_or("required: --event")?,
    ))
    .map_err(|_| "invalid event kind")?;
    let host = options.remove("--host").unwrap_or_else(super::local_host);
    let role = options
        .remove("--role")
        .map_or_else(|| Ok(kind.default_record_role()), |role| role.parse())?;
    let mut event = Event::new(host, task, role, kind)?;
    if let Some(ts) = options.remove("--ts") {
        event.ts = Timestamp::parse_from_rfc3339(&ts).map_err(|_| "invalid RFC 3339 timestamp")?;
    }
    event.brief_version = options
        .remove("--brief")
        .map(|value| value.parse())
        .transpose()?;
    event.engine = options.remove("--engine");
    event.model = options.remove("--model");
    event.model_family = options.remove("--model-family");
    event.profile = options.remove("--profile");
    event.report_path = options.remove("--report").map(Into::into);
    event.artifact_version = options.remove("--artifact");
    event.job_id = options.remove("--job");
    event.parent_job_id = options.remove("--parent-job");
    event.summary = options.remove("--summary");
    event.reason_code = options
        .remove("--reason")
        .map(|reason| {
            serde_json::from_value(Value::String(reason)).map_err(|_| "invalid reason code")
        })
        .transpose()?;
    let mut parse_u64 = |flag| {
        options
            .remove(flag)
            .map(|value| {
                value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid integer for {flag}"))
            })
            .transpose()
    };
    event.duration_sec = parse_u64("--duration")?;
    let usage = Usage {
        input_tokens: parse_u64("--input-tokens")?,
        output_tokens: parse_u64("--output-tokens")?,
        cache_read_tokens: parse_u64("--cache-read-tokens")?,
        cache_write_tokens: parse_u64("--cache-write-tokens")?,
        reasoning_tokens: parse_u64("--reasoning-tokens")?,
        cost_usd: options
            .remove("--cost-usd")
            .map(|value| value.parse::<f64>())
            .transpose()
            .map_err(|_| "invalid USD cost")?,
        cost_estimated: options.remove("--cost-estimated").is_some(),
    };
    if usage != Usage::default() {
        event.usage = Some(usage);
    }
    let config = super::load(Path::new(&path))?;
    let ledger = append_cli_event(&config, &workspace, &mut event)?;
    println!(
        "{}",
        json!({"ok":true, "event_id":event.event_id, "ledger":ledger})
    );
    Ok(())
}
