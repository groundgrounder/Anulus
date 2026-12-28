//! Per-run statistics derived from the merged execution ledger.

mod export;

pub use export::{export_csv, export_json, export_markdown};

use crate::{
    Role,
    guardrails::BriefVersion,
    ledger::{EventKind, ReasonCode, ScopedEvent, Timestamp, Usage, event_order},
};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

/// Times filter the latest event of each run, inclusive at start and exclusive at end.
#[derive(Clone, Copy, Debug, Default)]
pub struct StatsFilter<'a> {
    pub workspace: Option<&'a str>,
    pub host: Option<&'a str>,
    pub start: Option<Timestamp>,
    pub end: Option<Timestamp>,
    pub engines: Option<&'a BTreeMap<String, crate::config::EngineConfig>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StatsReport {
    pub overall: Metrics,
    pub by_model_family: Vec<FamilyStats>,
    pub by_model: Vec<ModelStats>,
    pub by_engine: Vec<GroupStats>,
    pub by_profile: Vec<GroupStats>,
    pub by_workspace: Vec<GroupStats>,
    pub runs: Vec<Run>,
    pub l3_attributed_quality: Vec<AttributedQuality>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AttributedQuality {
    pub model_family: String,
    pub model: Option<String>,
    pub verify_passed: usize,
    pub verify_rework: usize,
    pub tech_bug: usize,
    pub rework_rate: f64,
    pub tech_bug_rework_rate: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FamilyStats {
    pub name: String,
    #[serde(flatten)]
    pub metrics: Metrics,
    pub models: Vec<ModelStats>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModelStats {
    pub name: Option<String>,
    #[serde(flatten)]
    pub metrics: Metrics,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupStats {
    pub name: Option<String>,
    #[serde(flatten)]
    pub metrics: Metrics,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Metrics {
    pub total_runs: usize,
    pub deliveries: usize,
    pub verify_passed: usize,
    pub verify_rework: usize,
    /// Reworks divided by decided verifications (passed including `needs_human` automated passes + rework).
    pub rework_rate: Option<f64>,
    /// Technical reworks divided by the same decided-verification denominator (including `needs_human`).
    pub tech_bug_rework_rate: Option<f64>,
    pub reason_codes: BTreeMap<ReasonCode, usize>,
    pub failures: usize,
    pub env_issues: usize,
    pub mean_duration_sec: Option<f64>,
    pub median_duration_sec: Option<f64>,
    pub p90_duration_sec: Option<u64>,
    pub tokens: TokenTotals,
    /// Cache reads divided by all input tokens from runs that reported cache reads.
    pub cache_hit_rate: Option<f64>,
    pub cost: CostTotals,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct TokenTotals {
    pub input: u128,
    pub output: u128,
    pub cache_read: u128,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_write: u128,
    pub reasoning: u128,
}

fn is_zero(value: &u128) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct CostTotals {
    pub actual_usd: f64,
    pub estimated_usd: f64,
    pub actual_samples: usize,
    pub estimated_samples: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Run {
    pub workspace: String,
    pub host: String,
    pub task_id: String,
    pub job_id: Option<String>,
    pub brief_version: Option<BriefVersion>,
    pub event_id: String,
    pub ts: Timestamp,
    pub latest_event: EventKind,
    pub role: Role,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub model_family: Option<String>,
    pub profile: Option<String>,
    pub duration_sec: Option<u64>,
    pub reason_code: Option<ReasonCode>,
    pub usage: Option<Usage>,
    pub summary: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum StatsError {
    #[error("statistics start must be earlier than end")]
    InvalidInterval,
    #[error("invalid cost on event {0}")]
    InvalidCost(String),
    #[error("total cost exceeds the supported numeric range")]
    CostOverflow,
}

pub fn aggregate(
    events: &[ScopedEvent],
    filter: StatsFilter<'_>,
) -> Result<StatsReport, StatsError> {
    if matches!((filter.start, filter.end), (Some(start), Some(end)) if start >= end) {
        return Err(StatsError::InvalidInterval);
    }

    let deduped = dedup_sorted_events(events, filter.workspace);
    let runs = collect_runs(&deduped, filter);
    let overall = summarize(runs.iter().collect())?;
    let by_model = models(&runs.iter().collect::<Vec<_>>())?;
    let by_engine = groups(&runs, |run| run.engine.as_deref())?;
    let by_profile = groups(&runs, |run| run.profile.as_deref())?;
    let by_workspace = groups(&runs, |run| Some(&run.workspace))?;
    let mut by_family = BTreeMap::<&str, Vec<&Run>>::new();
    for run in &runs {
        by_family
            .entry(
                run.model_family
                    .as_deref()
                    .unwrap_or(crate::routing::UNKNOWN_FAMILY),
            )
            .or_default()
            .push(run);
    }
    let by_model_family = by_family
        .into_iter()
        .map(|(name, family)| {
            Ok(FamilyStats {
                name: name.into(),
                models: models(&family)?,
                metrics: summarize(family)?,
            })
        })
        .collect::<Result<_, StatsError>>()?;
    let l3_attributed_quality = attributed_quality(&deduped, &runs, filter.engines);
    Ok(StatsReport {
        overall,
        by_model_family,
        by_model,
        by_engine,
        by_profile,
        by_workspace,
        runs,
        l3_attributed_quality,
    })
}

fn dedup_sorted_events<'a>(
    events: &'a [ScopedEvent],
    workspace: Option<&str>,
) -> Vec<&'a ScopedEvent> {
    let mut sorted: Vec<_> = events
        .iter()
        .filter(|row| workspace.is_none_or(|ws| row.workspace == ws))
        .collect();
    sorted.sort_by(|a, b| {
        event_order(&a.event, &b.event)
            .then_with(|| a.workspace.cmp(&b.workspace))
            .then_with(|| a.event.host.cmp(&b.event.host))
            .then_with(|| a.event.model.cmp(&b.event.model))
            .then_with(|| a.event.model_family.cmp(&b.event.model_family))
            .then_with(|| a.event.engine.cmp(&b.event.engine))
    });
    let mut seen = BTreeSet::new();
    sorted.retain(|row| seen.insert(row.event.event_id.as_str()));
    sorted
}

fn is_known_family(family: Option<&str>) -> bool {
    family.map(str::trim).is_some_and(|value| {
        !value.is_empty() && !value.eq_ignore_ascii_case(crate::routing::UNKNOWN_FAMILY)
    })
}

fn engine_default_family(
    engine: Option<&str>,
    engines: Option<&BTreeMap<String, crate::config::EngineConfig>>,
) -> Option<String> {
    let engine = engine?.trim();
    let default_family = engines?.get(engine)?.default_family.as_deref()?.trim();
    if default_family.is_empty()
        || default_family.eq_ignore_ascii_case(crate::routing::UNKNOWN_FAMILY)
    {
        return None;
    }
    Some(default_family.to_ascii_lowercase())
}

fn attributed_quality(
    events: &[&ScopedEvent],
    runs: &[Run],
    engines: Option<&BTreeMap<String, crate::config::EngineConfig>>,
) -> Vec<AttributedQuality> {
    let by_event: BTreeMap<_, _> = events
        .iter()
        .map(|row| (row.event.event_id.as_str(), &row.event))
        .collect();
    let mut deliveries = BTreeMap::new();
    for row in events {
        let event = &row.event;
        if event.role == Role::L3
            && event.event == EventKind::Delivered
            && let Some(job) = event.job_id.as_deref()
        {
            let current = deliveries
                .entry((row.workspace.as_str(), job))
                .or_insert(event);
            if event_order(current, event).is_lt() {
                *current = event;
            }
        }
    }
    let mut counts = BTreeMap::<_, (usize, usize, usize)>::new();
    for run in runs {
        let Some(event) = by_event.get(run.event_id.as_str()) else {
            continue;
        };
        if event.role != Role::Verify
            || !matches!(
                event.event,
                EventKind::VerifyPassed | EventKind::NeedsHuman | EventKind::VerifyRework
            )
        {
            continue;
        }
        let Some(parent) = event
            .parent_job_id
            .as_deref()
            .and_then(|id| deliveries.get(&(run.workspace.as_str(), id)))
            .filter(|parent| {
                parent.task_id == event.task_id && parent.brief_version == event.brief_version
            })
        else {
            continue;
        };
        let family = if is_known_family(parent.model_family.as_deref()) {
            Cow::Borrowed(parent.model_family.as_deref().unwrap())
        } else if let Some(default_family) =
            engine_default_family(parent.engine.as_deref(), engines)
        {
            Cow::Owned(default_family)
        } else {
            Cow::Borrowed(
                parent
                    .model_family
                    .as_deref()
                    .unwrap_or(crate::routing::UNKNOWN_FAMILY),
            )
        };
        let (passed, rework, bugs) = counts.entry((family, parent.model.as_deref())).or_default();
        if matches!(event.event, EventKind::VerifyPassed | EventKind::NeedsHuman) {
            *passed += 1;
        } else {
            *rework += 1;
            *bugs += usize::from(event.reason_code == Some(ReasonCode::TechBug));
        }
    }
    counts
        .into_iter()
        .map(|((family, model), (passed, rework, bugs))| {
            let decided = (passed + rework) as f64;
            AttributedQuality {
                model_family: family.into_owned(),
                model: model.map(str::to_owned),
                verify_passed: passed,
                verify_rework: rework,
                tech_bug: bugs,
                rework_rate: rework as f64 / decided,
                tech_bug_rework_rate: bugs as f64 / decided,
            }
        })
        .collect()
}

fn collect_runs(events: &[&ScopedEvent], filter: StatsFilter<'_>) -> Vec<Run> {
    let mut runs = BTreeMap::<(&str, Option<&str>, &str), Run>::new();
    for row in events {
        let event = &row.event;
        if !is_run_event(event.event) {
            continue;
        }
        // A missing job ID cannot be used to link separate events. Count
        // outcomes with missing IDs independently, and skip orphan starts.
        if event.job_id.is_none() && !is_outcome(event.event) {
            continue;
        }
        let key = (
            row.workspace.as_str(),
            event.job_id.as_deref(),
            if event.job_id.is_some() {
                ""
            } else {
                &event.event_id
            },
        );
        let run = runs.entry(key).or_insert_with(|| Run {
            workspace: row.workspace.clone(),
            host: String::new(),
            task_id: event.task_id.clone(),
            job_id: event.job_id.clone(),
            brief_version: None,
            event_id: String::new(),
            ts: event.ts,
            latest_event: event.event,
            role: event.role,
            engine: None,
            model: None,
            model_family: None,
            profile: None,
            duration_sec: None,
            reason_code: None,
            usage: None,
            summary: None,
        });
        run.host.clone_from(&event.host);
        run.event_id.clone_from(&event.event_id);
        run.ts = event.ts;
        run.latest_event = event.event;
        run.role = event.role;
        run.brief_version = event.brief_version.or(run.brief_version);
        if event.engine.is_some() {
            run.engine.clone_from(&event.engine);
        }
        if let Some(model) = &event.model {
            if run.model.as_ref() != Some(model) {
                run.model_family = None;
            }
            run.model = Some(model.clone());
        }
        if event.model_family.is_some() {
            run.model_family.clone_from(&event.model_family);
        }
        if event.profile.is_some() {
            run.profile.clone_from(&event.profile);
        }
        run.duration_sec = event.duration_sec.or(run.duration_sec);
        run.reason_code = if is_outcome(event.event) {
            event.reason_code
        } else {
            None
        };
        if event.usage.is_some() {
            run.usage.clone_from(&event.usage);
        }
        if event.summary.is_some() {
            run.summary.clone_from(&event.summary);
        }
    }
    let mut runs: Vec<_> = runs
        .into_values()
        .filter(|run| {
            filter.host.is_none_or(|host| run.host == host)
                && filter.start.is_none_or(|start| run.ts >= start)
                && filter.end.is_none_or(|end| run.ts < end)
        })
        .collect();
    for run in &mut runs {
        if !is_known_family(run.model_family.as_deref())
            && let Some(family) = engine_default_family(run.engine.as_deref(), filter.engines)
        {
            run.model_family = Some(family);
        }
    }
    runs.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.event_id.cmp(&b.event_id)));
    runs
}

fn is_run_event(event: EventKind) -> bool {
    !matches!(
        event,
        EventKind::HumanSignedOff | EventKind::LightDone | EventKind::ManualOverride
    )
}

fn is_outcome(event: EventKind) -> bool {
    is_run_event(event)
        && !matches!(
            event,
            EventKind::Dispatched
                | EventKind::Replied
                | EventKind::VerifyStarted
                | EventKind::HandoffStarted
        )
}

fn buckets<'a>(
    runs: impl IntoIterator<Item = &'a Run>,
    name: impl Fn(&'a Run) -> Option<&'a str>,
) -> BTreeMap<Option<&'a str>, Vec<&'a Run>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for run in runs {
        groups.entry(name(run)).or_default().push(run);
    }
    groups
}

fn models(runs: &[&Run]) -> Result<Vec<ModelStats>, StatsError> {
    buckets(runs.iter().copied(), |run| run.model.as_deref())
        .into_iter()
        .map(|(name, rows)| {
            let metrics = summarize(rows)?;
            Ok(ModelStats {
                name: name.map(str::to_owned),
                metrics,
            })
        })
        .collect()
}

fn groups(
    runs: &[Run],
    name: impl Fn(&Run) -> Option<&str>,
) -> Result<Vec<GroupStats>, StatsError> {
    buckets(runs, name)
        .into_iter()
        .map(|(name, rows)| {
            Ok(GroupStats {
                name: name.map(str::to_owned),
                metrics: summarize(rows)?,
            })
        })
        .collect()
}

fn summarize(runs: Vec<&Run>) -> Result<Metrics, StatsError> {
    let mut metrics = Metrics::default();
    let mut tech_reworks = 0;
    let mut durations = Vec::new();
    let mut reported_input = 0;
    for run in runs {
        if run.latest_event != EventKind::InteractiveTurn {
            metrics.total_runs += 1;
            match run.latest_event {
                EventKind::Delivered | EventKind::HandoffDelivered => metrics.deliveries += 1,
                EventKind::VerifyPassed | EventKind::NeedsHuman => metrics.verify_passed += 1,
                EventKind::VerifyRework => {
                    metrics.verify_rework += 1;
                    tech_reworks += usize::from(run.reason_code == Some(ReasonCode::TechBug));
                }
                EventKind::Failed
                | EventKind::ExternalBlocked
                | EventKind::Aborted
                | EventKind::HandoffEscalated => metrics.failures += 1,
                _ => {}
            }
            if let Some(reason) = run.reason_code {
                *metrics.reason_codes.entry(reason).or_default() += 1;
                metrics.env_issues += usize::from(reason == ReasonCode::EnvIssue);
            }
        }
        durations.extend(run.duration_sec);
        if let Some(usage) = &run.usage {
            let input = u128::from(usage.input_tokens.unwrap_or(0));
            let cache_write = u128::from(usage.cache_write_tokens.unwrap_or(0));
            metrics.tokens.input += input;
            metrics.tokens.output += u128::from(usage.output_tokens.unwrap_or(0));
            metrics.tokens.cache_write += cache_write;
            metrics.tokens.reasoning += u128::from(usage.reasoning_tokens.unwrap_or(0));
            if let Some(cache_read) = usage.cache_read_tokens.map(u128::from) {
                metrics.tokens.cache_read += cache_read;
                reported_input += input + cache_read + cache_write;
            }
            if let Some(cost) = usage.cost_usd {
                if !cost.is_finite() || cost < 0.0 {
                    return Err(StatsError::InvalidCost(run.event_id.clone()));
                }
                let (total, samples) = if usage.cost_estimated {
                    (
                        &mut metrics.cost.estimated_usd,
                        &mut metrics.cost.estimated_samples,
                    )
                } else {
                    (
                        &mut metrics.cost.actual_usd,
                        &mut metrics.cost.actual_samples,
                    )
                };
                *total += cost;
                *samples += 1;
                if !total.is_finite() {
                    return Err(StatsError::CostOverflow);
                }
            }
        }
    }
    if reported_input > 0 {
        metrics.cache_hit_rate = Some(metrics.tokens.cache_read as f64 / reported_input as f64);
    }
    let verifications = metrics.verify_passed + metrics.verify_rework;
    if verifications > 0 {
        metrics.rework_rate = Some(metrics.verify_rework as f64 / verifications as f64);
        metrics.tech_bug_rework_rate = Some(tech_reworks as f64 / verifications as f64);
    }
    if !durations.is_empty() {
        durations.sort_unstable();
        let count = durations.len();
        let sum: u128 = durations.iter().copied().map(u128::from).sum();
        metrics.mean_duration_sec = Some(sum as f64 / count as f64);
        metrics.median_duration_sec =
            Some((durations[(count - 1) / 2] as f64 + durations[count / 2] as f64) / 2.0);
        metrics.p90_duration_sec = Some(durations[count - count / 10 - 1]);
    }
    Ok(metrics)
}
