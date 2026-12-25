//! Pure, deterministic analytics layer deriving all five Linux GTK4 statistics
//! dashboard modules from `anulus_core::StatsReport` without adding external crates.

use anulus_core::{
    EventKind, ReasonCode, StatsReport,
    ledger::Timestamp,
    stats::{CostTotals, FamilyStats, GroupStats, Metrics, ModelStats, Run, TokenTotals},
};
use gtk4::glib;
use std::collections::{BTreeMap, BTreeSet};

/// Navigation modules in the independent statistics dashboard.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StatsSection {
    Overview,
    Usage,
    Quality,
    Rhythm,
    Runs,
}

impl StatsSection {
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::Usage,
        Self::Quality,
        Self::Rhythm,
        Self::Runs,
    ];

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Overview),
            1 => Some(Self::Usage),
            2 => Some(Self::Quality),
            3 => Some(Self::Rhythm),
            4 => Some(Self::Runs),
            _ => None,
        }
    }

    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Overview => "view-grid-symbolic",
            Self::Usage => "x-office-spreadsheet-symbolic",
            Self::Quality => "object-select-symbolic",
            Self::Rhythm => "document-open-recent-symbolic",
            Self::Runs => "view-list-symbolic",
        }
    }

    pub const fn stack_name(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Usage => "usage",
            Self::Quality => "quality",
            Self::Rhythm => "rhythm",
            Self::Runs => "runs",
        }
    }
}

/// Filter options in the Runs detail module.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatsRunStatusFilter {
    All,
    Interactive,
    Passed,
    Rework,
    Blocked,
    Failed,
}

impl StatsRunStatusFilter {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Interactive,
        Self::Passed,
        Self::Rework,
        Self::Blocked,
        Self::Failed,
    ];
}

/// Toggleable metric in the Usage Trend bar chart.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatsTrendMetric {
    Tokens,
    Cost,
}

impl StatsTrendMetric {
    pub const ALL: [Self; 2] = [Self::Tokens, Self::Cost];
}

/// Cost provenance classification for tooltips and badges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatsCostSource {
    None,
    Actual,
    Estimated,
    Mixed,
}

pub fn cost_source(cost: &CostTotals) -> StatsCostSource {
    match (cost.actual_samples > 0, cost.estimated_samples > 0) {
        (false, false) => StatsCostSource::None,
        (true, false) => StatsCostSource::Actual,
        (false, true) => StatsCostSource::Estimated,
        (true, true) => StatsCostSource::Mixed,
    }
}

/// Pure Gregorian calendar date (year, month 1..=12, day 1..=31) used for
/// DST-safe daily/weekly bucketing and consecutive-day streak arithmetic.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct LocalDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl LocalDate {
    pub const fn new(year: i32, month: u8, day: u8) -> Self {
        Self { year, month, day }
    }

    /// Howard Hinnant's proleptic Gregorian civil-to-days algorithm (1970-01-01 == 0).
    pub const fn to_epoch_days(self) -> i64 {
        let y = self.year as i64 - if self.month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = (y - era * 400) as u64; // [0, 399]
        let m = self.month as u64;
        let d = self.day as u64;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
        era * 146_097 + doe as i64 - 719_468
    }

    /// Inverse of `to_epoch_days`.
    pub const fn from_epoch_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64; // [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11]
        let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
        let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
        Self {
            year,
            month: m as u8,
            day: d as u8,
        }
    }

    pub const fn add_days(self, delta: i64) -> Self {
        Self::from_epoch_days(self.to_epoch_days() + delta)
    }

    pub const fn days_until(self, other: Self) -> i64 {
        other.to_epoch_days() - self.to_epoch_days()
    }

    /// 0 = Monday ..= 6 = Sunday (1970-01-01 was Thursday == 3).
    pub const fn weekday_index(self) -> usize {
        (self.to_epoch_days() + 3).rem_euclid(7) as usize
    }

    pub const fn week_start_monday(self) -> Self {
        self.add_days(-(self.weekday_index() as i64))
    }

    pub fn format_ymd(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    pub fn format_md(self) -> String {
        format!("{:02}-{:02}", self.month, self.day)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalTimestamp {
    pub date: LocalDate,
    pub hour: u8,
    pub minute: u8,
    /// 0 = Monday ..= 6 = Sunday.
    pub weekday_index: usize,
}

pub fn local_timestamp(ts: Timestamp, tz: &glib::TimeZone) -> Option<LocalTimestamp> {
    let utc = glib::DateTime::from_unix_utc(ts.timestamp()).ok()?;
    let local = utc.to_timezone(tz).ok()?;
    let date = LocalDate::new(
        local.year(),
        local.month().clamp(1, 12) as u8,
        local.day_of_month().clamp(1, 31) as u8,
    );
    let hour = local.hour().clamp(0, 23) as u8;
    let minute = local.minute().clamp(0, 59) as u8;
    // GLib day_of_week(): 1 = Monday ..= 7 = Sunday.
    let weekday_index = (local.day_of_week().clamp(1, 7) - 1) as usize;
    Some(LocalTimestamp {
        date,
        hour,
        minute,
        weekday_index,
    })
}

pub fn format_short_timestamp(ts: Timestamp, tz: &glib::TimeZone) -> Option<String> {
    let local = local_timestamp(ts, tz)?;
    Some(format!(
        "{:02}-{:02} {:02}:{:02}",
        local.date.month, local.date.day, local.hour, local.minute
    ))
}

pub fn run_tokens(run: &Run) -> u128 {
    let Some(usage) = run.usage.as_ref() else {
        return 0;
    };
    u128::from(usage.input_tokens.unwrap_or(0))
        .saturating_add(u128::from(usage.cache_read_tokens.unwrap_or(0)))
        .saturating_add(u128::from(usage.cache_write_tokens.unwrap_or(0)))
        .saturating_add(u128::from(usage.output_tokens.unwrap_or(0)))
}

pub fn run_cost_usd(run: &Run) -> f64 {
    run.usage
        .as_ref()
        .and_then(|u| u.cost_usd)
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
        .unwrap_or(0.0)
}

pub fn median(values: &[f64]) -> Option<f64> {
    let mut valid: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if valid.is_empty() {
        return None;
    }
    valid.sort_by(f64::total_cmp);
    let mid = valid.len() / 2;
    if valid.len().is_multiple_of(2) {
        Some((valid[mid - 1] + valid[mid]) / 2.0)
    } else {
        Some(valid[mid])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatsExecutionSummary {
    pub total_count: usize,
    pub delivered_count: usize,
    pub failed_count: usize,
}

/// L3 execution counts excluding interactive turns and VERIFY runs.
/// Falls back to `fallback` metrics only when `runs` is empty and `fallback.total_runs > 0`.
pub fn l3_execution_summary(runs: &[Run], fallback: &Metrics) -> StatsExecutionSummary {
    if runs.is_empty() && fallback.total_runs > 0 {
        return StatsExecutionSummary {
            total_count: fallback.total_runs,
            delivered_count: fallback.deliveries,
            failed_count: fallback.failures,
        };
    }
    let mut total_count = 0usize;
    let mut delivered_count = 0usize;
    let mut failed_count = 0usize;
    for run in runs {
        if role_kind_for_run(run) != StatsRoleKind::L3
            || run.latest_event == EventKind::InteractiveTurn
        {
            continue;
        }
        total_count += 1;
        match run.latest_event {
            EventKind::Delivered => delivered_count += 1,
            EventKind::Failed | EventKind::Aborted | EventKind::ExternalBlocked => {
                failed_count += 1;
            }
            _ => {}
        }
    }
    StatsExecutionSummary {
        total_count,
        delivered_count,
        failed_count,
    }
}

/// Returns true when at least one `InteractiveTurn` has no assigned routing profile.
pub fn has_unrouted_interactive_runs(runs: &[Run]) -> bool {
    runs.iter().any(|run| {
        run.latest_event == EventKind::InteractiveTurn
            && run
                .profile
                .as_deref()
                .is_none_or(|profile| profile.trim().is_empty())
    })
}

fn totals_sum(tokens: &TokenTotals) -> u128 {
    tokens
        .input
        .saturating_add(tokens.cache_read)
        .saturating_add(tokens.cache_write)
        .saturating_add(tokens.output)
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsBreakdownSlice {
    pub id: String,
    pub label: String,
    pub tokens: u128,
    pub share: f64,
    pub is_other: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsBreakdownRunSlice {
    pub id: String,
    pub label: String,
    pub runs: usize,
    pub share: f64,
    pub is_other: bool,
}

pub fn breakdown_donut_slices(
    items: &[(String, String, u128)],
    max_primary_slices: usize,
    other_label: &str,
) -> Vec<StatsBreakdownSlice> {
    let mut positive: Vec<&(String, String, u128)> =
        items.iter().filter(|(_, _, tokens)| *tokens > 0).collect();
    positive.sort_by(|lhs, rhs| rhs.2.cmp(&lhs.2).then_with(|| lhs.0.cmp(&rhs.0)));
    let total_tokens: u128 = positive
        .iter()
        .fold(0u128, |acc, (_, _, tokens)| acc.saturating_add(*tokens));
    if positive.is_empty() || total_tokens == 0 {
        return Vec::new();
    }
    let total_f = total_tokens as f64;
    let limit = max_primary_slices.max(1);
    if positive.len() > limit {
        let mut out: Vec<StatsBreakdownSlice> = positive[..limit]
            .iter()
            .map(|(id, label, tokens)| StatsBreakdownSlice {
                id: id.clone(),
                label: label.clone(),
                tokens: *tokens,
                share: *tokens as f64 / total_f,
                is_other: false,
            })
            .collect();
        let other_tokens: u128 = positive[limit..]
            .iter()
            .fold(0u128, |acc, (_, _, tokens)| acc.saturating_add(*tokens));
        out.push(StatsBreakdownSlice {
            id: "breakdown-other".to_owned(),
            label: other_label.to_owned(),
            tokens: other_tokens,
            share: other_tokens as f64 / total_f,
            is_other: true,
        });
        out
    } else {
        positive
            .into_iter()
            .map(|(id, label, tokens)| StatsBreakdownSlice {
                id: id.clone(),
                label: label.clone(),
                tokens: *tokens,
                share: *tokens as f64 / total_f,
                is_other: false,
            })
            .collect()
    }
}

pub fn breakdown_run_donut_slices(
    items: &[(String, String, usize, u128)],
    max_primary_slices: usize,
    other_label: &str,
) -> Vec<StatsBreakdownRunSlice> {
    let mut positive: Vec<&(String, String, usize, u128)> =
        items.iter().filter(|(_, _, runs, _)| *runs > 0).collect();
    positive.sort_by(|lhs, rhs| {
        rhs.2
            .cmp(&lhs.2)
            .then_with(|| rhs.3.cmp(&lhs.3))
            .then_with(|| lhs.0.cmp(&rhs.0))
    });
    let total_runs: usize = positive.iter().map(|(_, _, runs, _)| *runs).sum();
    if positive.is_empty() || total_runs == 0 {
        return Vec::new();
    }
    let total_f = total_runs as f64;
    let limit = max_primary_slices.max(1);
    if positive.len() > limit {
        let mut out: Vec<StatsBreakdownRunSlice> = positive[..limit]
            .iter()
            .map(|(id, label, runs, _)| StatsBreakdownRunSlice {
                id: id.clone(),
                label: label.clone(),
                runs: *runs,
                share: *runs as f64 / total_f,
                is_other: false,
            })
            .collect();
        let other_runs: usize = positive[limit..].iter().map(|(_, _, runs, _)| *runs).sum();
        out.push(StatsBreakdownRunSlice {
            id: "breakdown-other".to_owned(),
            label: other_label.to_owned(),
            runs: other_runs,
            share: other_runs as f64 / total_f,
            is_other: true,
        });
        out
    } else {
        positive
            .into_iter()
            .map(|(id, label, runs, _)| StatsBreakdownRunSlice {
                id: id.clone(),
                label: label.clone(),
                runs: *runs,
                share: *runs as f64 / total_f,
                is_other: false,
            })
            .collect()
    }
}

fn breakdown_cmp(
    lhs_tokens: u128,
    lhs_runs: usize,
    lhs_name: &str,
    rhs_tokens: u128,
    rhs_runs: usize,
    rhs_name: &str,
) -> std::cmp::Ordering {
    rhs_tokens
        .cmp(&lhs_tokens)
        .then_with(|| rhs_runs.cmp(&lhs_runs))
        .then_with(|| lhs_name.cmp(rhs_name))
}

pub fn sorted_breakdown_models(models: &[ModelStats]) -> Vec<ModelStats> {
    let mut out = models.to_vec();
    out.sort_by(|lhs, rhs| {
        breakdown_cmp(
            totals_sum(&lhs.metrics.tokens),
            lhs.metrics.total_runs,
            lhs.name.as_deref().map(str::trim).unwrap_or(""),
            totals_sum(&rhs.metrics.tokens),
            rhs.metrics.total_runs,
            rhs.name.as_deref().map(str::trim).unwrap_or(""),
        )
    });
    out
}

pub fn sorted_breakdown_families(families: &[FamilyStats]) -> Vec<FamilyStats> {
    let mut out: Vec<FamilyStats> = families
        .iter()
        .map(|family| FamilyStats {
            name: family.name.clone(),
            metrics: family.metrics.clone(),
            models: sorted_breakdown_models(&family.models),
        })
        .collect();
    out.sort_by(|lhs, rhs| {
        breakdown_cmp(
            totals_sum(&lhs.metrics.tokens),
            lhs.metrics.total_runs,
            lhs.name.trim(),
            totals_sum(&rhs.metrics.tokens),
            rhs.metrics.total_runs,
            rhs.name.trim(),
        )
    });
    out
}

pub fn sorted_breakdown_groups(groups: &[GroupStats]) -> Vec<GroupStats> {
    let mut out = groups.to_vec();
    out.sort_by(|lhs, rhs| {
        breakdown_cmp(
            totals_sum(&lhs.metrics.tokens),
            lhs.metrics.total_runs,
            lhs.name.as_deref().map(str::trim).unwrap_or(""),
            totals_sum(&rhs.metrics.tokens),
            rhs.metrics.total_runs,
            rhs.name.as_deref().map(str::trim).unwrap_or(""),
        )
    });
    out
}

// MARK: - 1. Overview: Token Composition, Role Share, Verification Outcomes

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StatsTokenKind {
    Input,
    Cache,
    Output,
    Reasoning,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsTokenCompositionSlice {
    pub kind: StatsTokenKind,
    pub tokens: u128,
    pub share: f64,
}

/// 4 non-overlapping token categories. `Cache` merges `cache_read` and `cache_write`,
/// and `Output` represents non-reasoning text output (`output.saturating_sub(reasoning)`)
/// so that when `reasoning <= output`, the sum of all 4 slices equals
/// `input + cache_read + cache_write + output` token-for-token.
pub fn token_composition(totals: &TokenTotals) -> Vec<StatsTokenCompositionSlice> {
    let cache = totals.cache_read.saturating_add(totals.cache_write);
    let text_output = totals.output.saturating_sub(totals.reasoning);
    let values = [
        (StatsTokenKind::Input, totals.input),
        (StatsTokenKind::Cache, cache),
        (StatsTokenKind::Output, text_output),
        (StatsTokenKind::Reasoning, totals.reasoning),
    ];
    let sum: u128 = values
        .iter()
        .fold(0u128, |acc, (_, amount)| acc.saturating_add(*amount));
    values
        .into_iter()
        .map(|(kind, tokens)| StatsTokenCompositionSlice {
            kind,
            tokens,
            share: if sum > 0 {
                tokens as f64 / sum as f64
            } else {
                0.0
            },
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum StatsRoleKind {
    L1,
    L2,
    L3,
    Verify,
}

impl StatsRoleKind {
    pub const ALL: [Self; 4] = [Self::L1, Self::L2, Self::L3, Self::Verify];
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsRoleSlice {
    pub role: StatsRoleKind,
    pub run_count: usize,
    pub tokens: u128,
    pub token_share: f64,
}

pub fn role_kind_for_event(event: EventKind) -> StatsRoleKind {
    match event {
        EventKind::InteractiveTurn
        | EventKind::HandoffStarted
        | EventKind::HandoffDelivered
        | EventKind::HandoffEscalated => StatsRoleKind::L2,
        EventKind::VerifyStarted
        | EventKind::VerifyPassed
        | EventKind::VerifyRework
        | EventKind::NeedsHuman => StatsRoleKind::Verify,
        EventKind::Dispatched
        | EventKind::Replied
        | EventKind::Aborted
        | EventKind::Delivered
        | EventKind::GapBlocked
        | EventKind::ExternalBlocked
        | EventKind::HumanSignedOff
        | EventKind::LightDone
        | EventKind::ManualOverride
        | EventKind::Failed => StatsRoleKind::L3,
    }
}

pub fn role_kind_for_run(run: &Run) -> StatsRoleKind {
    match run.latest_event {
        EventKind::InteractiveTurn => {
            return if run.role == anulus_core::Role::L1 {
                StatsRoleKind::L1
            } else {
                StatsRoleKind::L2
            };
        }
        EventKind::Failed | EventKind::Aborted => {
            if run.role == anulus_core::Role::L2Handoff {
                return StatsRoleKind::L2;
            }
            if run.role == anulus_core::Role::Verify {
                return StatsRoleKind::Verify;
            }
            if run
                .profile
                .as_deref()
                .map(|p| p.trim().to_ascii_lowercase())
                .is_some_and(|p| p.starts_with("verify"))
            {
                return StatsRoleKind::Verify;
            }
        }
        _ => {}
    }
    role_kind_for_event(run.latest_event)
}

pub fn role_breakdown(runs: &[Run]) -> Vec<StatsRoleSlice> {
    let mut counts: BTreeMap<StatsRoleKind, usize> = BTreeMap::new();
    let mut token_sums: BTreeMap<StatsRoleKind, u128> = BTreeMap::new();
    for run in runs {
        let role = role_kind_for_run(run);
        *counts.entry(role).or_default() += 1;
        let entry = token_sums.entry(role).or_default();
        *entry = entry.saturating_add(run_tokens(run));
    }
    let total_tokens: u128 = token_sums
        .values()
        .fold(0u128, |acc, v| acc.saturating_add(*v));
    StatsRoleKind::ALL
        .into_iter()
        .map(|role| {
            let run_count = counts.get(&role).copied().unwrap_or(0);
            let tokens = token_sums.get(&role).copied().unwrap_or(0);
            StatsRoleSlice {
                role,
                run_count,
                tokens,
                token_share: if total_tokens > 0 {
                    tokens as f64 / total_tokens as f64
                } else {
                    0.0
                },
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum StatsOutcomeKind {
    Passed,
    TechRework,
    SpecRework,
    GapBlocked,
    BlockedOrFailed,
}

impl StatsOutcomeKind {
    pub const ALL: [Self; 5] = [
        Self::Passed,
        Self::TechRework,
        Self::SpecRework,
        Self::GapBlocked,
        Self::BlockedOrFailed,
    ];
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsOutcomeSlice {
    pub kind: StatsOutcomeKind,
    pub count: usize,
    pub share: f64,
}

pub fn outcome_breakdown(runs: &[Run]) -> Vec<StatsOutcomeSlice> {
    let mut counts: BTreeMap<StatsOutcomeKind, usize> = BTreeMap::new();
    for run in runs {
        match run.latest_event {
            EventKind::VerifyPassed | EventKind::NeedsHuman => {
                *counts.entry(StatsOutcomeKind::Passed).or_default() += 1;
            }
            EventKind::VerifyRework => {
                let kind = if run.reason_code == Some(ReasonCode::TechBug) {
                    StatsOutcomeKind::TechRework
                } else {
                    StatsOutcomeKind::SpecRework
                };
                *counts.entry(kind).or_default() += 1;
            }
            EventKind::GapBlocked => {
                *counts.entry(StatsOutcomeKind::GapBlocked).or_default() += 1;
            }
            EventKind::ExternalBlocked
            | EventKind::Failed
            | EventKind::Aborted
            | EventKind::HandoffEscalated => {
                *counts.entry(StatsOutcomeKind::BlockedOrFailed).or_default() += 1;
            }
            EventKind::Dispatched
            | EventKind::Replied
            | EventKind::Delivered
            | EventKind::VerifyStarted
            | EventKind::HandoffStarted
            | EventKind::HandoffDelivered
            | EventKind::HumanSignedOff
            | EventKind::LightDone
            | EventKind::InteractiveTurn
            | EventKind::ManualOverride => {}
        }
    }
    let total: usize = counts.values().sum();
    StatsOutcomeKind::ALL
        .into_iter()
        .map(|kind| {
            let count = counts.get(&kind).copied().unwrap_or(0);
            StatsOutcomeSlice {
                kind,
                count,
                share: if total > 0 {
                    count as f64 / total as f64
                } else {
                    0.0
                },
            }
        })
        .collect()
}

// MARK: - 2. Usage: DST-Safe Daily / Weekly Trend

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatsTrendGranularity {
    Day,
    Week,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsUsageTrendPoint {
    pub bucket_date: LocalDate,
    pub run_count: usize,
    pub tokens: u128,
    pub cost_usd: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsUsageTrend {
    pub granularity: StatsTrendGranularity,
    pub points: Vec<StatsUsageTrendPoint>,
}

pub fn usage_trend(runs: &[Run], tz: &glib::TimeZone) -> StatsUsageTrend {
    let parsed: Vec<(LocalDate, &Run)> = runs
        .iter()
        .filter_map(|run| local_timestamp(run.ts, tz).map(|lt| (lt.date, run)))
        .collect();
    if parsed.is_empty() {
        return StatsUsageTrend {
            granularity: StatsTrendGranularity::Day,
            points: Vec::new(),
        };
    }

    let min_day = parsed.iter().map(|(d, _)| *d).min().unwrap();
    let max_day = parsed.iter().map(|(d, _)| *d).max().unwrap();
    let span_days = min_day.days_until(max_day).max(0);
    let granularity = if span_days > 45 {
        StatsTrendGranularity::Week
    } else {
        StatsTrendGranularity::Day
    };

    let bucket_for = |day: LocalDate| match granularity {
        StatsTrendGranularity::Day => day,
        StatsTrendGranularity::Week => day.week_start_monday(),
    };

    #[derive(Default)]
    struct Acc {
        runs: usize,
        tokens: u128,
        cost_usd: f64,
    }

    let mut buckets: BTreeMap<LocalDate, Acc> = BTreeMap::new();
    for (day, run) in parsed {
        let key = bucket_for(day);
        let acc = buckets.entry(key).or_default();
        acc.runs += 1;
        acc.tokens = acc.tokens.saturating_add(run_tokens(run));
        acc.cost_usd += run_cost_usd(run);
    }

    let first_bucket = bucket_for(min_day);
    let last_bucket = bucket_for(max_day);
    let step_days = match granularity {
        StatsTrendGranularity::Day => 1,
        StatsTrendGranularity::Week => 7,
    };
    let estimated_steps = first_bucket.days_until(last_bucket) / step_days + 1;

    if estimated_steps <= 260 {
        let mut points = Vec::with_capacity(estimated_steps.max(0) as usize);
        let mut cursor = first_bucket;
        while cursor <= last_bucket {
            let acc = buckets.get(&cursor);
            points.push(StatsUsageTrendPoint {
                bucket_date: cursor,
                run_count: acc.map_or(0, |a| a.runs),
                tokens: acc.map_or(0, |a| a.tokens),
                cost_usd: acc.map_or(0.0, |a| a.cost_usd),
            });
            cursor = cursor.add_days(step_days);
        }
        return StatsUsageTrend {
            granularity,
            points,
        };
    }

    let points = buckets
        .into_iter()
        .map(|(bucket_date, acc)| StatsUsageTrendPoint {
            bucket_date,
            run_count: acc.runs,
            tokens: acc.tokens,
            cost_usd: acc.cost_usd,
        })
        .collect();
    StatsUsageTrend {
        granularity,
        points,
    }
}

// MARK: - 3. Quality: Efficacy KPIs & Four-Quadrant Matrix

#[derive(Clone, Debug, PartialEq)]
pub struct StatsQualitySummary {
    pub delivered_count: usize,
    pub gap_blocked_count: usize,
    pub brief_first_start_rate: Option<f64>,
    pub verify_passed_count: usize,
    pub verify_rework_count: usize,
    pub verify_intercept_rate: Option<f64>,
    pub tech_bug_count: usize,
    pub spec_rework_count: usize,
    pub tech_bug_rework_rate: Option<f64>,
}

pub fn quality_summary(report: &StatsReport) -> StatsQualitySummary {
    let runs: Vec<&Run> = report
        .runs
        .iter()
        .filter(|r| r.latest_event != EventKind::InteractiveTurn)
        .collect();
    let delivered_from_runs = runs
        .iter()
        .filter(|r| r.latest_event == EventKind::Delivered)
        .count();
    let gap_blocked_count = runs
        .iter()
        .filter(|r| r.latest_event == EventKind::GapBlocked)
        .count();
    let delivered_count = if runs.is_empty() {
        report.overall.deliveries
    } else {
        delivered_from_runs
    };
    let start_denom = delivered_count + gap_blocked_count;
    let brief_first_start_rate =
        (start_denom > 0).then(|| delivered_count as f64 / start_denom as f64);

    let has_overall_verify = report.overall.verify_passed > 0 || report.overall.verify_rework > 0;
    let verify_passed_count = if has_overall_verify {
        report.overall.verify_passed
    } else {
        runs.iter()
            .filter(|r| {
                matches!(
                    r.latest_event,
                    EventKind::VerifyPassed | EventKind::NeedsHuman
                )
            })
            .count()
    };
    let verify_rework_count = if has_overall_verify {
        report.overall.verify_rework
    } else {
        runs.iter()
            .filter(|r| r.latest_event == EventKind::VerifyRework)
            .count()
    };
    let verify_denom = verify_passed_count + verify_rework_count;
    let verify_intercept_rate =
        (verify_denom > 0).then(|| verify_rework_count as f64 / verify_denom as f64);

    let runs_verify_rework = runs
        .iter()
        .filter(|r| r.latest_event == EventKind::VerifyRework)
        .count();
    let runs_tech_bug = runs
        .iter()
        .filter(|r| {
            r.latest_event == EventKind::VerifyRework && r.reason_code == Some(ReasonCode::TechBug)
        })
        .count();

    let tech_bug_count =
        if !runs.is_empty() && (!has_overall_verify || runs_verify_rework == verify_rework_count) {
            runs_tech_bug.min(verify_rework_count)
        } else if let Some(overall_rate) = report.overall.tech_bug_rework_rate
            && overall_rate.is_finite()
            && verify_denom > 0
        {
            let inferred = (overall_rate * verify_denom as f64).round().max(0.0) as usize;
            inferred.min(verify_rework_count)
        } else {
            runs_tech_bug.min(verify_rework_count)
        };
    let spec_rework_count = verify_rework_count.saturating_sub(tech_bug_count);

    let tech_bug_rework_rate = if let Some(overall_rate) = report.overall.tech_bug_rework_rate {
        Some(overall_rate)
    } else if verify_denom > 0 {
        Some(tech_bug_count as f64 / verify_denom as f64)
    } else {
        None
    };

    StatsQualitySummary {
        delivered_count,
        gap_blocked_count,
        brief_first_start_rate,
        verify_passed_count,
        verify_rework_count,
        verify_intercept_rate,
        tech_bug_count,
        spec_rework_count,
        tech_bug_rework_rate,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatsEfficiencyQuadrant {
    FastReliable,
    SlowReliable,
    FastRisky,
    SlowRisky,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsModelEfficiencyPoint {
    pub id: String,
    pub model_family: String,
    pub model: Option<String>,
    pub verify_passed: usize,
    pub verify_rework: usize,
    pub tech_bug: usize,
    pub sample_count: usize,
    pub first_pass_rate: f64,
    pub rework_rate: f64,
    pub tech_bug_rework_rate: f64,
    pub median_duration_sec: Option<f64>,
    pub cache_hit_rate: Option<f64>,
    pub cost_per_million_usd: Option<f64>,
    pub is_trial: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsEfficiencyMatrix {
    pub points: Vec<StatsModelEfficiencyPoint>,
    pub median_duration_reference: Option<f64>,
    pub median_first_pass_reference: Option<f64>,
}

impl StatsEfficiencyMatrix {
    pub fn plotted_points(&self) -> Vec<&StatsModelEfficiencyPoint> {
        self.points
            .iter()
            .filter(|p| p.median_duration_sec.is_some())
            .collect()
    }

    pub fn quadrant(&self, point: &StatsModelEfficiencyPoint) -> Option<StatsEfficiencyQuadrant> {
        let duration = point.median_duration_sec?;
        let ref_duration = self.median_duration_reference?;
        let ref_pass = self.median_first_pass_reference?;
        let is_fast = duration <= ref_duration;
        let is_reliable = point.first_pass_rate >= ref_pass;
        Some(match (is_fast, is_reliable) {
            (true, true) => StatsEfficiencyQuadrant::FastReliable,
            (false, true) => StatsEfficiencyQuadrant::SlowReliable,
            (true, false) => StatsEfficiencyQuadrant::FastRisky,
            (false, false) => StatsEfficiencyQuadrant::SlowRisky,
        })
    }
}

pub fn efficiency_matrix(report: &StatsReport) -> StatsEfficiencyMatrix {
    type FamilyModelKey<'a> = (&'a str, Option<&'a str>);

    // Strictly aggregate ONLY `EventKind::Delivered` (uniquely emitted by `Role::L3`),
    // preventing failed/aborted VERIFY runs from leaking into L3 efficiency metrics.
    let mut l3_runs_by_key: BTreeMap<FamilyModelKey<'_>, Vec<&Run>> = BTreeMap::new();
    for run in &report.runs {
        if run.latest_event != EventKind::Delivered {
            continue;
        }
        let family = run
            .model_family
            .as_deref()
            .unwrap_or(anulus_core::routing::UNKNOWN_FAMILY);
        l3_runs_by_key
            .entry((family, run.model.as_deref()))
            .or_default()
            .push(run);
    }

    let mut family_model_trial: BTreeMap<FamilyModelKey<'_>, bool> = BTreeMap::new();
    let mut known_families: BTreeSet<&str> = BTreeSet::new();
    for family in &report.by_model_family {
        known_families.insert(family.name.as_str());
        for model_entry in &family.models {
            family_model_trial.insert(
                (family.name.as_str(), model_entry.name.as_deref()),
                model_entry.is_trial,
            );
        }
    }

    let mut model_trial_fallback: BTreeMap<&str, bool> = BTreeMap::new();
    for entry in &report.by_model {
        if let Some(name) = entry.name.as_deref() {
            model_trial_fallback.entry(name).or_insert(entry.is_trial);
        }
    }

    let mut attributed_model_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for record in &report.l3_attributed_quality {
        if let Some(model) = record.model.as_deref() {
            *attributed_model_counts.entry(model).or_default() += 1;
        }
    }

    let mut points = Vec::with_capacity(report.l3_attributed_quality.len());
    for record in &report.l3_attributed_quality {
        let sample_count = record.verify_passed.saturating_add(record.verify_rework);
        let first_pass_rate = if sample_count > 0 {
            record.verify_passed as f64 / sample_count as f64
        } else {
            0.0
        };

        let key = (record.model_family.as_str(), record.model.as_deref());
        let cohort_runs = l3_runs_by_key.get(&key).map(Vec::as_slice).unwrap_or(&[]);

        let l3_durations: Vec<f64> = cohort_runs
            .iter()
            .filter_map(|run| run.duration_sec.map(|d| d as f64))
            .collect();
        let median_duration_sec = median(&l3_durations);

        let mut cache_read_sum = 0.0_f64;
        let mut reported_input_sum = 0.0_f64;
        let mut cohort_tokens = 0u128;
        let mut cohort_cost_sum = 0.0_f64;
        let mut cohort_cost_samples = 0usize;
        for run in cohort_runs {
            cohort_tokens = cohort_tokens.saturating_add(run_tokens(run));
            let Some(usage) = run.usage.as_ref() else {
                continue;
            };
            if let Some(cache_read) = usage.cache_read_tokens {
                let input = usage.input_tokens.unwrap_or(0) as f64;
                let cache_write = usage.cache_write_tokens.unwrap_or(0) as f64;
                let cr = cache_read as f64;
                cache_read_sum += cr;
                reported_input_sum += input + cr + cache_write;
            }
            if let Some(cost) = usage.cost_usd
                && cost.is_finite()
                && cost >= 0.0
            {
                cohort_cost_sum += cost;
                cohort_cost_samples += 1;
            }
        }
        let cache_hit_rate =
            (reported_input_sum > 0.0).then(|| cache_read_sum / reported_input_sum);
        let cost_per_million_usd = if cohort_cost_samples > 0
            && cohort_cost_sum.is_finite()
            && cohort_cost_sum > 0.0
            && cohort_tokens > 0
        {
            let rate = cohort_cost_sum / (cohort_tokens as f64 / 1_000_000.0);
            rate.is_finite().then_some(rate)
        } else {
            None
        };

        let is_trial = if let Some(&trial) = family_model_trial.get(&key) {
            trial
        } else if !known_families.contains(record.model_family.as_str())
            && let Some(model) = record.model.as_deref()
            && attributed_model_counts.get(model).copied() == Some(1)
        {
            model_trial_fallback.get(model).copied().unwrap_or(false)
        } else {
            false
        };

        let id = format!(
            "{}::{}",
            record.model_family,
            record.model.as_deref().unwrap_or("")
        );
        points.push(StatsModelEfficiencyPoint {
            id,
            model_family: record.model_family.clone(),
            model: record.model.clone(),
            verify_passed: record.verify_passed,
            verify_rework: record.verify_rework,
            tech_bug: record.tech_bug,
            sample_count,
            first_pass_rate,
            rework_rate: record.rework_rate,
            tech_bug_rework_rate: record.tech_bug_rework_rate,
            median_duration_sec,
            cache_hit_rate,
            cost_per_million_usd,
            is_trial,
        });
    }

    points.sort_by(|lhs, rhs| {
        rhs.sample_count
            .cmp(&lhs.sample_count)
            .then_with(|| lhs.id.cmp(&rhs.id))
    });

    let plotted_durations: Vec<f64> = points
        .iter()
        .filter_map(|p| p.median_duration_sec)
        .collect();
    let plotted_pass_rates: Vec<f64> = points
        .iter()
        .filter(|p| p.median_duration_sec.is_some())
        .map(|p| p.first_pass_rate)
        .collect();

    StatsEfficiencyMatrix {
        points,
        median_duration_reference: median(&plotted_durations),
        median_first_pass_reference: median(&plotted_pass_rates),
    }
}

// MARK: - 4. Rhythm: 24-Hour, Weekday, Periods, Streak, Night Share & Hosts

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum StatsTimePeriod {
    Morning,
    Afternoon,
    Evening,
    LateNight,
}

impl StatsTimePeriod {
    pub const ALL: [Self; 4] = [
        Self::Morning,
        Self::Afternoon,
        Self::Evening,
        Self::LateNight,
    ];
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatsHourBucket {
    pub hour: u8,
    pub run_count: usize,
    pub is_night: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatsWeekdayBucket {
    /// 0 = Monday ..= 6 = Sunday.
    pub weekday_index: usize,
    pub run_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsPeriodBucket {
    pub period: StatsTimePeriod,
    pub run_count: usize,
    pub share: f64,
    pub tokens: u128,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatsPeakDay {
    pub date: LocalDate,
    pub date_key: String,
    pub run_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsRhythmSummary {
    pub hourly: Vec<StatsHourBucket>,
    pub weekdays: Vec<StatsWeekdayBucket>,
    pub periods: Vec<StatsPeriodBucket>,
    pub active_days: usize,
    pub longest_streak_days: usize,
    pub peak_day: Option<StatsPeakDay>,
    pub night_run_count: usize,
    pub parsed_run_count: usize,
    pub night_share: Option<f64>,
}

pub fn rhythm_summary(runs: &[Run], tz: &glib::TimeZone) -> StatsRhythmSummary {
    let mut hour_counts = [0usize; 24];
    let mut weekday_counts = [0usize; 7];
    let mut period_counts: BTreeMap<StatsTimePeriod, usize> = BTreeMap::new();
    let mut period_tokens: BTreeMap<StatsTimePeriod, u128> = BTreeMap::new();
    let mut day_counts: BTreeMap<LocalDate, usize> = BTreeMap::new();
    let mut night_run_count = 0usize;
    let mut parsed_run_count = 0usize;

    for run in runs {
        let Some(local) = local_timestamp(run.ts, tz) else {
            continue;
        };
        parsed_run_count += 1;
        let hour = local.hour;
        hour_counts[hour as usize] += 1;
        weekday_counts[local.weekday_index] += 1;

        let period = match hour {
            6..=11 => StatsTimePeriod::Morning,
            12..=17 => StatsTimePeriod::Afternoon,
            18..=23 => StatsTimePeriod::Evening,
            _ => StatsTimePeriod::LateNight,
        };
        *period_counts.entry(period).or_default() += 1;
        let tok = period_tokens.entry(period).or_default();
        *tok = tok.saturating_add(run_tokens(run));

        if hour >= 19 || hour <= 4 {
            night_run_count += 1;
        }
        *day_counts.entry(local.date).or_default() += 1;
    }

    let active_days = day_counts.len();
    let mut longest_streak_days = 0usize;
    let mut current_streak = 0usize;
    let mut previous_day: Option<LocalDate> = None;
    for &day in day_counts.keys() {
        if previous_day.is_some_and(|prev| prev.add_days(1) == day) {
            current_streak += 1;
        } else {
            current_streak = 1;
        }
        if current_streak > longest_streak_days {
            longest_streak_days = current_streak;
        }
        previous_day = Some(day);
    }

    let peak_day = day_counts
        .iter()
        .max_by(|(lhs_day, lhs_count), (rhs_day, rhs_count)| {
            lhs_count.cmp(rhs_count).then_with(|| lhs_day.cmp(rhs_day))
        })
        .map(|(&date, &run_count)| StatsPeakDay {
            date,
            date_key: date.format_ymd(),
            run_count,
        });

    let hourly = (0u8..24)
        .map(|hour| StatsHourBucket {
            hour,
            run_count: hour_counts[hour as usize],
            is_night: hour >= 19 || hour <= 4,
        })
        .collect();
    let weekdays = (0usize..7)
        .map(|weekday_index| StatsWeekdayBucket {
            weekday_index,
            run_count: weekday_counts[weekday_index],
        })
        .collect();
    let periods = StatsTimePeriod::ALL
        .into_iter()
        .map(|period| {
            let run_count = period_counts.get(&period).copied().unwrap_or(0);
            StatsPeriodBucket {
                period,
                run_count,
                share: if parsed_run_count > 0 {
                    run_count as f64 / parsed_run_count as f64
                } else {
                    0.0
                },
                tokens: period_tokens.get(&period).copied().unwrap_or(0),
            }
        })
        .collect();
    let night_share =
        (parsed_run_count > 0).then(|| night_run_count as f64 / parsed_run_count as f64);

    StatsRhythmSummary {
        hourly,
        weekdays,
        periods,
        active_days,
        longest_streak_days,
        peak_day,
        night_run_count,
        parsed_run_count,
        night_share,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsHostSummary {
    pub host: String,
    pub run_count: usize,
    pub run_share: f64,
    pub tokens: u128,
    pub token_share: f64,
    pub cost_usd: f64,
    pub median_duration_sec: Option<f64>,
}

pub fn host_distribution(runs: &[Run]) -> Vec<StatsHostSummary> {
    if runs.is_empty() {
        return Vec::new();
    }

    #[derive(Default)]
    struct Acc {
        count: usize,
        tokens: u128,
        cost_usd: f64,
        durations: Vec<f64>,
    }

    let mut grouped: BTreeMap<&str, Acc> = BTreeMap::new();
    let mut total_tokens = 0u128;
    for run in runs {
        let key = run.host.trim();
        let acc = grouped.entry(key).or_default();
        acc.count += 1;
        let tokens = run_tokens(run);
        acc.tokens = acc.tokens.saturating_add(tokens);
        total_tokens = total_tokens.saturating_add(tokens);
        acc.cost_usd += run_cost_usd(run);
        if let Some(duration) = run.duration_sec {
            acc.durations.push(duration as f64);
        }
    }

    let total_runs = runs.len();
    let mut rows: Vec<StatsHostSummary> = grouped
        .into_iter()
        .map(|(host, acc)| StatsHostSummary {
            host: host.to_owned(),
            run_count: acc.count,
            run_share: acc.count as f64 / total_runs as f64,
            tokens: acc.tokens,
            token_share: if total_tokens > 0 {
                acc.tokens as f64 / total_tokens as f64
            } else {
                0.0
            },
            cost_usd: acc.cost_usd,
            median_duration_sec: median(&acc.durations),
        })
        .collect();

    rows.sort_by(|lhs, rhs| {
        rhs.run_count
            .cmp(&lhs.run_count)
            .then_with(|| lhs.host.cmp(&rhs.host))
    });
    rows
}

// MARK: - 5. Runs: Reverse Chronological Status & Keyword Filtering (No 30-item cap)

pub fn matches_status_filter(event: EventKind, filter: StatsRunStatusFilter) -> bool {
    match filter {
        StatsRunStatusFilter::All => true,
        StatsRunStatusFilter::Interactive => event == EventKind::InteractiveTurn,
        StatsRunStatusFilter::Passed => matches!(
            event,
            EventKind::Delivered
                | EventKind::VerifyPassed
                | EventKind::NeedsHuman
                | EventKind::HandoffDelivered
                | EventKind::HumanSignedOff
                | EventKind::LightDone
                | EventKind::ManualOverride
        ),
        StatsRunStatusFilter::Rework => event == EventKind::VerifyRework,
        StatsRunStatusFilter::Blocked => matches!(
            event,
            EventKind::GapBlocked | EventKind::ExternalBlocked | EventKind::HandoffEscalated
        ),
        StatsRunStatusFilter::Failed => {
            matches!(event, EventKind::Failed | EventKind::Aborted)
        }
    }
}

/// Precomputed lowercase search key per `Run`, built once when a report loads so filtering
/// performs zero per-record String allocations on each keystroke.
pub struct RunSearchIndex {
    keys: Vec<String>,
}

impl RunSearchIndex {
    pub fn build(runs: &[Run]) -> Self {
        const SEP: char = '\u{1f}';
        let mut keys = Vec::with_capacity(runs.len());
        for run in runs {
            let mut key = String::with_capacity(64);
            let mut push = |value: &str| {
                if !value.is_empty() {
                    if !key.is_empty() {
                        key.push(SEP);
                    }
                    key.extend(value.chars().flat_map(char::to_lowercase));
                }
            };
            push(&run.task_id);
            if let Some(version) = run.brief_version {
                push(&version.to_string());
            }
            push(&run.workspace);
            push(&run.host);
            if let Some(profile) = run.profile.as_deref() {
                push(profile);
            }
            if let Some(model) = run.model.as_deref() {
                push(model);
            }
            if let Some(engine) = run.engine.as_deref() {
                push(engine);
            }
            if let Some(summary) = run.summary.as_deref() {
                push(summary);
            }
            keys.push(key);
        }
        Self { keys }
    }

    pub fn matches(&self, index: usize, lowered_query: &str) -> bool {
        if lowered_query.is_empty() {
            return true;
        }
        self.keys.get(index).is_some_and(|key| {
            key.split('\u{1f}')
                .any(|field| field.contains(lowered_query))
        })
    }
}

pub fn filtered_runs_indexed<'a>(
    runs: &'a [Run],
    search_index: &RunSearchIndex,
    status: StatsRunStatusFilter,
    search_text: &str,
) -> Vec<&'a Run> {
    let query = search_text.trim().to_lowercase();
    let mut matched: Vec<&Run> = runs
        .iter()
        .enumerate()
        .filter(|(idx, run)| {
            matches_status_filter(run.latest_event, status) && search_index.matches(*idx, &query)
        })
        .map(|(_, run)| run)
        .collect();

    matched.sort_by(|lhs, rhs| {
        rhs.ts
            .cmp(&lhs.ts)
            .then_with(|| rhs.event_id.cmp(&lhs.event_id))
    });
    matched
}

#[cfg(test)]
pub fn filtered_runs<'a>(
    runs: &'a [Run],
    status: StatsRunStatusFilter,
    search_text: &str,
) -> Vec<&'a Run> {
    let index = RunSearchIndex::build(runs);
    filtered_runs_indexed(runs, &index, status, search_text)
}
