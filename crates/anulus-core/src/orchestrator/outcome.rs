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

impl State {
    pub(super) fn outcome(&mut self, identity: &Identity, request: Outcome) -> Result<Value> {
        validate_outcome(identity.role, request.status, Some(request.reason_code))?;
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
        self.verify_job_snapshot(&job)?;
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
                    let path = self.artifact_path(&job.workspace, &path, reserved)?;
                    if path != reserved {
                        return Err(HostError::invalid(
                            "outcome report must match the reserved report path",
                        ));
                    }
                    Some(path)
                }
                None if required => Some(self.artifact_path(&job.workspace, reserved, reserved)?),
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
                fs::read_to_string(report).map_err(HostError::operation)?;
            } else {
                add_report_header(report, &job, artifact, status)?;
            }
        }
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
            let header = self
                .artifact_path(&job.workspace, report, result_path(job.role, &job.paths))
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
        let status = result.status;
        if status == OutcomeStatus::GapBlocked {
            if let Some(live) = self.jobs.get_mut(&job.id) {
                live.phase = Phase::GapBlocked;
                live.result = Some(result.clone());
            }
            self.notify_outcome(job, &result);
        } else if status == OutcomeStatus::Delivered
            && job.auto_verify
            && !self.config.skip_auto_verify
        {
            self.retire(job);
            match self.auto_verify(job, &result) {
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
        } else {
            self.finish(&job.id, result);
        }
        Ok(status)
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
            protocol.enqueue_after(text, TurnOrigin::User, None, || {
                self.append(&job.workspace, &event)
            })?;
            let id = job.id.clone();
            let job = self.jobs.get_mut(&id).expect("job exists");
            job.phase = Phase::Running;
            job.result = None;
        } else {
            let extra_context = self.opening_context(session_id)?;
            protocol.enqueue_after(text, TurnOrigin::User, extra_context, || Ok(()))?;
            if let Some(caller) = self.receipt_callers.get_mut(session_id) {
                caller.introduced = true;
            }
        }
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

    pub(super) fn handle_unreported_turn(
        &mut self,
        id: &str,
        status: TurnStatus,
        feedback: SessionFeedback,
    ) {
        let job = &self.jobs[id];
        self.waiting_handoff_turns.remove(id);
        if job.role == Role::L2Handoff
            && status == TurnStatus::Completed
            && self.jobs.values().any(|child| {
                child.caller_session == job.session_id
                    && matches!(
                        child.phase,
                        Phase::AwaitingApproval | Phase::Running | Phase::Verifying
                    )
            })
        {
            self.waiting_handoff_turns.insert(id.into(), feedback);
            return;
        }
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
        result.details = json!({"turn_status":state});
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
        let workspace = self.governance(identity)?;
        let job = self
            .jobs
            .get(&request.job_id)
            .filter(|job| {
                job.workspace == workspace
                    && job.caller_session == identity.session_id
                    && job.role == Role::L3
                    && job.phase == Phase::GapBlocked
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
                self.protocol_session(&job.session_id)?.enqueue_after(
                    envelope,
                    TurnOrigin::Reply,
                    None,
                    || self.append(&job.workspace, &event),
                )?;
                let live = self.jobs.get_mut(&job.id).expect("job exists");
                live.phase = Phase::Running;
                live.result = None;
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
                job.session_id == id && matches!(job.phase, Phase::Running | Phase::GapBlocked)
            })
            .cloned()
        else {
            return Ok(());
        };
        if !self.is_shutting_down()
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
        let observed = self.observed(&job);
        let summary = "Protocol session exited without a valid terminal outcome";
        let mut result = JobResult::internal(ReasonCode::EnvIssue, summary);
        result.observed = observed.clone();
        result.missing_outcome = true;
        result.details = json!({"exit_code":exit.exit_code,"signal":exit.signal});
        if let Some(signal) = exit.signal {
            result.summary.push_str(&format!(" (signal {signal})"));
        }
        if let Some(protocol) = self.protocols.get(id) {
            self.add_feedback(&mut result, protocol.exit_feedback());
        }
        let mut event = self.job_event(&job, EventKind::Failed, Some(observed))?;
        event.exit_code = exit.exit_code;
        event.signal = exit.signal;
        event.reason_code = Some(ReasonCode::EnvIssue);
        event.summary = Some(result.summary.clone());
        self.append(&job.workspace, &event)?;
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
            paths: parent.paths.clone(),
            chain: parent.chain.clone(),
            stack,
            profile: profile.into(),
            proxy: ProxyOverride::FollowRules,
            batch: parent.batch.clone(),
            parent: Some(parent.id.clone()),
            auto_verify: false,
            verify_profile: None,
            phase: Phase::AwaitingApproval,
            started: None,
            summary: Some("Independent verification of the delivered artifact".into()),
            result: None,
            gap_replies: 0,
            startup_retries: 0,
            handoff: None,
            created_worktree: None,
            worktree_branch: parent.worktree_branch.clone(),
            read_only_snapshot: None,
        };
        self.start_job(&mut job)?;
        self.jobs.insert(job.id.clone(), job);
        Ok(())
    }

    fn retire(&mut self, job: &Job) {
        self.registry.revoke(&job.session_id);
        self.locks.release(&job.id);
        if let Some(protocol) = self.protocols.get(&job.session_id) {
            protocol.close(false);
        }
    }

    pub(super) fn finish(&mut self, id: &str, result: JobResult) {
        self.finish_job(id, result, true);
    }

    fn finish_job(&mut self, id: &str, mut result: JobResult, notify_caller: bool) {
        let job = self.jobs[id].clone();
        self.waiting_handoff_turns.remove(id);
        self.retire(&job);
        if job.role == Role::L2Handoff {
            self.abort_handoff_children(&job.session_id);
        }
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
            if parent.phase == Phase::Verifying {
                let stored = self.jobs.get_mut(&parent.id).expect("parent job exists");
                let mut parent_result = result.clone();
                parent_result.observed = stored
                    .result
                    .as_ref()
                    .map(|delivery| delivery.observed.clone())
                    .unwrap_or_default();
                stored.phase = Phase::Complete;
                stored.result = Some(parent_result);
            }
        }
        let stored = self.jobs.get_mut(id).expect("job exists");
        stored.phase = Phase::Complete;
        stored.result = Some(result.clone());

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
    }

    pub(super) fn notify_batches(&mut self) {
        let keys = self
            .batches
            .iter()
            .filter(|((caller, _), batch)| {
                (self.registry.contains(caller) || self.receipt_callers.contains_key(caller))
                    && batch.mode == NotifyMode::OnBatchComplete
                    && !batch.notified
                    && batch
                        .members
                        .iter()
                        .all(|member| self.jobs[member].phase == Phase::Complete)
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
            if self.notify(&key.0, message.clone()) {
                self.batches.get_mut(&key).unwrap().notified = true;
            } else if self.caller_closed(&key.0) && self.receipt_callers.contains_key(&key.0) {
                let receipts = self.batches[&key]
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
                    .collect::<Result<Vec<_>>>();
                self.batches.get_mut(&key).unwrap().notified = true;
                self.retain_receipts(receipts);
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
            let child = self.jobs[&child_id].clone();
            if child.phase == Phase::Verifying {
                self.jobs.get_mut(&child_id).unwrap().phase = Phase::Complete;
            } else {
                self.abort_child(&child, "aborted because parent L2_HANDOFF session ended");
            }
        }
    }

    fn abort_child(&mut self, child: &Job, summary: &str) {
        self.registry.revoke(&child.session_id);
        self.locks.release(&child.id);
        let observed = self.observed(child);
        self.pending_outcomes.remove(&child.id);
        let _ = self.kill_live_session(&child.session_id);
        let mut aborted = JobResult::internal(ReasonCode::EnvIssue, summary);
        aborted.aborted = true;
        aborted.observed = observed.clone();
        let stored = self.jobs.get_mut(&child.id).unwrap();
        stored.phase = Phase::Complete;
        stored.result = Some(aborted);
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
    }

    fn notify_outcome(&mut self, job: &Job, result: &JobResult) {
        let role = self
            .sessions
            .get(&job.caller_session)
            .map(|caller| caller.role)
            .or_else(|| {
                self.receipt_callers
                    .get(&job.caller_session)
                    .map(|caller| caller.role)
            });
        if let Some(role) = role {
            let envelope = outcome_envelope(job, result, &self.skill_path(role));
            if !self.notify(&job.caller_session, envelope.clone())
                && self.caller_closed(&job.caller_session)
                && self.receipt_callers.contains_key(&job.caller_session)
            {
                let receipts = self
                    .make_receipt(job, result, envelope)
                    .map(|receipt| vec![receipt]);
                self.retain_receipts(receipts);
            }
        }
    }

    fn caller_closed(&self, session_id: &str) -> bool {
        !self.registry.contains(session_id)
            || self.protocols.get(session_id).is_none_or(|protocol| {
                matches!(
                    protocol.overview().state,
                    SessionState::Closing | SessionState::Exited
                ) || protocol.exit().is_some()
            })
    }

    fn retain_receipts(&mut self, receipts: Result<Vec<UndeliveredReceipt>>) {
        if let Err(error) = receipts.and_then(|items| self.receipts.add(items)) {
            self.diagnostics
                .insert("undelivered_receipts".into(), error.to_string());
        }
    }

    fn notify(&mut self, session_id: &str, envelope: String) -> bool {
        match self.enqueue_message(session_id, envelope, TurnOrigin::Receipt) {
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

    fn enqueue_message(
        &mut self,
        session_id: &str,
        envelope: String,
        origin: TurnOrigin,
    ) -> Result<()> {
        self.protocols
            .get(session_id)
            .ok_or_else(|| HostError::invalid("session is no longer active"))?
            .enqueue(envelope, origin)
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
