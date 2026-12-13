use anulus_core::{
    Role,
    ledger::{Event, EventKind, Timestamp},
};

pub fn event(id: &str, ts: &str, kind: EventKind) -> Event {
    Event {
        ts: Timestamp::parse_from_rfc3339(ts).unwrap(),
        event_id: id.into(),
        host: "host-a".into(),
        task_id: "TASK-1".into(),
        job_id: None,
        batch_id: None,
        parent_job_id: None,
        session_id: None,
        engine_session_id: None,
        role: Role::L3,
        access_mode: None,
        brief_version: None,
        event: kind,
        engine: None,
        model: None,
        model_family: None,
        profile: None,
        artifact_version: None,
        report_path: None,
        reason_code: None,
        duration_sec: None,
        exit_code: None,
        signal: None,
        usage: None,
        summary: None,
    }
}
