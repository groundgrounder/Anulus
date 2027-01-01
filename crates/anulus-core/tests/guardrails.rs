use anulus_core::{
    AccessMode, BriefVersion, ErrorCode, GuardrailError, ReasonCode, Role, WorkspaceLockTable,
    guardrails::{
        DispatchKind, DispatchRecord, DispatchRequest, OutcomeStatus, Tool, check_permission,
        check_retry_limit, validate_brief_document, validate_brief_version, validate_call_chain,
        validate_outcome,
    },
};
use std::{
    fs,
    os::unix::fs::symlink,
    path::Path,
    sync::{Barrier, Mutex},
    thread,
};

#[test]
fn brief_document_checks_regular_file_utf8_and_body() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("brief.md");
    let validate = |path: &Path| validate_brief_document(path, Role::Verify, DispatchKind::Verify);
    for invalid in [&path, root.path()] {
        assert_eq!(
            validate(invalid).unwrap_err(),
            "brief must be an existing regular file"
        );
    }
    symlink(root.path().join("missing.md"), &path).unwrap();
    assert_eq!(
        validate(&path).unwrap_err(),
        "brief must be an existing regular file"
    );
    fs::remove_file(&path).unwrap();
    fs::write(&path, [0xff]).unwrap();
    assert_eq!(validate(&path).unwrap_err(), "brief must be valid UTF-8");
    for body in [
        "",
        "\u{feff}  \r\n\r\n",
        "\u{feff}\r\n> TASK · v1 · standard · 2026-05-12\r\n \r\n",
        "> TASK · v1 · standard · 2026-05-12\n\n# Heading\n",
        "# Heading\n",
    ] {
        fs::write(&path, body).unwrap();
        assert!(validate(&path).unwrap_err().contains("empty brief body"));
    }
    fs::write(&path, "# Check\n\nCompare both outputs.").unwrap();
    assert!(validate(&path).is_ok());
}

#[test]
fn initial_and_rework_briefs_require_both_elements() {
    use DispatchKind::{Initial, Rework};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("brief.md");
    for (kind, body, missing) in [
        (
            Initial,
            "A1: rerun the tests.",
            "missing scope/deliverables/whitelist",
        ),
        (Initial, "范围：配置文件。", "missing acceptance criteria"),
        (Rework, "R1: rerun the tests.", "missing rework gap/repro"),
        (
            Rework,
            "复现：执行测试。",
            "missing re-verification criteria",
        ),
    ] {
        fs::write(&path, body).unwrap();
        assert_eq!(
            validate_brief_document(&path, Role::L3, kind).unwrap_err(),
            missing
        );
    }
    fs::write(&path, "Compare both outputs.").unwrap();
    assert_eq!(
        validate_brief_document(&path, Role::L3, Initial).unwrap_err(),
        "missing scope/deliverables/whitelist; missing acceptance criteria",
    );
    for (kind, body) in [
        (
            Initial,
            "> TASK · v1 · 标准 · 2026-05-12\n\n交付物：配置文件。\n验收：运行测试。",
        ),
        (
            Initial,
            "# Brief\n\nEDITABLE file list.\nAcceptance CRITERIA.",
        ),
        (Rework, "差距：遗漏空值。\n继承之前的验收记录。"),
        (
            Rework,
            "> TASK · v2 · strict · 2026-05-12\n\nREPRODUCTION steps.\nREGRESSION checks.",
        ),
    ] {
        fs::write(&path, body).unwrap();
        assert!(
            validate_brief_document(&path, Role::L3, kind).is_ok(),
            "{body}"
        );
    }
}

#[test]
fn all_nine_errors_use_the_protocol_envelope() {
    use ErrorCode::*;
    for (code, expected) in [
        (ErrUnauthorized, "ERR_UNAUTHORIZED"),
        (ErrRoleForbidden, "ERR_ROLE_FORBIDDEN"),
        (ErrCycleDetected, "ERR_CYCLE_DETECTED"),
        (ErrMaxDepth, "ERR_MAX_DEPTH"),
        (ErrWorkspaceLocked, "ERR_WORKSPACE_LOCKED"),
        (ErrDirtyWorktree, "ERR_DIRTY_WORKTREE"),
        (ErrBriefVersionConflict, "ERR_BRIEF_VERSION_CONFLICT"),
        (ErrRetryLimit, "ERR_RETRY_LIMIT"),
        (ErrHumanGateRequired, "ERR_HUMAN_GATE_REQUIRED"),
    ] {
        assert_eq!(
            serde_json::to_value(GuardrailError::new(code, "explanation")).unwrap(),
            serde_json::json!({"ok": false, "error_code": expected, "message": "explanation"}),
        );
        assert_eq!(
            serde_json::from_value::<ErrorCode>(serde_json::json!(expected)).unwrap(),
            code
        );
    }
}

#[test]
fn all_tool_permissions_match_the_wire_contract() {
    use Tool::*;
    let tools = [
        AnulusDispatch,
        AnulusReply,
        AnulusRecordEvent,
        AnulusHandoff,
        AnulusReportOutcome,
        AnulusStatus,
        AnulusAckReceipt,
        AnulusOpenSession,
    ];
    for (role, expected) in [
        (
            Role::L1,
            [false, false, false, false, false, true, false, true],
        ),
        (
            Role::L2Interactive,
            [true, true, true, true, false, true, true, false],
        ),
        (
            Role::L2Handoff,
            [true, true, true, false, true, true, false, false],
        ),
        (
            Role::L3,
            [false, false, false, false, true, true, false, false],
        ),
        (
            Role::Verify,
            [false, false, false, false, true, true, false, false],
        ),
    ] {
        for (tool, allowed) in tools.into_iter().zip(expected) {
            if allowed {
                assert!(check_permission(role, tool).is_ok(), "{role} {tool:?}");
            } else {
                assert_eq!(
                    check_permission(role, tool).unwrap_err().error_code,
                    ErrorCode::ErrRoleForbidden,
                    "{role} {tool:?}"
                );
            }
        }
    }
}

#[test]
fn outcome_checks_every_role_status_and_reason_combination() {
    use OutcomeStatus::*;
    use ReasonCode as Reason;
    const FAILURES: &[Reason] = &[
        Reason::TechBug,
        Reason::SpecGap,
        Reason::WhitelistGap,
        Reason::EnvIssue,
        Reason::HumanGate,
        Reason::ExternalDep,
        Reason::ScopeConflict,
    ];
    let allowed: &[(Role, OutcomeStatus, &[Reason])] = &[
        (Role::L3, Delivered, &[Reason::Ok]),
        (
            Role::L3,
            GapBlocked,
            &[Reason::SpecGap, Reason::WhitelistGap],
        ),
        (Role::L3, ExternalBlocked, &[Reason::ExternalDep]),
        (Role::L3, Failed, FAILURES),
        (Role::Verify, Passed, &[Reason::Ok]),
        (
            Role::Verify,
            Rework,
            &[Reason::TechBug, Reason::SpecGap, Reason::EnvIssue],
        ),
        (Role::Verify, NeedsHuman, &[Reason::HumanGate]),
        (Role::Verify, Failed, FAILURES),
        (Role::L2Handoff, Delivered, &[Reason::Ok]),
        (Role::L2Handoff, Escalated, FAILURES),
        (Role::L2Handoff, Failed, FAILURES),
    ];
    for role in [
        Role::L1,
        Role::L2Interactive,
        Role::L2Handoff,
        Role::L3,
        Role::Verify,
    ] {
        for status in [
            Delivered,
            GapBlocked,
            ExternalBlocked,
            Passed,
            Rework,
            NeedsHuman,
            Escalated,
            Failed,
        ] {
            for reason in [None, Some(Reason::Ok)]
                .into_iter()
                .chain(FAILURES.iter().copied().map(Some))
            {
                let expected = allowed
                    .iter()
                    .any(|(allowed_role, allowed_status, reasons)| {
                        role == *allowed_role
                            && status == *allowed_status
                            && reason.is_some_and(|reason| reasons.contains(&reason))
                    });
                assert_eq!(
                    validate_outcome(role, status, reason).is_ok(),
                    expected,
                    "{role} {status:?} {reason:?}"
                );
            }
        }
    }
    assert_eq!(
        validate_outcome(Role::Verify, NeedsHuman, None)
            .unwrap_err()
            .error_code,
        ErrorCode::ErrHumanGateRequired
    );
}

#[test]
fn directory_locks_normalize_paths_and_enforce_verify_reads() {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    let nested = real.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let alias = root.path().join("alias");
    symlink(&real, &alias).unwrap();
    let relative = Path::new(".");
    let mut table = WorkspaceLockTable::default();
    assert_eq!(
        table
            .acquire(&real, "a", Role::L3, AccessMode::ReadOnly)
            .unwrap(),
        AccessMode::ReadOnly
    );
    assert_eq!(
        table
            .acquire(&alias, "b", Role::Verify, AccessMode::Write)
            .unwrap(),
        AccessMode::ReadOnly
    );
    let snapshot = table.snapshot();
    assert_eq!(
        snapshot
            .iter()
            .map(|lock| lock.job_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    let canonical = real.canonicalize().unwrap();
    assert!(
        snapshot
            .iter()
            .all(|lock| lock.path == canonical && lock.access_mode == AccessMode::ReadOnly)
    );
    assert_eq!(snapshot[1].role, Role::Verify);
    for path in [&real, &alias, &nested] {
        assert_eq!(
            table
                .acquire(path, "write", Role::L3, AccessMode::Write)
                .unwrap_err()
                .error_code,
            ErrorCode::ErrWorkspaceLocked
        );
    }
    assert!(table.release("does-not-exist").is_none());
    assert_eq!(table.release("a").unwrap().job_id, "a");
    assert!(
        table
            .acquire(&real, "write", Role::L3, AccessMode::Write)
            .is_err()
    );
    assert!(table.release("b").is_some());
    assert_eq!(
        table
            .acquire(&real, "write", Role::L3, AccessMode::Write)
            .unwrap(),
        AccessMode::Write
    );
    for mode in [AccessMode::ReadOnly, AccessMode::Write] {
        assert_eq!(
            table
                .acquire(&alias, "other", Role::L3, mode)
                .unwrap_err()
                .error_code,
            ErrorCode::ErrWorkspaceLocked
        );
    }
    assert!(
        table
            .acquire(relative, "relative", Role::L3, AccessMode::ReadOnly)
            .is_ok()
    );
    assert_eq!(table.snapshot()[0].path, relative.canonicalize().unwrap());
    assert!(
        table
            .acquire(
                relative.canonicalize().unwrap().as_path(),
                "absolute",
                Role::L3,
                AccessMode::ReadOnly
            )
            .is_ok()
    );
    assert!(
        table
            .acquire(&alias, "relative", Role::L3, AccessMode::ReadOnly)
            .is_err()
    );
}

#[test]
fn simultaneous_readers_share_one_directory_without_admitting_a_writer() {
    let root = tempfile::tempdir().unwrap();
    let table = Mutex::new(WorkspaceLockTable::default());
    let wait = Barrier::new(5);
    thread::scope(|threads| {
        for index in 0..4 {
            let table = &table;
            let wait = &wait;
            let path = root.path();
            threads.spawn(move || {
                let job = format!("reader-{index}");
                table
                    .lock()
                    .unwrap()
                    .acquire(path, &job, Role::L3, AccessMode::ReadOnly)
                    .unwrap();
                wait.wait();
                wait.wait();
                table.lock().unwrap().release(&job).unwrap();
            });
        }
        wait.wait();
        let (count, writer_blocked) = {
            let mut guard = table.lock().unwrap();
            (
                guard.snapshot().len(),
                guard
                    .acquire(root.path(), "writer", Role::L3, AccessMode::Write)
                    .is_err(),
            )
        };
        wait.wait();
        assert_eq!(count, 4);
        assert!(writer_blocked);
    });
    assert!(
        table
            .lock()
            .unwrap()
            .acquire(root.path(), "writer", Role::L3, AccessMode::Write)
            .is_ok()
    );
}

#[test]
fn validates_initial_rework_verification_and_batch_paths() {
    use DispatchKind::*;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let first = BriefVersion::FIRST;
    let second = first.next().unwrap();
    let initial = DispatchRecord {
        kind: Initial,
        version: first,
        batch_id: Some("batch-a"),
        report_path: Path::new("reports/first.md"),
    };
    let rework = DispatchRecord {
        kind: Rework,
        version: second,
        batch_id: Some("batch-b"),
        report_path: Path::new("reports/second.md"),
    };
    let verify = |kind, version, batch_id, report, history: &[DispatchRecord<'_>], pending| {
        validate_brief_version(
            DispatchRequest {
                kind,
                version,
                batch_id,
                report_path: Path::new(report),
            },
            history,
            pending,
            path,
        )
    };
    assert_eq!(
        verify(Initial, "v1", None, "first.md", &[], None).unwrap(),
        first
    );
    for bad in [
        "v0",
        "v01",
        "v+1",
        "v-1",
        "V1",
        "v2",
        "v18446744073709551616",
        "v",
        "v1 ",
    ] {
        let error = verify(Initial, bad, None, "first.md", &[], None).unwrap_err();
        assert_eq!(error.error_code, ErrorCode::ErrBriefVersionConflict);
        assert_eq!(error.next_brief_version, Some(first));
        assert!(error.message.contains("v1"));
    }
    assert_eq!(
        verify(Rework, "v1", None, "second.md", &[], None)
            .unwrap_err()
            .next_brief_version,
        Some(first)
    );
    assert_eq!(
        verify(Rework, "v2", None, "second.md", &[initial], None).unwrap(),
        second
    );
    for bad in ["v1", "v3"] {
        let error = verify(Rework, bad, None, "second.md", &[initial], None).unwrap_err();
        assert_eq!(error.error_code, ErrorCode::ErrBriefVersionConflict);
        assert_eq!(error.next_brief_version, Some(second));
    }
    assert!(
        verify(
            Initial,
            "v1",
            Some("batch-a"),
            "reports/parallel.md",
            &[initial],
            None
        )
        .is_ok()
    );
    assert!(
        verify(
            Initial,
            "v1",
            Some("batch-b"),
            "reports/parallel.md",
            &[initial],
            None
        )
        .is_err()
    );
    assert!(
        verify(
            Initial,
            "v1",
            Some("batch-a"),
            "./reports/first.md",
            &[initial],
            None
        )
        .is_err()
    );
    assert!(
        verify(
            Initial,
            "v1",
            Some("batch-a"),
            "reports/parallel.md",
            &[initial, rework],
            None
        )
        .is_err()
    );
    assert!(
        verify(
            Rework,
            "v2",
            Some("batch-b"),
            "reports/other.md",
            &[initial, rework],
            None
        )
        .is_ok()
    );
    assert!(
        verify(
            Rework,
            "v2",
            Some("batch-b"),
            "reports/second.md",
            &[initial, rework],
            None
        )
        .is_err()
    );
    assert!(
        verify(
            Rework,
            "v3",
            None,
            "reports/first.md",
            &[initial, rework],
            None
        )
        .is_err()
    );
    assert!(
        verify(
            Verify,
            "v2",
            None,
            "verify.md",
            &[initial, rework],
            Some(second)
        )
        .is_ok()
    );
    assert!(
        verify(
            Verify,
            "v1",
            None,
            "verify.md",
            &[initial, rework],
            Some(second)
        )
        .is_err()
    );
    assert!(verify(Verify, "v2", None, "verify.md", &[initial, rework], None).is_err());
    assert!(
        verify(
            Verify,
            "v2",
            None,
            "../verify.md",
            &[initial, rework],
            Some(second)
        )
        .is_err()
    );
    let accepted_verify = DispatchRecord {
        kind: Verify,
        version: second,
        batch_id: Some("batch-v"),
        report_path: Path::new("verify.md"),
    };
    assert!(
        verify(
            Verify,
            "v2",
            Some("batch-v"),
            "verify-alt.md",
            &[initial, rework, accepted_verify],
            Some(second)
        )
        .is_ok()
    );
    assert!(
        verify(
            Verify,
            "v2",
            None,
            "verify-alt.md",
            &[initial, rework, accepted_verify],
            Some(second)
        )
        .is_err()
    );
    assert!(
        verify(
            Verify,
            "v2",
            Some("batch-v"),
            "verify.md",
            &[initial, rework, accepted_verify],
            Some(second)
        )
        .is_err()
    );
}

#[test]
fn launch_chain_and_retry_boundaries_are_enforced() {
    assert!(validate_call_chain(Role::L2Interactive, &["a"], "b").is_ok());
    assert!(validate_call_chain(Role::L2Handoff, &["a", "b"], "c").is_ok());
    assert_eq!(
        validate_call_chain(Role::L2Handoff, &["a", "b"], "a")
            .unwrap_err()
            .error_code,
        ErrorCode::ErrCycleDetected
    );
    assert_eq!(
        validate_call_chain(Role::L2Handoff, &["a", "a"], "b")
            .unwrap_err()
            .error_code,
        ErrorCode::ErrCycleDetected
    );
    assert_eq!(
        validate_call_chain(Role::L2Handoff, &["a", "b", "c"], "d")
            .unwrap_err()
            .error_code,
        ErrorCode::ErrMaxDepth
    );
    for role in [Role::L3, Role::Verify] {
        assert_eq!(
            validate_call_chain(role, &["a"], "b")
                .unwrap_err()
                .error_code,
            ErrorCode::ErrMaxDepth
        );
    }
    for (role, limit) in [(Role::L2Interactive, 20), (Role::L2Handoff, 2)] {
        assert!(check_retry_limit(role, limit - 1, 20, 2).is_ok());
        for retries in [limit, limit + 1] {
            assert_eq!(
                check_retry_limit(role, retries, 20, 2)
                    .unwrap_err()
                    .error_code,
                ErrorCode::ErrRetryLimit
            );
        }
    }
    assert!(check_retry_limit(Role::L3, 0, 20, 2).is_err());
}

#[test]
fn brief_rejects_heading_skeleton_and_rework_keywords_inside_other_words() {
    use DispatchKind::{Initial, Rework};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("brief.md");
    for (kind, body) in [
        (Initial, "# Scope\n## A1\n### Deliverables"),
        (Initial, "Scope\n=====\nA1\n---"),
        (
            Initial,
            "Scope describes the checkout. Only sha1 is mentioned.",
        ),
        (
            Rework,
            "The prefix contains a directory listing. R1: Run tests.",
        ),
        (Rework, "Gap: the build fails. The dir1 path is affected."),
        (Rework, "An issue42 is mentioned. R1: Run tests."),
    ] {
        fs::write(&path, body).unwrap();
        assert!(
            validate_brief_document(&path, Role::L3, kind).is_err(),
            "{body}"
        );
    }
}
