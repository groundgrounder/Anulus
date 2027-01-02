use super::dispatch::{result_path, verify_profile};
use super::protocol::ReplyAction;
use super::structured::SessionFeedback;
use super::*;
use crate::{
    guardrails::{check_retry_limit, validate_outcome},
    ledger::{HeaderKind, LightHeader, ensure_light_header},
    routing::{UNKNOWN_FAMILY, select_verify_candidate},
};
use anulus_agent::{SessionState, TurnStatus};

const MAX_STARTUP_RETRIES: u8 = 1;
const MAX_ACP_CONTINUATION_PROMPTS: u8 = 3;
const ACP_CONTINUATION_SILENCE_GRACE: Duration = Duration::from_millis(300);
const ACP_MAX_SPONTANEOUS_WAIT: Duration = Duration::from_secs(120);

pub(super) struct AcpContinuation {
    prompts_sent: u8,
    awaiting_turn: bool,
    started: Instant,
    idle_since: Instant,
    last_activity_seen: Option<Instant>,
    initial_feedback: SessionFeedback,
    latest_feedback: SessionFeedback,
}

impl AcpContinuation {
    fn into_feedback(self) -> SessionFeedback {
        let initial = self.initial_feedback.text.trim();
        let latest = self.latest_feedback.text.trim();
        let text = if initial.is_empty() {
            self.latest_feedback.text
        } else if latest.is_empty() || latest == initial || latest.starts_with("[ANULUS CONTINUE]")
        {
            self.initial_feedback.text
        } else {
            format!("{initial} | {latest}")
        };
        SessionFeedback {
            text,
            error: self.latest_feedback.error.or(self.initial_feedback.error),
        }
    }
}
const MAX_OUTCOME_SUMMARY_BYTES: usize = 16 * 1024;
const MAX_OUTCOME_DETAILS_BYTES: usize = 16 * 1024;
const MAX_ARTIFACT_VERSION_BYTES: usize = 256;

impl State {
    pub(super) fn outcome(&mut self, identity: &Identity, request: Outcome) -> Result<Value> {
        validate_outcome(identity.role, request.status, Some(request.reason_code))?;
        if request.summary.len() > MAX_OUTCOME_SUMMARY_BYTES {
            return Err(HostError::invalid("outcome summary exceeds 16 KiB limit"));
        }
        if serde_json::to_vec(&request.details)
            .map_err(HostError::operation)?
            .len()
            > MAX_OUTCOME_DETAILS_BYTES
        {
            return Err(HostError::invalid("outcome details exceed 16 KiB limit"));
        }
        let job = self
            .jobs
            .get(&request.job_id)
            .filter(|job| {
                job.session_id == identity.session_id
                    && job.role == identity.role
                    && job.target == identity.workspace
            })
            .cloned()
            .ok_or_else(|| denied("outcome must belong to the calling session"))?;
        if job.phase != Phase::Running || self.pending_outcomes.contains_key(&job.id) {
            return Err(HostError::invalid("job is not currently running"));
        }
        if let Some(artifact) = &request.artifact_version {
            if artifact.len() > MAX_ARTIFACT_VERSION_BYTES {
                return Err(HostError::invalid(
                    "artifact_version exceeds 256 byte limit",
                ));
            }
            if job.role != Role::L2Handoff || !artifact.is_empty() {
                crate::ledger::validate_report_artifact(artifact)
                    .map_err(|error| HostError::invalid(error.to_string()))?;
            }
        }
        self.verify_job_snapshot(&job)?;
        if self.is_hosted_remote_job(&job.id)
            && job.role == Role::L3
            && job.access == AccessMode::Write
            && request.status == OutcomeStatus::Delivered
        {
            let dirty =
                git::uncommitted_status_entries(self.options.path_env.as_deref(), &job.cwd)?;
            if !dirty.is_empty() {
                return Err(GuardrailError::new(
                    crate::ErrorCode::ErrDirtyWorktree,
                    format!(
                        "remote worktree has uncommitted or untracked changes ({}); commit or remove them before reporting delivered",
                        dirty.join(", ")
                    ),
                )
                .into());
            }
        }
        let report = if job.role == Role::L2Handoff {
            match request.report_path {
                Some(path) => {
                    let path = self.child_path(&job.workspace, &path)?;
                    if !fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
                        return Err(HostError::invalid(
                            "outcome report must be an existing file in the target workspace",
                        ));
                    }
                    Some(path)
                }
                None => None,
            }
        } else {
            let required = matches!(
                request.status,
                OutcomeStatus::Delivered | OutcomeStatus::Passed | OutcomeStatus::Rework
            );
            let reserved = result_path(job.role, &job.paths);
            let report = match request.report_path {
                Some(path) => {
                    let path = if self.is_hosted_remote_job(&job.id) {
                        self.validate_hosted_report_path(&job, &path)?
                    } else {
                        self.artifact_path(&job.workspace, &path, reserved)?
                    };
                    if path != reserved {
                        return Err(HostError::invalid(
                            "outcome report must match the reserved report path",
                        ));
                    }
                    Some(path)
                }
                None if required => {
                    if self.is_hosted_remote_job(&job.id) {
                        Some(self.validate_hosted_report_path(&job, reserved)?)
                    } else {
                        Some(self.artifact_path(&job.workspace, reserved, reserved)?)
                    }
                }
                None => None,
            };
            if report.is_some() && request.artifact_version.is_none() {
                return Err(HostError::invalid("a report requires artifact_version"));
            }
            report
        };
        let status = request.status;
        let result = JobResult {
            status: request.status,
            aborted: false,
            reason: request.reason_code,
            report,
            artifact: request.artifact_version,
            summary: request.summary,
            observed: Observability::default(),
            details: request.details,
            l3_report: None,
            verify_report: None,
            missing_outcome: false,
            passed: matches!(
                request.status,
                OutcomeStatus::Delivered | OutcomeStatus::Passed
            ),
        };
        if let (Some(report), Some(artifact)) = (&result.report, &result.artifact)
            && (job.role != Role::L2Handoff || !artifact.trim().is_empty())
        {
            if job.read_only_snapshot.is_some() || job.role == Role::L2Handoff {
                crate::ledger::validate_report_artifact(artifact).map_err(HostError::operation)?;
                let content = fs::read_to_string(report).map_err(HostError::operation)?;
                if job.read_only_snapshot.is_some() && content.trim().is_empty() {
                    return Err(HostError::invalid("outcome report file is empty"));
                }
            } else {
                add_report_header(report, &job, artifact, status)?;
            }
        }
        self.pending_acp_continuations.remove(&job.id);
        // A protocol tool call can arrive before the engine reports the calling turn's final usage.
        // Acknowledge it so the turn can end, then commit its final observation on the supervisor.
        if status != OutcomeStatus::GapBlocked
            && self
                .protocols
                .get(&job.session_id)
                .is_some_and(ProtocolSession::defer_outcome)
        {
            self.pending_outcomes.insert(job.id.clone(), result);
        } else {
            let status = self.complete_outcome(&job, result)?;
            return Ok(json!({"ok":true,"job_id":job.id,"status":status}));
        }
        Ok(json!({"ok":true,"job_id":job.id,"status":status}))
    }

    pub(super) fn commit_pending_outcome(&mut self, id: &str, result: JobResult) {
        let job = self.jobs[id].clone();
        if job.phase == Phase::Running
            && let Err(error) = self.complete_outcome(&job, result)
        {
            self.diagnostics
                .insert(job.session_id.clone(), error.to_string());
            let _ = self.kill_live_session(&job.session_id);
        }
    }

    fn verify_job_snapshot(&self, job: &Job) -> Result<()> {
        if let Some(snapshot) = &job.read_only_snapshot {
            git::verify_read_only_snapshot(
                self.options.path_env.as_deref(),
                snapshot,
                result_path(job.role, &job.paths),
                &job.paths.evidence,
            )?;
        }
        Ok(())
    }

    fn complete_outcome(&mut self, job: &Job, mut result: JobResult) -> Result<OutcomeStatus> {
        if let Err(error) = self.verify_job_snapshot(job) {
            let violation = self.output_filter.text(error.to_string());
            result.status = OutcomeStatus::Failed;
            result.reason = ReasonCode::ScopeConflict;
            result.passed = false;
            result.summary.push_str(" | ");
            result.summary.push_str(&violation);
            if !result.details.is_object() {
                result.details = json!({});
            }
            result.details["scope_violation"] = json!(violation);
        }
        if job.read_only_snapshot.is_some()
            && let (Some(report), Some(artifact)) = (&result.report, &result.artifact)
        {
            let header = if self.is_hosted_remote_job(&job.id) {
                self.validate_hosted_report_path(job, report)
            } else {
                self.artifact_path(&job.workspace, report, result_path(job.role, &job.paths))
            }
            .and_then(|path| {
                if &path != report {
                    return Err(HostError::invalid("reserved report path changed"));
                }
                add_report_header(&path, job, artifact, result.status)
            });
            if let Err(error) = header {
                if result.reason != ReasonCode::ScopeConflict {
                    return Err(error);
                }
                result.report = None;
                result.details["report_error"] = json!(self.output_filter.text(error.to_string()));
            }
        }
        result.observed = self.observed(job);
        self.pending_acp_continuations.remove(&job.id);
        let hosted_remote = self.is_hosted_remote_job(&job.id);
        let local_host_id = self.config.effective_host_id(&self.options.host).to_owned();
        let cross_host_verify = !hosted_remote
            && job.role == Role::Verify
            && (job.verify_worktree.is_some()
                || job
                    .parent
                    .as_deref()
                    .is_some_and(|pid| self.remote_jobs.contains_key(pid)));
        if cross_host_verify {
            let verified_commit = job
                .read_only_snapshot
                .as_ref()
                .and_then(|snap| snap.head_commit().map(str::to_owned))
                .or_else(|| git::head_commit(self.options.path_env.as_deref(), &job.cwd).ok());
            if !result.details.is_object() {
                result.details = json!({});
            }
            result.details["verify_host"] = json!(local_host_id);
            if let Some(commit) = verified_commit {
                result.details["verified_commit"] = json!(commit);
            }
        }
        if !hosted_remote && job.role == Role::L3 && result.status == OutcomeStatus::Delivered {
            let delivery_commit = git::head_commit(self.options.path_env.as_deref(), &job.cwd).ok();
            if let Some(live) = self.jobs.get_mut(&job.id) {
                live.delivery_meta = Some(DeliveryMetadata {
                    delivery_host: local_host_id,
                    remote_branch: live.worktree_branch.clone(),
                    delivery_commit,
                });
            }
        }
        if !hosted_remote {
            let mut event = self.job_event(
                job,
                outcome_event(job.role, result.status),
                Some(result.observed.clone()),
            )?;
            event.report_path = result
                .report
                .as_deref()
                .map(|report| self.ledger_report_path(&job.workspace, report))
                .transpose()?;
            event.artifact_version.clone_from(&result.artifact);
            event.reason_code = Some(result.reason);
            event.summary = Some(result.summary.clone());
            self.append(&job.workspace, &event)?;
        }
        let status = result.status;
        if status == OutcomeStatus::GapBlocked {
            let handoff_notified_turn = self
                .sessions
                .get(&job.caller_session)
                .filter(|caller| caller.role == Role::L2Handoff)
                .and_then(|_| self.protocols.get(&job.caller_session))
                .map(ProtocolSession::next_queued_turn_floor);
            if let Some(live) = self.jobs.get_mut(&job.id) {
                live.phase = Phase::GapBlocked;
                live.block_epoch = live.block_epoch.saturating_add(1);
                live.result = Some(result.clone());
                live.gap_notified_turn = None;
            }
            if hosted_remote {
                self.mark_hosted_remote_job_gap_blocked(&job.id, &result);
            } else if self.notify_outcome(job, &result)
                && let Some(turn) = handoff_notified_turn
                && let Some(live) = self.jobs.get_mut(&job.id)
            {
                live.gap_notified_turn = Some(turn);
            }
        } else if status == OutcomeStatus::Delivered
            && job.auto_verify
            && !self.config.skip_auto_verify
            && !self.is_shutting_down()
        {
            self.retire(job);
            if let Some(live) = self.jobs.get_mut(&job.id) {
                live.phase = Phase::Verifying;
                live.result = Some(result.clone());
            }
            if self.protocols.contains_key(&job.session_id) {
                self.pending_auto_verify.insert(job.id.clone(), result);
            } else {
                self.launch_auto_verify(&job.id, result);
            }
        } else {
            self.finish(&job.id, result);
        }
        Ok(status)
    }

    pub(super) fn launch_auto_verify(&mut self, job_id: &str, mut result: JobResult) {
        let Some(job) = self.jobs.get(job_id).cloned() else {
            return;
        };
        if self.is_shutting_down() || job.phase != Phase::Verifying {
            return;
        }
        let local_host_id = self.config.effective_host_id(&self.options.host).to_owned();
        if let Some(verify_host) = job.verify_host.as_deref().filter(|vh| *vh != local_host_id) {
            self.queue_local_to_remote_auto_verify(&job, verify_host, result);
            return;
        }
        match self.auto_verify(&job, &result) {
            Ok(()) => {
                let live = self.jobs.get_mut(&job.id).expect("parent job exists");
                live.phase = Phase::Verifying;
                live.result = Some(result);
            }
            Err(error) => {
                self.diagnostics.insert(job.id.clone(), error.to_string());
                result.passed = false;
                result.summary =
                    format!("{} | Verification launch failed: {error}", result.summary);
                self.finish(&job.id, result);
            }
        }
    }

    pub(super) fn submit_user_turn(&mut self, session_id: &str, text: String) -> Result<()> {
        let blocked = self
            .sessions
            .get(session_id)
            .and_then(|session| session.job_id.as_ref())
            .and_then(|id| self.jobs.get(id))
            .filter(|job| job.role == Role::L3 && job.phase == Phase::GapBlocked);
        let protocol = self.protocol_session(session_id)?;
        let title = self
            .history
            .as_ref()
            .map(|_| self.output_filter.text(text.clone()));
        if let Some(job) = blocked {
            let mut event = self.job_event(job, EventKind::Replied, None)?;
            event.summary = Some("Resumed from the session by the user".into());
            let wakes = protocol.enqueue_after(text, TurnOrigin::User, None, || {
                self.append(&job.workspace, &event)
            })?;
            let id = job.id.clone();
            self.defer_wakes(wakes);
            self.pending_acp_continuations.remove(&id);
            let job = self.jobs.get_mut(&id).expect("job exists");
            job.phase = Phase::Running;
            job.result = None;
            job.gap_notified_turn = None;
        } else {
            let extra_context = self.opening_context(session_id)?;
            let wakes = protocol.enqueue_after(text, TurnOrigin::User, extra_context, || Ok(()))?;
            self.defer_wakes(wakes);
            if let Some(caller) = self.receipt_callers.get_mut(session_id) {
                caller.introduced = true;
            }
        }
        self.clear_session_initial_draft(session_id);
        if let (Some(history), Some(title)) = (&self.history, title)
            && history.first_user_message(session_id, &title).is_err()
        {
            self.diagnostics.insert(
                session_id.into(),
                "could not save first session title".into(),
            );
        }
        Ok(())
    }

    pub(super) fn handoff_has_waiting_child(&self, job: &Job) -> bool {
        let (completed_turns, has_pending_inbox) = self
            .protocols
            .get(&job.session_id)
            .map_or((0, false), |protocol| {
                (protocol.completed_turns(), protocol.has_pending_inbox())
            });
        has_pending_inbox
            || self.jobs.values().any(|child| {
                child.caller_session == job.session_id
                    && (self.pending_completions.contains_key(&child.id)
                        || self.pending_auto_verify.contains_key(&child.id)
                        || match child.phase {
                            Phase::AwaitingApproval | Phase::Running | Phase::Verifying => true,
                            Phase::GapBlocked => child
                                .gap_notified_turn
                                .is_none_or(|turn| completed_turns <= turn),
                            Phase::Complete => false,
                        })
            })
    }

    pub(super) fn handle_unreported_turn(
        &mut self,
        id: &str,
        status: TurnStatus,
        feedback: SessionFeedback,
    ) {
        let job = self.jobs[id].clone();
        self.waiting_handoff_turns.remove(id);
        if job.role == Role::L2Handoff
            && status == TurnStatus::Completed
            && self.handoff_has_waiting_child(&job)
        {
            self.waiting_handoff_turns.insert(id.into(), feedback);
            return;
        }
        let acp_continuable = matches!(job.role, Role::L3 | Role::Verify)
            && status == TurnStatus::Completed
            && feedback.error.is_none()
            && !self.is_shutting_down()
            && self.protocols.get(&job.session_id).is_some_and(|protocol| {
                protocol.kind() == crate::ProtocolKind::Acp
                    && !protocol.had_abnormal_error()
                    && protocol.exit().is_none()
            });
        if acp_continuable {
            let now = Instant::now();
            let last_activity = self
                .protocols
                .get(&job.session_id)
                .and_then(ProtocolSession::last_idle_activity);
            if let Some(cont) = self.pending_acp_continuations.get_mut(id) {
                cont.awaiting_turn = false;
                cont.idle_since = now;
                cont.last_activity_seen = last_activity;
                cont.latest_feedback = feedback;
            } else {
                self.pending_acp_continuations.insert(
                    id.to_owned(),
                    AcpContinuation {
                        prompts_sent: 0,
                        awaiting_turn: false,
                        started: now,
                        idle_since: now,
                        last_activity_seen: last_activity,
                        initial_feedback: feedback.clone(),
                        latest_feedback: feedback,
                    },
                );
            }
            return;
        }
        let prior_attempts = self
            .pending_acp_continuations
            .remove(id)
            .map_or(0, |cont| cont.prompts_sent);
        self.finalize_unreported_turn(id, status, feedback, prior_attempts);
    }

    pub(super) fn advance_acp_continuations(&mut self) {
        if self.pending_acp_continuations.is_empty() {
            return;
        }
        let now = Instant::now();
        let ids: Vec<String> = self.pending_acp_continuations.keys().cloned().collect();
        for id in ids {
            let Some(job) = self.jobs.get(&id).cloned() else {
                self.pending_acp_continuations.remove(&id);
                continue;
            };
            if job.phase != Phase::Running || self.pending_outcomes.contains_key(&id) {
                self.pending_acp_continuations.remove(&id);
                continue;
            }
            let Some(protocol) = self.protocols.get(&job.session_id) else {
                self.pending_acp_continuations.remove(&id);
                continue;
            };
            if protocol.exit().is_some() || protocol.had_abnormal_error() {
                self.pending_acp_continuations.remove(&id);
                continue;
            }
            let (awaiting_turn, idle_activity, is_idle) = (
                self.pending_acp_continuations[&id].awaiting_turn,
                protocol.last_idle_activity(),
                protocol.is_idle() && !protocol.awaiting_approval(),
            );
            if awaiting_turn || !is_idle {
                continue;
            }
            let shutting_down = self.is_shutting_down();
            let cont = self.pending_acp_continuations.get_mut(&id).unwrap();
            if let Some(activity) = idle_activity
                && cont.last_activity_seen.is_none_or(|prev| activity > prev)
                && now.duration_since(cont.started) < ACP_MAX_SPONTANEOUS_WAIT
            {
                cont.last_activity_seen = Some(activity);
                cont.idle_since = now;
                continue;
            }
            if now.duration_since(cont.idle_since) < ACP_CONTINUATION_SILENCE_GRACE {
                continue;
            }
            let prompts_sent = cont.prompts_sent;
            if !shutting_down && prompts_sent < MAX_ACP_CONTINUATION_PROMPTS {
                let attempt = prompts_sent + 1;
                let prompt = format!(
                    "[ANULUS CONTINUE] job={} role={} attempt={}/{} | The previous turn ended without calling anulus_report_outcome. Wait for any running background tasks to finish, collect their output, finish any remaining report steps, and call anulus_report_outcome in this session.",
                    job.id, job.role, attempt, MAX_ACP_CONTINUATION_PROMPTS
                );
                match self
                    .protocols
                    .get(&job.session_id)
                    .expect("protocol exists")
                    .enqueue_after(prompt, TurnOrigin::Reply, None, || Ok(()))
                {
                    Ok(wakes) => {
                        let cont = self.pending_acp_continuations.get_mut(&id).unwrap();
                        cont.prompts_sent = attempt;
                        cont.awaiting_turn = true;
                        cont.idle_since = now;
                        self.defer_wakes(wakes);
                    }
                    Err(_) => {
                        let cont = self.pending_acp_continuations.remove(&id).unwrap();
                        let attempts = cont.prompts_sent;
                        self.finalize_unreported_turn(
                            &id,
                            TurnStatus::Completed,
                            cont.into_feedback(),
                            attempts,
                        );
                    }
                }
            } else {
                let cont = self.pending_acp_continuations.remove(&id).unwrap();
                let attempts = cont.prompts_sent;
                self.finalize_unreported_turn(
                    &id,
                    TurnStatus::Completed,
                    cont.into_feedback(),
                    attempts,
                );
            }
        }
    }

    fn finalize_unreported_turn(
        &mut self,
        id: &str,
        status: TurnStatus,
        feedback: SessionFeedback,
        continuation_attempts: u8,
    ) {
        let job = &self.jobs[id];
        let (state, reason) = match status {
            TurnStatus::Completed if job.role == Role::L3 => ("completed", ReasonCode::SpecGap),
            TurnStatus::Completed => ("completed", ReasonCode::EnvIssue),
            TurnStatus::Failed => ("failed", ReasonCode::EnvIssue),
            TurnStatus::Cancelled => ("cancelled", ReasonCode::EnvIssue),
        };
        let mut result = JobResult::internal(
            reason,
            &format!("Protocol turn {state} without a valid terminal outcome"),
        );
        if job.role == Role::L3 {
            result.status = OutcomeStatus::GapBlocked;
        }
        result.missing_outcome = true;
        result.details = if continuation_attempts > 0 {
            json!({"turn_status": state, "continuation_attempts": continuation_attempts})
        } else {
            json!({"turn_status": state})
        };
        self.add_feedback(&mut result, feedback);
        self.commit_pending_outcome(id, result);
    }

    fn add_feedback(&self, result: &mut JobResult, feedback: SessionFeedback) {
        for (key, value) in [("error", feedback.error), ("output", Some(feedback.text))] {
            let Some(value) = value else { continue };
            let value = line_text(&self.output_filter.text(value));
            let value = value.trim();
            if !value.is_empty() {
                result.summary.push_str(" | ");
                result.summary.push_str(value);
                result.details[key] = json!(value);
            }
        }
    }

    pub(super) fn reply(&mut self, identity: &Identity, request: Reply) -> Result<Value> {
        let workspace = self.governance(identity)?.to_owned();
        let job = self
            .jobs
            .get(&request.job_id)
            .filter(|job| {
                job.workspace == workspace
                    && job.role == Role::L3
                    && job.phase == Phase::GapBlocked
                    && (job.caller_session == identity.session_id
                        || (identity.role == Role::L2Interactive
                            && self.caller_closed(&job.caller_session)))
            })
            .cloned()
            .ok_or_else(|| denied("only the dispatching session can answer a blocked L3 job"))?;
        match request.action {
            ReplyAction::Resume => {
                check_retry_limit(
                    identity.role,
                    job.gap_replies,
                    self.config.interactive_retry_limit,
                    self.config.handoff_retry_limit,
                )?;
                for path in &request.whitelist_additions {
                    let path = resolve_under(&job.cwd, path).map_err(HostError::operation)?;
                    if path == job.cwd {
                        return Err(HostError::invalid(
                            "whitelist addition must name a child path",
                        ));
                    }
                }
                let envelope = format!(
                    "[ANULUS CLARIFICATION] job={} brief={} whitelist_additions={} | {}",
                    job.id,
                    job.version,
                    json!(request.whitelist_additions),
                    line_text(&request.message)
                );
                let mut event = self.job_event(&job, EventKind::Replied, None)?;
                event.summary = Some(request.message);
                let wakes = self.protocol_session(&job.session_id)?.enqueue_after(
                    envelope,
                    TurnOrigin::Reply,
                    None,
                    || self.append(&job.workspace, &event),
                )?;
                self.defer_wakes(wakes);
                self.pending_acp_continuations.remove(&job.id);
                let live = self.jobs.get_mut(&job.id).expect("job exists");
                live.caller_session = identity.session_id.clone();
                live.phase = Phase::Running;
                live.result = None;
                live.gap_notified_turn = None;
                live.gap_replies += 1;
                Ok(
                    json!({"ok":true,"job_id":job.id,"session_id":job.session_id,"status":"running"}),
                )
            }
            ReplyAction::Abort => {
                let mut event =
                    self.job_event(&job, EventKind::Aborted, Some(self.observed(&job)))?;
                event.summary = Some(request.message.clone());
                event.reason_code = Some(ReasonCode::HumanGate);
                if self.protocols.contains_key(&job.session_id) {
                    self.kill_live_session(&job.session_id)?;
                }
                self.registry.revoke(&job.session_id);
                let recorded = self.append(&job.workspace, &event);
                let mut result = JobResult::internal(ReasonCode::HumanGate, &request.message);
                result.aborted = true;
                result.observed = self.observed(&job);
                self.finish_job(&job.id, result, false);
                recorded?;
                Ok(json!({"ok":true,"job_id":job.id,"status":"aborted"}))
            }
        }
    }

    pub(super) fn on_exit(&mut self, id: &str, exit: SessionExit) -> Result<()> {
        let Some(job) = self
            .sessions
            .get(id)
            .and_then(|session| session.job_id.as_ref())
            .and_then(|job_id| self.jobs.get(job_id))
            .filter(|job| {
                job.session_id == id
                    && matches!(job.phase, Phase::Running | Phase::GapBlocked)
                    && !self.pending_completions.contains_key(&job.id)
            })
            .cloned()
        else {
            return Ok(());
        };
        let snapshot_violation = self
            .verify_job_snapshot(&job)
            .err()
            .map(|error| self.output_filter.text(error.to_string()));
        if snapshot_violation.is_none()
            && !self.is_shutting_down()
            && job.phase == Phase::Running
            && matches!(job.role, Role::L3 | Role::Verify | Role::L2Handoff)
            && !self.pending_outcomes.contains_key(&job.id)
            && job.startup_retries < MAX_STARTUP_RETRIES
            && let Some(protocol) = self.protocols.get(id)
            && protocol.can_retry_startup()
        {
            let previous_mode = match protocol.overview().permission_mode {
                anulus_agent::PermissionMode::AutoApprove => {
                    Some(ProtocolPermissionMode::AutoApprove)
                }
                anulus_agent::PermissionMode::Interactive => {
                    Some(ProtocolPermissionMode::Interactive)
                }
            };
            match self.restart_job_session(&job.id, previous_mode) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    self.diagnostics.insert(
                        job.id.clone(),
                        format!("Startup retry launch failed: {error}"),
                    );
                }
            }
        }
        self.pending_acp_continuations.remove(&job.id);
        let observed = self.observed(&job);
        let reason = if snapshot_violation.is_some() {
            ReasonCode::ScopeConflict
        } else {
            ReasonCode::EnvIssue
        };
        let summary = "Protocol session exited without a valid terminal outcome";
        let mut result = JobResult::internal(reason, summary);
        result.observed = observed.clone();
        result.missing_outcome = true;
        result.details = json!({"exit_code":exit.exit_code,"signal":exit.signal});
        if let Some(signal) = exit.signal {
            result.summary.push_str(&format!(" (signal {signal})"));
        }
        if let Some(violation) = snapshot_violation {
            result.summary.push_str(" | ");
            result.summary.push_str(&violation);
            result.details["scope_violation"] = json!(violation);
        }
        if let Some(protocol) = self.protocols.get(id) {
            self.add_feedback(&mut result, protocol.exit_feedback());
        }
        if !self.is_hosted_remote_job(&job.id) {
            let mut event = self.job_event(&job, EventKind::Failed, Some(observed))?;
            event.exit_code = exit.exit_code;
            event.signal = exit.signal;
            event.reason_code = Some(reason);
            event.summary = Some(result.summary.clone());
            self.append(&job.workspace, &event)?;
        }
        self.finish(&job.id, result);
        Ok(())
    }

    pub(super) fn finish_unlogged_exit(&mut self, id: &str, exit: SessionExit) {
        if let Some(job) = self
            .sessions
            .get(id)
            .and_then(|session| session.job_id.as_ref())
            .and_then(|job| self.jobs.get(job))
        {
            let job_id = job.id.clone();
            let mut result = JobResult::internal(
                ReasonCode::EnvIssue,
                "Session exited and its outcome could not be written to the ledger",
            );
            result.observed = self.observed(job);
            result.details = json!({"exit_code": exit.exit_code, "signal": exit.signal});
            self.finish(&job_id, result);
        }
    }

    fn auto_verify(&mut self, parent: &Job, delivery: &JobResult) -> Result<()> {
        let profile = parent
            .verify_profile
            .as_deref()
            .unwrap_or_else(|| verify_profile(&self.config, parent.tier));
        let family = delivery
            .observed
            .model
            .as_deref()
            .map(|model| self.observed_family(parent, model));
        let stack = select_verify_candidate(
            &self.config,
            profile,
            &parent.stack.engine,
            family.as_deref().unwrap_or(UNKNOWN_FAMILY),
            None,
        )
        .map_err(HostError::operation)?;
        let mut job = Job {
            id: new_id("job")?,
            session_id: new_id("sess")?,
            caller_session: parent.caller_session.clone(),
            workspace: parent.workspace.clone(),
            target: parent.target.clone(),
            role: Role::Verify,
            task: parent.task.clone(),
            version: parent.version,
            tier: parent.tier,
            kind: DispatchKind::Verify,
            access: AccessMode::ReadOnly,
            cwd: parent.cwd.clone(),
            lock_path: parent.lock_path.clone(),
            paths: parent.paths.clone(),
            chain: parent.chain.clone(),
            stack,
            profile: profile.into(),
            proxy: ProxyOverride::FollowRules,
            batch: parent.batch.clone(),
            parent: Some(parent.id.clone()),
            auto_verify: false,
            verify_profile: None,
            verify_host: None,
            phase: Phase::AwaitingApproval,
            started: None,
            summary: Some("Independent verification of the delivered artifact".into()),
            result: None,
            gap_replies: 0,
            block_epoch: 0,
            gap_notified_turn: None,
            startup_retries: 0,
            handoff: None,
            created_worktree: None,
            verify_worktree: None,
            worktree_branch: parent.worktree_branch.clone(),
            delivery_meta: None,
            read_only_snapshot: None,
        };
        self.start_job(&mut job)?;
        self.jobs.insert(job.id.clone(), job);
        Ok(())
    }

    fn retire(&mut self, job: &Job) {
        self.registry.revoke(&job.session_id);
        if let Some(protocol) = self.protocols.get(&job.session_id) {
            let wakes = protocol.close_deferred(false);
            self.defer_wakes(wakes);
        } else {
            self.locks.release(&job.id);
        }
    }

    pub(super) fn finish(&mut self, id: &str, result: JobResult) {
        self.finish_job(id, result, true);
    }

    fn finish_job(&mut self, id: &str, result: JobResult, notify_caller: bool) {
        let job = self.jobs[id].clone();
        self.waiting_handoff_turns.remove(id);
        self.pending_acp_continuations.remove(id);
        self.pending_auto_verify.remove(id);
        self.retire(&job);
        if job.role == Role::L2Handoff {
            self.abort_handoff_children(&job.session_id);
        }
        let stored = self.jobs.get_mut(id).expect("job exists");
        stored.phase = Phase::Complete;
        stored.read_only_snapshot = None;
        stored.result = Some(result.clone());
        self.record_completed_job(id);
        let completion = PendingCompletion {
            result,
            notify_caller,
        };
        if self.protocols.contains_key(&job.session_id) {
            self.pending_completions.insert(id.into(), completion);
        } else {
            self.finalize_job(id, completion);
        }
    }

    pub(super) fn finalize_job(&mut self, id: &str, completion: PendingCompletion) {
        let Some(job) = self.jobs.get(id).cloned() else {
            return;
        };
        let PendingCompletion {
            mut result,
            notify_caller,
        } = completion;
        let parent = job
            .parent
            .as_ref()
            .and_then(|parent| self.jobs.get(parent))
            .cloned();
        if let Some(parent) = &parent {
            result.l3_report = parent
                .result
                .as_ref()
                .and_then(|result| result.report.clone());
            result.verify_report.clone_from(&result.report);
            // For cross-host / mixed-host deliveries or verifications, preserve full delivery
            // provenance (delivery_host, actual remote_branch including any conflict suffix,
            // delivery_commit) alongside verification host & observed commit.
            let involves_remote = self.remote_jobs.contains_key(id)
                || self.remote_jobs.contains_key(&parent.id)
                || job.verify_worktree.is_some()
                || parent.verify_host.is_some();
            if involves_remote {
                if !result.details.is_object() {
                    result.details = json!({});
                }
                if let Some(meta) = &parent.delivery_meta {
                    result.details["delivery_host"] = json!(meta.delivery_host);
                    if let Some(branch) = &meta.remote_branch {
                        result.details["remote_branch"] = json!(branch);
                    }
                    if let Some(commit) = &meta.delivery_commit {
                        result.details["delivery_commit"] = json!(commit);
                        if result.details.get("remote_commit").is_none() {
                            result.details["remote_commit"] = json!(commit);
                        }
                    }
                } else if let Some(parent_details) = parent.result.as_ref().map(|r| &r.details) {
                    for key in [
                        "delivery_host",
                        "remote_branch",
                        "delivery_commit",
                        "remote_commit",
                    ] {
                        if result.details.get(key).is_none()
                            && let Some(val) = parent_details.get(key)
                        {
                            result.details[key] = val.clone();
                        }
                    }
                    if result.details.get("delivery_host").is_none()
                        && let Some(val) = parent_details.get("target_host")
                    {
                        result.details["delivery_host"] = val.clone();
                    }
                }
                if result.details.get("verify_host").is_none() {
                    let verify_host = self
                        .remote_jobs
                        .get(id)
                        .map(|m| m.peer_id.clone())
                        .unwrap_or_else(|| {
                            self.config.effective_host_id(&self.options.host).to_owned()
                        });
                    result.details["verify_host"] = json!(verify_host);
                }
                if result.details.get("verified_commit").is_none()
                    && let Some(commit) = result.details.get("remote_commit").cloned()
                {
                    result.details["verified_commit"] = commit;
                }
            }
            if parent.phase == Phase::Verifying {
                let stored = self.jobs.get_mut(&parent.id).expect("parent job exists");
                let mut parent_result = result.clone();
                parent_result.observed = stored
                    .result
                    .as_ref()
                    .map(|delivery| delivery.observed.clone())
                    .unwrap_or_default();
                stored.phase = Phase::Complete;
                stored.read_only_snapshot = None;
                stored.result = Some(parent_result);
                self.record_completed_job(&parent.id);
            }
        }
        let stored = self.jobs.get_mut(id).expect("job exists");
        stored.phase = Phase::Complete;
        stored.read_only_snapshot = None;
        stored.result = Some(result.clone());
        if let Some(wt) = stored.verify_worktree.take() {
            self.pending_verify_worktree_cleanups.push(wt);
            self.unpark_supervisor();
        }
        self.record_completed_job(id);

        if self.is_hosted_remote_job(id) {
            self.queue_hosted_remote_job_seal(id, &result);
            self.prune_completed_records();
            return;
        }

        let batch_only = job
            .batch
            .as_ref()
            .and_then(|batch| {
                self.batches
                    .get(&(job.caller_session.clone(), batch.clone()))
            })
            .is_some_and(|batch| {
                batch.mode == NotifyMode::OnBatchComplete
                    && batch
                        .members
                        .iter()
                        .any(|member| member == id || job.parent.as_ref() == Some(member))
            });
        if notify_caller && (!batch_only || result.missing_outcome) {
            self.notify_outcome(&job, &result);
        }
        self.notify_batches();
        self.prune_completed_records();
    }

    pub(super) fn notify_batches(&mut self) {
        let keys = self
            .batches
            .iter()
            .filter(|((caller, _), batch)| {
                (self.registry.contains(caller) || self.receipt_callers.contains_key(caller))
                    && batch.mode == NotifyMode::OnBatchComplete
                    && !batch.notified
                    && batch.members.iter().all(|member| {
                        self.jobs[member].phase == Phase::Complete
                            && !self.pending_completions.contains_key(member)
                            && !self.pending_auto_verify.contains_key(member)
                    })
            })
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            let batch = self.batches.get_mut(&key).unwrap();
            batch.sealed = true;
            let results = batch
                .members
                .iter()
                .filter_map(|member| self.jobs[member].result.as_ref())
                .collect::<Vec<_>>();
            let reports = results
                .iter()
                .flat_map(|result| {
                    [&result.l3_report, &result.verify_report, &result.report]
                        .into_iter()
                        .flatten()
                })
                .collect::<BTreeSet<_>>();
            let passed = results.iter().filter(|result| result.passed).count();
            let message = format!(
                "[ANULUS BATCH OUTCOME] batch={} task={} total={} passed={} failed={} reports={}",
                key.1,
                batch.task,
                results.len(),
                passed,
                results.len() - passed,
                json!(reports)
            );
            let build_receipts = || {
                self.batches[&key]
                    .members
                    .iter()
                    .filter_map(|member| {
                        let job = self
                            .jobs
                            .values()
                            .find(|job| {
                                job.parent.as_ref() == Some(member) && job.phase == Phase::Complete
                            })
                            .unwrap_or(&self.jobs[member]);
                        let result = job.result.as_ref()?;
                        Some(self.make_receipt(job, result, message.clone()))
                    })
                    .collect::<Result<Vec<_>>>()
            };
            let is_receipt_caller = self.receipt_callers.contains_key(&key.0);
            let receipts = if is_receipt_caller {
                match build_receipts() {
                    Ok(items) => items,
                    Err(error) => {
                        self.diagnostics
                            .insert("undelivered_receipts".into(), error.to_string());
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            if self.notify_with_receipts(&key.0, message.clone(), receipts.clone()) {
                self.batches.get_mut(&key).unwrap().notified = true;
                self.record_completed_batch(key);
            } else if self.caller_closed(&key.0) && is_receipt_caller {
                self.batches.get_mut(&key).unwrap().notified = true;
                self.record_completed_batch(key);
                self.retain_receipts(Ok(receipts));
            }
        }
    }

    pub(super) fn cancel_pending_dispatches(&mut self, caller: &str) {
        let pending = self
            .jobs
            .values()
            .filter(|job| job.caller_session == caller && job.phase == Phase::AwaitingApproval)
            .cloned()
            .collect::<Vec<_>>();
        for job in pending {
            self.abort_child(&job, "dispatching session exited before approval");
        }
    }

    fn abort_handoff_children(&mut self, handoff_session_id: &str) {
        let child_ids: Vec<String> = self
            .jobs
            .values()
            .filter(|child| {
                child.caller_session == handoff_session_id && child.phase != Phase::Complete
            })
            .map(|child| child.id.clone())
            .collect();
        for child_id in child_ids {
            self.pending_auto_verify.remove(&child_id);
            let child = self.jobs[&child_id].clone();
            if child.phase == Phase::Verifying {
                let stored = self.jobs.get_mut(&child_id).unwrap();
                stored.phase = Phase::Complete;
                stored.read_only_snapshot = None;
                self.record_completed_job(&child_id);
            } else {
                self.abort_child(&child, "aborted because parent L2_HANDOFF session ended");
            }
        }
        self.prune_completed_records();
    }

    fn abort_child(&mut self, child: &Job, summary: &str) {
        self.registry.revoke(&child.session_id);
        let observed = self.observed(child);
        self.pending_outcomes.remove(&child.id);
        self.pending_auto_verify.remove(&child.id);
        self.pending_completions.remove(&child.id);
        let is_remote = self.remote_sessions.contains_key(&child.session_id)
            || self.remote_jobs.contains_key(&child.id);
        if is_remote {
            self.abort_remote_child(child, summary);
        } else if self.protocols.contains_key(&child.session_id) {
            let _ = self.kill_live_session(&child.session_id);
        } else {
            self.locks.release(&child.id);
        }
        let mut aborted = JobResult::internal(ReasonCode::EnvIssue, summary);
        aborted.aborted = true;
        aborted.observed = observed.clone();
        let stored = self.jobs.get_mut(&child.id).unwrap();
        stored.phase = Phase::Complete;
        stored.read_only_snapshot = None;
        stored.result = Some(aborted);
        if let Some(wt) = stored.verify_worktree.take() {
            self.pending_verify_worktree_cleanups.push(wt);
            self.unpark_supervisor();
        }
        self.record_completed_job(&child.id);
        if let Ok(mut event) = self.job_event(child, EventKind::Aborted, Some(observed)) {
            event.reason_code = Some(ReasonCode::EnvIssue);
            event.summary = Some(summary.into());
            if child.started.is_none() {
                event.brief_version = None;
            }
            if let Err(error) = self.append(&child.workspace, &event) {
                self.diagnostics.insert(child.id.clone(), error.to_string());
            }
        }
        self.prune_completed_records();
    }

    pub(super) fn notify_outcome(&mut self, job: &Job, result: &JobResult) -> bool {
        let role = self
            .sessions
            .get(&job.caller_session)
            .map(|caller| caller.role)
            .or_else(|| {
                self.receipt_callers
                    .get(&job.caller_session)
                    .map(|caller| caller.role)
            });
        let Some(role) = role else {
            return false;
        };
        let envelope = outcome_envelope(job, result, &self.skill_path(role));
        let is_receipt_caller = self.receipt_callers.contains_key(&job.caller_session);
        let receipt = if is_receipt_caller {
            match self.make_receipt(job, result, envelope.clone()) {
                Ok(item) => Some(item),
                Err(error) => {
                    self.diagnostics
                        .insert("undelivered_receipts".into(), error.to_string());
                    None
                }
            }
        } else {
            None
        };
        let attached = receipt.iter().cloned().collect();
        if self.notify_with_receipts(&job.caller_session, envelope, attached) {
            return true;
        }
        if is_receipt_caller && let Some(item) = receipt {
            self.retain_receipts(Ok(vec![item]));
        }
        false
    }

    pub(super) fn caller_closed(&self, session_id: &str) -> bool {
        !self.registry.contains(session_id)
            || self.protocols.get(session_id).is_none_or(|protocol| {
                matches!(
                    protocol.overview().state,
                    SessionState::Closing | SessionState::Exited
                ) || protocol.exit().is_some()
            })
    }

    pub(super) fn retain_receipts(&mut self, receipts: Result<Vec<UndeliveredReceipt>>) {
        if let Err(error) = receipts.and_then(|items| {
            if items.is_empty() {
                Ok(())
            } else {
                self.receipts.add(items)
            }
        }) {
            self.diagnostics
                .insert("undelivered_receipts".into(), error.to_string());
        }
    }

    fn notify_with_receipts(
        &mut self,
        session_id: &str,
        envelope: String,
        receipts: Vec<UndeliveredReceipt>,
    ) -> bool {
        match self.enqueue_receipt_message(session_id, envelope, receipts) {
            Ok(()) => true,
            Err(error) => {
                if !self.caller_closed(session_id) {
                    self.diagnostics
                        .insert(session_id.into(), error.to_string());
                }
                false
            }
        }
    }

    fn enqueue_receipt_message(
        &mut self,
        session_id: &str,
        envelope: String,
        receipts: Vec<UndeliveredReceipt>,
    ) -> Result<()> {
        let wakes = self
            .protocols
            .get(session_id)
            .ok_or_else(|| HostError::invalid("session is no longer active"))?
            .enqueue_receipts(envelope, receipts)?;
        self.defer_wakes(wakes);
        Ok(())
    }

    pub(super) fn record(&mut self, identity: &Identity, request: Record) -> Result<Value> {
        let workspace = self.governance(identity)?.to_owned();
        if identity.role == Role::L2Handoff && request.event != EventKind::LightDone {
            return Err(denied("L2_HANDOFF may only record light_done events"));
        }
        self.record_manual(
            &workspace,
            identity.role,
            Some(&identity.session_id),
            request,
        )
    }

    pub(super) fn record_manual(
        &self,
        workspace: &str,
        role: Role,
        session_id: Option<&str>,
        request: Record,
    ) -> Result<Value> {
        if !identifier(&request.task_id)
            || !matches!(
                request.event,
                EventKind::LightDone | EventKind::HumanSignedOff | EventKind::ManualOverride
            )
        {
            return Err(HostError::invalid(
                "unsupported manual event or invalid task ID",
            ));
        }
        let mut event = self.make_event(&request.task_id, role, request.event)?;
        event.session_id = session_id.map(str::to_owned);
        event.report_path = request
            .report_path
            .as_deref()
            .map(|path| {
                self.child_path(workspace, path)
                    .and_then(|path| self.ledger_report_path(workspace, &path))
            })
            .transpose()?;
        event.artifact_version = request.artifact_version;
        event.summary = request.summary;
        self.append(workspace, &event)?;
        Ok(json!({"ok":true,"event_id":event.event_id}))
    }
}

impl JobResult {
    pub(super) fn wire_status(&self) -> Value {
        if self.aborted {
            json!("aborted")
        } else {
            json!(self.status)
        }
    }

    pub(super) fn internal(reason: ReasonCode, summary: &str) -> Self {
        Self {
            status: OutcomeStatus::Failed,
            aborted: false,
            reason,
            report: None,
            artifact: None,
            summary: summary.into(),
            observed: Observability::default(),
            details: Value::Null,
            l3_report: None,
            verify_report: None,
            passed: false,
            missing_outcome: false,
        }
    }
}

fn add_report_header(path: &Path, job: &Job, artifact: &str, status: OutcomeStatus) -> Result<()> {
    let status = json!(status);
    ensure_light_header(
        path,
        LightHeader {
            task_id: &job.task,
            brief_version: job.version,
            date: current_date(),
            kind: HeaderKind::Report {
                artifact_version: artifact,
                status: status.as_str().expect("string status"),
            },
        },
    )
    .map_err(HostError::operation)?;
    Ok(())
}

fn outcome_event(role: Role, status: OutcomeStatus) -> EventKind {
    use OutcomeStatus::*;
    match status {
        Delivered if role == Role::L2Handoff => EventKind::HandoffDelivered,
        Delivered => EventKind::Delivered,
        GapBlocked => EventKind::GapBlocked,
        ExternalBlocked => EventKind::ExternalBlocked,
        Passed => EventKind::VerifyPassed,
        Rework => EventKind::VerifyRework,
        NeedsHuman => EventKind::NeedsHuman,
        Escalated => EventKind::HandoffEscalated,
        Failed => EventKind::Failed,
    }
}

fn outcome_envelope(job: &Job, result: &JobResult, parent_skill: &Path) -> String {
    let mut details = result.details.to_string();
    if !result.missing_outcome {
        details = line_text(&details);
    }
    if job.role == Role::L2Handoff {
        return format!(
            "[ANULUS OUTCOME] job={} role={} target_workspace={} task={} status={} reason={} engine={} model={} report={} artifact={} details={} | 摘要：{}",
            job.id,
            job.role,
            job.target,
            job.task,
            result.wire_status().as_str().unwrap_or("failed"),
            result.reason.as_str(),
            job.stack.engine,
            json!(result.observed.model),
            json!(result.report),
            json!(result.artifact),
            details,
            line_text(&result.summary),
        );
    }
    let mut envelope = format!(
        "[ANULUS OUTCOME] job={} role={} task={} brief={} status={} reason={} engine={} model={} report={} artifact={} l3_report={} verify_report={} details={} | 摘要：{}",
        job.id,
        job.role,
        job.task,
        job.version,
        result.wire_status().as_str().unwrap_or("failed"),
        result.reason.as_str(),
        job.stack.engine,
        json!(result.observed.model),
        json!(result.report),
        json!(result.artifact),
        json!(result.l3_report),
        json!(result.verify_report),
        details,
        line_text(&result.summary),
    );
    if let Some(hint) = outcome_hint(result) {
        envelope.push_str(&format!(
            "\nNext step: {hint} Reread {}.",
            json!(parent_skill)
        ));
    }
    envelope
}

fn outcome_hint(result: &JobResult) -> Option<&'static str> {
    if result.aborted {
        return None;
    }
    match result.status {
        OutcomeStatus::Rework => Some(
            "Increment brief_version, save a short incremental brief, and call anulus_dispatch(kind=\"rework\").",
        ),
        OutcomeStatus::GapBlocked => Some(
            "Inspect the retained worktree and blocker package, then call anulus_reply(action=\"resume\" or \"abort\").",
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guidance_only_applies_to_outcomes_with_an_l2_action() {
        use OutcomeStatus::*;
        let mut result = JobResult::internal(ReasonCode::SpecGap, "example");
        for status in [
            Delivered,
            ExternalBlocked,
            Passed,
            NeedsHuman,
            Escalated,
            Failed,
        ] {
            result.status = status;
            assert!(outcome_hint(&result).is_none(), "{status:?}");
        }
        result.status = Rework;
        let hint = outcome_hint(&result).unwrap();
        assert!(hint.contains("brief_version") && hint.contains("anulus_dispatch"));
        result.status = GapBlocked;
        let hint = outcome_hint(&result).unwrap();
        assert!(hint.contains("anulus_reply") && hint.contains("resume") && hint.contains("abort"));
        assert!(hint.contains("retained worktree") && hint.contains("blocker package"));
        result.aborted = true;
        assert!(outcome_hint(&result).is_none());
    }
}
