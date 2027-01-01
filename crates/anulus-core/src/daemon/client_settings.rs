//! Configuration, probing, governance event, and statistics RPCs for `DaemonClient`.

use super::{
    client::{DaemonClient, unexpected},
    protocol::{PROBE_RPC_TIMEOUT, RpcRequest, RpcResponse},
    remote_fs::{RemoteDirListing, RemoteFileContent},
    wire_types::{HostHello, ProbeSnapshotData},
};
use crate::{
    Config, EngineCatalogEntry, RuntimeSettings, StatsFilter, StatsReport, WorkspacesConfig,
    config::{EngineConfig, HostUiClosePolicy},
    ledger::EventKind,
    orchestrator::HostError,
    routing::{ProfileDescriptions, Profiles},
};
use anulus_agent::ProbeOutcome;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

impl DaemonClient {
    pub fn hello(&self) -> Result<HostHello, HostError> {
        match self.call(RpcRequest::Hello)? {
            RpcResponse::Hello { value } => Ok(value),
            other => Err(unexpected("hello", other)),
        }
    }

    pub fn list_session_dir(
        &self,
        session_id: &str,
        rel_path: &str,
        max_entries: usize,
    ) -> Result<RemoteDirListing, HostError> {
        match self.call(RpcRequest::ListSessionDir {
            session_id: session_id.to_owned(),
            rel_path: rel_path.to_owned(),
            max_entries,
        })? {
            RpcResponse::RemoteDir { value } => Ok(value),
            other => Err(unexpected("remote directory listing", other)),
        }
    }

    pub fn read_session_file(
        &self,
        session_id: &str,
        rel_path: &str,
        max_bytes: usize,
    ) -> Result<RemoteFileContent, HostError> {
        match self.call(RpcRequest::ReadSessionFile {
            session_id: session_id.to_owned(),
            rel_path: rel_path.to_owned(),
            max_bytes,
        })? {
            RpcResponse::RemoteFile { value } => Ok(value),
            other => Err(unexpected("remote file content", other)),
        }
    }

    pub fn configured_profiles(&self) -> Profiles {
        match self.call(RpcRequest::ConfiguredProfiles) {
            Ok(RpcResponse::Profiles { value }) => value,
            _ => Profiles::new(),
        }
    }

    pub fn configured_profile_descriptions(&self) -> ProfileDescriptions {
        match self.call(RpcRequest::ConfiguredProfileDescriptions) {
            Ok(RpcResponse::ProfileDescriptions { value }) => value,
            _ => ProfileDescriptions::new(),
        }
    }

    pub fn configured_engines(&self) -> BTreeMap<String, EngineConfig> {
        match self.call(RpcRequest::ConfiguredEngines) {
            Ok(RpcResponse::Engines { value }) => value,
            _ => BTreeMap::new(),
        }
    }

    pub fn cached_engine_catalog(&self) -> Vec<EngineCatalogEntry> {
        match self.call(RpcRequest::CachedEngineCatalog) {
            Ok(RpcResponse::EngineCatalog { value }) => value,
            _ => Vec::new(),
        }
    }

    pub fn begin_engine_catalog_probe(&self, engine_id: &str) -> u64 {
        match self.call(RpcRequest::BeginEngineCatalogProbe {
            engine_id: engine_id.to_owned(),
        }) {
            Ok(RpcResponse::U64 { value }) => value,
            _ => 0,
        }
    }

    pub fn probe_engine_catalog(&self, engine_id: &str) -> Result<EngineCatalogEntry, HostError> {
        match self.call_with_timeout(
            RpcRequest::ProbeEngineCatalog {
                engine_id: engine_id.to_owned(),
            },
            PROBE_RPC_TIMEOUT,
        )? {
            RpcResponse::EngineCatalogEntry { value } => Ok(value),
            other => Err(unexpected("engine catalog entry", other)),
        }
    }

    pub fn probe_engine_catalog_with_epoch(
        &self,
        engine_id: &str,
        probe_epoch: u64,
    ) -> Result<EngineCatalogEntry, HostError> {
        match self.call_with_timeout(
            RpcRequest::ProbeEngineCatalogWithEpoch {
                engine_id: engine_id.to_owned(),
                probe_epoch,
            },
            PROBE_RPC_TIMEOUT,
        )? {
            RpcResponse::EngineCatalogEntry { value } => Ok(value),
            other => Err(unexpected("engine catalog entry", other)),
        }
    }

    pub fn invalidate_engine_catalog_probes(&self) {
        let _ = self.call_unit(RpcRequest::InvalidateEngineCatalogProbes);
    }

    pub fn active_engine_catalog_probe_epoch(&self, engine_id: &str) -> Option<u64> {
        match self.call(RpcRequest::ActiveEngineCatalogProbeEpoch {
            engine_id: engine_id.to_owned(),
        }) {
            Ok(RpcResponse::OptU64 { value }) => value,
            _ => None,
        }
    }

    pub fn probe_engine_catalog_with_timeout(
        &self,
        engine_id: &str,
        timeout: Duration,
    ) -> Result<EngineCatalogEntry, HostError> {
        let rpc_timeout = timeout.saturating_add(Duration::from_secs(10));
        match self.call_with_timeout(
            RpcRequest::ProbeEngineCatalogWithTimeout {
                engine_id: engine_id.to_owned(),
                timeout_ms: timeout.as_millis().min(u128::from(u64::MAX)) as u64,
            },
            rpc_timeout,
        )? {
            RpcResponse::EngineCatalogEntry { value } => Ok(value),
            other => Err(unexpected("engine catalog entry", other)),
        }
    }

    pub fn probe_engine_catalog_with_epoch_and_timeout(
        &self,
        engine_id: &str,
        probe_epoch: u64,
        timeout: Duration,
    ) -> Result<EngineCatalogEntry, HostError> {
        let rpc_timeout = timeout.saturating_add(Duration::from_secs(10));
        match self.call_with_timeout(
            RpcRequest::ProbeEngineCatalogWithEpochAndTimeout {
                engine_id: engine_id.to_owned(),
                probe_epoch,
                timeout_ms: timeout.as_millis().min(u128::from(u64::MAX)) as u64,
            },
            rpc_timeout,
        )? {
            RpcResponse::EngineCatalogEntry { value } => Ok(value),
            other => Err(unexpected("engine catalog entry", other)),
        }
    }

    pub fn probe_snapshot(&self) -> Result<ProbeSnapshotData, HostError> {
        match self.call(RpcRequest::ProbeSnapshot)? {
            RpcResponse::ProbeSnapshot { value } => Ok(value),
            other => Err(unexpected("probe snapshot", other)),
        }
    }

    pub fn probe_protocol_engine(
        &self,
        engine_id: &str,
        engine: EngineConfig,
        proxy_toml: Option<&str>,
        strict_direct: Option<bool>,
        timeout: Duration,
        cancellation: Option<Arc<AtomicBool>>,
    ) -> Result<ProbeOutcome, HostError> {
        let snapshot = self.probe_snapshot()?;
        crate::orchestrator::run_protocol_probe(
            snapshot,
            engine_id,
            engine,
            proxy_toml,
            strict_direct,
            timeout,
            &self.stopping,
            &self.shutdown_requested,
            cancellation,
        )
    }

    pub fn update_engines(
        &self,
        engines: BTreeMap<String, EngineConfig>,
        path: Option<&Path>,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::UpdateEngines {
            engines,
            path: path.map(Path::to_path_buf),
        })
    }

    pub fn runtime_settings(&self) -> RuntimeSettings {
        match self.call(RpcRequest::RuntimeSettings) {
            Ok(RpcResponse::RuntimeSettings { value }) => value,
            _ => RuntimeSettings::default(),
        }
    }

    pub fn update_runtime_settings(
        &self,
        settings: RuntimeSettings,
        path: Option<&Path>,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::UpdateRuntimeSettings {
            settings,
            path: path.map(Path::to_path_buf),
        })
    }

    pub fn update_settings_and_engines(
        &self,
        settings: RuntimeSettings,
        engines: BTreeMap<String, EngineConfig>,
        path: Option<&Path>,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::UpdateSettingsAndEngines {
            settings,
            engines,
            path: path.map(Path::to_path_buf),
        })
    }

    pub fn configured_workspaces(&self) -> WorkspacesConfig {
        match self.call(RpcRequest::ConfiguredWorkspaces) {
            Ok(RpcResponse::Workspaces { value }) => value,
            _ => WorkspacesConfig {
                level1: crate::WorkspaceConfigEntry {
                    id: String::new(),
                    path: String::new(),
                },
                level2: Vec::new(),
                level3: Vec::new(),
            },
        }
    }

    pub fn update_all_settings(
        &self,
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        path: &Path,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::UpdateAllSettings {
            settings,
            workspaces,
            engines,
            path: path.to_path_buf(),
        })
    }

    pub fn update_full_settings(
        &self,
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        profiles: Profiles,
        path: &Path,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::UpdateFullSettings {
            settings,
            workspaces,
            engines,
            profiles,
            path: path.to_path_buf(),
        })
    }

    pub fn update_full_settings_with_descriptions(
        &self,
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        profiles: Profiles,
        profile_descriptions: ProfileDescriptions,
        path: &Path,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::UpdateFullSettingsWithDescriptions {
            settings,
            workspaces,
            engines,
            profiles,
            profile_descriptions,
            path: path.to_path_buf(),
        })
    }

    pub fn apply_config(&self, loaded: Config) -> Result<(), HostError> {
        let toml_source = loaded.to_raw_toml().map_err(HostError::operation)?;
        let base_dir = loaded.base_dir().to_path_buf();
        let home_dir = loaded.home_dir().to_path_buf();
        let auto_stop = loaded.host.on_ui_close == HostUiClosePolicy::AutoStop;
        self.call_unit(RpcRequest::ApplyConfig {
            toml_source,
            base_dir,
            home_dir,
        })?;
        self.auto_stop_on_close.store(auto_stop, Ordering::Release);
        Ok(())
    }

    pub fn reload_config(&self, path: &Path) -> Result<(), HostError> {
        self.call_unit(RpcRequest::ReloadConfig {
            path: path.to_path_buf(),
        })?;
        if let Ok(loaded) = Config::load(path, &self.home_dir) {
            self.auto_stop_on_close.store(
                loaded.host.on_ui_close == HostUiClosePolicy::AutoStop,
                Ordering::Release,
            );
        }
        Ok(())
    }

    pub fn record_human_event(
        &self,
        workspace: &str,
        task_id: &str,
        event: EventKind,
        report_path: Option<&str>,
        artifact_version: Option<&str>,
        summary: &str,
    ) -> Result<Value, HostError> {
        match self.call(RpcRequest::RecordHumanEvent {
            workspace: workspace.to_owned(),
            task_id: task_id.to_owned(),
            event,
            report_path: report_path.map(str::to_owned),
            artifact_version: artifact_version.map(str::to_owned),
            summary: summary.to_owned(),
        })? {
            RpcResponse::Json { value } => Ok(value),
            other => Err(unexpected("json", other)),
        }
    }

    pub fn stats_report(&self, filter: &StatsFilter<'_>) -> Result<StatsReport, HostError> {
        match self.call(RpcRequest::StatsReport {
            workspace: filter.workspace.map(str::to_owned),
            host: filter.host.map(str::to_owned),
            start: filter.start,
            end: filter.end,
            engines: filter.engines.cloned(),
        })? {
            RpcResponse::StatsReport { value } => Ok(value.into()),
            other => Err(unexpected("stats report", other)),
        }
    }
}
