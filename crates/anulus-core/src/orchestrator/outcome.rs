use super::dispatch::{result_path, verify_profile};
use super::protocol::ReplyAction;
use super::*;
use crate::{
    guardrails::{check_retry_limit, validate_outcome},
    ledger::{HeaderKind, LightHeader, ensure_light_header},
    routing::{UNKNOWN_FAMILY, select_verify_candidate},
    runtime::PtyExit,
};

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
        let report = if job.role == Role::L2Handoff {
            match request.report_path {
                Some(path) => {
                    let path = self.child_path(&job.workspace, &path)?;
                    if !fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
                        return Err(HostError::invalid(
                            "outcome report must be an existing file in the target workspace",
                        ));
                    }
                    if let Some(artifact) = request
                        .artifact_version
                        .as_deref()
                        .filter(|value| !value.trim().is_empty())
                    {
                        add_report_header(&path, &job, artifact, request.status)?;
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
                    let path = self.child_path(&job.workspace, &path)?;
                    if path != reserved {
                        return Err(HostError::invalid(
                            "outcome report must match the reserved report path",
                        ));
                    }
                    Some(path)
                }
                None if required => Some(reserved.to_owned()),
                None => None,
            };
            if let Some(path) = &report {
                let artifact = request
                    .artifact_version
                    .as_deref()
                    .ok_or_else(|| HostError::invalid("a report requires artifact_version"))?;
                add_report_header(path, &job, artifact, request.status)?;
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
            passed: matches!(
                request.status,
                OutcomeStatus::Delivered | OutcomeStatus::Passed
            ),
        };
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
            self.complete_outcome(&job, result)?;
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

    fn complete_outcome(&mut self, job: &Job, mut result: JobResult) -> Result<()> {
        result.observed = self.observed(job);
        let mut event = self.job_event(
            job,
            outcome_event(job.role, result.status),
            Some(result.observed.clone()),
        )?;
        event.report_path.clone_from(&result.report);
        event.artifact_version.clone_from(&result.artifact);
        event.reason_code = Some(result.reason);
        event.summary = Some(result.summary.clone());
        self.append(&job.workspace, &event)?;
        if result.status == OutcomeStatus::GapBlocked {
            if let Some(live) = self.jobs.get_mut(&job.id) {
                live.phase = Phase::GapBlocked;
                live.result = Some(result.clone());
            }
            self.notify(&job.caller_session, outcome_envelope(job, &result));
        } else if result.status == OutcomeStatus::Delivered && job.auto_verify {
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
        Ok(())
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
                if let Some(session) = self.protocols.get(&job.session_id) {
                    session.validate(&envelope)?;
                } else {
                    self.pool
                        .get(&job.session_id)
                        .ok_or_else(|| HostError::invalid("blocked PTY is no longer available"))?
                        .validate_envelope(&envelope)
                        .map_err(HostError::operation)?;
                }
                let mut event = self.job_event(&job, EventKind::Replied, None)?;
                event.summary = Some(request.message);
                self.append(&job.workspace, &event)?;
                self.enqueue_message(&job.session_id, envelope)?;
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
                if self.live_snapshot(&job.session_id).is_some() {
                    self.kill_live_session(&job.session_id)?;
                }
                self.registry.revoke(&job.session_id);
                let recorded = self.append(&job.workspace, &event);
                let mut result = JobResult::internal(ReasonCode::HumanGate, &request.message);
                result.aborted = true;
                result.observed = self.observed(&job);
                self.finish(&job.id, result);
                recorded?;
                Ok(json!({"ok":true,"job_id":job.id,"status":"aborted"}))
            }
        }
    }

    pub(super) fn on_exit(&mut self, id: &str, exit: PtyExit) -> Result<()> {
        let Some(job) = self
            .sessions
            .get(id)
            .and_then(|session| session.job_id.as_ref())
            .and_then(|job_id| self.jobs.get(job_id))
            .filter(|job| matches!(job.phase, Phase::Running | Phase::GapBlocked))
            .cloned()
        else {
            return Ok(());
        };
        let observed = self.observed(&job);
        let summary = if self.protocols.contains_key(id) {
            "Protocol session exited without a valid terminal outcome"
        } else {
            "PTY exited without a valid terminal outcome"
        };
        let mut event = self.job_event(&job, EventKind::Failed, Some(observed.clone()))?;
        event.exit_code = exit.exit_code;
        event.signal = exit.signal_number();
        event.reason_code = Some(ReasonCode::EnvIssue);
        event.summary = Some(match exit.signal {
            Some(signal) => format!("{summary} ({signal})"),
            None => summary.into(),
        });
        self.append(&job.workspace, &event)?;
        let mut result = JobResult::internal(ReasonCode::EnvIssue, summary);
        result.observed = observed;
        result.details = json!({"exit_code":event.exit_code,"signal":event.signal});
        self.finish(&job.id, result);
        Ok(())
    }

    pub(super) fn finish_unlogged_exit(&mut self, id: &str, exit: PtyExit) {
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
            result.details = json!({"exit_code": exit.exit_code, "signal": exit.signal_number()});
            self.finish(&job_id, result);
        }
    }

    fn auto_verify(&mut self, parent: &Job, delivery: &JobResult) -> Result<()> {
        let profile = parent
            .verify_profile
            .as_deref()
            .unwrap_or_else(|| verify_profile(parent.tier));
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
            handoff: None,
            worktree_plan: None,
            worktree_branch: parent.worktree_branch.clone(),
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
        } else if self.pool.get(&job.session_id).is_some() {
            self.retired
                .insert(job.session_id.clone(), Instant::now() + RETIRE_GRACE);
        }
    }

    pub(super) fn finish(&mut self, id: &str, mut result: JobResult) {
        let job = self.jobs[id].clone();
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

        let mut batch_message = None;
        if let Some(batch_id) = &job.batch
            && let Some(batch) = self
                .batches
                .get_mut(&(job.caller_session.clone(), batch_id.clone()))
        {
            let listed = batch
                .members
                .iter()
                .any(|member| member == id || job.parent.as_ref() == Some(member));
            if listed && batch.mode == NotifyMode::OnBatchComplete {
                if !batch.notified
                    && batch
                        .members
                        .iter()
                        .all(|member| self.jobs[member].phase == Phase::Complete)
                {
                    batch.sealed = true;
                    batch.notified = true;
                    let results: Vec<_> = batch
                        .members
                        .iter()
                        .filter_map(|member| self.jobs[member].result.as_ref())
                        .collect();
                    let reports = results
                        .iter()
                        .flat_map(|result| {
                            [&result.l3_report, &result.verify_report, &result.report]
                                .into_iter()
                                .flatten()
                        })
                        .collect::<std::collections::BTreeSet<_>>();
                    let passed = results.iter().filter(|result| result.passed).count();
                    batch_message = Some(format!(
                        "[ANULUS BATCH OUTCOME] batch={batch_id} task={} total={} passed={} failed={} reports={}",
                        batch.task,
                        results.len(),
                        passed,
                        results.len() - passed,
                        json!(reports)
                    ));
                }
                if batch_message.is_none() {
                    return;
                }
            }
        }
        self.notify(
            &job.caller_session,
            batch_message.unwrap_or_else(|| outcome_envelope(&job, &result)),
        );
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
            self.registry.revoke(&child.session_id);
            self.locks.release(&child.id);
            self.retired.remove(&child.session_id);
            let observed = self.observed(&child);
            self.pending_outcomes.remove(&child.id);
            let _ = self.kill_live_session(&child.session_id);
            let summary = "aborted because parent L2_HANDOFF session ended";
            let mut aborted = JobResult::internal(ReasonCode::EnvIssue, summary);
            aborted.aborted = true;
            aborted.observed = observed.clone();
            if let Some(stored) = self.jobs.get_mut(&child_id) {
                stored.phase = Phase::Complete;
                stored.result = Some(aborted);
            }
            if let Ok(mut event) = self.job_event(&child, EventKind::Aborted, Some(observed)) {
                event.reason_code = Some(ReasonCode::EnvIssue);
                event.summary = Some(summary.into());
                if child.started.is_none() {
                    event.brief_version = None;
                }
                let _ = self.append(&child.workspace, &event);
            }
        }
    }

    fn notify(&mut self, session_id: &str, envelope: String) {
        if (self.protocols.contains_key(session_id) || self.pool.get(session_id).is_some())
            && let Err(error) = self.enqueue_message(session_id, envelope)
        {
            self.diagnostics
                .insert(session_id.into(), error.to_string());
        }
    }

    fn enqueue_message(&mut self, session_id: &str, envelope: String) -> Result<()> {
        if let Some(session) = self.protocols.get(session_id) {
            session.enqueue(envelope)
        } else {
            self.pool
                .get_mut(session_id)
                .ok_or_else(|| HostError::invalid("session is no longer active"))?
                .enqueue(envelope)
                .map_err(HostError::operation)
        }
    }

    pub(super) fn record(&mut self, identity: &Identity, request: Record) -> Result<Value> {
        let workspace = self.governance(identity)?.to_owned();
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
            .map(|path| self.child_path(workspace, path))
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

fn outcome_envelope(job: &Job, result: &JobResult) -> String {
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
            line_text(&result.details.to_string()),
            line_text(&result.summary),
        );
    }
    format!(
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
        line_text(&result.details.to_string()),
        line_text(&result.summary),
    )
}
