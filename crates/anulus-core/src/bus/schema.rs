//! MCP descriptions shared with the stdio binary.

use crate::Role;
use serde_json::{Value, json};

#[derive(Default)]
pub struct SessionInstructionContext {
    pub role: Option<Role>,
    pub workspace: String,
    pub skill_path: String,
    pub job_id: String,
    pub brief_path: String,
    pub report_path: String,
    pub verify_report_path: String,
    pub handoff_path: String,
    pub access_mode: String,
}

pub fn session_instructions(context: &SessionInstructionContext) -> String {
    let (contract, fields): (&str, &[(&str, &str)]) = match context.role {
        Some(Role::L1) => (
            "Use anulus_status for read-only governance queries. Check active write locks before editing files and avoid locked directories. Use anulus_open_session only when the user explicitly requests entering a level2 workspace in foreground L2_INTERACTIVE mode. Never dispatch or start L3/VERIFY agents.",
            &[],
        ),
        Some(Role::L2Interactive) => (
            concat!(
                "Reread skill_path before drafting a brief or dispatching. ",
                "Save a concise brief before calling anulus_dispatch: for read_only analysis or audits, state target scope, intentional trade-offs or sandbox boundaries, and evidence bar without pre-seeding checklists; ",
                "for write work, state external contracts, module-level scope boundaries, and objective checks without internal pseudocode. Delegate implementation to L3. ",
                "For rework, increment vN and save a short delta covering gaps, reproduction, and required re-verification. ",
                "Use anulus_reply only for gap_blocked (including mid-execution pauses; resume in place or abort before restructuring); anulus_handoff to pass observed symptoms or requirement contracts across workspaces without prescribing the recipient's solution (one hop maximum); ",
                "and anulus_record_event for lightweight completion or human sign-off. ",
                "Pause for the user only on hard boundaries (irreversible external effects, confirm_before_dispatch, hard-stop error codes) or genuine goal/scope/ambiguity questions; treat VERIFY needs_human as objective unverified facts and decide when to confirm. ",
                "Use anulus_status for caller, next_brief_version, active locks and undelivered receipts. ",
                "Use anulus_ack_receipt only after checking and handling a receipt for the current project. Leave other projects' receipts pending. ",
                "The host derives runtime state from the run ledger, so do not edit it in plan.yaml."
            ),
            &[],
        ),
        Some(Role::L2Handoff) => (
            concat!(
                "Treat the original handoff as read-only. Never call anulus_handoff again. ",
                "Choose one of two paths when in scope with no pause criterion: ",
                "(1) for lightweight L2 documents, briefs, or production orders in this workspace, write and self-check them directly in this L2 directory, optionally call anulus_record_event(event=\"light_done\") (L2_HANDOFF is limited to light_done; human_signed_off and manual_override are forbidden), then deliver; ",
                "(2) for repository code changes or heavy L3 tasks, save a compliant brief before calling anulus_dispatch(role=\"L3\", access_mode=\"write\", auto_verify=true) (the host isolates git repositories into a sibling worktree and guards non-git level3 directories with a write lock), then deliver after VERIFY passes. ",
                "If a dispatch hits a checkable environment issue such as ERR_DIRTY_WORKTREE, inspect and retry once with a clean isolated worktree within retry limits before escalating. ",
                "Close the handoff with anulus_report_outcome (delivered or escalated)."
            ),
            &[
                ("job_id", &context.job_id),
                ("handoff_path", &context.handoff_path),
            ],
        ),
        Some(Role::L3) => (
            concat!(
                "Follow the brief's scope boundary and access_mode. ",
                "If blocked by missing prerequisites, ambiguity, or a scope boundary gap before starting or mid-execution, pause and keep the current worktree intact (no rollback required), then report gap_blocked to L2 with confirmed facts, the blocker, options with trade-offs, and current worktree state; resume from that worktree after [ANULUS CLARIFICATION]. ",
                "Collaborate only with L2 rather than deciding to escalate directly to the user. ",
                "Always report the job outcome with anulus_report_outcome."
            ),
            &[
                ("job_id", &context.job_id),
                ("brief_path", &context.brief_path),
                ("report_path", &context.report_path),
                ("access_mode", &context.access_mode),
            ],
        ),
        Some(Role::Verify) => (
            concat!(
                "The target checkout is read-only. Never modify target code. ",
                "Write an independent acceptance record at verify_report_path and close the job with anulus_report_outcome. ",
                "Use needs_human (human_gate) only as an objective marker of items that could not be verified automatically after automated checks pass; do not instruct L2 to stop immediately for the user."
            ),
            &[
                ("job_id", &context.job_id),
                ("brief_path", &context.brief_path),
                ("report_path", &context.report_path),
                ("verify_report_path", &context.verify_report_path),
            ],
        ),
        None => ("Use only tools authorized for your session.", &[]),
    };
    let role = context.role.map_or("unknown", Role::as_str);
    let mut instructions = format!("Anulus role: {role}");
    for (name, value) in [
        ("workspace", context.workspace.as_str()),
        ("skill_path", context.skill_path.as_str()),
    ]
    .iter()
    .chain(fields)
    {
        if !value.trim().is_empty() {
            instructions.push_str(&format!("\n{name}: {value}"));
        }
    }
    instructions.push('\n');
    instructions.push_str(contract);
    instructions.push_str(" Find your role skill via anulus_status.caller.skill_path and reread it after context compaction.");
    instructions
}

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
    let describe = |mut schema: Value, description: &str| {
        schema["description"] = json!(description);
        schema
    };
    let stack = object(
        json!({
            "engine":text(), "model":{"type":["string","null"]}, "model_family":{"type":["string","null"]},
            "thought_level":{"type":["string","null"]}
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
            "Dispatch L3 execution or VERIFY as L2. Save the standard or strict brief before dispatching and delegate implementation to L3. After context compaction, locate and reread the role skill via anulus_status.caller.skill_path.",
            object(
                json!({
                    "role":choices(&["L3","VERIFY"]), "task_id":text(), "brief_version":describe(json!({"type":"string","pattern":"^v[1-9][0-9]*$"}),
                        "Start at v1. Increment vN for rework and use a new brief and report path. Query anulus_status for next_brief_version."),
                    "tier":choices(&["standard","strict"]), "brief_path":describe(text(),
                        "Save a non-empty UTF-8 brief before dispatch: read_only briefs state scope, boundaries, and evidence bar; write briefs state external contracts, module boundaries, and objective checks."), "execution_cwd":text(),
                    "target_workspace":text(), "report_path":text(), "access_mode":choices(&["write","read_only"]),
                    "profile":text(), "stack_override":{"type":["array","null"],"items":stack},
                    "model_override":{"type":["string","null"]}, "kind":describe(choices(&["initial","rework","verify"]),
                        "Use initial for new L3 work, rework with a higher version and a brief covering gaps, reproduction, required re-verification and inherited acceptance records, or verify for independent read-only verification."),
                    "auto_verify":boolean(), "verify_profile":text(), "batch_id":{"type":["string","null"]},
                    "notify_mode":choices(&["each","on_batch_complete"]), "summary":text(), "parent_job_id":text(),
                    "target_host":describe(text(), "Optional configured peer ID to run L3 or VERIFY on a remote daemon; omit or match local host_id to run locally."),
                    "verify_host":describe(text(), "Optional peer ID (or local host_id) overriding where auto_verify executes; defaults to target_host."),
                    "proxy_override":{"oneOf":[choices(&["follow_rules","force_disable"]),
                        object(json!({"force_enable":{"type":["string","null"]}}), &["force_enable"])]}
                }),
                &["role", "task_id", "brief_version", "execution_cwd"],
            ),
        ),
        tool(
            "anulus_reply",
            "Resolve a live L3 job paused in gap_blocked (before starting or mid-execution) from its dispatching L2 session. Resume in place over its current worktree or abort and release its lock.",
            object(
                json!({
                    "job_id":text(), "action":describe(choices(&["resume","abort"]),
                        "Resume in place over the retained worktree with clarification or whitelist additions at the same version, or abort the blocked job. Use a new dispatch for verification rework."), "message":text(),
                    "whitelist_additions":strings()
                }),
                &["job_id"],
            ),
        ),
        tool(
            "anulus_report_outcome",
            "L3, VERIFY and L2_HANDOFF must report the outcome of their own job. A gap_blocked result leaves L3 active for an L2 reply.",
            object(
                json!({
                    "job_id":text(), "status":describe(choices(&["delivered","gap_blocked","external_blocked","passed","rework","needs_human","escalated","failed"]),
                        "L3: delivered, gap_blocked (before starting or mid-execution, keeping the current worktree intact for L2 reply), external_blocked or failed. VERIFY: passed, rework, needs_human (objective marker for items that could not be automatically verified, for L2 to decide confirmation timing) or failed. L2_HANDOFF: delivered, escalated or failed."),
                    "reason_code":describe(reason_codes,
                        "Use ok for delivered/passed, spec_gap or whitelist_gap for gap_blocked, external_dep for external_blocked, tech_bug/spec_gap/env_issue for rework, human_gate for needs_human, and a non-ok reason for escalated/failed."), "report_path":text(), "artifact_version":text(), "summary":text(),
                    "details":object(json!({
                        "missing_items":strings(), "failed_checks":strings(), "human_gates":strings(), "blocker_scope":{"type":"string"}
                    }), &[])
                }),
                &["job_id", "status", "reason_code"],
            ),
        ),
        tool(
            "anulus_record_event",
            "L2_INTERACTIVE records lightweight completions, human sign-offs or manual overrides in the run ledger; L2_HANDOFF may only record light_done (human_signed_off and manual_override are forbidden). The host derives runtime state from recorded events.",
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
            "Read authorized planning, runtime, configured peer summaries and statistics data. After context compaction, locate and reread your role skill via caller.skill_path. Check active locks before editing and use next_brief_version when preparing rework.",
            object(
                json!({
                    "workspace":text(), "job_id":text(), "batch_id":text(), "task_id":text(), "host":text(),
                    "events_limit":describe(json!({"type":"integer","minimum":0}),
                        "Number of latest events to return in time order (default 200). Use 0 to omit events."),
                    "stats":boolean(), "group_by":choices(&["model_family","model","engine","profile","workspace"])
                }),
                &[],
            ),
        ),
        tool(
            "anulus_handoff",
            "Only L2_INTERACTIVE can hand off observed symptoms or cross-workspace requirement contracts to an isolated L2_HANDOFF session in another workspace without prescribing its solution. A handoff can travel at most one hop.",
            object(
                json!({
                    "target_workspace":text(), "handoff_path":describe(text(),
                        "An existing Markdown file in the origin workspace's configured handoff directory. State observed symptoms or requirement and consumption contracts only; leave the solution to the recipient, who treats the original as read-only."),
                    "kind":choices(&["bug_report","delivery_request"]), "summary":text()
                }),
                &["target_workspace", "handoff_path", "kind"],
            ),
        ),
        tool(
            "anulus_ack_receipt",
            "Only L2_INTERACTIVE can acknowledge an undelivered receipt in its own workspace after reviewing and handling it for the current project.",
            object(json!({"receipt_id":text()}), &["receipt_id"]),
        ),
        tool(
            "anulus_open_session",
            "Only L1 can open a foreground L2_INTERACTIVE session in a configured level2 workspace (local or configured peer) when the user explicitly asks or confirms entering that domain workspace.",
            object(
                json!({
                    "target_workspace":text(),
                    "initial_prompt":describe(text(), "Background handoff summary and objective for the new L2_INTERACTIVE session."),
                    "title":text(),
                    "profile":text(),
                    "target_host":describe(text(), "Optional configured peer ID; omit or match local host_id to open locally."),
                    "auto_submit":describe(boolean(), "Submit initial_prompt as the opening turn immediately (default true).")
                }),
                &["target_workspace", "initial_prompt"],
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_show_only_the_fields_for_the_role() {
        let mut context = SessionInstructionContext {
            workspace: "workspace-example".into(),
            skill_path: "skill-example".into(),
            job_id: "job-example".into(),
            brief_path: "brief-example".into(),
            report_path: "report-example".into(),
            verify_report_path: "verification-example".into(),
            handoff_path: "handoff-example".into(),
            access_mode: "access-example".into(),
            ..Default::default()
        };
        let job_fields = [
            ("job_id", "job-example"),
            ("brief_path", "brief-example"),
            ("report_path", "report-example"),
            ("verify_report_path", "verification-example"),
            ("handoff_path", "handoff-example"),
            ("access_mode", "access-example"),
        ];
        for (role, expected) in [
            (Some(Role::L1), &[][..]),
            (Some(Role::L2Interactive), &[][..]),
            (Some(Role::L2Handoff), &["job_id", "handoff_path"][..]),
            (
                Some(Role::L3),
                &["job_id", "brief_path", "report_path", "access_mode"][..],
            ),
            (
                Some(Role::Verify),
                &["job_id", "brief_path", "report_path", "verify_report_path"][..],
            ),
            (None, &[][..]),
        ] {
            context.role = role;
            let instructions = session_instructions(&context);
            assert!(instructions.contains("workspace: workspace-example"));
            assert!(instructions.contains("skill_path: skill-example"));
            assert!(instructions.contains("anulus_status.caller.skill_path"));
            for (key, value) in job_fields {
                assert_eq!(
                    instructions.contains(&format!("{key}: {value}")),
                    expected.contains(&key)
                );
            }
        }
    }
}
