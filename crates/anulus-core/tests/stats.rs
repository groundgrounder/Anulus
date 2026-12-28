mod common;

use anulus_core::{
    EventKind, ReasonCode, Role, StatsFilter, StatsReport, Usage,
    ledger::{LedgerDirectory, ScopedEvent, Timestamp, append_event, read_workspace_ledgers},
    stats::{StatsError, aggregate, export_csv, export_json, export_markdown},
};
use common::event;
use std::{fs, path::Path};

const SUMMARY: &str = "Check, said \"ready\"\n第二行";

fn timestamp(value: &str) -> Timestamp {
    Timestamp::parse_from_rfc3339(value).unwrap()
}

fn fixture(root: &Path) -> Vec<ScopedEvent> {
    use EventKind::*;
    use ReasonCode as Reason;
    let app = root.join("app/runs");
    let docs = root.join("docs/runs");
    let mut started = event("e-00", "2026-05-12T09:59:58Z", Dispatched);
    started.job_id = Some("job-1".into());
    started.engine = Some("engine-a".into());
    started.profile = Some("general".into());
    started.brief_version = Some("v1".parse().unwrap());
    started.usage = Some(Usage {
        input_tokens: Some(8),
        cost_usd: Some(0.125),
        ..Usage::default()
    });
    append_event(&app.join("host-a.jsonl"), &started).unwrap();
    started.event_id = "e-00-reply".into();
    started.event = Replied;
    started.ts = timestamp("2026-05-12T09:59:59Z");
    started.brief_version = Some("v2".parse().unwrap());
    append_event(&app.join("host-a.jsonl"), &started).unwrap();
    for (index, kind, reason, model) in [
        (1, Delivered, Reason::Ok, "family-a-1"),
        (2, VerifyPassed, Reason::Ok, "family-a-1"),
        (3, VerifyRework, Reason::TechBug, "family-a-1"),
        (4, VerifyRework, Reason::SpecGap, "family-a-2"),
        (5, Failed, Reason::EnvIssue, "family-b-new"),
        (6, Delivered, Reason::Ok, "family-b-new"),
    ] {
        let mut row = event(
            &format!("e-{index:02}"),
            &format!("2026-05-12T10:00:0{index}Z"),
            kind,
        );
        let workspace = if index <= 4 { &app } else { &docs };
        row.job_id = Some(format!("job-{index}"));
        row.host = if index % 2 == 0 { "host-b" } else { "host-a" }.into();
        row.engine = (index != 1).then(|| if index <= 4 { "engine-a" } else { "engine-b" }.into());
        row.model = Some(model.into());
        row.model_family = Some(if index <= 4 { "family-a" } else { "family-b" }.into());
        row.profile =
            (index != 1).then(|| if index <= 4 { "verify_cross" } else { "cheap" }.into());
        row.duration_sec = Some(index * 10);
        row.reason_code = Some(reason);
        row.role = if matches!(kind, VerifyPassed | VerifyRework) {
            Role::Verify
        } else {
            Role::L3
        };
        row.usage = Some(Usage {
            input_tokens: Some(index * 10),
            output_tokens: Some(index * 2),
            cache_read_tokens: Some(index),
            cache_write_tokens: None,
            reasoning_tokens: Some(index * 3),
            cost_usd: match index {
                1 => Some(0.5),
                2 => Some(0.25),
                4 => Some(1.0),
                6 => Some(0.25),
                _ => None,
            },
            cost_estimated: matches!(index, 4 | 6),
        });
        if index == 2 {
            row.summary = Some(SUMMARY.into());
        }
        append_event(&workspace.join(format!("{}.jsonl", row.host)), &row).unwrap();
        if index == 2 {
            // A synchronized duplicate must not change counts or costs.
            append_event(&workspace.join("host-mirror.jsonl"), &row).unwrap();
        }
    }
    read_workspace_ledgers(&[
        LedgerDirectory {
            workspace: "docs",
            directory: &docs,
        },
        LedgerDirectory {
            workspace: "app",
            directory: &app,
        },
    ])
    .unwrap()
}

fn check_sums(report: &StatsReport) {
    assert_eq!(
        report
            .by_model_family
            .iter()
            .map(|row| row.metrics.total_runs)
            .sum::<usize>(),
        report.overall.total_runs
    );
    for groups in [&report.by_engine, &report.by_profile, &report.by_workspace] {
        assert_eq!(
            groups
                .iter()
                .map(|row| row.metrics.total_runs)
                .sum::<usize>(),
            report.overall.total_runs
        );
        assert_eq!(
            groups
                .iter()
                .map(|row| row.metrics.tokens.input)
                .sum::<u128>(),
            report.overall.tokens.input
        );
    }
    for family in &report.by_model_family {
        assert_eq!(
            family.metrics.total_runs,
            family
                .models
                .iter()
                .map(|row| row.metrics.total_runs)
                .sum::<usize>()
        );
        assert_eq!(
            family.metrics.deliveries,
            family
                .models
                .iter()
                .map(|row| row.metrics.deliveries)
                .sum::<usize>()
        );
        assert_eq!(
            family.metrics.verify_rework,
            family
                .models
                .iter()
                .map(|row| row.metrics.verify_rework)
                .sum::<usize>()
        );
        assert_eq!(
            family.metrics.tokens.input,
            family
                .models
                .iter()
                .map(|row| row.metrics.tokens.input)
                .sum::<u128>()
        );
        assert_eq!(
            family.metrics.cost.estimated_usd,
            family
                .models
                .iter()
                .map(|row| row.metrics.cost.estimated_usd)
                .sum::<f64>()
        );
    }
}

#[test]
fn interactive_turns_add_usage_without_changing_dispatch_metrics() {
    let temp = tempfile::tempdir().unwrap();
    let mut rows = fixture(temp.path());
    let baseline = aggregate(&rows, StatsFilter::default()).unwrap();
    for (index, role, cache) in [(7, Role::L1, 0), (8, Role::L2Interactive, 5)] {
        let mut turn = event(
            &format!("e-{index:02}"),
            &format!("2026-05-12T10:00:0{index}Z"),
            EventKind::InteractiveTurn,
        );
        turn.role = role;
        turn.task_id = "sess-fixture".into();
        turn.model = Some("family-b-new".into());
        turn.model_family = Some("family-b".into());
        turn.engine = Some("engine-b".into());
        turn.duration_sec = Some(100);
        turn.reason_code = Some(ReasonCode::EnvIssue);
        turn.usage = Some(Usage {
            input_tokens: Some(25),
            output_tokens: Some(8),
            cache_read_tokens: Some(cache),
            cache_write_tokens: Some(3),
            reasoning_tokens: Some(2),
            cost_usd: Some(0.125),
            cost_estimated: false,
        });
        rows.push(ScopedEvent {
            workspace: "docs".into(),
            event: turn,
        });
    }
    let report = aggregate(&rows, StatsFilter::default()).unwrap();
    let metrics = &report.overall;
    assert_eq!(report.runs.len(), baseline.runs.len() + 2);
    assert_eq!(report.l3_attributed_quality, baseline.l3_attributed_quality);
    assert_eq!(metrics.total_runs, baseline.overall.total_runs);
    assert_eq!(metrics.deliveries, baseline.overall.deliveries);
    assert_eq!(metrics.verify_passed, baseline.overall.verify_passed);
    assert_eq!(metrics.verify_rework, baseline.overall.verify_rework);
    assert_eq!(metrics.rework_rate, baseline.overall.rework_rate);
    assert_eq!(
        metrics.tech_bug_rework_rate,
        baseline.overall.tech_bug_rework_rate
    );
    assert_eq!(metrics.failures, baseline.overall.failures);
    assert_eq!(metrics.env_issues, baseline.overall.env_issues);
    assert_eq!(metrics.reason_codes, baseline.overall.reason_codes);
    assert_eq!(metrics.tokens.input, baseline.overall.tokens.input + 50);
    assert_eq!(metrics.tokens.output, baseline.overall.tokens.output + 16);
    assert_eq!(
        metrics.tokens.cache_read,
        baseline.overall.tokens.cache_read + 5
    );
    assert_eq!(
        metrics.tokens.cache_write,
        baseline.overall.tokens.cache_write + 6
    );
    assert_eq!(
        metrics.tokens.reasoning,
        baseline.overall.tokens.reasoning + 4
    );
    assert_eq!(metrics.cache_hit_rate, Some(26.0 / 292.0));
    assert_eq!(
        metrics.cost.actual_usd,
        baseline.overall.cost.actual_usd + 0.25
    );
    assert_eq!(
        metrics.cost.actual_samples,
        baseline.overall.cost.actual_samples + 2
    );
    assert_eq!(
        metrics.cost.estimated_usd,
        baseline.overall.cost.estimated_usd
    );
    assert_eq!(
        metrics.cost.estimated_samples,
        baseline.overall.cost.estimated_samples
    );
    assert_eq!(metrics.mean_duration_sec, Some(51.25));
    assert_eq!(metrics.median_duration_sec, Some(45.0));
    assert_eq!(metrics.p90_duration_sec, Some(100));
    let model = report
        .by_model
        .iter()
        .find(|row| row.name.as_deref() == Some("family-b-new"))
        .unwrap();
    assert_eq!(model.metrics.total_runs, 2);
    assert_eq!(model.metrics.tokens.input, 160);
    check_sums(&report);

    let json = export_json(&report).unwrap();
    let csv = export_csv(&report).unwrap();
    let markdown = export_markdown(&report);
    let exported: serde_json::Value = serde_json::from_str(&json).unwrap();
    let last = exported["runs"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "L2_INTERACTIVE");
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let role_column = reader
        .headers()
        .unwrap()
        .iter()
        .position(|name| name == "role")
        .unwrap();
    let last = reader.records().last().unwrap().unwrap();
    assert_eq!(&last[role_column], "L2_INTERACTIVE");
    rows.reverse();
    let reversed = aggregate(&rows, StatsFilter::default()).unwrap();
    assert_eq!(export_json(&reversed).unwrap(), json);
    assert_eq!(export_csv(&reversed).unwrap(), csv);
    assert_eq!(export_markdown(&reversed), markdown);
}

#[test]
fn calculates_quality_latency_tokens_cost_and_all_groupings() {
    let temp = tempfile::tempdir().unwrap();
    let rows = fixture(temp.path());
    let report = aggregate(&rows, StatsFilter::default()).unwrap();
    let overall = &report.overall;
    assert_eq!(overall.total_runs, 6);
    assert_eq!(overall.deliveries, 2);
    assert_eq!(overall.verify_passed, 1);
    assert_eq!(overall.verify_rework, 2);
    assert_eq!(overall.rework_rate, Some(2.0 / 3.0));
    assert_eq!(overall.tech_bug_rework_rate, Some(1.0 / 3.0));
    assert_eq!(overall.cache_hit_rate, Some(21.0 / 231.0));
    assert_eq!(report.runs[0].brief_version, Some("v2".parse().unwrap()));
    assert_eq!(overall.reason_codes[&ReasonCode::Ok], 3);
    assert_eq!(overall.reason_codes[&ReasonCode::TechBug], 1);
    assert_eq!(overall.reason_codes[&ReasonCode::SpecGap], 1);
    assert_eq!(overall.reason_codes[&ReasonCode::EnvIssue], 1);
    assert_eq!(overall.failures, 1);
    assert_eq!(overall.env_issues, 1);
    assert_eq!(overall.mean_duration_sec, Some(35.0));
    assert_eq!(overall.median_duration_sec, Some(35.0));
    assert_eq!(overall.p90_duration_sec, Some(60));
    assert_eq!(
        (
            overall.tokens.input,
            overall.tokens.output,
            overall.tokens.cache_read,
            overall.tokens.reasoning
        ),
        (210, 42, 21, 63)
    );
    assert_eq!(
        (overall.cost.actual_usd, overall.cost.estimated_usd),
        (0.75, 1.25)
    );
    assert_eq!(
        (overall.cost.actual_samples, overall.cost.estimated_samples),
        (2, 2)
    );
    assert_eq!(report.by_model_family[0].name, "family-a");
    assert_eq!(report.by_model_family[0].metrics.total_runs, 4);
    assert_eq!(report.by_model_family[0].models.len(), 2);
    assert_eq!(
        report
            .by_model
            .iter()
            .map(|model| model.name.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["family-a-1", "family-a-2", "family-b-new"]
    );
    assert_eq!(report.by_engine[1].name.as_deref(), Some("engine-b"));
    assert_eq!(report.by_engine[1].metrics.env_issues, 1);
    assert_eq!(report.by_engine[1].metrics.failures, 1);
    check_sums(&report);
}

#[test]
fn filters_whole_runs_and_has_defined_empty_results() {
    let temp = tempfile::tempdir().unwrap();
    let rows = fixture(temp.path());
    let filter = StatsFilter {
        workspace: Some("app"),
        host: Some("host-b"),
        start: Some(timestamp("2026-05-12T12:00:02+02:00")),
        end: Some(timestamp("2026-05-12T06:00:04-04:00")),
        engines: None,
    };
    let report = aggregate(&rows, filter).unwrap();
    assert_eq!(report.overall.total_runs, 1);
    assert_eq!(report.runs[0].job_id.as_deref(), Some("job-2"));
    let no_rows = aggregate(
        &rows,
        StatsFilter {
            workspace: Some("none"),
            ..filter
        },
    )
    .unwrap();
    assert_eq!(no_rows.overall.total_runs, 0);
    assert_eq!(no_rows.overall.rework_rate, None);
    assert_eq!(no_rows.overall.cache_hit_rate, None);
    assert_eq!(no_rows.overall.median_duration_sec, None);
    assert!(no_rows.by_model_family.is_empty());
    assert!(matches!(
        aggregate(
            &rows,
            StatsFilter {
                start: filter.end,
                end: filter.start,
                ..filter
            },
        ),
        Err(StatsError::InvalidInterval)
    ));
}

#[test]
fn exports_are_deterministic_and_csv_preserves_original_fields() {
    let temp = tempfile::tempdir().unwrap();
    let mut rows = fixture(temp.path());
    let report = aggregate(&rows, StatsFilter::default()).unwrap();
    let json = export_json(&report).unwrap();
    let csv = export_csv(&report).unwrap();
    let markdown = export_markdown(&report);
    rows.reverse();
    let reversed = aggregate(&rows, StatsFilter::default()).unwrap();
    assert_eq!(export_json(&reversed).unwrap(), json);
    assert_eq!(export_csv(&reversed).unwrap(), csv);
    assert_eq!(export_markdown(&reversed), markdown);
    let exported: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        exported["by_model_family"][0]["models"][1]["name"],
        "family-a-2"
    );
    assert_eq!(exported["runs"][1]["summary"], SUMMARY);
    assert_eq!(exported["runs"][0]["brief_version"], "v2");
    assert!(
        (exported["overall"]["cache_hit_rate"].as_f64().unwrap() - 21.0 / 231.0).abs()
            < f64::EPSILON
    );
    assert!(csv.contains("\"Check, said \"\"ready\"\"\n第二行\"\r\n"));
    assert!(csv.ends_with("\r\n"));
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader.headers().unwrap().clone();
    let cache_hit_rate = headers
        .iter()
        .position(|column| column == "cache_hit_rate")
        .unwrap();
    let records = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(
        records[0][cache_hit_rate].parse::<f64>().unwrap(),
        21.0 / 231.0
    );
    assert!(records.iter().all(|record| record.len() == headers.len()));
    let summary = headers
        .iter()
        .position(|column| column == "summary")
        .unwrap();
    let output = records
        .iter()
        .find(|record| record.get(1) == Some("e-02"))
        .unwrap();
    assert_eq!(output.get(summary), Some(SUMMARY));
    assert_eq!(
        output.get(headers.iter().position(|column| column == "host").unwrap()),
        Some("host-b")
    );
    assert!(markdown.contains("### family-a 家族模型明细"));
    assert!(!markdown.contains("试跑"));
    assert!(!json.contains("is_trial"));
    assert!(!headers.iter().any(|column| column == "is_trial"));
    assert_eq!(
        headers.iter().take(3).collect::<Vec<_>>(),
        ["view", "group", "family"]
    );
    assert!(markdown.contains("## 按引擎"));
    assert!(markdown.contains("| cache_hit_rate |"));
    if let Some(directory) = std::env::var_os("ANULUS_TEST_EXPORT_DIR") {
        let directory = Path::new(&directory);
        fs::write(directory.join("stats.json"), json).unwrap();
        fs::write(directory.join("stats.csv"), csv).unwrap();
        fs::write(directory.join("stats.md"), markdown).unwrap();
    }
}

#[test]
fn imported_shard_is_read_in_place_and_cache_rate_uses_only_reported_inputs() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("runs");
    let realtime = directory.join("host-a.jsonl");
    let imported = directory.join("imported-history.jsonl");
    let mut row = event("cached", "2026-05-12T10:00:00Z", EventKind::Delivered);
    row.host = "host-a".into();
    row.usage = Some(Usage {
        input_tokens: Some(15),
        cache_read_tokens: Some(80),
        cache_write_tokens: Some(5),
        ..Usage::default()
    });
    append_event(&realtime, &row).unwrap();
    let imported_row = serde_json::to_string(&row).unwrap();
    row.event_id = "zero-cache".into();
    row.ts = timestamp("2026-05-12T10:00:01Z");
    row.usage = Some(Usage {
        input_tokens: Some(100),
        cache_read_tokens: Some(0),
        ..Usage::default()
    });
    append_event(&realtime, &row).unwrap();
    row.event_id = "imported".into();
    row.host = "archive".into();
    row.ts = timestamp("2026-05-12T10:00:02Z");
    row.usage = Some(Usage {
        input_tokens: Some(10_000),
        ..Usage::default()
    });
    let archive_row = serde_json::to_string(&row).unwrap();
    let original = format!("{imported_row}\n{archive_row}\n");
    fs::write(&imported, &original).unwrap();
    let mut permissions = fs::metadata(&imported).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&imported, permissions).unwrap();

    let rows = read_workspace_ledgers(&[LedgerDirectory {
        workspace: "app",
        directory: &directory,
    }])
    .unwrap();
    let filter = StatsFilter {
        start: Some(timestamp("2026-05-12T10:00:00Z")),
        end: Some(timestamp("2026-05-12T10:00:03Z")),
        ..StatsFilter::default()
    };
    let metrics = |filter| aggregate(&rows, filter).unwrap().overall;
    let all = metrics(filter);
    assert_eq!(all.total_runs, 3);
    assert_eq!(all.tokens.input, 10_115);
    assert_eq!(all.cache_hit_rate, Some(0.4));
    let zero = metrics(StatsFilter {
        host: Some("host-a"),
        start: Some(timestamp("2026-05-12T10:00:01Z")),
        end: Some(timestamp("2026-05-12T10:00:02Z")),
        ..filter
    });
    assert_eq!(zero.total_runs, 1);
    assert_eq!(zero.cache_hit_rate, Some(0.0));
    let archive = metrics(StatsFilter {
        host: Some("archive"),
        ..filter
    });
    assert_eq!(archive.total_runs, 1);
    assert_eq!(archive.cache_hit_rate, None);
    assert_eq!(fs::read_to_string(&imported).unwrap(), original);

    row.usage = Some(Usage {
        cache_read_tokens: Some(0),
        ..Usage::default()
    });
    assert_eq!(
        aggregate(
            &[ScopedEvent {
                workspace: "app".into(),
                event: row
            }],
            filter,
        )
        .unwrap()
        .overall
        .cache_hit_rate,
        None
    );
}

#[test]
fn groups_missing_identity_and_uses_nearest_rank_p90() {
    let rows: Vec<_> = (1..=10)
        .map(|duration| {
            let mut entry = event(
                &format!("e-{duration:02}"),
                "2026-05-12T10:00:00Z",
                EventKind::Delivered,
            );
            entry.duration_sec = Some(duration);
            ScopedEvent {
                workspace: "app".into(),
                event: entry,
            }
        })
        .collect();
    let report = aggregate(&rows, StatsFilter::default()).unwrap();
    assert_eq!(report.overall.p90_duration_sec, Some(9));
    assert_eq!(report.overall.median_duration_sec, Some(5.5));
    assert_eq!(report.by_model_family[0].name, "unknown");
    assert_eq!(report.by_model[0].name, None);
}

#[test]
fn counts_needs_human_as_passed_in_overall_and_attributed_quality() {
    use EventKind::*;
    use ReasonCode as Reason;

    let mut delivery = event("l3-delivery", "2026-05-12T10:00:00Z", Delivered);
    delivery.job_id = Some("l3-job".into());
    delivery.role = Role::L3;
    delivery.reason_code = Some(Reason::Ok);
    delivery.model = Some("family-a-1".into());
    delivery.model_family = Some("family-a".into());
    delivery.brief_version = Some("v1".parse().unwrap());
    let mut rows = vec![ScopedEvent {
        workspace: "app".into(),
        event: delivery,
    }];

    let verdicts = (0..6)
        .map(|_| (VerifyPassed, Reason::Ok))
        .chain((0..5).map(|_| (NeedsHuman, Reason::HumanGate)))
        .chain((0..5).map(|_| (VerifyRework, Reason::TechBug)))
        .chain((0..4).map(|_| (VerifyRework, Reason::SpecGap)));
    for (index, (kind, reason)) in verdicts.enumerate() {
        let mut row = event(
            &format!("v-{index:02}"),
            &format!("2026-05-12T10:00:{:02}Z", index + 1),
            kind,
        );
        row.job_id = Some(format!("verify-{index:02}"));
        row.parent_job_id = Some("l3-job".into());
        row.role = Role::Verify;
        row.reason_code = Some(reason);
        row.model = Some("family-b-1".into());
        row.model_family = Some("family-b".into());
        row.brief_version = Some("v1".parse().unwrap());
        rows.push(ScopedEvent {
            workspace: "app".into(),
            event: row,
        });
    }

    let report = aggregate(&rows, StatsFilter::default()).unwrap();
    let overall = &report.overall;
    assert_eq!(overall.total_runs, 21);
    assert_eq!(overall.deliveries, 1);
    assert_eq!(overall.verify_passed, 11);
    assert_eq!(overall.verify_rework, 9);
    assert!((overall.rework_rate.unwrap() - 0.45).abs() < 1e-12);
    assert!((overall.tech_bug_rework_rate.unwrap() - 0.25).abs() < 1e-12);
    assert_eq!(overall.reason_codes[&Reason::HumanGate], 5);
    assert_eq!(overall.reason_codes[&Reason::Ok], 7);
    assert_eq!(overall.reason_codes[&Reason::TechBug], 5);
    assert_eq!(overall.reason_codes[&Reason::SpecGap], 4);

    assert_eq!(report.l3_attributed_quality.len(), 1);
    let quality = &report.l3_attributed_quality[0];
    assert_eq!(quality.model_family, "family-a");
    assert_eq!(quality.model.as_deref(), Some("family-a-1"));
    assert_eq!(quality.verify_passed, 11);
    assert_eq!(quality.verify_rework, 9);
    assert_eq!(quality.tech_bug, 5);
    assert!((quality.rework_rate - 0.45).abs() < 1e-12);
    assert!((quality.tech_bug_rework_rate - 0.25).abs() < 1e-12);

    let json = export_json(&report).unwrap();
    let csv = export_csv(&report).unwrap();
    let markdown = export_markdown(&report);
    rows.reverse();
    let reversed = aggregate(&rows, StatsFilter::default()).unwrap();
    assert_eq!(export_json(&reversed).unwrap(), json);
    assert_eq!(export_csv(&reversed).unwrap(), csv);
    assert_eq!(export_markdown(&reversed), markdown);
    let exported: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(exported["overall"]["verify_passed"], 11);
    assert_eq!(exported["l3_attributed_quality"][0]["verify_passed"], 11);
    assert!(markdown.contains("human_gate=5"));
    assert!(markdown.contains("| family-a | family-a-1 | 11 | 9 | 5 | 45.0% | 25.0% |"));

    let mut only_human_gate = event("only-hg", "2026-05-12T11:00:00Z", NeedsHuman);
    only_human_gate.job_id = Some("verify-only-hg".into());
    only_human_gate.role = Role::Verify;
    only_human_gate.reason_code = Some(Reason::HumanGate);
    let single = aggregate(
        &[ScopedEvent {
            workspace: "app".into(),
            event: only_human_gate,
        }],
        StatsFilter::default(),
    )
    .unwrap();
    assert_eq!(single.overall.verify_passed, 1);
    assert_eq!(single.overall.verify_rework, 0);
    assert_eq!(single.overall.rework_rate, Some(0.0));
    assert_eq!(single.overall.tech_bug_rework_rate, Some(0.0));
    assert_eq!(single.overall.reason_codes[&Reason::HumanGate], 1);
}

#[test]
fn exports_include_cache_write_tokens_neutralize_csv_formulas_and_dedup_attributed_quality() {
    use EventKind::*;
    use ReasonCode as Reason;

    // 1. Duplicate event_ids in conflicting order must yield identical attributed quality regardless of order.
    let mut d1 = event("dup-delivery", "2026-05-12T10:00:00Z", Delivered);
    d1.job_id = Some("l3-dup".into());
    d1.host = "host-a".into();
    d1.role = Role::L3;
    d1.reason_code = Some(Reason::Ok);
    d1.model = Some("=SUM(1,2)".into());
    d1.model_family = Some("+family".into());
    d1.brief_version = Some("v1".parse().unwrap());
    d1.usage = Some(Usage {
        input_tokens: Some(100),
        output_tokens: Some(20),
        cache_read_tokens: Some(30),
        cache_write_tokens: Some(45),
        reasoning_tokens: Some(10),
        ..Usage::default()
    });
    d1.summary = Some("=cmd|' /C calc'!A0".into());

    // Conflicting duplicate of `dup-delivery` from another host with a different model.
    let mut d1_dup = d1.clone();
    d1_dup.host = "host-z".into();
    d1_dup.model = Some("other-model".into());
    d1_dup.model_family = Some("other-family".into());

    let mut v1 = event("v-pass", "2026-05-12T10:00:05Z", VerifyPassed);
    v1.job_id = Some("verify-1".into());
    v1.parent_job_id = Some("l3-dup".into());
    v1.role = Role::Verify;
    v1.reason_code = Some(Reason::Ok);
    v1.brief_version = Some("v1".parse().unwrap());
    v1.usage = Some(Usage {
        input_tokens: Some(50),
        cache_write_tokens: Some(15),
        ..Usage::default()
    });

    // Additional runs testing all 6 CSV formula prefix bytes: =, +, -, @, \t, \r
    let mut formula_rows = Vec::new();
    for (idx, summary) in [
        "=HYPERLINK(\"http://evil\")",
        "+1+1",
        "-2+3",
        "@SUM(A1:A2)",
        "\tleading-tab",
        "\rleading-cr",
    ]
    .into_iter()
    .enumerate()
    {
        let mut row = event(
            &format!("f-{idx}"),
            &format!("2026-05-12T10:01:0{idx}Z"),
            Delivered,
        );
        row.job_id = Some(format!("job-f-{idx}"));
        row.task_id = format!("-TASK-{idx}");
        row.summary = Some(summary.into());
        formula_rows.push(ScopedEvent {
            workspace: "app".into(),
            event: row,
        });
    }

    let mut rows = vec![
        ScopedEvent {
            workspace: "app".into(),
            event: d1,
        },
        ScopedEvent {
            workspace: "app".into(),
            event: d1_dup,
        },
        ScopedEvent {
            workspace: "app".into(),
            event: v1,
        },
    ];
    rows.extend(formula_rows);

    let forward = aggregate(&rows, StatsFilter::default()).unwrap();
    rows.reverse();
    let reversed = aggregate(&rows, StatsFilter::default()).unwrap();
    assert_eq!(
        forward.l3_attributed_quality, reversed.l3_attributed_quality,
        "attributed_quality must be order-independent on duplicate event_ids"
    );
    assert_eq!(forward.l3_attributed_quality.len(), 1);
    assert_eq!(forward.l3_attributed_quality[0].model_family, "+family");
    assert_eq!(
        forward.l3_attributed_quality[0].model.as_deref(),
        Some("=SUM(1,2)")
    );
    assert_eq!(forward.overall.tokens.cache_write, 60);

    // 2. Both CSV and Markdown exports include `cache_write_tokens` with value 60.
    let csv = export_csv(&forward).unwrap();
    let markdown = export_markdown(&forward);
    assert!(markdown.contains("| cache_write_tokens |"));
    assert!(markdown.contains("| 150 | 20 | 30 | 60 | 10 |"));

    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader.headers().unwrap().clone();
    let cw_col = headers
        .iter()
        .position(|col| col == "cache_write_tokens")
        .expect("CSV missing cache_write_tokens column");
    let group_col = headers.iter().position(|col| col == "group").unwrap();
    let task_col = headers.iter().position(|col| col == "task_id").unwrap();
    let summary_col = headers.iter().position(|col| col == "summary").unwrap();
    let records = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(&records[0][cw_col], "60");

    // 3. Every CSV formula leading char (=, +, -, @, \t, \r) is neutralized with leading `'`.
    let by_model_row = records
        .iter()
        .find(|r| &r[0] == "by_model" && r[group_col].contains("SUM"))
        .expect("by_model row present");
    assert_eq!(&by_model_row[group_col], "'=SUM(1,2)");

    for (idx, expected_summary) in [
        "'=HYPERLINK(\"http://evil\")",
        "'+1+1",
        "'-2+3",
        "'@SUM(A1:A2)",
        "'\tleading-tab",
        "'\rleading-cr",
    ]
    .into_iter()
    .enumerate()
    {
        let run_row = records
            .iter()
            .find(|r| &r[0] == "run" && r[1] == format!("f-{idx}"))
            .unwrap();
        assert_eq!(&run_row[task_col], &format!("'-TASK-{idx}"));
        assert_eq!(&run_row[summary_col], expected_summary);
    }
}

#[test]
fn missing_family_falls_back_to_engine_default_family_in_runs_groups_and_quality() {
    use anulus_core::config::EngineConfig;
    use std::collections::BTreeMap;

    let engine = |default_family: Option<&str>| EngineConfig {
        program: "bin".into(),
        adapter: None,
        home_mode: None,
        read_only_args: Vec::new(),
        enforce_landlock: None,
        model_arg: None,
        default_family: default_family.map(str::to_owned),
        protocol: None,
        protocol_args: Vec::new(),
        protocol_read_only_args: Vec::new(),
        protocol_model_arg: None,
        protocol_env: BTreeMap::new(),
        protocol_env_unset: Vec::new(),
        protocol_permission_mode: None,
        codex_sandbox: None,
        codex_approval_policy: None,
    };
    let engines = BTreeMap::from([
        ("agy".into(), engine(Some("Gemini"))),
        ("codex".into(), engine(Some("OpenAI"))),
        ("blank".into(), engine(Some("  "))),
        ("unk".into(), engine(Some("unknown"))),
    ]);

    let mut start_only = event("e-start", "2026-05-12T10:00:00Z", EventKind::Dispatched);
    start_only.job_id = Some("job-start".into());
    start_only.engine = Some("agy".into());

    let mut early_fail = event("e-fail", "2026-05-12T10:00:01Z", EventKind::Failed);
    early_fail.job_id = Some("job-fail".into());
    early_fail.engine = Some("codex".into());
    early_fail.model_family = Some("unknown".into());

    let mut delivery = event("e-del", "2026-05-12T10:00:02Z", EventKind::Delivered);
    delivery.job_id = Some("job-del".into());
    delivery.role = Role::L3;
    delivery.engine = Some("agy".into());
    delivery.model_family = Some("".into());
    delivery.brief_version = Some("v1".parse().unwrap());

    let mut verify = event("e-ver", "2026-05-12T10:00:03Z", EventKind::VerifyPassed);
    verify.job_id = Some("job-ver".into());
    verify.parent_job_id = Some("job-del".into());
    verify.role = Role::Verify;
    verify.engine = Some("blank".into());
    verify.brief_version = Some("v1".parse().unwrap());

    let mut explicit = event("e-exp", "2026-05-12T10:00:04Z", EventKind::Delivered);
    explicit.job_id = Some("job-exp".into());
    explicit.engine = Some("agy".into());
    explicit.model_family = Some("claude".into());

    let mut unk_engine = event("e-unk", "2026-05-12T10:00:05Z", EventKind::Failed);
    unk_engine.job_id = Some("job-unk".into());
    unk_engine.engine = Some("unk".into());

    let rows: Vec<_> = [
        start_only, early_fail, delivery, verify, explicit, unk_engine,
    ]
    .into_iter()
    .map(|ev| ScopedEvent {
        workspace: "app".into(),
        event: ev,
    })
    .collect();

    let report = aggregate(
        &rows,
        StatsFilter {
            engines: Some(&engines),
            ..StatsFilter::default()
        },
    )
    .unwrap();

    let fam_by_job = |job: &str| {
        report
            .runs
            .iter()
            .find(|r| r.job_id.as_deref() == Some(job))
            .unwrap()
            .model_family
            .as_deref()
    };
    assert_eq!(fam_by_job("job-start"), Some("gemini"));
    assert_eq!(fam_by_job("job-fail"), Some("openai"));
    assert_eq!(fam_by_job("job-del"), Some("gemini"));
    assert_eq!(fam_by_job("job-ver"), None);
    assert_eq!(fam_by_job("job-exp"), Some("claude"));
    assert_eq!(fam_by_job("job-unk"), None);

    let fam_counts: BTreeMap<_, _> = report
        .by_model_family
        .iter()
        .map(|f| (f.name.as_str(), f.metrics.total_runs))
        .collect();
    assert_eq!(fam_counts["gemini"], 2);
    assert_eq!(fam_counts["openai"], 1);
    assert_eq!(fam_counts["claude"], 1);
    assert_eq!(fam_counts["unknown"], 2);

    assert_eq!(report.l3_attributed_quality.len(), 1);
    assert_eq!(report.l3_attributed_quality[0].model_family, "gemini");
    assert_eq!(report.l3_attributed_quality[0].verify_passed, 1);

    let json = export_json(&report).unwrap();
    let csv = export_csv(&report).unwrap();
    let md = export_markdown(&report);
    assert!(!json.contains("is_trial"));
    assert!(!md.contains("试跑"));
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader.headers().unwrap().clone();
    assert_eq!(
        headers.iter().take(3).collect::<Vec<_>>(),
        ["view", "group", "family"]
    );
    assert!(!headers.iter().any(|col| col == "is_trial"));
    for rec in reader.records() {
        assert_eq!(rec.unwrap().len(), headers.len());
    }
}
