use super::{git, *};
use crate::{
    ErrorCode,
    config::{ConfigError, ExecutionWorkspace},
    guardrails::{
        DispatchRecord, DispatchRequest, check_retry_limit, validate_brief_document,
        validate_brief_version, validate_call_chain,
    },
    ledger::{HeaderKind, LightHeader, ScopedEvent, ensure_light_header},
    routing::{
        UNKNOWN_FAMILY, VERIFY_PROFILE, configured_chain, select_ordered_candidate,
        select_verify_candidate,
    },
};

pub(super) struct VerifyParentInfo {
    pub engine: Option<String>,
    pub family: Option<String>,
}

impl State {
    pub(super) fn inherited_permission_mode(&self, caller: &str) -> Option<ProtocolPermissionMode> {
        use anulus_agent::{PermissionMode, SessionState};
        let protocol = self.protocols.get(caller)?.overview();
        if matches!(protocol.state, SessionState::Closing | SessionState::Exited) {
            return None;
        }
        match protocol.permission_mode {
            PermissionMode::AutoApprove => Some(ProtocolPermissionMode::AutoApprove),
            PermissionMode::Interactive => Some(ProtocolPermissionMode::Interactive),
        }
    }

    pub(super) fn prepare_dispatch(
        &self,
        identity: &Identity,
        request: Dispatch,
    ) -> Result<(Job, PathBuf)> {
        let (job, root, _) = self.prepare_dispatch_common(identity, request, true)?;
        Ok((job, root))
    }

    pub(super) fn prepare_dispatch_common(
        &self,
        identity: &Identity,
        request: Dispatch,
        resolve_stack: bool,
    ) -> Result<(Job, PathBuf, Option<VerifyParentInfo>)> {
        if !self.registry.contains(&identity.session_id) {
            return Err(denied("the dispatching session has ended"));
        }
        let workspace = self.governance(identity)?.to_owned();
        let expected_kind = if request.role == Role::Verify {
            DispatchKind::Verify
        } else {
            DispatchKind::Initial
        };
        let kind = request.kind.unwrap_or(expected_kind);
        if !matches!(
            (request.role, kind),
            (Role::L3, DispatchKind::Initial | DispatchKind::Rework)
                | (Role::Verify, DispatchKind::Verify)
        ) {
            return Err(denied("dispatch role and kind are incompatible"));
        }
        if !identifier(&request.task_id)
            || request
                .batch_id
                .as_deref()
                .is_some_and(|id| !identifier(id))
            || request.tier == Tier::Light
        {
            return Err(HostError::invalid("invalid task ID, batch ID or task tier"));
        }
        let root = self
            .config
            .project(&workspace)
            .map_err(HostError::operation)?
            .path
            .clone();
        let execution = root
            .join(&request.execution_cwd)
            .canonicalize()
            .map_err(HostError::operation)?;
        if git::path_has_git_component(&request.execution_cwd)
            || git::path_has_git_component(&execution)
        {
            return Err(GuardrailError::new(
                ErrorCode::ErrDirtyWorktree,
                format!(
                    "execution directory {} must not be inside a .git directory",
                    execution.display()
                ),
            )
            .into());
        }
        let target_entry =
            self.target_workspace(&workspace, request.target_workspace.as_deref(), &execution)?;
        let target = target_entry.workspace.id.clone();
        let target_root = target_entry.workspace.path.clone();
        let mut chain = self.sessions[&identity.session_id].chain.clone();
        validate_call_chain(identity.role, &chain, &target)?;
        chain.push(target.clone());
        let past = self.read_events(Some(&workspace))?;
        let version = request.brief_version.parse::<BriefVersion>();
        let events: Vec<&Event> = past
            .iter()
            .map(|row| &row.event)
            .filter(|event| event.task_id == request.task_id)
            .collect();
        let verify_parent = if kind == DispatchKind::Verify {
            self.verification_parent(&events, request.parent_job_id.as_deref(), version.ok())
        } else {
            None
        };
        let default_paths = self
            .config
            .resolve_task_paths(
                &workspace,
                &request.task_id,
                version.unwrap_or(BriefVersion::FIRST),
            )
            .map_err(|error| match &error {
                ConfigError::Path { context, source } if context == &self.config.paths.brief => {
                    self.invalid_brief(
                        identity.role,
                        &format!("brief must resolve to a regular workspace file ({source})"),
                    )
                }
                _ => HostError::operation(error),
            })?;
        let canonical_root = resolve_absolute(&root).map_err(HostError::operation)?;
        let mut paths = default_paths.clone();
        if let Some(path) = &request.brief_path {
            paths.brief = self
                .artifact_path(&workspace, path, &default_paths.brief)
                .map_err(|_| {
                    self.invalid_brief(
                    identity.role,
                    "brief must name a regular file using the configured directory and extension",
                )
                })?;
            if request.report_path.is_none()
                && let (Some(brief_parent), Some(default_brief_parent)) =
                    (paths.brief.parent(), default_paths.brief.parent())
                && let Ok(Some(subproject)) = crate::paths::match_subproject_dir(
                    &canonical_root,
                    brief_parent,
                    default_brief_parent,
                    MAX_ARTIFACT_SUBPROJECT_DEPTH,
                )
            {
                let derived_report =
                    apply_subproject(&canonical_root, &subproject, &default_paths.report)?;
                let derived_verify =
                    apply_subproject(&canonical_root, &subproject, &default_paths.verify_report)?;
                paths.report =
                    self.artifact_path(&workspace, &derived_report, &default_paths.report)?;
                paths.verify_report =
                    self.artifact_path(&workspace, &derived_verify, &default_paths.verify_report)?;
            }
        }
        if let Some(path) = &request.report_path {
            if request.role == Role::Verify {
                paths.verify_report =
                    self.artifact_path(&workspace, path, &default_paths.verify_report)?;
            } else {
                paths.report = self.artifact_path(&workspace, path, &default_paths.report)?;
                let stem = paths
                    .report
                    .file_stem()
                    .and_then(std::ffi::OsStr::to_str)
                    .ok_or_else(|| HostError::invalid("invalid report filename"))?;
                let mut filename = OsString::from(format!("{stem}-verify"));
                if let Some(extension) = default_paths.verify_report.extension() {
                    filename.push(".");
                    filename.push(extension);
                }
                let verify_base = match (paths.report.parent(), default_paths.report.parent()) {
                    (Some(report_parent), Some(default_report_parent)) => {
                        match crate::paths::match_subproject_dir(
                            &canonical_root,
                            report_parent,
                            default_report_parent,
                            MAX_ARTIFACT_SUBPROJECT_DEPTH,
                        ) {
                            Ok(Some(prefix)) => apply_subproject(
                                &canonical_root,
                                &prefix,
                                &default_paths.verify_report,
                            )?,
                            _ => default_paths.verify_report.clone(),
                        }
                    }
                    _ => default_paths.verify_report.clone(),
                };
                paths.verify_report = self.artifact_path(
                    &workspace,
                    &verify_base.with_file_name(filename),
                    &default_paths.verify_report,
                )?;
            }
        }
        if let Some(parent) = verify_parent
            && let Some(report) = &parent.report_path
        {
            paths.report = self.artifact_path(&workspace, report, &default_paths.report)?;
            if request.report_path.is_none()
                && let (Some(report_parent), Some(default_report_parent)) =
                    (paths.report.parent(), default_paths.report.parent())
                && let Ok(subproject) = crate::paths::match_subproject_dir(
                    &canonical_root,
                    report_parent,
                    default_report_parent,
                    MAX_ARTIFACT_SUBPROJECT_DEPTH,
                )
            {
                let derived_verify = match subproject {
                    Some(prefix) => {
                        apply_subproject(&canonical_root, &prefix, &default_paths.verify_report)?
                    }
                    None => default_paths.verify_report.clone(),
                };
                paths.verify_report =
                    self.artifact_path(&workspace, &derived_verify, &default_paths.verify_report)?;
            }
        }
        let brief_prefix = artifact_subproject(&canonical_root, &paths.brief, &default_paths.brief);
        let subproject = brief_prefix.or_else(|| {
            if paths.brief != default_paths.brief || request.report_path.is_none() {
                return None;
            }
            artifact_subproject(
                &canonical_root,
                result_path(request.role, &paths),
                result_path(request.role, &default_paths),
            )
        });
        if let Some(subproject) = subproject {
            paths.evidence = self
                .config
                .resolve_subproject_evidence(
                    &workspace,
                    &request.task_id,
                    version.unwrap_or(BriefVersion::FIRST),
                    &subproject,
                    &default_paths.evidence,
                )
                .map_err(HostError::operation)?;
        }
        let report = result_path(request.role, &paths);
        if paths.report == paths.verify_report
            || paths.report == paths.brief
            || paths.verify_report == paths.brief
        {
            return Err(HostError::invalid(
                "the task brief and reports require distinct paths",
            ));
        }
        let history = self.history(&workspace, &request.task_id, &past);
        let version = validate_brief_version(
            DispatchRequest {
                kind,
                version: &request.brief_version,
                batch_id: request.batch_id.as_deref(),
                report_path: report,
            },
            &history,
            verify_parent.and_then(|parent| parent.brief_version),
            &root,
        )?;
        validate_brief_document(&paths.brief, request.role, kind)
            .map_err(|message| self.invalid_brief(identity.role, &message))?;
        if self.jobs.values().any(|job| {
            job.workspace == workspace
                && job.role != Role::L2Handoff
                && result_path(job.role, &job.paths) == report
                && (job.started.is_some() || job.phase == Phase::AwaitingApproval)
                && job.task != request.task_id
        }) {
            return Err(HostError::invalid(
                "report path is already reserved by another task",
            ));
        }
        let access = if request.role == Role::Verify {
            AccessMode::ReadOnly
        } else {
            request.access_mode.unwrap_or(AccessMode::Write)
        };
        if kind == DispatchKind::Rework {
            let retries = history
                .iter()
                .filter(|record| record.kind == DispatchKind::Rework)
                .map(|record| record.version)
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            if !history.iter().any(|record| {
                record.kind == kind
                    && record.version == version
                    && record.batch_id == request.batch_id.as_deref()
            }) {
                check_retry_limit(
                    identity.role,
                    u32::try_from(retries).unwrap_or(u32::MAX),
                    self.config.interactive_retry_limit,
                    self.config.handoff_retry_limit,
                )?;
            }
        }
        if identity.role == Role::L2Handoff
            && request.role == Role::L3
            && access == AccessMode::Write
        {
            let used = self
                .jobs
                .values()
                .filter(|job| {
                    job.caller_session == identity.session_id
                        && job.role == Role::L3
                        && job.access == AccessMode::Write
                        && (job.started.is_some() || job.phase == Phase::AwaitingApproval)
                })
                .count();
            let limit = self.config.handoff_retry_limit.saturating_add(1);
            if u32::try_from(used).unwrap_or(u32::MAX) >= limit {
                return Err(GuardrailError::new(
                    ErrorCode::ErrRetryLimit,
                    format!(
                        "L2_HANDOFF has used all {limit} allowed L3 write dispatches in this handoff"
                    ),
                )
                .into());
            }
        }
        let batch_key = request
            .batch_id
            .as_ref()
            .map(|batch| (identity.session_id.clone(), batch.clone()));
        if let Some(batch) = batch_key.as_ref().and_then(|key| self.batches.get(key))
            && (batch.sealed
                || batch.task != request.task_id
                || batch.version != version
                || batch.workspace != workspace
                || batch.mode != request.notify_mode)
        {
            return Err(HostError::invalid(
                "batch is closed or disagrees with the original dispatch",
            ));
        }
        let profile = request.profile.unwrap_or_else(|| match request.role {
            Role::Verify => verify_profile(&self.config, request.tier).into(),
            _ => "general".into(),
        });
        let stack = if resolve_stack {
            match verify_parent {
                Some(parent) => {
                    let mut overrides = request.stack_override.unwrap_or_default();
                    if let Some(model) = request.model_override.as_ref() {
                        // Do the heterogeneity check after applying the override.
                        if overrides.is_empty() {
                            overrides = configured_chain(&self.config.profiles, &profile, true)
                                .cloned()
                                .unwrap_or_default();
                        }
                        if overrides.is_empty() {
                            return Err(HostError::invalid(
                                "verification model override requires a configured route",
                            ));
                        }
                        for candidate in &mut overrides {
                            if candidate.model.as_ref() != Some(model) {
                                candidate.model_family = None;
                            }
                            candidate.model = Some(model.clone());
                        }
                    }
                    select_verify_candidate(
                        &self.config,
                        &profile,
                        parent.engine.as_deref().unwrap_or_default(),
                        parent.model_family.as_deref().unwrap_or(UNKNOWN_FAMILY),
                        Some(&overrides),
                    )
                }
                None => select_ordered_candidate(
                    &self.config,
                    &profile,
                    request.stack_override.as_deref(),
                    request.model_override.as_deref(),
                    request.role == Role::Verify,
                ),
            }
            .map_err(HostError::operation)?
        } else {
            SelectedStack {
                engine: "remote".into(),
                model: request.model_override,
                model_family: UNKNOWN_FAMILY.into(),
                thought_level: None,
            }
        };
        let verify_parent_info = verify_parent.map(|parent| VerifyParentInfo {
            engine: parent.engine.clone(),
            family: parent.model_family.clone(),
        });
        let local_host_id = self.config.effective_host_id(&self.options.host).to_owned();
        let verify_host = request
            .verify_host
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        if let Some(vh) = verify_host.as_deref()
            && vh != local_host_id
            && !self.config.peers.contains_key(vh)
        {
            return Err(HostError::invalid(format!(
                "unknown verify_host peer: {vh}"
            )));
        }
        let auto_verify =
            request.role == Role::L3 && request.auto_verify.unwrap_or(access == AccessMode::Write);
        if auto_verify
            && let Some(vh) = verify_host.as_deref()
            && vh != local_host_id
            && git::worktree_toplevel(self.options.path_env.as_deref(), &execution)?.is_none()
        {
            return Err(HostError::invalid(
                "remote verify_host requires execution_cwd to be inside a Git repository",
            ));
        }
        let job = Job {
            id: new_id("job")?,
            session_id: new_id("sess")?,
            caller_session: identity.session_id.clone(),
            workspace: workspace.clone(),
            target,
            role: request.role,
            task: request.task_id,
            version,
            tier: request.tier,
            kind,
            access,
            cwd: execution.clone(),
            lock_path: execution,
            paths,
            chain,
            stack,
            profile,
            proxy: request.proxy_override,
            batch: request.batch_id,
            parent: verify_parent.and_then(|parent| parent.job_id.clone()),
            auto_verify,
            verify_profile: request.verify_profile,
            verify_host,
            phase: Phase::AwaitingApproval,
            started: None,
            summary: request.summary,
            result: None,
            gap_replies: 0,
            block_epoch: 0,
            gap_notified_turn: None,
            startup_retries: 0,
            handoff: None,
            worktree_branch: None,
            created_worktree: None,
            verify_worktree: None,
            delivery_meta: None,
            read_only_snapshot: None,
        };
        Ok((job, target_root, verify_parent_info))
    }

    fn register_dispatch(
        &mut self,
        mut job: Job,
        mode: NotifyMode,
        pending: bool,
    ) -> Result<Value> {
        if !pending {
            self.start_job(&mut job)?;
        }
        self.register_batch_member(&job, mode);
        let response = self.dispatch_receipt(&job);
        self.jobs.insert(job.id.clone(), job);
        Ok(response)
    }

    fn pending_job(&self, job_id: &str) -> Result<&Job> {
        self.jobs
            .get(job_id)
            .filter(|job| job.phase == Phase::AwaitingApproval)
            .ok_or_else(|| HostError::invalid("job is not awaiting dispatch approval"))
    }

    fn confirm(&mut self, mut job: Job, allow: bool) -> Result<Value> {
        let job_id = job.id.clone();
        if allow {
            let receipt = if job.role == Role::L2Handoff {
                self.start_handoff_job(&mut job)?;
                self.handoff_receipt(&job)
            } else {
                validate_brief_document(&job.paths.brief, job.role, job.kind).map_err(
                    |message| self.invalid_brief(self.sessions[&job.caller_session].role, &message),
                )?;
                self.start_job(&mut job)?;
                self.dispatch_receipt(&job)
            };
            self.jobs.insert(job.id.clone(), job);
            return Ok(receipt);
        }
        let reason_text = if job.role == Role::L2Handoff {
            "handoff declined"
        } else {
            "dispatch declined"
        };
        let mut event = self.job_event(&job, EventKind::Aborted, None)?;
        event.reason_code = Some(ReasonCode::HumanGate);
        event.summary = Some(reason_text.into());
        event.brief_version = None;
        self.append(&job.workspace, &event)?;
        let mut result = JobResult::internal(ReasonCode::HumanGate, reason_text);
        result.aborted = true;
        self.finish(&job_id, result);
        Ok(json!({"ok":true,"job_id":job_id,"status":"rejected"}))
    }

    fn invalid_brief(&self, caller: Role, message: &str) -> HostError {
        HostError::invalid(format!(
            "{message}. Reread {} and fix the brief before retrying.",
            self.skill_path(caller).display()
        ))
    }

    pub(super) fn start_job(&mut self, job: &mut Job) -> Result<()> {
        let result = (|| {
            if job.role != Role::L2Handoff {
                for artifact in [
                    &job.paths.brief,
                    &job.paths.report,
                    &job.paths.verify_report,
                ] {
                    self.artifact_path(&job.workspace, artifact, artifact)?;
                }
            }
            if let Some(created) = &job.created_worktree {
                let source_root = created
                    .repo_root
                    .canonicalize()
                    .unwrap_or_else(|_| created.repo_root.clone());
                if self.locks.snapshot().iter().any(|lock| {
                    lock.access_mode == AccessMode::Write
                        && (lock.path.starts_with(&source_root)
                            || source_root.starts_with(&lock.path))
                }) {
                    return Err(GuardrailError::new(
                        ErrorCode::ErrWorkspaceLocked,
                        format!(
                            "{} has an active write lock during handoff worktree creation",
                            source_root.display()
                        ),
                    )
                    .into());
                }
            }
            job.access = self
                .locks
                .acquire(&job.lock_path, &job.id, job.role, job.access)?;
            let path_env = self.options.path_env.as_deref();
            if job.role != Role::L2Handoff && job.access == AccessMode::Write {
                // Re-verify Git cleanliness and worktree root under the workspace lock to eliminate
                // TOCTOU races between checkout preparation and lock acquisition.
                let (toplevel, branch) = git::ensure_clean_write_target(path_env, &job.cwd)?;
                let expected_lock = toplevel.unwrap_or_else(|| job.cwd.clone());
                let expected_lock = expected_lock.canonicalize().unwrap_or(expected_lock);
                let held_lock = job
                    .lock_path
                    .canonicalize()
                    .unwrap_or_else(|_| job.lock_path.clone());
                if expected_lock != held_lock {
                    return Err(GuardrailError::new(
                        ErrorCode::ErrDirtyWorktree,
                        format!(
                            "git worktree root for {} changed during dispatch preparation",
                            job.cwd.display()
                        ),
                    )
                    .into());
                }
                if job.created_worktree.is_none() {
                    job.worktree_branch = branch;
                }
            }
            let tier = match job.tier {
                Tier::Strict => "strict",
                Tier::Standard => "standard",
                Tier::Light => "light",
            };
            ensure_light_header(
                &job.paths.brief,
                LightHeader {
                    task_id: &job.task,
                    brief_version: job.version,
                    date: current_date(),
                    kind: HeaderKind::Brief { tier },
                },
            )
            .map_err(HostError::operation)?;
            if job.access == AccessMode::ReadOnly || job.role == Role::Verify {
                let report = result_path(job.role, &job.paths);
                let evidence = &job.paths.evidence;
                job.read_only_snapshot =
                    git::capture_read_only_snapshot(path_env, &job.cwd, report, evidence)?
                        .map(Arc::new);
            }
            self.spawn(SessionLaunch {
                id: &job.session_id,
                role: job.role,
                workspace: &job.target,
                cwd: &job.cwd,
                stack: &job.stack,
                proxy_override: &job.proxy,
                chain: &job.chain,
                job: Some(job),
                label: None,
                external_id: None,
                permission_mode: self.inherited_permission_mode(&job.caller_session),
                reuse_history: false,
            })?;
            let kind = if job.role == Role::Verify {
                EventKind::VerifyStarted
            } else {
                EventKind::Dispatched
            };
            let mut event = self.job_event(job, kind, None)?;
            event.summary.clone_from(&job.summary);
            // Reserve the path in the ledger so a later host restart can enforce version history.
            event.report_path =
                Some(self.ledger_report_path(&job.workspace, result_path(job.role, &job.paths))?);
            self.append(&job.workspace, &event)?;
            job.started = Some(Instant::now());
            job.phase = Phase::Running;
            Ok(())
        })();
        if result.is_err() {
            self.discard_launch(&job.session_id);
            self.locks.release(&job.id);
        } else {
            self.activate_protocol(&job.session_id);
        }
        result
    }

    pub(super) fn restart_job_session(
        &mut self,
        job_id: &str,
        previous_permission_mode: Option<ProtocolPermissionMode>,
    ) -> Result<()> {
        let mut job = self
            .jobs
            .get(job_id)
            .cloned()
            .ok_or_else(|| HostError::invalid("unknown job"))?;
        let new_session_id = new_id("sess")?;
        job.session_id = new_session_id.clone();
        job.startup_retries = job.startup_retries.saturating_add(1);
        let permission_mode = self
            .inherited_permission_mode(&job.caller_session)
            .or(previous_permission_mode);
        let result = self.spawn(SessionLaunch {
            id: &job.session_id,
            role: job.role,
            workspace: &job.target,
            cwd: &job.cwd,
            stack: &job.stack,
            proxy_override: &job.proxy,
            chain: &job.chain,
            job: Some(&job),
            label: None,
            external_id: None,
            permission_mode,
            reuse_history: false,
        });
        if result.is_err() {
            self.discard_launch(&new_session_id);
            return result;
        }
        if let Some(live) = self.jobs.get_mut(job_id) {
            live.session_id = new_session_id.clone();
            live.startup_retries = job.startup_retries;
        }
        self.activate_protocol(&new_session_id);
        Ok(())
    }

    fn target_workspace(
        &self,
        workspace: &str,
        target: Option<&str>,
        cwd: &Path,
    ) -> Result<&ExecutionWorkspace> {
        let mut candidates = self
            .config
            .level3
            .iter()
            .filter(|entry| {
                let root = entry
                    .workspace
                    .path
                    .canonicalize()
                    .unwrap_or_else(|_| entry.workspace.path.clone());
                entry.level2 == workspace
                    && target.is_none_or(|target| entry.workspace.id == target)
                    && (cwd.starts_with(&root) || git::linked_worktree(cwd, &root))
            })
            .collect::<Vec<_>>();
        candidates
            .sort_by_key(|entry| std::cmp::Reverse(entry.workspace.path.components().count()));
        candidates
            .first()
            .copied()
            .ok_or_else(|| denied("execution directory is outside the caller's level3 workspace"))
    }

    fn verification_parent<'a>(
        &self,
        events: &[&'a Event],
        parent_job_id: Option<&str>,
        version: Option<BriefVersion>,
    ) -> Option<&'a Event> {
        let mut candidates = events.iter().rev().copied().filter(|event| {
            event.role == Role::L3
                && event.event == EventKind::Delivered
                && event.brief_version == version
                && event
                    .job_id
                    .as_deref()
                    .is_some_and(|id| parent_job_id.is_none_or(|parent| id == parent))
        });
        let result = candidates.next()?;
        (parent_job_id.is_some() || candidates.next().is_none()).then_some(result)
    }

    fn history<'a>(
        &'a self,
        workspace: &str,
        task: &str,
        past: &'a [ScopedEvent],
    ) -> Vec<DispatchRecord<'a>> {
        let mut history = Vec::new();
        for row in past
            .iter()
            .filter(|row| row.workspace == workspace && row.event.task_id == task)
        {
            let event = &row.event;
            if let (Some(version), Some(path)) = (event.brief_version, event.report_path.as_deref())
            {
                let kind = match event.event {
                    EventKind::VerifyStarted => DispatchKind::Verify,
                    EventKind::Dispatched if version == BriefVersion::FIRST => {
                        DispatchKind::Initial
                    }
                    EventKind::Dispatched => DispatchKind::Rework,
                    _ => continue,
                };
                if !history
                    .iter()
                    .any(|row: &DispatchRecord<'_>| row.report_path == path)
                {
                    history.push(DispatchRecord {
                        kind,
                        version,
                        batch_id: event.batch_id.as_deref(),
                        report_path: path,
                    });
                }
            }
        }
        for job in self.jobs.values().filter(|job| {
            job.workspace == workspace
                && job.task == task
                && job.role != Role::L2Handoff
                && (job.started.is_some() || job.phase == Phase::AwaitingApproval)
        }) {
            let report_path = result_path(job.role, &job.paths);
            if !history.iter().any(|row| row.report_path == report_path) {
                history.push(DispatchRecord {
                    kind: job.kind,
                    version: job.version,
                    batch_id: job.batch.as_deref(),
                    report_path,
                });
            }
        }
        history
    }

    pub(super) fn artifact_path(
        &self,
        workspace: &str,
        path: &Path,
        template: &Path,
    ) -> Result<PathBuf> {
        let root = &self
            .config
            .project(workspace)
            .map_err(HostError::operation)?
            .path;
        let canonical_root = resolve_absolute(root).map_err(HostError::operation)?;
        let path =
            crate::paths::resolve_artifact(&canonical_root, path).map_err(HostError::operation)?;
        let (Some(candidate_parent), Some(template_parent)) = (path.parent(), template.parent())
        else {
            return Err(HostError::invalid(
                "artifact must use the configured directory and file extension",
            ));
        };
        if crate::paths::match_subproject_dir(
            &canonical_root,
            candidate_parent,
            template_parent,
            MAX_ARTIFACT_SUBPROJECT_DEPTH,
        )
        .is_err()
            || path.extension().and_then(std::ffi::OsStr::to_str)
                != template.extension().and_then(std::ffi::OsStr::to_str)
        {
            return Err(HostError::invalid(
                "artifact must use the configured directory and file extension",
            ));
        }
        Ok(path)
    }
}

const MAX_ARTIFACT_SUBPROJECT_DEPTH: usize = 3;

fn artifact_subproject(root: &Path, path: &Path, default: &Path) -> Option<PathBuf> {
    crate::paths::match_subproject_dir(
        root,
        path.parent()?,
        default.parent()?,
        MAX_ARTIFACT_SUBPROJECT_DEPTH,
    )
    .ok()
    .flatten()
}

fn apply_subproject(root: &Path, subproject: &Path, default_path: &Path) -> Result<PathBuf> {
    let relative = default_path
        .strip_prefix(root)
        .map_err(HostError::operation)?;
    Ok(root.join(subproject).join(relative))
}

pub(super) fn dispatch(
    state: &Arc<Mutex<State>>,
    identity: &Identity,
    request: Dispatch,
) -> Result<Value> {
    let target_host = request
        .target_host
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if let Some(peer_id) = target_host {
        let local_host_id = {
            let guard = state.lock().unwrap();
            guard
                .config
                .effective_host_id(&guard.options.host)
                .to_owned()
        };
        if peer_id != local_host_id {
            return remote_dispatch::dispatch_remote(state, identity, request, peer_id);
        }
    }
    let deadline = Instant::now() + crate::bus::DISPATCH_TIMEOUT - Duration::from_secs(5);
    let mode = request.notify_mode;
    let (job, root, pending, path_env, verify_commit_target) = {
        let state = state.lock().unwrap();
        let (job, root) = state.prepare_dispatch(identity, request.clone())?;
        let verify_commit_target = if job.role == Role::Verify
            && let Some(parent_id) = job.parent.as_deref()
        {
            state.remote_jobs.get(parent_id).and_then(|meta| {
                meta.result_head_commit.as_ref().map(|sha| {
                    (
                        meta.repo_root.clone(),
                        meta.repo_subdir.clone(),
                        sha.clone(),
                        state.data_dir.clone(),
                    )
                })
            })
        } else {
            None
        };
        (
            job,
            root,
            state.config.confirm_before_dispatch,
            state.options.path_env.clone(),
            verify_commit_target,
        )
    };
    let mut prepared = prepare_checkout(&job, &root, identity.role, path_env.as_deref(), !pending)?;
    if !pending && let Some((repo_root, repo_subdir, commit_sha, data_dir)) = verify_commit_target {
        let wt = remote_dispatch::create_local_verify_worktree(
            path_env.as_deref(),
            data_dir.as_deref(),
            &repo_root,
            repo_subdir.as_deref(),
            &job.task,
            &job.id,
            &commit_sha,
        )?;
        prepared.verify_worktree = Some(wt);
    }
    let result = (|| {
        let mut state = state.lock().unwrap();
        let (mut current, current_root) = state.prepare_dispatch(identity, request)?;
        if Instant::now() >= deadline
            || pending != state.config.confirm_before_dispatch
            || current.cwd != job.cwd
            || current.target != job.target
            || current.access != job.access
            || current_root != root
        {
            return Err(HostError::invalid(
                "dispatch changed during checkout preparation; retry",
            ));
        }
        prepared.apply(&mut current);
        state.register_dispatch(current, mode, pending)
    })();
    if result.is_err() {
        prepared.rollback(path_env.as_deref());
    }
    result
}

pub(super) fn confirm_dispatch(
    state: &Arc<Mutex<State>>,
    job_id: &str,
    allow: bool,
) -> Result<Value> {
    {
        let guard = state.lock().unwrap();
        if guard.pending_open_sessions.contains_key(job_id) {
            drop(guard);
            return open_session::confirm_open_session(state, job_id, allow);
        }
        if guard.is_remote_job(job_id) {
            drop(guard);
            return remote_dispatch::confirm_remote_dispatch(state, job_id, allow);
        }
    }
    let (job, caller, root, path_env, verify_commit_target) = {
        let mut state = state.lock().unwrap();
        let job = state.pending_job(job_id)?.clone();
        if !allow {
            return state.confirm(job, false);
        }
        let caller = state
            .sessions
            .get(&job.caller_session)
            .filter(|_| state.registry.contains(&job.caller_session))
            .ok_or_else(|| HostError::invalid("the dispatching session has ended"))?
            .role;
        if job.role == Role::L2Handoff {
            return state.confirm(job, true);
        }
        let root = state
            .target_workspace(&job.workspace, Some(&job.target), &job.cwd)?
            .workspace
            .path
            .clone();
        let verify_commit_target = if job.role == Role::Verify
            && let Some(parent_id) = job.parent.as_deref()
        {
            state.remote_jobs.get(parent_id).and_then(|meta| {
                meta.result_head_commit.as_ref().map(|sha| {
                    (
                        meta.repo_root.clone(),
                        meta.repo_subdir.clone(),
                        sha.clone(),
                        state.data_dir.clone(),
                    )
                })
            })
        } else {
            None
        };
        (
            job,
            caller,
            root,
            state.options.path_env.clone(),
            verify_commit_target,
        )
    };
    let mut prepared = prepare_checkout(&job, &root, caller, path_env.as_deref(), true)?;
    if let Some((repo_root, repo_subdir, commit_sha, data_dir)) = verify_commit_target {
        let wt = remote_dispatch::create_local_verify_worktree(
            path_env.as_deref(),
            data_dir.as_deref(),
            &repo_root,
            repo_subdir.as_deref(),
            &job.task,
            &job.id,
            &commit_sha,
        )?;
        prepared.verify_worktree = Some(wt);
    }
    let result = (|| {
        let mut state = state.lock().unwrap();
        let mut current = state.pending_job(job_id)?.clone();
        if !state.registry.contains(&current.caller_session)
            || current.cwd.canonicalize().map_err(HostError::operation)? != job.cwd
            || state
                .target_workspace(&current.workspace, Some(&current.target), &current.cwd)?
                .workspace
                .path
                != root
        {
            return Err(HostError::invalid(
                "dispatch changed during checkout preparation; retry",
            ));
        }
        prepared.apply(&mut current);
        state.confirm(current, true)
    })();
    if result.is_err() {
        prepared.rollback(path_env.as_deref());
    }
    result
}

struct PreparedCheckout {
    branch: Option<String>,
    created: Option<git::WorktreeCreation>,
    verify_worktree: Option<git::RemoteWorktree>,
    lock_path: Option<PathBuf>,
}

impl PreparedCheckout {
    fn apply(&self, job: &mut Job) {
        job.worktree_branch.clone_from(&self.branch);
        if let Some(created) = &self.created {
            job.cwd.clone_from(&created.execution_cwd);
            job.worktree_branch = Some(created.branch.clone());
            job.created_worktree = Some(created.clone());
        }
        if let Some(wt) = &self.verify_worktree {
            job.cwd.clone_from(&wt.execution_cwd);
            job.lock_path.clone_from(&wt.worktree_dir);
            job.verify_worktree = Some(wt.clone());
        } else if let Some(lock_path) = &self.lock_path {
            job.lock_path.clone_from(lock_path);
        }
    }

    fn rollback(&self, path_env: Option<&std::ffi::OsStr>) {
        if let Some(created) = &self.created {
            git::rollback_isolated_worktree(path_env, created);
        }
        if let Some(wt) = &self.verify_worktree {
            git::cleanup_remote_worktree(
                path_env,
                &wt.repo_root,
                &wt.worktree_dir,
                wt.branch.as_deref(),
                wt.incoming_ref.as_deref(),
            );
        }
    }
}

fn prepare_checkout(
    job: &Job,
    root: &Path,
    caller: Role,
    path_env: Option<&std::ffi::OsStr>,
    start: bool,
) -> Result<PreparedCheckout> {
    let mut prepared = PreparedCheckout {
        branch: None,
        created: None,
        verify_worktree: None,
        lock_path: None,
    };
    if job.access == AccessMode::ReadOnly {
        prepared.lock_path = git::worktree_toplevel(path_env, &job.cwd)?;
        return Ok(prepared);
    }
    if caller == Role::L2Handoff {
        match git::plan_handoff_write(path_env, &job.cwd, root)? {
            git::WorktreePlan::ReuseLinked { branch } => {
                prepared.branch = branch;
                prepared.lock_path = git::worktree_toplevel(path_env, &job.cwd)?;
            }
            git::WorktreePlan::DirectNonGit => {}
            git::WorktreePlan::CreateIsolated { repo_root, subdir } if start => {
                let created =
                    git::create_isolated_worktree(path_env, &repo_root, &subdir, &job.task)?;
                prepared.lock_path = Some(
                    created
                        .worktree_dir
                        .canonicalize()
                        .unwrap_or_else(|_| created.worktree_dir.clone()),
                );
                prepared.created = Some(created);
            }
            git::WorktreePlan::CreateIsolated { repo_root, .. } => {
                prepared.lock_path = Some(repo_root);
            }
        }
    } else {
        let (toplevel, branch) = git::ensure_clean_write_target(path_env, &job.cwd)?;
        prepared.branch = branch;
        prepared.lock_path = toplevel;
    }
    Ok(prepared)
}

pub(super) fn result_path(role: Role, paths: &TaskPaths) -> &Path {
    if role == Role::Verify {
        &paths.verify_report
    } else {
        &paths.report
    }
}

pub(super) fn verify_profile(config: &Config, tier: Tier) -> &'static str {
    if tier == Tier::Strict && config.profiles.contains_key("verify_strict") {
        "verify_strict"
    } else if tier == Tier::Standard && config.profiles.contains_key("verify_standard") {
        "verify_standard"
    } else {
        VERIFY_PROFILE
    }
}

impl State {
    fn dispatch_receipt(&self, job: &Job) -> Value {
        let observed = self.observed(job);
        json!({
            "ok":true,"job_id":job.id,"batch_id":job.batch,"status":job.phase.as_str(),
            "engine":job.stack.engine,"model":observed.model,"requested_model":job.stack.model,"session_id":job.session_id,"engine_session_id":observed.engine_session_id,"usage":observed.usage,
            "execution_cwd":job.cwd,"worktree_branch":job.worktree_branch
        })
    }
}
