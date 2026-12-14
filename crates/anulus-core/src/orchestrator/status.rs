use super::*;
use crate::{
    ledger::{
        ActiveJob, LedgerDirectory, LedgerFile, Plan, ScopedEvent, derive_task_state, event_order,
        read_ledgers, read_workspace_ledgers,
    },
    stats::{StatsFilter, aggregate},
};
use std::collections::BTreeSet;

struct CachedLedgerFile {
    modified: SystemTime,
    len: u64,
    events: Vec<Event>,
}

#[derive(Default)]
pub(super) struct LedgerCache {
    files: BTreeMap<PathBuf, CachedLedgerFile>,
    pub(super) reads: usize,
}

impl LedgerCache {
    pub(super) fn invalidate(&mut self, path: &Path) {
        self.files.remove(path);
    }

    fn read_directories(&mut self, sources: &[LedgerDirectory<'_>]) -> Result<Vec<ScopedEvent>> {
        let mut discovered = Vec::new();
        for source in sources {
            let entries = match fs::read_dir(source.directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(HostError::operation(error)),
            };
            for entry in entries {
                let entry = entry.map_err(HostError::operation)?;
                let path = entry.path();
                if path
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
                {
                    let kind = entry.file_type().map_err(HostError::operation)?;
                    if kind.is_file() || (kind.is_symlink() && path.is_file()) {
                        discovered.push((source.workspace.to_owned(), path));
                    }
                }
            }
        }
        discovered.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let scanned_dirs: BTreeSet<&Path> = sources.iter().map(|source| source.directory).collect();
        let active_paths: BTreeSet<&Path> =
            discovered.iter().map(|(_, path)| path.as_path()).collect();
        self.files.retain(|path, _| {
            !path.parent().is_some_and(|dir| scanned_dirs.contains(dir))
                || active_paths.contains(path.as_path())
        });
        let mut seen = BTreeSet::new();
        let mut events = Vec::new();
        for (workspace, path) in discovered {
            let meta = fs::metadata(&path).map_err(HostError::operation)?;
            let modified = meta.modified().map_err(HostError::operation)?;
            let len = meta.len();
            let hit = self
                .files
                .get(&path)
                .is_some_and(|entry| entry.modified == modified && entry.len == len);
            if !hit {
                let loaded = read_ledgers(&[LedgerFile {
                    workspace: &workspace,
                    path: &path,
                }])
                .map_err(HostError::operation)?;
                self.reads += 1;
                self.files.insert(
                    path.clone(),
                    CachedLedgerFile {
                        modified,
                        len,
                        events: loaded.into_iter().map(|row| row.event).collect(),
                    },
                );
            }
            if let Some(cached) = self.files.get(&path) {
                for event in &cached.events {
                    if seen.insert(event.event_id.clone()) {
                        events.push(ScopedEvent {
                            workspace: workspace.clone(),
                            event: event.clone(),
                        });
                    }
                }
            }
        }
        events.sort_by(|a, b| event_order(&a.event, &b.event));
        Ok(events)
    }
}

/// Read the ledgers from the configured planning workspaces, without a host or PTY.
pub fn read_configured_ledgers(
    config: &Config,
    workspace: Option<&str>,
) -> Result<Vec<ScopedEvent>> {
    let paths = ledger_directories(config, workspace)?;
    let directories = paths
        .iter()
        .map(|(workspace, directory)| LedgerDirectory {
            workspace,
            directory,
        })
        .collect::<Vec<_>>();
    read_workspace_ledgers(&directories).map_err(HostError::operation)
}

fn ledger_directories<'a>(
    config: &'a Config,
    workspace: Option<&str>,
) -> Result<Vec<(&'a str, PathBuf)>> {
    if let Some(id) = workspace {
        config.project(id).map_err(HostError::operation)?;
    }
    std::iter::once(&config.level1)
        .chain(&config.level2)
        .filter(|project| workspace.is_none_or(|id| id == project.id))
        .map(|project| {
            let path = config
                .resolve_ledger_path(&project.id, "host")
                .map_err(HostError::operation)?;
            let parent = path
                .parent()
                .ok_or_else(|| HostError::invalid("ledger requires a parent directory"))?;
            Ok((project.id.as_str(), parent.to_owned()))
        })
        .collect()
}

impl State {
    pub(super) fn read_events(&self, workspace: Option<&str>) -> Result<Vec<ScopedEvent>> {
        let paths = ledger_directories(&self.config, workspace)?;
        let directories = paths
            .iter()
            .map(|(workspace, directory)| LedgerDirectory {
                workspace,
                directory,
            })
            .collect::<Vec<_>>();
        self.ledger_cache
            .lock()
            .unwrap()
            .read_directories(&directories)
    }

    pub(super) fn status(&self, identity: &Identity, request: Status) -> Result<Value> {
        let own = self.governance(identity)?;
        let own_job = self.sessions[&identity.session_id].job_id.as_deref();
        let leaf = matches!(identity.role, Role::L3 | Role::Verify);
        let global = identity.role == Role::L1;
        let own_project = if leaf {
            self.config
                .level3
                .iter()
                .find(|entry| entry.workspace.id == own)
                .map(|entry| entry.level2.as_str())
                .unwrap_or(own)
        } else {
            own
        };
        if !global
            && request
                .workspace
                .as_deref()
                .is_some_and(|id| id != own_project && id != own)
        {
            return Err(denied("status is restricted to the caller's workspace"));
        }
        if leaf
            && (request.batch_id.is_some()
                || request
                    .job_id
                    .as_deref()
                    .is_some_and(|id| Some(id) != own_job))
        {
            return Err(denied("status is restricted to the caller's job"));
        }
        let scope = if global {
            request.workspace.as_deref()
        } else {
            Some(own_project)
        };
        let mut events = self.read_events(scope)?;
        if leaf {
            events.retain(|row| own_job.is_some() && row.event.job_id.as_deref() == own_job);
        }
        let is_outbound_handoff = |job: &Job| {
            identity.role == Role::L2Interactive
                && job.role == Role::L2Handoff
                && job
                    .handoff
                    .as_ref()
                    .is_some_and(|meta| meta.origin == own_project)
        };
        let matches_job = |job: &&Job| {
            (scope.is_none_or(|id| id == job.workspace) || is_outbound_handoff(job))
                && (!leaf || own_job == Some(&job.id))
                && request.job_id.as_ref().is_none_or(|id| *id == job.id)
                && request
                    .batch_id
                    .as_ref()
                    .is_none_or(|id| job.batch.as_ref() == Some(id))
                && request
                    .task_id
                    .as_ref()
                    .is_none_or(|task| *task == job.task)
        };
        let jobs: Vec<_> = self.jobs.values().filter(matches_job).collect();
        let active: Vec<_> = jobs
            .iter()
            .filter(|job| {
                scope.is_none_or(|id| id == job.workspace)
                    && matches!(
                        job.phase,
                        Phase::AwaitingApproval | Phase::Running | Phase::GapBlocked
                    )
            })
            .map(|job| ActiveJob {
                workspace: &job.workspace,
                task_id: &job.task,
                job_id: &job.id,
                brief_version: job.version,
                awaiting_approval: job.phase == Phase::AwaitingApproval
                    || self.pool.get(&job.session_id).is_some_and(|session| {
                        session
                            .snapshot_with_indicator(self.config.approval.indicator)
                            .awaiting_approval
                    }),
            })
            .collect();
        let indicator = self.config.approval.indicator;
        let snapshots: Vec<_> = jobs.iter().map(|job| {
            let live = self.pool.get(&job.session_id);
            let recorded = job.result.as_ref().map(|result| result.observed.clone());
            let observed = if job.phase == Phase::Complete { recorded.unwrap_or_default() } else {
                live.map(|pty| self.observe_session(&job.session_id, pty)).or(recorded).unwrap_or_default()
            };
            let pty_snapshot = live.map(|pty| pty.snapshot_with_indicator(indicator));
            json!({
                "job_id":job.id, "task_id":job.task, "workspace":job.workspace, "target_workspace":job.target,
                "origin_workspace":job.handoff.as_ref().map(|meta| meta.origin.as_str()),
                "handoff_path":job.handoff.as_ref().map(|meta| &meta.path),
                "handoff_kind":job.handoff.as_ref().map(|meta| meta.kind.as_str()),
                "execution_cwd":job.cwd, "worktree_branch":job.worktree_branch,
                "role":job.role, "status":job.phase.as_str(), "brief_version":(job.role != Role::L2Handoff).then_some(job.version),
                "batch_id":job.batch, "parent_job_id":job.parent, "access_mode":(job.role != Role::L2Handoff).then_some(job.access),
                "session_id":job.session_id,"engine_session_id":observed.engine_session_id,
                "engine":job.stack.engine,"model":observed.model, "requested_model":job.stack.model,
                "call_chain":job.chain, "pty":pty_snapshot,
                "awaiting_approval":job.phase == Phase::AwaitingApproval || pty_snapshot.as_ref().is_some_and(|pty| pty.awaiting_approval),
                "outcome":job.result.as_ref().map(|result| json!({
                    "status":result.wire_status(),"reason_code":result.reason,"summary":result.summary,"report_path":result.report,
                    "l3_report":result.l3_report, "verify_report":result.verify_report,
                })),
                "diagnostic":self.diagnostics.get(&job.id).or_else(|| self.diagnostics.get(&job.session_id)),
            })
        }).collect();
        let batches: Vec<_> = if leaf {
            Vec::new()
        } else {
            self.batches.iter().filter(|((_, id), batch)| {
                scope.is_none_or(|workspace| batch.workspace == workspace)
                    && request.batch_id.as_ref().is_none_or(|requested| requested == id)
            }).map(|((_, id), batch)| json!({
                "batch_id":id, "task_id":batch.task, "workspace":batch.workspace, "brief_version":batch.version,
                "total":batch.members.len(), "complete":batch.members.iter().filter(|id| self.jobs[*id].phase == Phase::Complete).count(),
                "notified":batch.notified,
            })).collect()
        };
        let mut locks = self.locks.snapshot();
        if !global {
            locks.retain(|lock| {
                self.jobs.get(&lock.job_id).is_some_and(|job| {
                    job.workspace == own_project && (!leaf || Some(job.id.as_str()) == own_job)
                })
            });
        }
        let projects = if leaf {
            Vec::new()
        } else {
            self.plan_status(scope, &request, &events, &active)?
        };
        let sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|(id, session)| {
                if leaf {
                    *id == &identity.session_id
                } else {
                    scope.is_none_or(|workspace| workspace == session.workspace)
                        || session
                            .job_id
                            .as_ref()
                            .is_some_and(|id| jobs.iter().any(|job| job.id == *id))
                }
            })
            .filter_map(|(id, session)| {
                let live = self.pool.get(id)?;
                let observed = self.observe_session(id, live);
                Some(
                    json!({"session_id":id, "label":session.label, "role":session.role, "workspace":session.workspace,
                "job_id":session.job_id, "call_chain":session.chain, "pty":live.snapshot_with_indicator(indicator),
                "engine_session_id":observed.engine_session_id, "model":observed.model, "usage":observed.usage}),
                )
            })
            .collect();
        let filtered_events: Vec<_> = events
            .iter()
            .filter(|row| {
                let event = &row.event;
                request
                    .job_id
                    .as_deref()
                    .is_none_or(|id| event.job_id.as_deref() == Some(id))
                    && request
                        .batch_id
                        .as_deref()
                        .is_none_or(|id| event.batch_id.as_deref() == Some(id))
                    && request
                        .task_id
                        .as_deref()
                        .is_none_or(|id| id == event.task_id)
            })
            .collect();
        let next_brief_version = jobs
            .iter()
            .filter(|job| {
                job.role != Role::L2Handoff
                    && scope.is_none_or(|id| id == job.workspace)
                    && (job.started.is_some() || job.phase == Phase::AwaitingApproval)
            })
            .map(|job| job.version)
            .chain(
                filtered_events
                    .iter()
                    .filter_map(|row| row.event.brief_version),
            )
            .max()
            .map_or(Some(BriefVersion::FIRST), BriefVersion::next);
        let mut response = json!({
            "ok":true, "workspace":scope,"sessions":sessions,"jobs":snapshots,"batches":batches,
            "locks":locks,"projects":projects,"next_brief_version":next_brief_version,
            "events":filtered_events,
        });
        if global {
            response["unauthorized_requests"] = json!(self.registry.denied());
        }
        if !leaf {
            response["available_stacks"] = json!(self.config.profiles);
            response["available_engines"] = json!(self.config.engines.keys().collect::<Vec<_>>());
        }
        if request.stats || request.group_by.is_some() {
            let selected = filtered_events.into_iter().cloned().collect::<Vec<_>>();
            let report = aggregate(
                &selected,
                StatsFilter {
                    host: request.host.as_deref(),
                    ..StatsFilter::default()
                },
                self.config.trial_min_samples,
            )
            .map_err(HostError::operation)?;
            let report = json!(report);
            if let Some(view) = request.group_by {
                if !matches!(
                    view.as_str(),
                    "model_family" | "model" | "engine" | "profile" | "workspace"
                ) {
                    return Err(HostError::invalid("unknown statistics group"));
                }
                response["group"] = report[format!("by_{view}")].clone();
            }
            response["stats"] = report;
        }
        Ok(response)
    }

    fn plan_status(
        &self,
        scope: Option<&str>,
        request: &Status,
        events: &[ScopedEvent],
        active: &[ActiveJob<'_>],
    ) -> Result<Vec<Value>> {
        let mut projects = Vec::new();
        for project in std::iter::once(&self.config.level1)
            .chain(&self.config.level2)
            .filter(|project| scope.is_none_or(|id| id == project.id))
        {
            let path = project.path.join("plan.yaml");
            if !path.exists() {
                continue;
            }
            let plan = Plan::load(&path).map_err(HostError::operation)?;
            let tasks: Vec<_> = plan.tasks.iter().filter(|task| request.task_id.as_ref().is_none_or(|id| *id == task.id))
                .map(|task| json!({
                    "id":task.id, "title":task.title, "phase":task.phase,"disposition":task.disposition(),
                    "due":task.due, "notes":task.notes, "depends_on":task.depends_on,
                    "derived":derive_task_state(&project.id, task, events, active),
                })).collect();
            projects.push(json!({
                "workspace":project.id, "meta":plan.meta, "open_questions":plan.open_questions,
                "issues":plan.issues, "decision_log":plan.decision_log, "tasks":tasks,
            }));
        }
        Ok(projects)
    }
}
