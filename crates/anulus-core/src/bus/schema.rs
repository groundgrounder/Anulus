//! MCP descriptions shared with the stdio binary.

use serde_json::{Value, json};

pub fn tools() -> Vec<Value> {
    let text = || json!({"type":"string","minLength":1});
    let choices = |values: &[&str]| json!({"type":"string","enum":values});
    let boolean = || json!({"type":"boolean"});
    let strings = || json!({"type":"array","items":{"type":"string"}});
    let object = |properties: Value, required: &[&str]| {
        json!({
            "type":"object", "properties":properties, "required":required, "additionalProperties":false
        })
    };
    let tool = |name, description, input_schema| {
        json!({
            "name":name, "description":description, "inputSchema":input_schema
        })
    };
    let stack = object(
        json!({
            "engine":text(), "model":{"type":["string","null"]}, "model_family":{"type":["string","null"]}
        }),
        &["engine"],
    );
    let reason_codes = choices(&[
        "ok",
        "tech_bug",
        "spec_gap",
        "whitelist_gap",
        "env_issue",
        "human_gate",
        "external_dep",
        "scope_conflict",
    ]);
    vec![
        tool(
            "anulus_dispatch",
            "Dispatch a local execution or verification job.",
            object(
                json!({
                    "role":choices(&["L3","VERIFY"]), "task_id":text(), "brief_version":{"type":"string","pattern":"^v[1-9][0-9]*$"},
                    "tier":choices(&["standard","strict"]), "brief_path":text(), "execution_cwd":text(),
                    "target_workspace":text(), "report_path":text(), "access_mode":choices(&["write","read_only"]),
                    "profile":text(), "stack_override":{"type":["array","null"],"items":stack},
                    "model_override":{"type":["string","null"]}, "kind":choices(&["initial","rework","verify"]),
                    "auto_verify":boolean(), "verify_profile":text(), "batch_id":{"type":["string","null"]},
                    "notify_mode":choices(&["each","on_batch_complete"]), "summary":text(), "parent_job_id":text(),
                    "proxy_override":{"oneOf":[choices(&["follow_rules","force_disable"]),
                        object(json!({"force_enable":{"type":["string","null"]}}), &["force_enable"])]}
                }),
                &["role", "task_id", "brief_version", "execution_cwd"],
            ),
        ),
        tool(
            "anulus_reply",
            "Resume or abort a live blocked L3 job.",
            object(
                json!({
                    "job_id":text(), "action":choices(&["resume","abort"]), "message":text(),
                    "whitelist_additions":strings()
                }),
                &["job_id"],
            ),
        ),
        tool(
            "anulus_report_outcome",
            "Submit a structured result for the caller's job.",
            object(
                json!({
                    "job_id":text(), "status":choices(&["delivered","gap_blocked","external_blocked","passed","rework","needs_human","escalated","failed"]),
                    "reason_code":reason_codes, "report_path":text(), "artifact_version":text(), "summary":text(),
                    "details":object(json!({
                        "missing_items":strings(), "failed_checks":strings(), "human_gates":strings(), "blocker_scope":{"type":"string"}
                    }), &[])
                }),
                &["job_id", "status", "reason_code"],
            ),
        ),
        tool(
            "anulus_record_event",
            "Record a lightweight completion or human decision.",
            object(
                json!({
                    "task_id":text(), "event":choices(&["light_done","human_signed_off","manual_override"]),
                    "report_path":text(), "artifact_version":text(), "summary":text()
                }),
                &["task_id", "event"],
            ),
        ),
        tool(
            "anulus_status",
            "Read authorized planning, runtime and statistics data.",
            object(
                json!({
                    "workspace":text(), "job_id":text(), "batch_id":text(), "task_id":text(), "host":text(),
                    "stats":boolean(), "group_by":choices(&["model_family","model","engine","profile","workspace"])
                }),
                &[],
            ),
        ),
        tool(
            "anulus_handoff",
            "Hand off an issue or delivery request to another level2 workspace as an isolated L2_HANDOFF session.",
            object(
                json!({
                    "target_workspace":text(), "handoff_path":text(),
                    "kind":choices(&["bug_report","delivery_request"]), "summary":text()
                }),
                &["target_workspace", "handoff_path", "kind"],
            ),
        ),
    ]
}
