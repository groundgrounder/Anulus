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
        .filter(|row| {
            row.workspace == workspace
                && row.event.task_id == task.id
                && row.event.event != EventKind::InteractiveTurn
        })
        .map(|row| &row.event)
        .collect();
    task_events.sort_by(|a, b| event_order(a, b));
    let live = || {
        active
            .iter()
            .filter(|job| job.workspace == workspace && job.task_id == task.id)
    };
    let has_native_events = task_events.iter().any(|event| {
        if is_imported_host(&event.host) {
            return false;
        }
        event.event != EventKind::Aborted || event.brief_version.is_some()
    });
    let legacy_completed =
        !has_native_events && live().next().is_none() && task.status.as_deref() == Some("已完成");
    let current = task_events
        .iter()
        .filter_map(|event| event.brief_version)
        .chain(live().map(|job| job.brief_version))
        .max()
        .or_else(|| task.brief_version.filter(|_| legacy_completed));
    let mut latest = None;
    let mut latest_by_job = BTreeMap::new();
    for event in task_events {
        if event.event == EventKind::Aborted && event.brief_version.is_none() {
            continue;
        }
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
    let mut status = if legacy_completed {
        TaskStatus::Completed
    } else {
        latest.map(status_of).unwrap_or(TaskStatus::Pending)
    };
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

fn is_imported_host(host: &str) -> bool {
    host.starts_with("imported-")
}

fn status_of(event: &Event) -> TaskStatus {
    use EventKind::*;
    match event.event {
        InteractiveTurn => TaskStatus::Pending,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Role, ledger::Timestamp};

    fn task(status: Option<&str>) -> PlanTask {
        PlanTask {
            id: "TASK-01".into(),
            title: "历史任务".into(),
            status: status.map(str::to_owned),
            ..PlanTask::default()
        }
    }

    fn scoped_event(host: &str, kind: EventKind, ts: &str) -> ScopedEvent {
        let mut event = Event::new(host.into(), "TASK-01".into(), Role::L3, kind).unwrap();
        event.ts = Timestamp::parse_from_rfc3339(ts).unwrap();
        event.brief_version = Some(BriefVersion::FIRST);
        event.job_id = Some(format!("job_{host}_{ts}"));
        ScopedEvent {
            workspace: "area".into(),
            event,
        }
    }

    #[test]
    fn imported_delivered_does_not_override_legacy_completed() {
        let events = [scoped_event(
            "imported-neq",
            EventKind::Delivered,
            "2026-12-01T10:00:00+08:00",
        )];
        let state = derive_task_state("area", &task(Some("已完成")), &events, &[]);
        assert_eq!(state.status, TaskStatus::Completed);
        assert_eq!(state.pending_verify_version, None);
        assert_eq!(state.current_brief_version, Some(BriefVersion::FIRST));
        assert_eq!(state.next_brief_version, BriefVersion::FIRST.next());
    }

    #[test]
    fn native_events_take_precedence_over_legacy_completed_and_imported_shards() {
        let delivered = [
            scoped_event(
                "imported-neq",
                EventKind::Delivered,
                "2026-12-01T10:00:00+08:00",
            ),
            scoped_event("mac-a", EventKind::Delivered, "2026-12-20T10:00:00+08:00"),
        ];
        let state = derive_task_state("area", &task(Some("已完成")), &delivered, &[]);
        assert_eq!(state.status, TaskStatus::PendingVerification);
        assert_eq!(state.pending_verify_version, Some(BriefVersion::FIRST));

        let dispatched = [
            scoped_event(
                "imported-neq",
                EventKind::Delivered,
                "2026-12-01T10:00:00+08:00",
            ),
            scoped_event("mac-a", EventKind::Dispatched, "2026-12-20T10:00:00+08:00"),
        ];
        let state = derive_task_state("area", &task(Some("已完成")), &dispatched, &[]);
        assert_eq!(state.status, TaskStatus::Running);
        assert_eq!(state.pending_verify_version, None);
    }

    #[test]
    fn active_job_overrides_legacy_completed_with_imported_events() {
        let events = [scoped_event(
            "imported-neq",
            EventKind::Delivered,
            "2026-12-01T10:00:00+08:00",
        )];
        let active = [ActiveJob {
            workspace: "area",
            task_id: "TASK-01",
            job_id: "job_live",
            brief_version: BriefVersion::FIRST,
            awaiting_approval: false,
        }];
        let state = derive_task_state("area", &task(Some("已完成")), &events, &active);
        assert_eq!(state.status, TaskStatus::Running);
        assert_eq!(state.pending_verify_version, None);
    }

    #[test]
    fn imported_delivered_derives_pending_verification_when_not_legacy_completed() {
        let events = [scoped_event(
            "imported-neq",
            EventKind::Delivered,
            "2026-12-01T10:00:00+08:00",
        )];
        for status in [None, Some("待执行")] {
            let state = derive_task_state("area", &task(status), &events, &[]);
            assert_eq!(state.status, TaskStatus::PendingVerification);
            assert_eq!(state.pending_verify_version, Some(BriefVersion::FIRST));
        }
    }
}
