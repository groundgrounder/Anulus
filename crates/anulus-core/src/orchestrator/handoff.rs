//! Cross-workspace L2 -> L2_HANDOFF orchestration.

use super::*;
use crate::guardrails::validate_call_chain;

#[derive(Clone, Debug)]
pub(super) struct HandoffMeta {
    pub origin: String,
    pub path: PathBuf,
    pub kind: protocol::HandoffKind,
}

impl State {
    pub(super) fn handoff(
        &mut self,
        identity: &Identity,
        request: protocol::Handoff,
    ) -> Result<Value> {
        let origin = self.governance(identity)?.to_owned();
        let target_ws = self
            .config
            .level2
            .iter()
            .find(|workspace| workspace.id == request.target_workspace)
            .cloned()
            .ok_or_else(|| {
                HostError::invalid("target_workspace must be a configured level2 workspace")
            })?;
        let mut chain = self.sessions[&identity.session_id].chain.clone();
        validate_call_chain(identity.role, &chain, &target_ws.id)?;
        chain.push(target_ws.id.clone());

        let origin_root = self
            .config
            .project(&origin)
            .map_err(HostError::operation)?
            .path
            .clone();
        let canonical_origin = resolve_absolute(&origin_root).map_err(HostError::operation)?;
        let handoffs_dir = canonical_origin.join("handoffs");
        let resolved_handoff =
            crate::paths::resolve_artifact(&canonical_origin, &request.handoff_path).map_err(
                |_| HostError::invalid("handoff_path must stay inside the origin workspace"),
            )?;
        let Some(handoff_parent) = resolved_handoff.parent() else {
            return Err(HostError::invalid(
                "handoff_path must reside under handoffs/",
            ));
        };
        if crate::paths::match_subproject_dir(&canonical_origin, handoff_parent, &handoffs_dir, 2)
            .is_err()
            || resolved_handoff
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                != Some("md")
            || !fs::symlink_metadata(&resolved_handoff).is_ok_and(|meta| meta.is_file())
        {
            return Err(HostError::invalid(
                "handoff_path must be an existing .md file under the origin workspace's handoffs/ directory",
            ));
        }

        let profile = if self.config.profiles.contains_key("handoff") {
            "handoff"
        } else {
            "general"
        }
        .to_owned();
        let stack = select_l3_candidate(&self.config, &profile, None, None)
            .map_err(HostError::operation)?;

        let task_id = format!("HO-{}", random_hex::<4>().map_err(HostError::operation)?);
        let paths = self
            .config
            .resolve_task_paths(&target_ws.id, &task_id, BriefVersion::FIRST)
            .map_err(HostError::operation)?;
        let mut job = Job {
            id: new_id("job")?,
            session_id: new_id("sess")?,
            caller_session: identity.session_id.clone(),
            workspace: target_ws.id.clone(),
            target: target_ws.id.clone(),
            role: Role::L2Handoff,
            task: task_id,
            version: BriefVersion::FIRST,
            tier: Tier::Standard,
            kind: DispatchKind::Initial,
            access: AccessMode::Write,
            cwd: target_ws.path.clone(),
            lock_path: target_ws.path,
            paths,
            chain,
            stack,
            profile,
            proxy: ProxyOverride::FollowRules,
            batch: None,
            parent: None,
            auto_verify: false,
            verify_profile: None,
            verify_host: None,
            phase: Phase::AwaitingApproval,
            started: None,
            summary: request.summary,
            result: None,
            gap_replies: 0,
            block_epoch: 0,
            gap_notified_turn: None,
            startup_retries: 0,
            handoff: Some(HandoffMeta {
                origin,
                path: resolved_handoff,
                kind: request.kind,
            }),
            created_worktree: None,
            verify_worktree: None,
            worktree_branch: None,
            delivery_meta: None,
            read_only_snapshot: None,
        };

        if !self.config.confirm_before_dispatch {
            self.start_handoff_job(&mut job)?;
        }
        let receipt = self.handoff_receipt(&job);
        self.jobs.insert(job.id.clone(), job);
        Ok(receipt)
    }

    pub(super) fn start_handoff_job(&mut self, job: &mut Job) -> Result<()> {
        let result = (|| {
            self.spawn(SessionLaunch {
                id: &job.session_id,
                role: Role::L2Handoff,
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
            let mut event = self.job_event(job, EventKind::HandoffStarted, None)?;
            event.summary = job.summary.clone().or_else(|| {
                job.handoff
                    .as_ref()
                    .map(|meta| format!("handoff ({}) from {}", meta.kind.as_str(), meta.origin))
            });
            self.append(&job.workspace, &event)?;
            job.started = Some(Instant::now());
            job.phase = Phase::Running;
            Ok(())
        })();
        if result.is_err() {
            self.discard_launch(&job.session_id);
        } else {
            self.activate_protocol(&job.session_id);
        }
        result
    }
}

impl State {
    pub(super) fn handoff_receipt(&self, job: &Job) -> Value {
        let meta = job.handoff.as_ref();
        let observed = self.observed(job);
        json!({
            "ok": true,
            "job_id": job.id,
            "task_id": job.task,
            "status": job.phase.as_str(),
            "origin_workspace": meta.map(|item| item.origin.as_str()),
            "target_workspace": job.target,
            "handoff_path": meta.map(|item| &item.path),
            "kind": meta.map(|item| item.kind.as_str()),
            "engine": job.stack.engine,
            "model": observed.model,
            "requested_model": job.stack.model,
            "usage": observed.usage,
            "session_id": job.session_id,
            "engine_session_id": observed.engine_session_id,
        })
    }
}
