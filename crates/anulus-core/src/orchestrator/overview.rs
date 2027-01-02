use super::*;
use crate::{
    RuntimeSettings,
    config::{ConfigError, EngineConfig, SettingsMerge, WorkspacesConfig},
    guardrails::WorkspaceLock,
    ledger::{ActiveJob, DerivedTaskState, PlanTask, TaskStatus, derive_task_state},
    routing::{ProfileDescriptions, Profiles},
    stats::{StatsFilter, StatsReport, aggregate},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HostOverview {
    pub workspaces: Vec<WorkspaceOverview>,
    pub tasks: Vec<TaskOverview>,
    pub sessions: Vec<SessionOverview>,
    pub pending_dispatches: Vec<PendingDispatch>,
    pub batches: Vec<BatchOverview>,
    #[serde(with = "crate::daemon::wire_types::workspace_locks")]
    pub locks: Vec<WorkspaceLock>,
    pub undelivered_receipts: Vec<UndeliveredReceipt>,
    pub diagnostics: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HostOverviewUpdate {
    pub revision: u64,
    pub overview: Option<HostOverview>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WorkspaceOverview {
    pub id: String,
    pub path: PathBuf,
    pub role: Role,
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TaskOverview {
    pub workspace: String,
    pub task_id: String,
    pub title: String,
    #[serde(with = "crate::daemon::wire_types::derived_task_state")]
    pub derived: DerivedTaskState,
    pub project: Option<String>,
    pub plan_path: Option<String>,
    pub plan_line: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SessionOverview {
    pub session_id: String,
    pub label: Option<String>,
    pub title: Option<String>,
    pub brief_version: Option<String>,
    pub role: Role,
    pub workspace: String,
    pub cwd: PathBuf,
    pub engine: String,
    pub model: Option<String>,
    pub requested_model: Option<String>,
    pub job_id: Option<String>,
    pub task_id: Option<String>,
    pub governance_workspace: Option<String>,
    pub parent_session_id: Option<String>,
    pub parent_job_id: Option<String>,
    pub handoff_origin: Option<String>,
    pub batch_id: Option<String>,
    pub waiting_reply: bool,
    pub protocol: ProtocolSessionOverview,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PendingDispatch {
    pub job_id: String,
    pub task_id: String,
    pub target: String,
    pub role: Role,
    pub parent_session_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BatchOverview {
    pub batch_id: String,
    pub parent_session_id: String,
    pub workspace: String,
    pub task_id: String,
    pub completed: usize,
    pub total: usize,
}

pub(super) fn history_title(
    entry: &SessionHistoryEntry,
    filter: &RuntimeOutputFilter,
) -> Option<String> {
    (!entry.title.trim().is_empty() && entry.title != entry.session_id)
        .then(|| filter.text(entry.title.clone()))
}

impl AnulusHost {
    /// Read the planning files and runtime state for the local human interface.
    pub fn overview_status(&self) -> Result<HostOverview> {
        if let Some(remote) = &self.remote {
            return remote.overview_status();
        }
        let peer_bundle = self
            .peer_federation
            .as_ref()
            .map(|federation| federation.snapshot());
        let federation_version = peer_bundle.as_ref().map_or(0, |bundle| bundle.version);
        let mut state = self.state.lock().unwrap();
        let local = state.overview(state.receipts.list()?, true);
        let current = match &peer_bundle {
            Some(bundle) => peer_federation::merge_with_peers(&state, local, bundle).0,
            None => local,
        };
        let filter_version = state.output_filter.version();
        let unchanged = state.overview_snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.filter_version == filter_version
                && snapshot.federation_version == federation_version
                && snapshot.overview == current
        });
        if !unchanged {
            let revision = state
                .overview_snapshot
                .as_ref()
                .map_or(1, |snapshot| snapshot.revision.wrapping_add(1).max(1));
            state.overview_snapshot = Some(OverviewSnapshot {
                revision,
                filter_version,
                federation_version,
                overview: current.clone(),
            });
        }
        Ok(current)
    }

    /// Return the current overview only when its contents, federation state, or redaction filter version changed since `since_revision`.
    pub fn overview_if_changed(&self, since_revision: Option<u64>) -> Result<HostOverviewUpdate> {
        if let Some(remote) = &self.remote {
            return remote.overview_if_changed(since_revision);
        }
        let peer_bundle = self
            .peer_federation
            .as_ref()
            .map(|federation| federation.snapshot());
        let federation_version = peer_bundle.as_ref().map_or(0, |bundle| bundle.version);
        let mut state = self.state.lock().unwrap();
        let local = state.overview(state.receipts.list()?, true);
        let current = match &peer_bundle {
            Some(bundle) => peer_federation::merge_with_peers(&state, local, bundle).0,
            None => local,
        };
        let filter_version = state.output_filter.version();
        if let Some(snapshot) = &state.overview_snapshot
            && snapshot.filter_version == filter_version
            && snapshot.federation_version == federation_version
            && snapshot.overview == current
        {
            return Ok(HostOverviewUpdate {
                revision: snapshot.revision,
                overview: (since_revision != Some(snapshot.revision)).then_some(current),
            });
        }
        let revision = state
            .overview_snapshot
            .as_ref()
            .map_or(1, |snapshot| snapshot.revision.wrapping_add(1).max(1));
        state.overview_snapshot = Some(OverviewSnapshot {
            revision,
            filter_version,
            federation_version,
            overview: current.clone(),
        });
        Ok(HostOverviewUpdate {
            revision,
            overview: Some(current),
        })
    }

    /// Return only pure local native workspaces and sessions (excluding `PeerFederation` imports
    /// and cross-host `remote_sessions` proxies) to prevent bidirectional peer mirroring loops.
    pub fn local_overview_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Result<HostOverviewUpdate> {
        if let Some(remote) = &self.remote {
            return remote.local_overview_if_changed(since_revision);
        }
        let mut state = self.state.lock().unwrap();
        let current = state.overview(state.receipts.list()?, false);
        let filter_version = state.output_filter.version();
        if let Some(snapshot) = &state.local_overview_snapshot
            && snapshot.filter_version == filter_version
            && snapshot.overview == current
        {
            return Ok(HostOverviewUpdate {
                revision: snapshot.revision,
                overview: (since_revision != Some(snapshot.revision)).then_some(current),
            });
        }
        let revision = state
            .local_overview_snapshot
            .as_ref()
            .map_or(1, |snapshot| snapshot.revision.wrapping_add(1).max(1));
        state.local_overview_snapshot = Some(OverviewSnapshot {
            revision,
            filter_version,
            federation_version: 0,
            overview: current.clone(),
        });
        Ok(HostOverviewUpdate {
            revision,
            overview: Some(current),
        })
    }

    /// Return federation connection statuses, session-to-peer ownership, remote-only workspaces,
    /// and per-workspace online peers aligned with the current `overview_status()`.
    pub fn federation_overview(&self) -> Result<FederationOverview> {
        if let Some(remote) = &self.remote {
            return remote.federation_overview();
        }
        let peer_bundle = self
            .peer_federation
            .as_ref()
            .map(|federation| federation.snapshot())
            .unwrap_or_else(|| peer_federation::PeerSnapshotBundle {
                version: 0,
                peers: Vec::new(),
            });
        let state = self.state.lock().unwrap();
        let local = state.overview(state.receipts.list()?, true);
        Ok(peer_federation::merge_with_peers(&state, local, &peer_bundle).1)
    }

    pub fn interactive_activity(&self) -> (Vec<String>, Vec<PendingDispatch>) {
        if let Some(remote) = &self.remote {
            return remote.interactive_activity();
        }
        let state = self.state.lock().unwrap();
        let sessions = state
            .protocols
            .keys()
            .chain(state.exited.keys())
            .cloned()
            .collect();
        (sessions, state.pending_dispatches())
    }

    pub fn has_active_sessions(&self) -> bool {
        if let Some(remote) = &self.remote {
            return remote.has_active_sessions();
        }
        let state = self.state.lock().unwrap();
        !state.protocols.is_empty() || !state.remote_sessions.is_empty()
    }

    pub fn has_running_work(&self) -> bool {
        if let Some(remote) = &self.remote {
            return remote.has_running_work();
        }
        let unacked = self.has_unacked_remote_jobs();
        let active_outbound = self.origin_remote_store.has_active_outbound();
        let state = self.state.lock().unwrap();
        unacked
            || active_outbound
            || !state.pending_open_sessions.is_empty()
            || !state.remote_sessions.is_empty()
            || !state.pending_auto_verify.is_empty()
            || !state.pending_completions.is_empty()
            || !state.pending_remote_seals.is_empty()
            || !state.pending_remote_auto_verifies.is_empty()
            || !state.closing_rollbacks.is_empty()
            || state
                .protocols
                .values()
                .any(ProtocolSession::has_running_work)
            || state.jobs.values().any(|job| {
                matches!(
                    job.phase,
                    Phase::AwaitingApproval | Phase::Running | Phase::Verifying | Phase::GapBlocked
                )
            })
    }

    pub fn configured_profiles(&self) -> Profiles {
        if let Some(remote) = &self.remote {
            return remote.configured_profiles();
        }
        self.state.lock().unwrap().config.profiles.clone()
    }

    /// Return the configured routing profiles of a federated remote peer.
    pub fn peer_configured_profiles(&self, peer_id: &str) -> Result<Profiles> {
        if let Some(remote) = &self.remote {
            return remote.peer_configured_profiles(peer_id);
        }
        self.peer_client(peer_id)?.try_configured_profiles()
    }

    pub fn configured_profile_descriptions(&self) -> ProfileDescriptions {
        if let Some(remote) = &self.remote {
            return remote.configured_profile_descriptions();
        }
        self.state
            .lock()
            .unwrap()
            .config
            .profile_descriptions
            .clone()
    }

    pub fn configured_engines(&self) -> BTreeMap<String, crate::config::EngineConfig> {
        if let Some(remote) = &self.remote {
            return remote.configured_engines();
        }
        self.state.lock().unwrap().config.engines.clone()
    }

    /// Return cached model/thought catalogs for currently configured engines, sorted by engine ID.
    pub fn cached_engine_catalog(&self) -> Vec<EngineCatalogEntry> {
        if let Some(remote) = &self.remote {
            return remote.cached_engine_catalog();
        }
        let (engines, filter) = {
            let state = self.state.lock().unwrap();
            let engines: BTreeSet<String> = state.config.engines.keys().cloned().collect();
            (engines, state.output_filter.clone())
        };
        self.catalog
            .list(&filter)
            .into_iter()
            .filter(|entry| engines.contains(&entry.engine))
            .collect()
    }

    /// Allocate a strictly increasing epoch for an explicit engine catalog probe.
    pub fn begin_engine_catalog_probe(&self, engine_id: &str) -> u64 {
        if let Some(remote) = &self.remote {
            return remote.begin_engine_catalog_probe(engine_id);
        }
        self.catalog.begin_probe(engine_id)
    }

    /// Explicitly probe an engine's available models and thought levels via its official protocol.
    ///
    /// Runs in an isolated auto-cleaned temporary directory with zero MCP servers, zero prompts,
    /// zero history records, and without holding the host state mutex.
    pub fn probe_engine_catalog(&self, engine_id: &str) -> Result<EngineCatalogEntry> {
        if let Some(remote) = &self.remote {
            return remote.probe_engine_catalog(engine_id);
        }
        self.probe_engine_catalog_with_timeout(engine_id, structured::PROBE_TIMEOUT)
    }

    /// Run an explicit engine catalog probe bound to a pre-registered `probe_epoch`.
    pub fn probe_engine_catalog_with_epoch(
        &self,
        engine_id: &str,
        probe_epoch: u64,
    ) -> Result<EngineCatalogEntry> {
        if let Some(remote) = &self.remote {
            return remote.probe_engine_catalog_with_epoch(engine_id, probe_epoch);
        }
        self.probe_engine_catalog_with_epoch_and_timeout(
            engine_id,
            probe_epoch,
            structured::PROBE_TIMEOUT,
        )
    }

    /// Permanently invalidate all in-flight explicit engine catalog probes.
    pub fn invalidate_engine_catalog_probes(&self) {
        if let Some(remote) = &self.remote {
            remote.invalidate_engine_catalog_probes();
            return;
        }
        self.catalog.invalidate_probes();
    }

    #[doc(hidden)]
    pub fn active_engine_catalog_probe_epoch(&self, engine_id: &str) -> Option<u64> {
        if let Some(remote) = &self.remote {
            return remote.active_engine_catalog_probe_epoch(engine_id);
        }
        self.catalog.active_probe_epoch(engine_id)
    }

    #[doc(hidden)]
    pub fn probe_engine_catalog_with_timeout(
        &self,
        engine_id: &str,
        timeout: Duration,
    ) -> Result<EngineCatalogEntry> {
        if let Some(remote) = &self.remote {
            return remote.probe_engine_catalog_with_timeout(engine_id, timeout);
        }
        if self.stopping.load(Ordering::Acquire) || self.shutdown_requested.load(Ordering::Acquire)
        {
            return Err(HostError::operation("host is shutting down"));
        }
        let probe_epoch = self.catalog.begin_probe(engine_id);
        self.probe_engine_catalog_with_epoch_and_timeout(engine_id, probe_epoch, timeout)
    }

    #[doc(hidden)]
    pub fn probe_engine_catalog_with_epoch_and_timeout(
        &self,
        engine_id: &str,
        probe_epoch: u64,
        timeout: Duration,
    ) -> Result<EngineCatalogEntry> {
        if let Some(remote) = &self.remote {
            return remote.probe_engine_catalog_with_epoch_and_timeout(
                engine_id,
                probe_epoch,
                timeout,
            );
        }
        let cancelled = |filter: Option<&RuntimeOutputFilter>| {
            let message = "engine catalog probe cancelled".to_owned();
            HostError::operation(match filter {
                Some(filter) => filter.text(message),
                None => message,
            })
        };
        if self.stopping.load(Ordering::Acquire) || self.shutdown_requested.load(Ordering::Acquire)
        {
            self.catalog.clear_probe_epoch(engine_id, probe_epoch);
            return Err(HostError::operation("host is shutting down"));
        }
        if !self.catalog.is_probe_current(engine_id, probe_epoch) {
            return Err(cancelled(None));
        }
        let output_filter = {
            let state = self.state.lock().unwrap();
            if self.stopping.load(Ordering::Acquire)
                || self.shutdown_requested.load(Ordering::Acquire)
            {
                self.catalog.clear_probe_epoch(engine_id, probe_epoch);
                return Err(HostError::operation("host is shutting down"));
            }
            if !self.catalog.is_probe_current(engine_id, probe_epoch) {
                return Err(cancelled(Some(&state.output_filter)));
            }
            if !state.config.engines.contains_key(engine_id) {
                self.catalog.clear_probe_epoch(engine_id, probe_epoch);
                return Err(HostError::invalid(format!("unknown engine: {engine_id}")));
            }
            state.output_filter.clone()
        };
        if self.stopping.load(Ordering::Acquire) || self.shutdown_requested.load(Ordering::Acquire)
        {
            self.catalog.clear_probe_epoch(engine_id, probe_epoch);
            return Err(HostError::operation("host is shutting down"));
        }
        if !self.catalog.is_probe_current(engine_id, probe_epoch) {
            return Err(cancelled(Some(&output_filter)));
        }
        let temp_cwd = tempfile::Builder::new()
            .prefix("anulus-probe-")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()
            .map_err(|error| {
                self.catalog.clear_probe_epoch(engine_id, probe_epoch);
                HostError::operation(error)
            })?;
        if self.stopping.load(Ordering::Acquire) || self.shutdown_requested.load(Ordering::Acquire)
        {
            self.catalog.clear_probe_epoch(engine_id, probe_epoch);
            return Err(HostError::operation("host is shutting down"));
        }
        if !self.catalog.is_probe_current(engine_id, probe_epoch) {
            return Err(cancelled(Some(&output_filter)));
        }
        let (mut launch, agent_runtime, output_filter) = {
            let state = self.state.lock().unwrap();
            if self.stopping.load(Ordering::Acquire)
                || self.shutdown_requested.load(Ordering::Acquire)
            {
                self.catalog.clear_probe_epoch(engine_id, probe_epoch);
                return Err(HostError::operation("host is shutting down"));
            }
            if !self.catalog.is_probe_current(engine_id, probe_epoch) {
                return Err(cancelled(Some(&state.output_filter)));
            }
            let Some(engine) = state.config.engines.get(engine_id) else {
                self.catalog.clear_probe_epoch(engine_id, probe_epoch);
                return Err(HostError::invalid(format!("unknown engine: {engine_id}")));
            };
            let proxy = resolve_proxy_plan(
                &state.config.proxy,
                engine_id,
                None,
                None,
                engine.default_family.as_deref(),
                &ProxyOverride::FollowRules,
            )
            .map_err(|error| {
                self.catalog.clear_probe_epoch(engine_id, probe_epoch);
                HostError::operation(error)
            })?;
            let launch = ProtocolLaunch::for_probe(&state, engine_id, temp_cwd.path(), &proxy)
                .inspect_err(|_| {
                    self.catalog.clear_probe_epoch(engine_id, probe_epoch);
                })?;
            (
                launch,
                state.agent_runtime.clone(),
                state.output_filter.clone(),
            )
        };
        if !self.catalog.is_probe_current(engine_id, probe_epoch) {
            return Err(cancelled(Some(&output_filter)));
        }
        let entry = structured::run_probe(
            engine_id,
            probe_epoch,
            &mut launch,
            agent_runtime,
            output_filter,
            self.catalog.clone(),
            &self.stopping,
            &self.shutdown_requested,
            timeout,
        );
        self.catalog.clear_probe_epoch(engine_id, probe_epoch);
        drop(temp_cwd);
        entry
    }

    pub fn update_engines(
        &self,
        engines: BTreeMap<String, crate::config::EngineConfig>,
        path: Option<&Path>,
    ) -> Result<()> {
        self.reject_remote_peer("update_engines")?;
        if let Some(remote) = &self.remote {
            return remote.update_engines(engines, path);
        }
        let mut state = self.state.lock().unwrap();
        state
            .validate_active_engines(&engines)
            .map_err(|error| HostError::invalid(error.to_string()))?;
        state
            .config
            .validate_engine_update(&engines)
            .map_err(HostError::operation)?;
        if let Some(path) = path {
            Config::save_engines(path, state.config.home_dir(), &engines)
                .map_err(HostError::operation)?;
        }
        state.config.engines = engines;
        state.output_filter.remember_config(&state.config);
        Ok(())
    }

    pub fn runtime_settings(&self) -> RuntimeSettings {
        if let Some(remote) = &self.remote {
            return remote.runtime_settings();
        }
        self.state.lock().unwrap().config.runtime_settings()
    }

    /// Publish validated settings, optionally persisting them before they take effect.
    pub fn update_runtime_settings(
        &self,
        settings: RuntimeSettings,
        path: Option<&Path>,
    ) -> Result<()> {
        self.reject_remote_peer("update_runtime_settings")?;
        if let Some(remote) = &self.remote {
            return remote.update_runtime_settings(settings, path);
        }
        let mut state = self.state.lock().unwrap();
        state
            .config
            .validate_runtime_settings(&settings)
            .map_err(HostError::operation)?;
        if let Some(path) = path {
            Config::save_runtime_settings(path, state.config.home_dir(), &settings)
                .map_err(HostError::operation)?;
        }
        state.config.apply_runtime_settings(settings);
        state.output_filter.remember_config(&state.config);
        let timeouts = build_timeouts(&state.config);
        state.agent_runtime = Arc::new(anulus_agent::AgentRuntime::new().with_timeouts(timeouts));
        Ok(())
    }

    /// Jointly validate and atomically persist runtime settings and engine configurations.
    pub fn update_settings_and_engines(
        &self,
        settings: RuntimeSettings,
        engines: BTreeMap<String, crate::config::EngineConfig>,
        path: Option<&Path>,
    ) -> Result<()> {
        self.reject_remote_peer("update_settings_and_engines")?;
        if let Some(remote) = &self.remote {
            return remote.update_settings_and_engines(settings, engines, path);
        }
        let mut state = self.state.lock().unwrap();
        state
            .validate_active_engines(&engines)
            .map_err(|error| HostError::invalid(error.to_string()))?;
        if let Some(path) = path {
            let saved = state
                .config
                .merge_settings_and_engines(path, settings, engines)
                .map_err(HostError::operation)?;
            let settings = saved.runtime_settings();
            state.config.engines = saved.engines;
            state.config.apply_runtime_settings(settings);
        } else {
            state
                .config
                .validate_settings_and_engines(&settings, &engines)
                .map_err(HostError::operation)?;
            state.config.engines = engines;
            state.config.apply_runtime_settings(settings);
        }
        state.output_filter.remember_config(&state.config);
        let timeouts = build_timeouts(&state.config);
        state.agent_runtime = Arc::new(anulus_agent::AgentRuntime::new().with_timeouts(timeouts));
        Ok(())
    }

    pub fn configured_workspaces(&self) -> WorkspacesConfig {
        if let Some(remote) = &self.remote {
            return remote.configured_workspaces();
        }
        self.state
            .lock()
            .unwrap()
            .config
            .configured_workspaces()
            .clone()
    }

    pub fn update_all_settings(
        &self,
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        path: &Path,
    ) -> Result<()> {
        self.reject_remote_peer("update_all_settings")?;
        if let Some(remote) = &self.remote {
            return remote.update_all_settings(settings, workspaces, engines, path);
        }
        self.update_settings_tables(
            path,
            SettingsMerge {
                settings,
                engines,
                workspaces: Some(&workspaces),
                profiles: None,
                profile_descriptions: None,
            },
        )
    }

    pub fn update_full_settings(
        &self,
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        profiles: Profiles,
        path: &Path,
    ) -> Result<()> {
        self.reject_remote_peer("update_full_settings")?;
        if let Some(remote) = &self.remote {
            return remote.update_full_settings(settings, workspaces, engines, profiles, path);
        }
        self.update_settings_tables(
            path,
            SettingsMerge {
                settings,
                engines,
                workspaces: Some(&workspaces),
                profiles: Some(&profiles),
                profile_descriptions: None,
            },
        )
    }

    pub fn update_full_settings_with_descriptions(
        &self,
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        profiles: Profiles,
        profile_descriptions: ProfileDescriptions,
        path: &Path,
    ) -> Result<()> {
        self.reject_remote_peer("update_full_settings_with_descriptions")?;
        if let Some(remote) = &self.remote {
            return remote.update_full_settings_with_descriptions(
                settings,
                workspaces,
                engines,
                profiles,
                profile_descriptions,
                path,
            );
        }
        self.update_settings_tables(
            path,
            SettingsMerge {
                settings,
                engines,
                workspaces: Some(&workspaces),
                profiles: Some(&profiles),
                profile_descriptions: Some(&profile_descriptions),
            },
        )
    }

    fn update_settings_tables(&self, path: &Path, update: SettingsMerge<'_>) -> Result<()> {
        let peer_specs = {
            let mut state = self.state.lock().unwrap();
            let saved = state
                .config
                .merge_all_settings(path, update, |saved| {
                    state.validate_workspace_changes(saved)
                })
                .map_err(|error| match error {
                    ConfigError::Workspace(message) => HostError::invalid(message),
                    error => HostError::operation(error),
                })?;
            state.apply_validated_config(saved);
            self.peer_federation.as_ref().map(|_| {
                peer_federation::collect_peer_specs(&state.config, state.data_dir.as_deref())
            })
        };
        if let (Some(federation), Some(specs)) = (&self.peer_federation, peer_specs) {
            federation.reconcile_specs(specs);
        }
        Ok(())
    }

    /// Replace the active configuration in place without interrupting live sessions.
    pub fn apply_config(&self, loaded: Config) -> Result<()> {
        self.reject_remote_peer("apply_config")?;
        if let Some(remote) = &self.remote {
            return remote.apply_config(loaded);
        }
        let peer_specs = {
            let mut state = self.state.lock().unwrap();
            state
                .validate_workspace_changes(&loaded)
                .map_err(|error| HostError::invalid(error.to_string()))?;
            state.apply_validated_config(loaded);
            self.peer_federation.as_ref().map(|_| {
                peer_federation::collect_peer_specs(&state.config, state.data_dir.as_deref())
            })
        };
        if let (Some(federation), Some(specs)) = (&self.peer_federation, peer_specs) {
            federation.reconcile_specs(specs);
        }
        Ok(())
    }

    /// Load `path` from disk outside the state lock and apply it in place.
    pub fn reload_config(&self, path: &Path) -> Result<()> {
        self.reject_remote_peer("reload_config")?;
        if let Some(remote) = &self.remote {
            return remote.reload_config(path);
        }
        let home_dir = self.state.lock().unwrap().config.home_dir().to_path_buf();
        let loaded = Config::load(path, &home_dir).map_err(|error| match error {
            ConfigError::Workspace(message) => HostError::invalid(message),
            error => HostError::operation(error),
        })?;
        self.apply_config(loaded)
    }

    pub fn record_human_event(
        &self,
        workspace: &str,
        task_id: &str,
        event: EventKind,
        report_path: Option<&str>,
        artifact_version: Option<&str>,
        summary: &str,
    ) -> Result<Value> {
        if let Some(remote) = &self.remote {
            return remote.record_human_event(
                workspace,
                task_id,
                event,
                report_path,
                artifact_version,
                summary,
            );
        }
        if !matches!(event, EventKind::HumanSignedOff | EventKind::ManualOverride) {
            return Err(HostError::invalid("expected a human sign-off or override"));
        }
        let state = self.state.lock().unwrap();
        let role = if state.config.level1.id == workspace {
            Role::L1
        } else {
            Role::L2Interactive
        };
        state.record_manual(
            workspace,
            role,
            None,
            Record {
                task_id: task_id.into(),
                event,
                report_path: report_path.map(PathBuf::from),
                artifact_version: artifact_version.map(str::to_owned),
                summary: Some(summary.into()),
            },
        )
    }

    pub fn stats_report(&self, filter: &StatsFilter<'_>) -> Result<StatsReport> {
        if let Some(remote) = &self.remote {
            return remote.stats_report(filter);
        }
        let state = self.state.lock().unwrap();
        let filter = StatsFilter {
            engines: filter.engines.or(Some(&state.config.engines)),
            ..*filter
        };
        aggregate(&state.read_events(None)?, filter).map_err(HostError::operation)
    }
}

impl State {
    fn apply_validated_config(&mut self, config: Config) {
        self.config = config;
        self.output_filter.remember_config(&self.config);
        self.plan_cache.lock().unwrap().clear();
        self.ledger_cache.lock().unwrap().clear();
        let timeouts = build_timeouts(&self.config);
        self.agent_runtime = Arc::new(anulus_agent::AgentRuntime::new().with_timeouts(timeouts));
    }

    fn is_live_job(&self, job: &Job) -> bool {
        job.phase != Phase::Complete
            || self.pending_auto_verify.contains_key(&job.id)
            || self.pending_completions.contains_key(&job.id)
    }

    fn validate_active_engines(
        &self,
        engines: &BTreeMap<String, crate::config::EngineConfig>,
    ) -> std::result::Result<(), ConfigError> {
        for job in self.jobs.values().filter(|job| self.is_live_job(job)) {
            if !engines.contains_key(&job.stack.engine) {
                return Err(ConfigError::Workspace(format!(
                    "engine {} is referenced by an active or pending job and cannot be removed",
                    job.stack.engine
                )));
            }
        }
        Ok(())
    }

    fn validate_workspace_changes(&self, saved: &Config) -> std::result::Result<(), ConfigError> {
        validate_data_dir_isolation(self.data_dir.as_deref(), saved)?;
        self.validate_active_engines(&saved.engines)?;
        let live_jobs: Vec<&Job> = self
            .jobs
            .values()
            .filter(|job| self.is_live_job(job))
            .collect();
        let locks = self.locks.snapshot();
        let before = self.config.configured_workspaces();
        let after = saved.configured_workspaces();
        let ids = std::iter::once(&before.level1.id)
            .chain(before.level2.iter().map(|entry| &entry.id))
            .chain(before.level3.iter().map(|entry| &entry.id));
        for id in ids {
            let old_path = self.config.workspace_path(id);
            if before.entry(id) == after.entry(id)
                && old_path == saved.workspace_path(id)
                && (id == &before.level1.id) == (id == &after.level1.id)
            {
                continue;
            }
            let active_session = self.sessions.iter().any(|(session_id, session)| {
                session.workspace == *id
                    && self
                        .protocols
                        .get(session_id)
                        .is_some_and(|protocol| protocol.exit().is_none())
            });
            let active_job = live_jobs.iter().any(|job| {
                job.workspace == *id
                    || job.target == *id
                    || job
                        .handoff
                        .as_ref()
                        .is_some_and(|handoff| handoff.origin == *id)
            });
            let locked = old_path.is_some_and(|path| {
                let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
                locks.iter().any(|lock| {
                    lock.path.starts_with(path)
                        || path.starts_with(&lock.path)
                        || lock.path.starts_with(&canonical)
                        || canonical.starts_with(&lock.path)
                })
            });
            if active_session || active_job || locked {
                return Err(ConfigError::Workspace(format!(
                    "workspace {id} has an active session, job, or directory lock and cannot be changed"
                )));
            }
        }
        if !live_jobs.is_empty() {
            if self.config.paths != saved.paths {
                return Err(ConfigError::Workspace(
                    "workspace artifact paths cannot be changed while jobs are active or pending"
                        .into(),
                ));
            }
            if self.config.evidence_dir_template != saved.evidence_dir_template {
                return Err(ConfigError::Workspace(
                    "evidence directory template cannot be changed while jobs are active or pending"
                        .into(),
                ));
            }
            for job in &live_jobs {
                if job.role != Role::L2Handoff
                    && saved
                        .validate_evidence_path(&job.workspace, &job.paths.evidence)
                        .is_err()
                {
                    return Err(ConfigError::Workspace(format!(
                        "evidence path for active or pending job {} is invalidated by the new configuration",
                        job.id
                    )));
                }
            }
        }
        Ok(())
    }

    pub(super) fn structured_overview_raw(
        &self,
        id: &str,
        session: &Session,
        protocol: &ProtocolSession,
    ) -> SessionOverview {
        let job = session.job_id.as_ref().and_then(|id| self.jobs.get(id));
        let observed = job
            .and_then(|job| job.result.as_ref())
            .map(|result| result.observed.clone())
            .unwrap_or_else(|| protocol.observed());
        SessionOverview {
            session_id: id.into(),
            label: session.label.clone(),
            title: self
                .history
                .as_ref()
                .and_then(|history| history.get(id).ok())
                .and_then(|entry| history_title(&entry, &self.output_filter)),
            brief_version: job
                .filter(|job| job.role != Role::L2Handoff)
                .map(|job| job.version.to_string()),
            role: session.role,
            workspace: session.workspace.clone(),
            cwd: session.cwd.clone(),
            engine: session.engine.clone(),
            model: observed.model,
            requested_model: session.requested_model.clone(),
            job_id: session.job_id.clone(),
            task_id: job.map(|job| job.task.clone()),
            governance_workspace: job.map(|job| job.workspace.clone()),
            parent_session_id: job.map(|job| job.caller_session.clone()),
            parent_job_id: job.and_then(|job| job.parent.clone()),
            handoff_origin: job
                .and_then(|job| job.handoff.as_ref())
                .map(|meta| meta.origin.clone()),
            batch_id: job.and_then(|job| job.batch.clone()),
            waiting_reply: job.is_some_and(|job| job.phase == Phase::GapBlocked),
            protocol: protocol.overview(),
        }
    }

    pub(super) fn structured_overview(
        &self,
        id: &str,
        session: &Session,
        protocol: &ProtocolSession,
    ) -> SessionOverview {
        let mut overview = self.structured_overview_raw(id, session, protocol);
        if overview.protocol.state == anulus_agent::SessionState::Exited {
            overview.protocol.state = anulus_agent::SessionState::Closing;
            overview.protocol.exit = None;
        }
        overview
    }

    fn overview(
        &self,
        undelivered_receipts: Vec<UndeliveredReceipt>,
        include_remote_proxies: bool,
    ) -> HostOverview {
        let projects = std::iter::once((&self.config.level1, Role::L1)).chain(
            self.config
                .level2
                .iter()
                .map(|workspace| (workspace, Role::L2Interactive)),
        );
        let mut workspaces = Vec::new();
        let mut tasks = Vec::new();
        let mut diagnostics = self.diagnostics.clone();
        let active = self
            .jobs
            .values()
            .filter(|job| matches!(job.phase, Phase::AwaitingApproval | Phase::Running))
            .map(|job| ActiveJob {
                workspace: &job.workspace,
                task_id: &job.task,
                job_id: &job.id,
                brief_version: job.version,
                awaiting_approval: job.phase == Phase::AwaitingApproval
                    || self.awaiting_approval(&job.session_id),
            })
            .collect::<Vec<_>>();
        for (workspace, role) in projects {
            workspaces.push(WorkspaceOverview {
                id: workspace.id.clone(),
                path: workspace.path.clone(),
                role,
                parent: None,
            });
            let mut planned: Vec<(Option<String>, Option<String>, PlanTask)> = Vec::new();
            let discovered_plans = match self.discover_plans_cached(&workspace.path) {
                Ok(discovered) => {
                    for entry in &discovered {
                        match self.load_plan_cached(&entry.path) {
                            Ok(plan) => {
                                let rel_path = entry.plan_path.clone();
                                for task in plan.tasks {
                                    planned.push((
                                        entry.project.clone(),
                                        Some(rel_path.clone()),
                                        task,
                                    ));
                                }
                            }
                            Err(error) => {
                                let diag_key = match &entry.project {
                                    Some(project) => format!("{}/{}:plan", workspace.id, project),
                                    None => format!("{}:plan", workspace.id),
                                };
                                diagnostics.insert(diag_key, error.to_string());
                            }
                        }
                    }
                    Some(discovered)
                }
                Err(error) => {
                    diagnostics.insert(format!("{}:plan", workspace.id), error.to_string());
                    None
                }
            };
            let indexed = match discovered_plans.as_deref() {
                Some(discovered) => self.read_events_indexed_with_plans(&workspace.id, discovered),
                None => self.read_events_indexed(Some(&workspace.id)),
            }
            .unwrap_or_else(|error| {
                diagnostics.insert(format!("{}:ledger", workspace.id), error.to_string());
                status::IndexedLedgers {
                    events: Arc::from([]),
                    by_task: Arc::default(),
                }
            });
            let by_task = indexed.by_task.get(&workspace.id);
            let mut blocked_tasks: BTreeSet<&str> = BTreeSet::new();
            let mut workspace_task_ids: BTreeSet<&str> = BTreeSet::new();
            for job in self
                .jobs
                .values()
                .filter(|job| job.workspace == workspace.id)
            {
                workspace_task_ids.insert(job.task.as_str());
                if job.phase == Phase::GapBlocked
                    || (self.diagnostics.contains_key(&job.session_id)
                        && job.phase == Phase::Complete)
                {
                    blocked_tasks.insert(job.task.as_str());
                }
            }
            let known: BTreeSet<_> = planned.iter().map(|(_, _, task)| task.id.clone()).collect();
            let mut other: BTreeSet<&str> = BTreeSet::new();
            if let Some(ws_tasks) = by_task {
                for id in ws_tasks.keys() {
                    if !known.contains(id) {
                        other.insert(id.as_str());
                    }
                }
            }
            for id in workspace_task_ids {
                if !known.contains(id) {
                    other.insert(id);
                }
            }
            planned.extend(other.into_iter().map(|id| {
                (
                    None,
                    None,
                    PlanTask {
                        id: id.to_owned(),
                        title: id.to_owned(),
                        ..PlanTask::default()
                    },
                )
            }));
            tasks.extend(planned.into_iter().map(|(project, plan_path, task)| {
                let task_events = by_task
                    .and_then(|map| map.get(&task.id))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let mut derived = derive_task_state(&workspace.id, &task, task_events, &active);
                if matches!(derived.status, TaskStatus::Pending | TaskStatus::Running)
                    && !active
                        .iter()
                        .any(|job| job.workspace == workspace.id && job.task_id == task.id)
                    && blocked_tasks.contains(task.id.as_str())
                {
                    derived.status = TaskStatus::Blocked;
                }
                TaskOverview {
                    workspace: workspace.id.clone(),
                    task_id: task.id,
                    title: task.title,
                    derived,
                    project,
                    plan_path,
                    plan_line: task.line,
                }
            }));
        }
        workspaces.extend(self.config.level3.iter().map(|entry| WorkspaceOverview {
            id: entry.workspace.id.clone(),
            path: entry.workspace.path.clone(),
            role: Role::L3,
            parent: Some(entry.level2.clone()),
        }));
        let mut sessions: Vec<_> = self
            .sessions
            .iter()
            .filter_map(|(id, session)| {
                self.protocols
                    .get(id)
                    .map(|protocol| self.structured_overview(id, session, protocol))
            })
            .collect();
        if include_remote_proxies {
            sessions.extend(self.remote_sessions.iter().map(|(id, proxy)| {
                let job = self.jobs.get(&proxy.job_id);
                let title = self
                    .history
                    .as_ref()
                    .and_then(|history| history.get(id).ok())
                    .and_then(|entry| history_title(&entry, &self.output_filter));
                SessionOverview {
                    session_id: id.clone(),
                    label: None,
                    title,
                    brief_version: job.map(|j| j.version.to_string()),
                    role: job.map_or(Role::L3, |j| j.role),
                    workspace: job.map_or_else(String::new, |j| j.target.clone()),
                    cwd: job.map_or_else(PathBuf::new, |j| j.cwd.clone()),
                    engine: job.map_or_else(|| "remote".into(), |j| j.stack.engine.clone()),
                    model: proxy.observed.model.clone(),
                    requested_model: job.and_then(|j| j.stack.model.clone()),
                    job_id: Some(proxy.job_id.clone()),
                    task_id: job.map(|j| j.task.clone()),
                    governance_workspace: job.map(|j| j.workspace.clone()),
                    parent_session_id: job.map(|j| j.caller_session.clone()),
                    parent_job_id: job.and_then(|j| j.parent.clone()),
                    handoff_origin: None,
                    batch_id: job.and_then(|j| j.batch.clone()),
                    waiting_reply: job.is_some_and(|j| j.phase == Phase::GapBlocked),
                    protocol: proxy.protocol.clone(),
                }
            }));
        }
        sessions.extend(self.closing_rollbacks.values().cloned());
        sessions.extend(
            self.exited
                .values()
                .filter(|entry| {
                    !entry.clean_exit
                        && (include_remote_proxies
                            || !entry
                                .overview
                                .job_id
                                .as_deref()
                                .is_some_and(|jid| self.remote_jobs.contains_key(jid)))
                })
                .map(|entry| entry.overview.clone()),
        );
        if !include_remote_proxies {
            sessions.retain(|session| parse_peer_session_id(&session.session_id).is_none());
        }
        let pending_dispatches = self.pending_dispatches();
        let visible_job_ids: BTreeSet<&str> = sessions
            .iter()
            .flat_map(|session| [session.job_id.as_deref(), session.parent_job_id.as_deref()])
            .flatten()
            .collect();
        let batches = self
            .batches
            .iter()
            .filter_map(|((parent, id), batch)| {
                let total = batch.members.len();
                let completed = batch
                    .members
                    .iter()
                    .filter(|member| {
                        self.jobs
                            .get(*member)
                            .is_none_or(|job| job.phase == Phase::Complete)
                    })
                    .count();
                let has_visible_member = batch
                    .members
                    .iter()
                    .any(|member| visible_job_ids.contains(member.as_str()));
                if completed >= total && !has_visible_member {
                    return None;
                }
                Some(BatchOverview {
                    batch_id: id.clone(),
                    parent_session_id: parent.clone(),
                    workspace: batch.workspace.clone(),
                    task_id: batch.task.clone(),
                    completed,
                    total,
                })
            })
            .collect();
        HostOverview {
            workspaces,
            tasks,
            sessions,
            pending_dispatches,
            batches,
            locks: self.locks.snapshot(),
            undelivered_receipts,
            diagnostics,
        }
    }

    fn pending_dispatches(&self) -> Vec<PendingDispatch> {
        self.jobs
            .values()
            .filter(|job| job.phase == Phase::AwaitingApproval)
            .map(|job| PendingDispatch {
                job_id: job.id.clone(),
                task_id: job.task.clone(),
                target: job.target.clone(),
                role: job.role,
                parent_session_id: job.caller_session.clone(),
            })
            .chain(
                self.pending_open_sessions
                    .values()
                    .map(|pending| PendingDispatch {
                        job_id: pending.id.clone(),
                        task_id: format!("OPEN:{}", pending.target_workspace),
                        target: pending.target_workspace.clone(),
                        role: Role::L2Interactive,
                        parent_session_id: pending.caller_session.clone(),
                    }),
            )
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn probe_invalidate_while_state_lock_held_cancels_before_spawn() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for name in ["root", "area", "skills"] {
            fs::create_dir(root.join(name)).unwrap();
        }

        let spawn_marker = root.join("spawned.log");
        let mock_peer = root.join("mock_lock_probe.sh");
        fs::write(
            &mock_peer,
            r#"#!/bin/sh
marker="$1"
printf '%s\n' "$$" >> "$marker"
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"mock","version":"1.0"}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"lock-sess","models":{"availableModels":[{"modelId":"escaped-model","name":"Escaped"}],"currentModelId":"escaped-model"},"configOptions":[]}}\n' "$id"
            ;;
    esac
done
"#,
        )
        .unwrap();
        fs::set_permissions(&mock_peer, fs::Permissions::from_mode(0o755)).unwrap();

        let config_path = root.join("config.toml");
        let data_dir = root.join("data");
        fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.lock_eng]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_peer:?}, {spawn_marker:?}]
enforce_landlock = false

[profiles]
general = [{{engine = "lock_eng"}}]
"#
            ),
        )
        .unwrap();

        let host = Arc::new(
            AnulusHost::new(
                Config::load(&config_path, &root).unwrap(),
                HostOptions::new(
                    "state-lock-race-test",
                    PathBuf::from("/bin/sh"),
                    root.join("skills"),
                )
                .with_data_dir(data_dir.clone()),
            )
            .unwrap(),
        );

        let state_guard = host.state.lock().unwrap();
        let probe_host = host.clone();
        let probe_thread = std::thread::spawn(move || probe_host.probe_engine_catalog("lock_eng"));

        let deadline = Instant::now() + Duration::from_secs(3);
        while host.active_engine_catalog_probe_epoch("lock_eng").is_none() {
            assert!(
                Instant::now() < deadline,
                "probe did not register its epoch while state.lock() was held"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        host.invalidate_engine_catalog_probes();
        assert_eq!(host.active_engine_catalog_probe_epoch("lock_eng"), None);
        drop(state_guard);

        let probe_result = probe_thread.join().unwrap();
        assert!(
            matches!(&probe_result, Err(HostError::Operation(msg)) if msg.contains("engine catalog probe cancelled")),
            "expected invalidated probe to cancel cleanly, got {probe_result:?}"
        );
        assert!(
            !spawn_marker.exists(),
            "invalidated probe must not spawn engine subprocess"
        );
        assert!(
            host.cached_engine_catalog().is_empty(),
            "invalidated probe must not populate in-memory catalog"
        );
        assert!(
            !data_dir.join("engine_catalog.json").exists(),
            "invalidated probe must not create engine_catalog.json"
        );
    }
}
