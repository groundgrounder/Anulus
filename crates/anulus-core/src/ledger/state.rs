use super::{Event, EventKind, PlanTask, ScopedEvent, event_order};
use crate::guardrails::BriefVersion;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum TaskStatus {
    #[serde(rename = "待执行")]
    Pending,
    #[serde(rename = "执行中")]
    Running,
    #[serde(rename = "待验收")]
    PendingVerification,
    #[serde(rename = "返工")]
    Rework,
    #[serde(rename = "待人工签收")]
    NeedsHuman,
    #[serde(rename = "受阻")]
    Blocked,
    #[serde(rename = "已完成")]
    Completed,
}

impl TaskStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "待执行",
            Self::Running => "执行中",
            Self::PendingVerification => "待验收",
            Self::Rework => "返工",
            Self::NeedsHuman => "待人工签收",
            Self::Blocked => "受阻",
            Self::Completed => "已完成",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActiveJob<'a> {
    pub workspace: &'a str,
    pub task_id: &'a str,
    pub job_id: &'a str,
    pub brief_version: BriefVersion,
    pub awaiting_approval: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct DerivedTaskState {
    pub status: TaskStatus,
    pub awaiting_approval: bool,
    pub current_brief_version: Option<BriefVersion>,
    /// The next initial/rework version. Verification always uses its pending version.
    pub next_brief_version: Option<BriefVersion>,
    pub pending_verify_version: Option<BriefVersion>,
}

pub fn derive_task_state(
    workspace: &str,
    task: &PlanTask,
    events: &[ScopedEvent],
    active: &[ActiveJob<'_>],
) -> DerivedTaskState {
    let mut task_events: Vec<_> = events
        .iter()
        .filter(|row| row.workspace == workspace && row.event.task_id == task.id)
        .map(|row| &row.event)
        .collect();
    task_events.sort_by(|a, b| event_order(a, b));
    let live = || {
        active
            .iter()
            .filter(|job| job.workspace == workspace && job.task_id == task.id)
    };
    let legacy_completed = task_events.is_empty() && task.status.as_deref() == Some("已完成");
    let current = task_events
        .iter()
        .filter_map(|event| event.brief_version)
        .chain(live().map(|job| job.brief_version))
        .max()
        .or_else(|| task.brief_version.filter(|_| legacy_completed));
    let mut latest = None;
    let mut latest_by_job = BTreeMap::new();
    for event in task_events {
        if event.brief_version.is_none() || event.brief_version == current {
            latest = Some(event);
            if let Some(job_id) = event.job_id.as_deref() {
                latest_by_job.insert(job_id, event);
            }
        }
    }
    let mut running = live()
        .filter(|job| {
            Some(job.brief_version) == current
                && latest_by_job
                    .get(job.job_id)
                    .is_none_or(|event| status_of(event) == TaskStatus::Running)
        })
        .peekable();
    let mut status = latest.map(status_of).unwrap_or_else(|| {
        if legacy_completed {
            TaskStatus::Completed
        } else {
            TaskStatus::Pending
        }
    });
    // Task-wide manual completion supersedes a stale host snapshot.
    if running.peek().is_some()
        && !latest.is_some_and(|event| {
            matches!(
                event.event,
                EventKind::HumanSignedOff | EventKind::ManualOverride | EventKind::LightDone
            )
        })
    {
        status = TaskStatus::Running;
    }
    DerivedTaskState {
        status,
        awaiting_approval: status == TaskStatus::Running
            && running.any(|job| job.awaiting_approval),
        current_brief_version: current,
        next_brief_version: current.map_or(Some(BriefVersion::FIRST), BriefVersion::next),
        pending_verify_version: (status == TaskStatus::PendingVerification)
            .then_some(current)
            .flatten(),
    }
}

fn status_of(event: &Event) -> TaskStatus {
    use EventKind::*;
    match event.event {
        Dispatched | Replied | VerifyStarted | HandoffStarted => TaskStatus::Running,
        Delivered => TaskStatus::PendingVerification,
        VerifyRework => TaskStatus::Rework,
        NeedsHuman => TaskStatus::NeedsHuman,
        GapBlocked | ExternalBlocked | Aborted | Failed | HandoffEscalated => TaskStatus::Blocked,
        VerifyPassed | HumanSignedOff | LightDone | ManualOverride | HandoffDelivered => {
            TaskStatus::Completed
        }
    }
}
