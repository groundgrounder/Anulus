use super::{Metrics, StatsReport};
use std::fmt::Write as _;

const METRIC_COLUMNS: [&str; 22] = [
    "total_runs",
    "deliveries",
    "verify_passed",
    "verify_rework",
    "rework_rate",
    "tech_bug_rework_rate",
    "reason_codes",
    "failures",
    "env_issues",
    "mean_duration_sec",
    "median_duration_sec",
    "p90_duration_sec",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "reasoning_tokens",
    "actual_usd",
    "estimated_usd",
    "actual_cost_samples",
    "estimated_cost_samples",
    "cache_hit_rate",
];
const DETAILS_COLUMNS: [&str; 11] = [
    "workspace",
    "host",
    "task_id",
    "job_id",
    "timestamp",
    "event",
    "role",
    "engine",
    "model",
    "profile",
    "summary",
];

pub fn export_json(report: &StatsReport) -> Result<String, serde_json::Error> {
    let mut json = serde_json::to_string_pretty(report)?;
    json.push('\n');
    Ok(json)
}

pub fn export_csv(report: &StatsReport) -> Result<String, csv::Error> {
    let mut bytes = Vec::new();
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(&mut bytes);
    writer.write_record(
        ["view", "group", "family", "is_trial"]
            .into_iter()
            .chain(METRIC_COLUMNS)
            .chain(DETAILS_COLUMNS),
    )?;
    for row in metric_rows(report) {
        writer.write_record(
            [
                row.view.to_owned(),
                csv_safe_cell(row.group),
                csv_safe_cell(row.family),
                row.trial
                    .map_or("", |trial| if trial { "true" } else { "false" })
                    .to_owned(),
            ]
            .into_iter()
            .chain(metric_values(row.metrics).map(|value| csv_safe_cell(&value)))
            .chain(DETAILS_COLUMNS.map(|_| String::new())),
        )?;
    }
    for run in &report.runs {
        let event = serde_json::to_value(run.latest_event).expect("event kind is serializable");
        let event = event.as_str().expect("event kind serializes to a string");
        writer.write_record(
            [
                "run".to_owned(),
                csv_safe_cell(&run.event_id),
                csv_safe_cell(run.model_family.as_deref().unwrap_or("")),
                String::new(),
            ]
            .into_iter()
            .chain(METRIC_COLUMNS.map(|_| String::new()))
            .chain([
                csv_safe_cell(&run.workspace),
                csv_safe_cell(&run.host),
                csv_safe_cell(&run.task_id),
                csv_safe_cell(run.job_id.as_deref().unwrap_or("")),
                run.ts.to_rfc3339(),
                event.to_owned(),
                run.role.as_str().to_owned(),
                csv_safe_cell(run.engine.as_deref().unwrap_or("")),
                csv_safe_cell(run.model.as_deref().unwrap_or("")),
                csv_safe_cell(run.profile.as_deref().unwrap_or("")),
                csv_safe_cell(run.summary.as_deref().unwrap_or("")),
            ]),
        )?;
    }
    writer.flush()?;
    drop(writer);
    Ok(String::from_utf8(bytes).expect("CSV writes UTF-8 strings and ASCII separators"))
}

pub fn export_markdown(report: &StatsReport) -> String {
    let rows = metric_rows(report);
    let mut output = String::from("# 运行统计\n");
    for (view, title) in [
        ("overall", "总览"),
        ("by_model_family", "按模型家族"),
        ("by_model", "按真实模型"),
        ("by_engine", "按引擎"),
        ("by_profile", "按档位"),
        ("by_workspace", "按工作区"),
    ] {
        write!(output, "\n## {title}\n\n").expect("write to String");
        markdown_table(&mut output, rows.iter().filter(|row| row.view == view));
    }
    for family in &report.by_model_family {
        writeln!(
            output,
            "\n### {} 家族模型明细\n",
            markdown_text(&family.name)
        )
        .expect("write to String");
        markdown_table(
            &mut output,
            rows.iter()
                .filter(|row| row.view == "family_model" && row.family == family.name),
        );
    }
    if !report.l3_attributed_quality.is_empty() {
        output.push_str("\n## 按 L3 模型归因的验收质量\n\n| 家族 | 真实模型 | 通过 | 返工 | 技术返工 | 返工率 | 技术返工率 |\n| --- | --- | ---: | ---: | ---: | ---: | ---: |\n");
        for quality in &report.l3_attributed_quality {
            writeln!(
                output,
                "| {} | {} | {} | {} | {} | {:.1}% | {:.1}% |",
                markdown_text(&quality.model_family),
                markdown_text(quality.model.as_deref().unwrap_or("—")),
                quality.verify_passed,
                quality.verify_rework,
                quality.tech_bug,
                quality.rework_rate * 100.0,
                quality.tech_bug_rework_rate * 100.0,
            )
            .expect("write to String");
        }
    }
    output
}

fn markdown_table<'a>(output: &mut String, rows: impl IntoIterator<Item = &'a MetricRow<'a>>) {
    write!(
        output,
        "| 分组 | 试跑 | {} |\n|",
        METRIC_COLUMNS.join(" | ")
    )
    .expect("write to String");
    for _ in 0..METRIC_COLUMNS.len() + 2 {
        output.push_str(" --- |");
    }
    output.push('\n');
    for row in rows {
        let trial = if row.trial == Some(true) {
            "试跑中"
        } else {
            ""
        };
        let values = metric_values(row.metrics).map(|value| {
            if value.is_empty() {
                "—".into()
            } else {
                value
            }
        });
        writeln!(
            output,
            "| {} | {trial} | {} |",
            markdown_text(row.group),
            values.join(" | ")
        )
        .expect("write to String");
    }
}

fn markdown_text(value: &str) -> String {
    let mut escaped = String::new();
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\n' => escaped.push_str("<br>"),
            '\r' => {}
            '\\' | '|' | '*' | '_' | '`' | '[' | ']' | '#' => {
                escaped.push('\\');
                escaped.push(character);
            }
            _ => escaped.push(character),
        }
    }
    escaped
}

struct MetricRow<'a> {
    view: &'static str,
    group: &'a str,
    family: &'a str,
    trial: Option<bool>,
    metrics: &'a Metrics,
}

fn metric_rows(report: &StatsReport) -> Vec<MetricRow<'_>> {
    let mut rows = vec![MetricRow {
        view: "overall",
        group: "全部",
        family: "",
        trial: None,
        metrics: &report.overall,
    }];
    for family in &report.by_model_family {
        rows.push(MetricRow {
            view: "by_model_family",
            group: &family.name,
            family: &family.name,
            trial: None,
            metrics: &family.metrics,
        });
        rows.extend(family.models.iter().map(|model| MetricRow {
            view: "family_model",
            group: model.name.as_deref().unwrap_or("unknown"),
            family: &family.name,
            trial: Some(model.is_trial),
            metrics: &model.metrics,
        }));
    }
    rows.extend(report.by_model.iter().map(|model| MetricRow {
        view: "by_model",
        group: model.name.as_deref().unwrap_or("unknown"),
        family: "",
        trial: Some(model.is_trial),
        metrics: &model.metrics,
    }));
    for (view, groups) in [
        ("by_engine", &report.by_engine),
        ("by_profile", &report.by_profile),
        ("by_workspace", &report.by_workspace),
    ] {
        rows.extend(groups.iter().map(|group| MetricRow {
            view,
            group: group.name.as_deref().unwrap_or("unknown"),
            family: "",
            trial: None,
            metrics: &group.metrics,
        }));
    }
    rows
}

fn csv_safe_cell(value: &str) -> String {
    if matches!(
        value.as_bytes().first(),
        Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r')
    ) {
        let mut safe = String::with_capacity(value.len() + 1);
        safe.push('\'');
        safe.push_str(value);
        safe
    } else {
        value.to_owned()
    }
}

fn metric_values(metrics: &Metrics) -> [String; METRIC_COLUMNS.len()] {
    let reasons = metrics
        .reason_codes
        .iter()
        .map(|(code, count)| format!("{}={count}", code.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    let float = |value: Option<f64>| value.map_or_else(String::new, |number| number.to_string());
    [
        metrics.total_runs.to_string(),
        metrics.deliveries.to_string(),
        metrics.verify_passed.to_string(),
        metrics.verify_rework.to_string(),
        float(metrics.rework_rate),
        float(metrics.tech_bug_rework_rate),
        reasons,
        metrics.failures.to_string(),
        metrics.env_issues.to_string(),
        float(metrics.mean_duration_sec),
        float(metrics.median_duration_sec),
        metrics
            .p90_duration_sec
            .map_or_else(String::new, |number| number.to_string()),
        metrics.tokens.input.to_string(),
        metrics.tokens.output.to_string(),
        metrics.tokens.cache_read.to_string(),
        metrics.tokens.cache_write.to_string(),
        metrics.tokens.reasoning.to_string(),
        metrics.cost.actual_usd.to_string(),
        metrics.cost.estimated_usd.to_string(),
        metrics.cost.actual_samples.to_string(),
        metrics.cost.estimated_samples.to_string(),
        float(metrics.cache_hit_rate),
    ]
}
