use super::*;
use crate::{
    ledger::{
        ActiveJob, DiscoveredPlan, LedgerDirectory, LedgerError, LedgerFile, Plan, ScopedEvent,
        derive_task_state, discover_plans, discover_plans_with_watched_dirs, event_order,
        read_ledgers, read_workspace_ledgers,
    },
    routing::effective_profile_descriptions,
    stats::{StatsFilter, aggregate},
};
use std::{collections::BTreeSet, io};

struct CachedLedgerFile {
    modified: SystemTime,
    len: u64,
    events: Vec<Event>,
}

#[derive(Clone)]
pub(super) struct IndexedLedgers {
    pub(super) events: Arc<[ScopedEvent]>,
    pub(super) by_task: Arc<BTreeMap<String, BTreeMap<String, Vec<ScopedEvent>>>>,
}

type LedgerSourceKey = Vec<(String, PathBuf)>;
type LedgerSignature = Vec<(String, PathBuf, SystemTime, u64)>;

struct CachedMergedLedgers {
    signature: LedgerSignature,
    indexed: IndexedLedgers,
}

#[derive(Default)]
pub(super) struct LedgerCache {
    files: BTreeMap<PathBuf, CachedLedgerFile>,
    merged: BTreeMap<LedgerSourceKey, CachedMergedLedgers>,
    #[cfg(test)]
    pub(super) reads: usize,
}

impl LedgerCache {
    pub(super) fn clear(&mut self) {
        self.files.clear();
        self.merged.clear();
    }

    pub(super) fn invalidate(&mut self, path: &Path) {
        self.files.remove(path);
        self.merged
            .retain(|key, _| !key.iter().any(|(_, entry_path)| entry_path == path));
    }

    fn read_directories_indexed(
        &mut self,
        sources: &[LedgerDirectory<'_>],
    ) -> Result<IndexedLedgers> {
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
                    if kind.is_file() {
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
        let mut signature: LedgerSignature = Vec::with_capacity(discovered.len());
        let mut any_reloaded = false;
        for (workspace, path) in &discovered {
            let meta = fs::metadata(path).map_err(HostError::operation)?;
            let modified = meta.modified().map_err(HostError::operation)?;
            let len = meta.len();
            let hit = self
                .files
                .get(path)
                .is_some_and(|entry| entry.modified == modified && entry.len == len);
            if !hit {
                let loaded = read_ledgers(&[LedgerFile { workspace, path }])
                    .map_err(HostError::operation)?;
                #[cfg(test)]
                {
                    self.reads += 1;
                }
                self.files.insert(
                    path.clone(),
                    CachedLedgerFile {
                        modified,
                        len,
                        events: loaded.into_iter().map(|row| row.event).collect(),
                    },
                );
                any_reloaded = true;
            }
            signature.push((workspace.clone(), path.clone(), modified, len));
        }
        if !any_reloaded
            && let Some(cached) = self.merged.get(&discovered)
            && cached.signature == signature
        {
            return Ok(cached.indexed.clone());
        }
        let mut seen = BTreeSet::new();
        let mut events = Vec::new();
        for (workspace, path) in &discovered {
            if let Some(cached) = self.files.get(path) {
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
        let mut by_task: BTreeMap<String, BTreeMap<String, Vec<ScopedEvent>>> = BTreeMap::new();
        for row in &events {
            if row.event.event != EventKind::InteractiveTurn {
                by_task
                    .entry(row.workspace.clone())
                    .or_default()
                    .entry(row.event.task_id.clone())
                    .or_default()
                    .push(row.clone());
            }
        }
        let indexed = IndexedLedgers {
            events: Arc::from(events),
            by_task: Arc::new(by_task),
        };
        if self.merged.len() >= 64 && !self.merged.contains_key(&discovered) {
            self.merged.clear();
        }
        self.merged.insert(
            discovered,
            CachedMergedLedgers {
                signature,
                indexed: indexed.clone(),
            },
        );
        Ok(indexed)
    }
}

struct CachedDiscovery {
    watched_dirs: Vec<(PathBuf, SystemTime)>,
    plans: Vec<DiscoveredPlan>,
}

struct CachedPlan {
    modified: SystemTime,
    len: u64,
    plan: Plan,
}

/// Caches `plan.yaml` directory discovery and parsed plans using mtime/size metadata
/// with a Git-style racily-clean guard window.
pub(super) struct PlanCache {
    discoveries: BTreeMap<PathBuf, CachedDiscovery>,
    plans: BTreeMap<PathBuf, CachedPlan>,
    racy_window: Duration,
    #[cfg(test)]
    pub(super) discovery_scans: usize,
    #[cfg(test)]
    pub(super) plan_reads: usize,
}

impl Default for PlanCache {
    fn default() -> Self {
        Self {
            discoveries: BTreeMap::new(),
            plans: BTreeMap::new(),
            racy_window: Duration::from_secs(1),
            #[cfg(test)]
            discovery_scans: 0,
            #[cfg(test)]
            plan_reads: 0,
        }
    }
}

fn is_clean_mtime(now: SystemTime, mtime: SystemTime, racy_window: Duration) -> bool {
    if racy_window.is_zero() {
        return true;
    }
    now.duration_since(mtime)
        .is_ok_and(|elapsed| elapsed >= racy_window)
}

impl PlanCache {
    pub(super) fn clear(&mut self) {
        self.discoveries.clear();
        self.plans.clear();
    }

    #[cfg(test)]
    pub(super) fn set_racy_window(&mut self, window: Duration) {
        self.racy_window = window;
    }

    pub(super) fn discover_cached(&mut self, root: &Path) -> io::Result<Vec<DiscoveredPlan>> {
        let now = SystemTime::now();
        if let Some(entry) = self.discoveries.get(root)
            && !entry.watched_dirs.is_empty()
            && entry.watched_dirs.iter().all(|(dir, prev_mtime)| {
                fs::metadata(dir)
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|cur_mtime| {
                        cur_mtime == *prev_mtime
                            && is_clean_mtime(now, *prev_mtime, self.racy_window)
                    })
            })
        {
            return Ok(entry.plans.clone());
        }
        let (plans, watched_dirs) = discover_plans_with_watched_dirs(root)?;
        #[cfg(test)]
        {
            self.discovery_scans += 1;
        }
        if let Some(previous) = self.discoveries.get(root) {
            let active: BTreeSet<&Path> = plans.iter().map(|entry| entry.path.as_path()).collect();
            for old in &previous.plans {
                if !active.contains(old.path.as_path()) {
                    self.plans.remove(&old.path);
                }
            }
        }
        if watched_dirs.is_empty() {
            self.discoveries.remove(root);
        } else {
            self.discoveries.insert(
                root.to_path_buf(),
                CachedDiscovery {
                    watched_dirs,
                    plans: plans.clone(),
                },
            );
        }
        Ok(plans)
    }

    pub(super) fn load_plan_cached(
        &mut self,
        path: &Path,
    ) -> std::result::Result<Plan, LedgerError> {
        let now = SystemTime::now();
        let meta = fs::metadata(path).ok().and_then(|meta| {
            let modified = meta.modified().ok()?;
            Some((modified, meta.len()))
        });
        if let Some((modified, len)) = meta
            && is_clean_mtime(now, modified, self.racy_window)
            && let Some(cached) = self.plans.get(path)
            && cached.modified == modified
            && cached.len == len
        {
            return Ok(cached.plan.clone());
        }
        #[cfg(test)]
        {
            self.plan_reads += 1;
        }
        match Plan::load(path) {
            Ok(plan) => {
                if let Some((modified, len)) = meta {
                    self.plans.insert(
                        path.to_path_buf(),
                        CachedPlan {
                            modified,
                            len,
                            plan: plan.clone(),
                        },
                    );
                } else {
                    self.plans.remove(path);
                }
                Ok(plan)
            }
            Err(error) => {
                self.plans.remove(path);
                Err(error)
            }
        }
    }
}

/// Read the ledgers from the configured planning workspaces without starting a host.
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
    collect_ledger_directories(config, workspace, discover_plans)
}

fn collect_ledger_directories<'a>(
    config: &'a Config,
    workspace: Option<&str>,
    mut discover: impl FnMut(&Path) -> io::Result<Vec<DiscoveredPlan>>,
) -> Result<Vec<(&'a str, PathBuf)>> {
    if let Some(id) = workspace {
        config.project(id).map_err(HostError::operation)?;
    }
    let mut dirs = Vec::new();
    let mut seen = BTreeSet::new();
    for project in std::iter::once(&config.level1)
        .chain(&config.level2)
        .filter(|project| workspace.is_none_or(|id| id == project.id))
    {
        let path = config
            .resolve_ledger_path(&project.id, "host")
            .map_err(HostError::operation)?;
        let parent = path
            .parent()
            .ok_or_else(|| HostError::invalid("ledger requires a parent directory"))?
            .to_owned();
        if seen.insert((project.id.as_str(), parent.clone())) {
            dirs.push((project.id.as_str(), parent));
        }
        let cli = project.path.join("runs");
        if fs::symlink_metadata(&cli)
            .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
            && seen.insert((project.id.as_str(), cli.clone()))
        {
            dirs.push((project.id.as_str(), cli));
        }
        // Read-only compatibility merge for legacy subproject `runs/` directories (never follow symlinks).
        if let Ok(discovered) = discover(&project.path) {
            for entry in discovered {
                if entry.project.is_none() {
                    continue;
                }
                let Some(sub_dir) = entry.path.parent() else {
                    continue;
                };
                let runs_dir = sub_dir.join("runs");
                if fs::symlink_metadata(&runs_dir)
                    .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
                    && seen.insert((project.id.as_str(), runs_dir.clone()))
                {
                    dirs.push((project.id.as_str(), runs_dir));
                }
            }
        }
    }
    Ok(dirs)
}

impl State {
    pub(super) fn discover_plans_cached(&self, root: &Path) -> io::Result<Vec<DiscoveredPlan>> {
        self.plan_cache.lock().unwrap().discover_cached(root)
    }

    pub(super) fn load_plan_cached(&self, path: &Path) -> std::result::Result<Plan, LedgerError> {
        self.plan_cache.lock().unwrap().load_plan_cached(path)
    }

    fn ledger_directories_cached(&self, workspace: Option<&str>) -> Result<Vec<(&str, PathBuf)>> {
        collect_ledger_directories(&self.config, workspace, |root| {
            self.discover_plans_cached(root)
        })
    }

    pub(super) fn read_events(&self, workspace: Option<&str>) -> Result<Vec<ScopedEvent>> {
        let paths = self.ledger_directories_cached(workspace)?;
        Ok(self
            .read_events_indexed_from_directories(&paths)?
            .events
            .to_vec())
    }

    pub(super) fn read_events_indexed_with_plans(
        &self,
        workspace: &str,
        discovered: &[DiscoveredPlan],
    ) -> Result<IndexedLedgers> {
        let paths =
            collect_ledger_directories(&self.config, Some(workspace), |_| Ok(discovered.to_vec()))?;
        self.read_events_indexed_from_directories(&paths)
    }

    pub(super) fn read_events_indexed(&self, workspace: Option<&str>) -> Result<IndexedLedgers> {
        let paths = self.ledger_directories_cached(workspace)?;
        self.read_events_indexed_from_directories(&paths)
    }

    fn read_events_indexed_from_directories(
        &self,
        paths: &[(&str, PathBuf)],
    ) -> Result<IndexedLedgers> {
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
            .read_directories_indexed(&directories)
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
                    || self.awaiting_approval(&job.session_id),
            })
            .collect();
        let snapshots: Vec<_> = jobs.iter().map(|job| {
            let recorded = job.result.as_ref().map(|result| result.observed.clone());
            let observed = if job.phase == Phase::Complete { recorded.unwrap_or_default() } else {
                self.live_observability(&job.session_id).or(recorded).unwrap_or_default()
            };
            let protocol = self.protocol_overview(&job.session_id);
            let awaiting = job.phase == Phase::AwaitingApproval
                || self.awaiting_approval(&job.session_id);
            json!({
                "job_id":job.id, "task_id":job.task, "workspace":job.workspace, "target_workspace":job.target,
                "origin_workspace":job.handoff.as_ref().map(|meta| meta.origin.as_str()),
                "handoff_path":job.handoff.as_ref().map(|meta| &meta.path),
                "handoff_kind":job.handoff.as_ref().map(|meta| meta.kind.as_str()),
                "execution_cwd":job.cwd, "worktree_branch":job.worktree_branch,
                "target_host":self.remote_jobs.get(&job.id).map(|meta| meta.peer_id.as_str()),
                "role":job.role, "status":job.phase.as_str(), "brief_version":(job.role != Role::L2Handoff).then_some(job.version),
                "batch_id":job.batch, "parent_job_id":job.parent, "access_mode":(job.role != Role::L2Handoff).then_some(job.access),
                "session_id":job.session_id,"engine_session_id":observed.engine_session_id,
                "engine":job.stack.engine,"model":observed.model, "requested_model":job.stack.model,
                "call_chain":job.chain, "protocol":protocol, "usage":observed.usage,
                "awaiting_approval":awaiting,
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
        let (projects, diagnostics) = if leaf {
            (Vec::new(), Vec::new())
        } else {
            self.plan_status(scope, &request, &events, &active)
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
                let protocol = self.protocol_overview(id)?;
                let observed = self.live_observability(id).unwrap_or_default();
                Some(
                    json!({"session_id":id, "label":session.label, "role":session.role, "workspace":session.workspace,
                "job_id":session.job_id, "call_chain":session.chain, "protocol":protocol,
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
        let events_total = filtered_events.len();
        let events_start = events_total.saturating_sub(request.events_limit.unwrap_or(200));
        let undelivered_receipts: Vec<_> = self
            .receipts
            .list()?
            .into_iter()
            .filter(|receipt| {
                scope.is_none_or(|id| id == receipt.workspace)
                    && (!leaf || own_job == Some(receipt.job_id.as_str()))
            })
            .collect();
        let mut response = json!({
            "ok":true, "workspace":scope,"sessions":sessions,"jobs":snapshots,"batches":batches,
            "locks":locks,"projects":projects,"next_brief_version":next_brief_version,
            "events":filtered_events[events_start..],
            "events_total":events_total, "events_truncated":events_start > 0,
            "diagnostics":diagnostics,
            "undelivered_receipts":undelivered_receipts,
            "caller":{
                "session_id":identity.session_id,"role":identity.role,"workspace":own,
                "skill_path":self.skill_path(identity.role),"job_id":own_job
            },
        });
        if global {
            response["unauthorized_requests"] = json!(self.registry.denied());
        }
        if !leaf {
            response["available_stacks"] = json!(self.config.profiles);
            response["profile_descriptions"] = json!(effective_profile_descriptions(
                &self.config.profiles,
                &self.config.profile_descriptions,
            ));
            response["available_engines"] = json!(self.config.engines.keys().collect::<Vec<_>>());
            response["skip_auto_verify"] = json!(self.config.skip_auto_verify);
        }
        if request.stats || request.group_by.is_some() {
            let selected = filtered_events.into_iter().cloned().collect::<Vec<_>>();
            let report = aggregate(
                &selected,
                StatsFilter {
                    host: request.host.as_deref(),
                    engines: Some(&self.config.engines),
                    ..StatsFilter::default()
                },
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
        self.output_filter.scrub_value(&mut response);
        fit_status_frame(&mut response)?;
        Ok(response)
    }

    pub(super) fn plan_status(
        &self,
        scope: Option<&str>,
        request: &Status,
        events: &[ScopedEvent],
        active: &[ActiveJob<'_>],
    ) -> (Vec<Value>, Vec<Value>) {
        let mut projects = Vec::new();
        let mut diagnostics = Vec::new();
        for project in std::iter::once(&self.config.level1)
            .chain(&self.config.level2)
            .filter(|project| scope.is_none_or(|id| id == project.id))
        {
            let discovered = match self.discover_plans_cached(&project.path) {
                Ok(entries) => entries,
                Err(error) => {
                    diagnostics.push(json!({
                        "workspace": project.id,
                        "path": project.path,
                        "message": error.to_string(),
                    }));
                    continue;
                }
            };
            for entry in discovered {
                let plan = match self.load_plan_cached(&entry.path) {
                    Ok(plan) => plan,
                    Err(error) => {
                        let mut diag = json!({
                            "workspace": project.id,
                            "plan_path": entry.plan_path,
                            "path": entry.path,
                            "message": error.to_string(),
                        });
                        if let Some(sub) = &entry.project {
                            diag["project"] = json!(sub);
                        }
                        diagnostics.push(diag);
                        continue;
                    }
                };
                let tasks: Vec<_> = plan
                    .tasks
                    .iter()
                    .filter(|task| request.task_id.as_ref().is_none_or(|id| *id == task.id))
                    .map(|task| {
                        json!({
                            "id": task.id,
                            "title": task.title,
                            "phase": task.phase,
                            "disposition": task.disposition(),
                            "due": task.due,
                            "notes": task.notes,
                            "depends_on": task.depends_on,
                            "derived": derive_task_state(&project.id, task, events, active),
                        })
                    })
                    .collect();
                let mut record = json!({
                    "workspace": project.id,
                    "plan_path": entry.plan_path,
                    "meta": plan.meta,
                    "open_questions": plan.open_questions,
                    "issues": plan.issues,
                    "decision_log": plan.decision_log,
                    "tasks": tasks,
                });
                if let Some(sub) = &entry.project {
                    record["project"] = json!(sub);
                }
                projects.push(record);
            }
        }
        (projects, diagnostics)
    }
}

const STATUS_BUDGET: usize = crate::bus::LIMIT as usize - 124 * 1024;
const STATUS_FIELD_PREVIEW_BYTES: usize = 256;

pub(super) fn fit_status_frame(response: &mut Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(response)
        .map_err(HostError::operation)?
        .len();
    if bytes <= STATUS_BUDGET {
        return Ok(());
    }
    if trim_rows(&mut response["events"], &mut bytes)? {
        response["events_truncated"] = json!(true);
    }
    if let Some(runs) = response.pointer_mut("/stats/runs")
        && trim_rows(runs, &mut bytes)?
    {
        response["stats_runs_truncated"] = json!(true);
    }
    if frame_within_budget(response)? {
        return Ok(());
    }
    response["response_truncated"] = json!(true);
    for field in [
        "group",
        "stats",
        "projects",
        "diagnostics",
        "available_stacks",
        "profile_descriptions",
        "available_engines",
        "available_peers",
        "batches",
    ] {
        if let Some(value) = response.get_mut(field) {
            *value = if value.is_array() {
                json!([])
            } else {
                Value::Null
            };
        }
        if frame_within_budget(response)? {
            return Ok(());
        }
    }

    // Strip bulky nested protocol details (queued turns, controls, capabilities) from sessions & jobs.
    let mut stripped_sessions = strip_protocol_details(response.get_mut("sessions"));
    let stripped_job_protocols = strip_protocol_details(response.get_mut("jobs"));
    if stripped_sessions {
        response["sessions_truncated"] = json!(true);
    }
    if stripped_job_protocols {
        response["jobs_truncated"] = json!(true);
    }
    if (stripped_sessions || stripped_job_protocols) && frame_within_budget(response)? {
        return Ok(());
    }

    // Progressively shrink undelivered_receipts: truncate bulky strings first, then drop oldest rows.
    if truncate_receipt_strings(response.get_mut("undelivered_receipts")) {
        response["undelivered_receipts_truncated"] = json!(true);
        if frame_within_budget(response)? {
            return Ok(());
        }
    }
    bytes = frame_len(response)?;
    if trim_rows(&mut response["undelivered_receipts"], &mut bytes)? {
        response["undelivered_receipts_truncated"] = json!(true);
        if frame_within_budget(response)? {
            return Ok(());
        }
    }

    // Progressively shrink jobs: truncate outcome/diagnostic strings, drop completed jobs oldest-first,
    // then drop non-caller jobs if still over budget.
    if truncate_job_strings(response.get_mut("jobs")) {
        response["jobs_truncated"] = json!(true);
        if frame_within_budget(response)? {
            return Ok(());
        }
    }
    let caller_job = response
        .pointer("/caller/job_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if drop_jobs_until_fit(response, true, caller_job.as_deref())? {
        response["jobs_truncated"] = json!(true);
        if frame_within_budget(response)? {
            return Ok(());
        }
    }
    if drop_jobs_until_fit(response, false, caller_job.as_deref())? {
        response["jobs_truncated"] = json!(true);
        if frame_within_budget(response)? {
            return Ok(());
        }
    }

    // Final fallback on sessions: drop non-caller sessions and clear protocol payload.
    let caller_session = response
        .pointer("/caller/session_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(sessions) = response.get_mut("sessions").and_then(Value::as_array_mut) {
        let before = sessions.len();
        sessions.retain(|item| {
            caller_session
                .as_deref()
                .is_some_and(|id| item.get("session_id").and_then(Value::as_str) == Some(id))
        });
        for item in sessions.iter_mut() {
            if let Some(obj) = item.as_object_mut()
                && obj.get("protocol").is_some_and(|value| !value.is_null())
            {
                obj.insert("protocol".into(), Value::Null);
                stripped_sessions = true;
            }
        }
        if sessions.len() < before || stripped_sessions {
            response["sessions_truncated"] = json!(true);
        }
        if frame_within_budget(response)? {
            return Ok(());
        }
    }

    Err(HostError::operation(
        "status response metadata exceeds the frame budget",
    ))
}

fn frame_len(response: &Value) -> Result<usize> {
    Ok(serde_json::to_vec(response)
        .map_err(HostError::operation)?
        .len())
}

fn frame_within_budget(response: &Value) -> Result<bool> {
    Ok(frame_len(response)? <= STATUS_BUDGET)
}

fn truncate_utf8_preview(text: &mut String, max_bytes: usize) -> bool {
    if text.len() <= max_bytes {
        return false;
    }
    let mut end = max_bytes.saturating_sub(3);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("...");
    true
}

fn truncate_json_string(value: Option<&mut Value>, max_bytes: usize) -> bool {
    let Some(Value::String(text)) = value else {
        return false;
    };
    truncate_utf8_preview(text, max_bytes)
}

fn strip_protocol_details(items: Option<&mut Value>) -> bool {
    let Some(rows) = items.and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for row in rows {
        let Some(protocol) = row.get_mut("protocol").and_then(Value::as_object_mut) else {
            continue;
        };
        for (field, empty) in [
            ("queued_user_turns", json!([])),
            ("controls", Value::Null),
            ("capabilities", Value::Null),
        ] {
            if protocol.get(field).is_some_and(|value| *value != empty) {
                protocol.insert(field.into(), empty);
                changed = true;
            }
        }
    }
    changed
}

fn truncate_receipt_strings(items: Option<&mut Value>) -> bool {
    let Some(rows) = items.and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for row in rows {
        changed |= truncate_json_string(row.get_mut("envelope"), STATUS_FIELD_PREVIEW_BYTES);
        changed |= truncate_json_string(row.get_mut("summary"), STATUS_FIELD_PREVIEW_BYTES);
    }
    changed
}

fn truncate_job_strings(items: Option<&mut Value>) -> bool {
    let Some(rows) = items.and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for row in rows {
        if row.get("status").and_then(Value::as_str) == Some("complete")
            && row.get("protocol").is_some_and(|value| !value.is_null())
        {
            row["protocol"] = Value::Null;
            changed = true;
        }
        changed |= truncate_json_string(
            row.pointer_mut("/outcome/summary"),
            STATUS_FIELD_PREVIEW_BYTES,
        );
        changed |= truncate_json_string(row.get_mut("diagnostic"), STATUS_FIELD_PREVIEW_BYTES);
    }
    changed
}

fn drop_jobs_until_fit(
    response: &mut Value,
    completed_only: bool,
    caller_job: Option<&str>,
) -> Result<bool> {
    let mut bytes = frame_len(response)?;
    let Some(rows) = response.get_mut("jobs").and_then(Value::as_array_mut) else {
        return Ok(false);
    };
    let mut dropped = false;
    let mut keep = Vec::with_capacity(rows.len());
    for row in std::mem::take(rows) {
        let is_caller =
            caller_job.is_some_and(|id| row.get("job_id").and_then(Value::as_str) == Some(id));
        let is_completed = row.get("status").and_then(Value::as_str) == Some("complete");
        let eligible = !is_caller && (!completed_only || is_completed);
        if bytes > STATUS_BUDGET - 128 && eligible {
            let row_len = serde_json::to_vec(&row)
                .map_err(HostError::operation)?
                .len();
            bytes = bytes.saturating_sub(row_len + 1);
            dropped = true;
        } else {
            keep.push(row);
        }
    }
    *rows = keep;
    Ok(dropped)
}

fn trim_rows(value: &mut Value, bytes: &mut usize) -> Result<bool> {
    let Some(rows) = value.as_array_mut() else {
        return Ok(false);
    };
    let mut remove = 0;
    // Leave room for truncation markers added after measuring the frame.
    for row in rows.iter() {
        if *bytes <= STATUS_BUDGET - 128 {
            break;
        }
        remove += 1;
        let comma = usize::from(remove < rows.len());
        *bytes -= serde_json::to_vec(row).map_err(HostError::operation)?.len() + comma;
    }
    rows.drain(..remove);
    Ok(remove != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::default_profile_description;

    fn empty_status_request() -> Status {
        Status {
            workspace: None,
            job_id: None,
            batch_id: None,
            task_id: None,
            host: None,
            events_limit: None,
            stats: false,
            group_by: None,
        }
    }

    #[test]
    fn status_exposes_scrubbed_profile_descriptions_for_non_leaf_only_and_respects_budget() {
        let root = tempfile::tempdir().unwrap();
        let l1 = root.path().join("root");
        let l2 = root.path().join("area");
        let l3 = root.path().join("worker");
        let skills = root.path().join("skills");
        for dir in [&l1, &l2, &l3, &skills] {
            fs::create_dir_all(dir).unwrap();
        }
        let secret = "status-secret-token-9182";
        let source = format!(
            r#"
[level1]
id = "root"
path = {l1:?}

[[level2]]
id = "area"
path = {l2:?}

[[level3]]
id = "area/worker"
path = {l3:?}
level2 = "area"

[engines.engine-a]
program = "engine-a"
protocol = "acp"

[engines.engine-a.protocol_env]
EXAMPLE_API_KEY = "{secret}"

[profiles]
general = [{{ engine = "engine-a" }}]
verify = [{{ engine = "engine-a" }}]
verify_light = [{{ engine = "engine-a" }}]
custom_plain = [{{ engine = "engine-a" }}]

[profile_descriptions]
verify = "Custom verify using {secret}"
verify_light = "Fast checks for small scoped edits"
orphan_custom = "Should not leak when profile is absent"
"#
        );
        let config = Config::parse(&source, root.path(), root.path()).unwrap();
        let host = AnulusHost::new(
            config,
            HostOptions::new("host-a", root.path().join("anulus"), skills),
        )
        .unwrap();

        let mut state = host.state.lock().unwrap();
        for (id, role, workspace, cwd, job_id) in [
            ("sess-l1", Role::L1, "root", l1.clone(), None),
            ("sess-l2", Role::L2Interactive, "area", l2.clone(), None),
            (
                "sess-l3",
                Role::L3,
                "area/worker",
                l3.clone(),
                Some("job-1".to_owned()),
            ),
            (
                "sess-verify",
                Role::Verify,
                "area/worker",
                l3.clone(),
                Some("job-2".to_owned()),
            ),
        ] {
            state.sessions.insert(
                id.into(),
                Session {
                    cwd,
                    engine: "engine-a".into(),
                    requested_model: None,
                    label: None,
                    role,
                    workspace: workspace.into(),
                    chain: vec![workspace.into()],
                    job_id,
                },
            );
        }

        for (session_id, role, workspace) in [
            ("sess-l1", Role::L1, "root"),
            ("sess-l2", Role::L2Interactive, "area"),
        ] {
            let identity = Identity {
                session_id: session_id.into(),
                role,
                workspace: workspace.into(),
            };
            let response = state.status(&identity, empty_status_request()).unwrap();
            let descriptions = response["profile_descriptions"].as_object().unwrap();
            assert_eq!(
                descriptions.get("general").and_then(Value::as_str),
                default_profile_description("general")
            );
            assert_eq!(
                descriptions.get("verify").and_then(Value::as_str),
                Some("Custom verify using [redacted]")
            );
            assert_eq!(
                descriptions.get("verify_light").and_then(Value::as_str),
                Some("Fast checks for small scoped edits")
            );
            assert_eq!(descriptions.get("deep").and_then(Value::as_str), None);
            assert!(!descriptions.contains_key("custom_plain"));
            assert!(!descriptions.contains_key("orphan_custom"));
            assert!(!response.to_string().contains(secret));
            assert_eq!(response.get("skip_auto_verify"), Some(&json!(false)));
        }

        for (session_id, role) in [("sess-l3", Role::L3), ("sess-verify", Role::Verify)] {
            let identity = Identity {
                session_id: session_id.into(),
                role,
                workspace: "area/worker".into(),
            };
            let response = state.status(&identity, empty_status_request()).unwrap();
            assert!(response.get("profile_descriptions").is_none());
            assert!(response.get("available_stacks").is_none());
            assert!(response.get("skip_auto_verify").is_none());
        }

        let mut oversized = json!({
            "ok": true,
            "events": [],
            "available_stacks": {},
            "profile_descriptions": {
                "huge": "x".repeat(STATUS_BUDGET + 2048),
            },
            "available_engines": ["engine-a"],
        });
        fit_status_frame(&mut oversized).unwrap();
        assert_eq!(oversized["response_truncated"], json!(true));
        assert!(oversized["profile_descriptions"].is_null());
        assert!(serde_json::to_vec(&oversized).unwrap().len() <= STATUS_BUDGET);
    }

    #[test]
    fn fit_status_frame_progressively_trims_oversized_jobs_receipts_and_sessions() {
        let huge = "x".repeat(400 * 1024);
        let mut response = json!({
            "ok": true,
            "events": [],
            "caller": {
                "session_id": "sess-caller",
                "job_id": "job-active",
            },
            "sessions": [
                {
                    "session_id": "sess-caller",
                    "protocol": {
                        "state": "ready",
                        "queued_user_turns": [{"id": 1, "text": huge}],
                        "controls": {"current_model_id": huge},
                        "capabilities": {"load_session": true},
                    },
                },
                {
                    "session_id": "sess-other",
                    "protocol": {"state": "ready", "controls": {"current_model_id": huge}},
                },
            ],
            "undelivered_receipts": [
                {"receipt_id": "rec-1", "summary": huge, "envelope": huge},
                {"receipt_id": "rec-2", "summary": huge, "envelope": huge},
            ],
            "jobs": [
                {
                    "job_id": "job-done-1",
                    "status": "complete",
                    "outcome": {"summary": huge},
                    "diagnostic": huge,
                    "protocol": {"state": "exited", "controls": {"current_model_id": huge}},
                },
                {
                    "job_id": "job-done-2",
                    "status": "complete",
                    "outcome": {"summary": huge},
                    "diagnostic": huge,
                    "protocol": {"state": "exited"},
                },
                {
                    "job_id": "job-active",
                    "status": "running",
                    "outcome": null,
                    "protocol": {"state": "running"},
                },
            ],
        });
        fit_status_frame(&mut response).unwrap();
        assert_eq!(response["response_truncated"], json!(true));
        assert!(
            serde_json::to_vec(&response).unwrap().len() <= STATUS_BUDGET,
            "trimmed frame still exceeded budget"
        );
        // Active caller job must survive progressive truncation.
        assert!(
            response["jobs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|job| job["job_id"] == "job-active")
        );

        // Even thousands of completed jobs + receipts must never brick fit_status_frame.
        let many_receipts: Vec<_> = (0..1200)
            .map(|i| json!({"receipt_id": format!("rec-{i:04}"), "summary": "ok", "envelope": "e".repeat(1024)}))
            .collect();
        let many_jobs: Vec<_> = (0..1200)
            .map(|i| json!({"job_id": format!("job-{i:04}"), "status": "complete", "outcome": {"summary": "s".repeat(1024)}}))
            .collect();
        let mut flood = json!({
            "ok": true,
            "events": [],
            "caller": {"session_id": "sess-caller", "job_id": null},
            "sessions": [{"session_id": "sess-caller", "protocol": {"state": "ready"}}],
            "undelivered_receipts": many_receipts,
            "jobs": many_jobs,
        });
        fit_status_frame(&mut flood).unwrap();
        assert_eq!(flood["response_truncated"], json!(true));
        assert_eq!(flood["undelivered_receipts_truncated"], json!(true));
        assert_eq!(flood["jobs_truncated"], json!(true));
        assert!(serde_json::to_vec(&flood).unwrap().len() <= STATUS_BUDGET);
    }
}
