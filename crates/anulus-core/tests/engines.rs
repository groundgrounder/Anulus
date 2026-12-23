use anulus_core::{
    Role,
    engines::{EngineAdapter, Observability, build_session_prompt},
};
use std::{collections::BTreeMap, path::Path};

#[test]
fn adapter_resolution_prefers_explicit_then_engine_then_basename() {
    assert_eq!(
        EngineAdapter::resolve("agy", "wrapper", None),
        EngineAdapter::Agy
    );
    assert_eq!(
        EngineAdapter::resolve("codex", "wrapper", None),
        EngineAdapter::Codex
    );
    assert_eq!(
        EngineAdapter::resolve("omp", "wrapper", None),
        EngineAdapter::Omp
    );
    assert_eq!(
        EngineAdapter::resolve("custom", "/usr/local/bin/agy", None),
        EngineAdapter::Agy
    );
    assert_eq!(
        EngineAdapter::resolve("custom", "/usr/local/bin/codex", None),
        EngineAdapter::Codex
    );
    assert_eq!(
        EngineAdapter::resolve("custom", "unknown-cli", None),
        EngineAdapter::Configured
    );
    assert_eq!(
        EngineAdapter::resolve(
            "codex",
            "/usr/local/bin/codex",
            Some(EngineAdapter::Configured)
        ),
        EngineAdapter::Configured
    );
    assert_eq!(
        EngineAdapter::resolve("custom", "wrapper", Some(EngineAdapter::Omp)),
        EngineAdapter::Omp
    );
}

#[test]
fn build_session_prompt_formats_l3_verify_and_handoff_without_leaking_secrets() {
    let env = BTreeMap::from([
        ("ANULUS_JOB_ID".into(), "job-42".into()),
        ("ANULUS_SESSION_TOKEN".into(), "super-secret-token".into()),
        (
            "ANULUS_SKILL_PATH".into(),
            "/skills/level3-core/SKILL.md".into(),
        ),
        (
            "ANULUS_BRIEF_PATH".into(),
            "/work/prompts/TASK-v1.md".into(),
        ),
        (
            "ANULUS_REPORT_PATH".into(),
            "/work/reports/TASK-v1.md".into(),
        ),
        ("ANULUS_EVIDENCE_DIR".into(), "/evidence/TASK-v1".into()),
        ("ANULUS_ACCESS_MODE".into(), "write".into()),
        ("ANULUS_HANDOFF_ORIGIN".into(), "origin".into()),
        ("ANULUS_HANDOFF_KIND".into(), "bug_report".into()),
        (
            "ANULUS_HANDOFF_PATH".into(),
            "/origin/handoffs/bug.md".into(),
        ),
    ]);

    let l3 = build_session_prompt(Role::L3, Path::new("/repo/wt"), &env);
    assert!(l3.starts_with("[ANULUS START] role=L3 job=job-42"));
    assert!(l3.contains("ANULUS_BRIEF_PATH"));
    assert!(l3.contains("ANULUS_REPORT_PATH"));
    assert!(!l3.contains("super-secret-token"));

    let handoff = build_session_prompt(Role::L2Handoff, Path::new("/target"), &env);
    assert!(
        handoff
            .starts_with("[ANULUS START] role=L2_HANDOFF job=job-42 origin=origin kind=bug_report")
    );
    assert!(handoff.contains("ANULUS_HANDOFF_PATH"));
    assert!(handoff.contains("lightweight L2 documents, briefs, or production orders"));
    assert!(handoff.contains("anulus_record_event(event=\"light_done\")"));
    assert!(handoff.contains("L2_HANDOFF is limited to light_done"));
    assert!(handoff.contains("non-git level3 directories with an exclusive write lock"));
    assert!(handoff.contains("status=\"escalated\""));
    assert!(handoff.contains("Never call anulus_handoff."));
    assert!(!handoff.contains("super-secret-token"));
    assert_eq!(
        Observability::default(),
        Observability {
            model: None,
            engine_session_id: None,
            usage: None,
        }
    );
}
