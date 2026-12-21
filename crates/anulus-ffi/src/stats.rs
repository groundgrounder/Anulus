use crate::{AnulusFfiError, LedgerUsageInfo, RoleInfo, settings::mapped_enum};
use anulus_core::{
    EventKind, ReasonCode, StatsFilter,
    ledger::Timestamp,
    orchestrator::RuntimeOutputFilter,
    stats::{
        AttributedQuality, CostTotals, FamilyStats, GroupStats, Metrics, ModelStats, Run,
        StatsReport, TokenTotals,
    },
};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct StatsFilterInput {
    pub workspace: Option<String>,
    pub host_filter: Option<String>,
    pub start_rfc3339: Option<String>,
    pub end_rfc3339: Option<String>,
}

impl StatsFilterInput {
    pub(crate) fn as_filter(&self) -> Result<StatsFilter<'_>, AnulusFfiError> {
        fn timestamp(
            value: Option<&str>,
            error: &str,
        ) -> Result<Option<Timestamp>, AnulusFfiError> {
            value
                .filter(|value| !value.trim().is_empty())
                .map(|value| {
                    Timestamp::parse_from_rfc3339(value).map_err(|_| AnulusFfiError::invalid(error))
                })
                .transpose()
        }
        let start = timestamp(self.start_rfc3339.as_deref(), "invalid statistics start")?;
        let end = timestamp(self.end_rfc3339.as_deref(), "invalid statistics end")?;
        if matches!((start, end), (Some(start), Some(end)) if start >= end) {
            return Err(AnulusFfiError::invalid(
                "statistics start must be earlier than end",
            ));
        }
        Ok(StatsFilter {
            workspace: self.workspace.as_deref(),
            host: self.host_filter.as_deref(),
            start,
            end,
        })
    }
}

mapped_enum!(
    EventKindInfo,
    EventKind,
    Dispatched,
    Replied,
    Aborted,
    Delivered,
    GapBlocked,
    ExternalBlocked,
    VerifyStarted,
    VerifyPassed,
    VerifyRework,
    NeedsHuman,
    HumanSignedOff,
    LightDone,
    ManualOverride,
    HandoffStarted,
    HandoffDelivered,
    HandoffEscalated,
    Failed,
    InteractiveTurn
);
mapped_enum!(
    ReasonCodeInfo,
    ReasonCode,
    Ok,
    TechBug,
    SpecGap,
    WhitelistGap,
    EnvIssue,
    HumanGate,
    ExternalDep,
    ScopeConflict
);

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsReportInfo {
    pub overall: StatsMetricsInfo,
    pub by_model_family: Vec<StatsFamilyStatsInfo>,
    pub by_model: Vec<StatsModelStatsInfo>,
    pub by_engine: Vec<StatsGroupStatsInfo>,
    pub by_profile: Vec<StatsGroupStatsInfo>,
    pub by_workspace: Vec<StatsGroupStatsInfo>,
    pub runs: Vec<StatsRunInfo>,
    pub l3_attributed_quality: Vec<StatsAttributedQualityInfo>,
}

impl From<StatsReport> for StatsReportInfo {
    fn from(value: StatsReport) -> Self {
        Self {
            overall: value.overall.into(),
            by_model_family: value.by_model_family.into_iter().map(Into::into).collect(),
            by_model: value.by_model.into_iter().map(Into::into).collect(),
            by_engine: value.by_engine.into_iter().map(Into::into).collect(),
            by_profile: value.by_profile.into_iter().map(Into::into).collect(),
            by_workspace: value.by_workspace.into_iter().map(Into::into).collect(),
            runs: value.runs.into_iter().map(Into::into).collect(),
            l3_attributed_quality: value
                .l3_attributed_quality
                .into_iter()
                .map(Into::into)
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsAttributedQualityInfo {
    pub model_family: String,
    pub model: Option<String>,
    pub verify_passed: u64,
    pub verify_rework: u64,
    pub tech_bug: u64,
    pub rework_rate: f64,
    pub tech_bug_rework_rate: f64,
}

impl From<AttributedQuality> for StatsAttributedQualityInfo {
    fn from(value: AttributedQuality) -> Self {
        Self {
            model_family: value.model_family,
            model: value.model,
            verify_passed: value.verify_passed as u64,
            verify_rework: value.verify_rework as u64,
            tech_bug: value.tech_bug as u64,
            rework_rate: value.rework_rate,
            tech_bug_rework_rate: value.tech_bug_rework_rate,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsFamilyStatsInfo {
    pub name: String,
    pub metrics: StatsMetricsInfo,
    pub models: Vec<StatsModelStatsInfo>,
}

impl From<FamilyStats> for StatsFamilyStatsInfo {
    fn from(value: FamilyStats) -> Self {
        Self {
            name: value.name,
            metrics: value.metrics.into(),
            models: value.models.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsModelStatsInfo {
    pub name: Option<String>,
    pub is_trial: bool,
    pub metrics: StatsMetricsInfo,
}

impl From<ModelStats> for StatsModelStatsInfo {
    fn from(value: ModelStats) -> Self {
        Self {
            name: value.name,
            is_trial: value.is_trial,
            metrics: value.metrics.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsGroupStatsInfo {
    pub name: Option<String>,
    pub metrics: StatsMetricsInfo,
}

impl From<GroupStats> for StatsGroupStatsInfo {
    fn from(value: GroupStats) -> Self {
        Self {
            name: value.name,
            metrics: value.metrics.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsMetricsInfo {
    pub total_runs: u64,
    pub deliveries: u64,
    pub verify_passed: u64,
    pub verify_rework: u64,
    pub rework_rate: Option<f64>,
    pub tech_bug_rework_rate: Option<f64>,
    pub reason_codes: HashMap<String, u64>,
    pub failures: u64,
    pub env_issues: u64,
    pub mean_duration_sec: Option<f64>,
    pub median_duration_sec: Option<f64>,
    pub p90_duration_sec: Option<u64>,
    pub tokens: StatsTokenTotalsInfo,
    pub cache_hit_rate: Option<f64>,
    pub cost: StatsCostTotalsInfo,
}

impl From<Metrics> for StatsMetricsInfo {
    fn from(value: Metrics) -> Self {
        Self {
            total_runs: value.total_runs as u64,
            deliveries: value.deliveries as u64,
            verify_passed: value.verify_passed as u64,
            verify_rework: value.verify_rework as u64,
            rework_rate: value.rework_rate,
            tech_bug_rework_rate: value.tech_bug_rework_rate,
            reason_codes: value
                .reason_codes
                .into_iter()
                .map(|(code, count)| (code.as_str().into(), count as u64))
                .collect(),
            failures: value.failures as u64,
            env_issues: value.env_issues as u64,
            mean_duration_sec: value.mean_duration_sec,
            median_duration_sec: value.median_duration_sec,
            p90_duration_sec: value.p90_duration_sec,
            tokens: value.tokens.into(),
            cache_hit_rate: value.cache_hit_rate,
            cost: value.cost.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsTokenTotalsInfo {
    pub input: String,
    pub output: String,
    pub cache_read: String,
    pub cache_write: String,
    pub reasoning: String,
}

impl From<TokenTotals> for StatsTokenTotalsInfo {
    fn from(value: TokenTotals) -> Self {
        Self {
            input: value.input.to_string(),
            output: value.output.to_string(),
            cache_read: value.cache_read.to_string(),
            cache_write: value.cache_write.to_string(),
            reasoning: value.reasoning.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsCostTotalsInfo {
    pub actual_usd: f64,
    pub estimated_usd: f64,
    pub actual_samples: u64,
    pub estimated_samples: u64,
}

impl From<CostTotals> for StatsCostTotalsInfo {
    fn from(value: CostTotals) -> Self {
        Self {
            actual_usd: value.actual_usd,
            estimated_usd: value.estimated_usd,
            actual_samples: value.actual_samples as u64,
            estimated_samples: value.estimated_samples as u64,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StatsRunInfo {
    pub workspace: String,
    pub host: String,
    pub task_id: String,
    pub job_id: Option<String>,
    pub brief_version: Option<String>,
    pub event_id: String,
    pub ts: String,
    pub latest_event: EventKindInfo,
    pub role: RoleInfo,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub model_family: Option<String>,
    pub profile: Option<String>,
    pub duration_sec: Option<u64>,
    pub reason_code: Option<ReasonCodeInfo>,
    pub usage: Option<LedgerUsageInfo>,
    pub summary: Option<String>,
}

impl From<Run> for StatsRunInfo {
    fn from(value: Run) -> Self {
        Self {
            workspace: value.workspace,
            host: value.host,
            task_id: value.task_id,
            job_id: value.job_id,
            brief_version: value.brief_version.map(Into::into),
            event_id: value.event_id,
            ts: value.ts.to_rfc3339(),
            latest_event: value.latest_event.into(),
            role: value.role.into(),
            engine: value.engine,
            model: value.model,
            model_family: value.model_family,
            profile: value.profile,
            duration_sec: value.duration_sec,
            reason_code: value.reason_code.map(Into::into),
            usage: value.usage.map(Into::into),
            summary: value.summary,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum StatsFormat {
    Json,
    Csv,
    Markdown,
}

pub(crate) fn scrub(report: &mut StatsReport, filter: &RuntimeOutputFilter) {
    fn optional(value: &mut Option<String>, filter: &RuntimeOutputFilter) {
        if let Some(text) = value.as_mut() {
            *text = filter.text(std::mem::take(text));
        }
    }
    for family in &mut report.by_model_family {
        family.name = filter.text(std::mem::take(&mut family.name));
        for model in &mut family.models {
            optional(&mut model.name, filter);
        }
    }
    for model in &mut report.by_model {
        optional(&mut model.name, filter);
    }
    for group in report
        .by_engine
        .iter_mut()
        .chain(&mut report.by_profile)
        .chain(&mut report.by_workspace)
    {
        optional(&mut group.name, filter);
    }
    for record in &mut report.l3_attributed_quality {
        record.model_family = filter.text(std::mem::take(&mut record.model_family));
        optional(&mut record.model, filter);
    }
    for run in &mut report.runs {
        // A redacted version no longer satisfies the ledger's canonical version type.
        run.brief_version = run
            .brief_version
            .and_then(|version| filter.text(version.into()).parse().ok());
        for field in [
            &mut run.workspace,
            &mut run.host,
            &mut run.task_id,
            &mut run.event_id,
        ] {
            *field = filter.text(std::mem::take(field));
        }
        for field in [
            &mut run.job_id,
            &mut run.engine,
            &mut run.model,
            &mut run.model_family,
            &mut run.profile,
            &mut run.summary,
        ] {
            optional(field, filter);
        }
    }
}
