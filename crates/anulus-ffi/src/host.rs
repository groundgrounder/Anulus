use crate::{
    AnulusFfiError, CapabilitiesInfo, EngineCatalogEntryInfo, EngineConfigEntryInfo, EventKindInfo,
    FederationOverviewInfo, HostHelloInfo, HostOverviewInfo, HostOverviewUpdateInfo,
    ObservabilityInfo, PairedClientInfo, PairingBundleInfo, PeerEntryInfo, PeerSessionRefInfo,
    PermissionModeInfo, ProfileConfigEntryInfo, ProtocolKindInfo, ProtocolSessionOverviewInfo,
    RemoteDirListingInfo, RemoteFileContentInfo, ReplayedEntryInfo, RoleInfo, RuntimeSettingsInfo,
    RuntimeSettingsUpdateInput, SessionControlsInfo, SessionEventStream, SessionHistoryEntryInfo,
    StatsFilterInput, StatsFormat, StatsReportInfo, UserInputAnswerInput, UserInputRequestInfo,
    WorkspacesConfigInfo, models::brief_version, settings::load_config,
};
use anulus_core::{
    AnulusHost, PeerTransport, StackCandidate, StatsReport,
    agent::{
        Adapter, ApprovalDecision, ApprovalId, EngineSessionId, UserInputId, UserInputResponse,
    },
    config::proxy::ProxyOverride,
    daemon::{list_paired_clients, pair_client, revoke_paired_client},
    orchestrator::{HostError, HostOptions, RuntimeOutputFilter, SessionRequest},
    routing::{ProfileDescriptions, Profiles},
    stats::{export_csv, export_json, export_markdown},
};
use std::{
    collections::BTreeMap,
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, RwLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct HostChoicesInfo {
    pub profiles: Vec<String>,
    pub engines: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct StackCandidateInput {
    pub engine: String,
    pub model: Option<String>,
    pub model_family: Option<String>,
    #[uniffi(default = None)]
    pub thought_level: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ProxyOverrideInput {
    FollowRules,
    ForceEnable { profile: Option<String> },
    ForceDisable,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SessionRequestInput {
    pub role: RoleInfo,
    pub workspace: String,
    pub profile: String,
    pub stack_override: Vec<StackCandidateInput>,
    pub model_override: Option<String>,
    pub proxy_override: ProxyOverrideInput,
    pub label: Option<String>,
    pub permission_mode: Option<PermissionModeInfo>,
}

impl From<SessionRequestInput> for SessionRequest {
    fn from(value: SessionRequestInput) -> Self {
        Self {
            role: value.role.into(),
            workspace: value.workspace,
            profile: value.profile,
            stack_override: value
                .stack_override
                .into_iter()
                .map(|candidate| StackCandidate {
                    engine: candidate.engine,
                    model: candidate.model,
                    model_family: candidate.model_family,
                    thought_level: candidate.thought_level,
                })
                .collect(),
            model_override: value.model_override,
            proxy_override: match value.proxy_override {
                ProxyOverrideInput::FollowRules => ProxyOverride::FollowRules,
                ProxyOverrideInput::ForceEnable { profile } => ProxyOverride::ForceEnable(profile),
                ProxyOverrideInput::ForceDisable => ProxyOverride::ForceDisable,
            },
            label: value.label,
            permission_mode: value.permission_mode.map(Into::into),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ApprovalDecisionInput {
    AllowOnce,
    AllowAlways,
    Deny,
    Select { option: u32 },
}

impl From<ApprovalDecisionInput> for ApprovalDecision {
    fn from(value: ApprovalDecisionInput) -> Self {
        match value {
            ApprovalDecisionInput::AllowOnce => Self::AllowOnce,
            ApprovalDecisionInput::AllowAlways => Self::AllowAlways,
            ApprovalDecisionInput::Deny => Self::Deny,
            ApprovalDecisionInput::Select { option } => Self::Select(option as usize),
        }
    }
}

struct OpenHost {
    host: AnulusHost,
    config_path: PathBuf,
    home_dir: PathBuf,
    data_dir: Option<PathBuf>,
    host_id: String,
    filter: Arc<RuntimeOutputFilter>,
}

impl OpenHost {
    fn choices(&self) -> HostChoicesInfo {
        HostChoicesInfo {
            profiles: self.host.configured_profiles().into_keys().collect(),
            engines: self.host.configured_engines().into_keys().collect(),
        }
    }

    fn settings_error(&self, error: HostError) -> AnulusFfiError {
        if let HostError::Invalid(message) = error {
            AnulusFfiError::invalid(self.filter.text(message))
        } else {
            settings_error(error)
        }
    }

    fn error(&self, error: HostError) -> AnulusFfiError {
        convert_error(error, &self.filter)
    }

    fn reject_remote_peer(&self, operation: &str) -> Result<(), AnulusFfiError> {
        if self.host.is_remote_peer() {
            return Err(AnulusFfiError::invalid(format!(
                "{operation} is not available in remote peer thin-client mode"
            )));
        }
        Ok(())
    }

    fn stats(&self, filter: &StatsFilterInput) -> Result<StatsReport, AnulusFfiError> {
        let mut report = self
            .host
            .stats_report(&filter.as_filter()?)
            .map_err(|error| self.error(error))?;
        self.filter.scrub_stats_report(&mut report);
        Ok(report)
    }
}

#[derive(uniffi::Object)]
pub struct ProtocolProbeCancellation {
    flag: Arc<AtomicBool>,
}

#[uniffi::export]
impl ProtocolProbeCancellation {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            flag: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ProtocolProbeInfo {
    pub protocol: ProtocolKindInfo,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub server_title: Option<String>,
    pub capabilities: CapabilitiesInfo,
    pub auth_methods: Vec<String>,
}

#[derive(uniffi::Object)]
pub struct AnulusHostHandle {
    inner: RwLock<Option<Arc<OpenHost>>>,
    streams: Mutex<Vec<Weak<SessionEventStream>>>,
}

#[uniffi::export]
impl AnulusHostHandle {
    #[uniffi::constructor]
    pub fn open(
        config_path: String,
        home_dir: String,
        host_id: String,
        mcp_program: String,
        skills_root: String,
        data_dir: Option<String>,
        path_env: Option<String>,
    ) -> Result<Arc<Self>, AnulusFfiError> {
        let config_path = std::path::absolute(config_path)
            .map_err(|_| AnulusFfiError::invalid("invalid config_path"))?;
        let home_dir = PathBuf::from(home_dir);
        let config = load_config(&config_path, &home_dir)?;
        let data_dir_path = data_dir.map(PathBuf::from);
        let mut options = HostOptions::new(host_id.clone(), mcp_program.into(), skills_root.into());
        if let Some(dir) = &data_dir_path {
            options = options.with_data_dir(dir.clone());
        }
        if let Some(path) = path_env {
            options = options.with_path_env(path.into());
        }
        let host = AnulusHost::new(config, options).map_err(|error| match error {
            HostError::Invalid(_) => {
                AnulusFfiError::invalid("invalid host_id, mcp_program, skills_root or data_dir")
            }
            _ => AnulusFfiError::operation("could not start the local host"),
        })?;
        let filter = host.runtime_output_filter();
        Ok(Arc::new(Self {
            inner: RwLock::new(Some(Arc::new(OpenHost {
                host,
                config_path,
                home_dir,
                data_dir: data_dir_path,
                host_id,
                filter,
            }))),
            streams: Mutex::new(Vec::new()),
        }))
    }

    #[uniffi::constructor]
    pub fn open_shared(
        config_path: String,
        home_dir: String,
        host_id: String,
        mcp_program: String,
        skills_root: String,
        data_dir: Option<String>,
        path_env: Option<String>,
    ) -> Result<Arc<Self>, AnulusFfiError> {
        let config_path = std::path::absolute(config_path)
            .map_err(|_| AnulusFfiError::invalid("invalid config_path"))?;
        let home_dir = PathBuf::from(home_dir);
        let config = load_config(&config_path, &home_dir)?;
        let data_dir_path = data_dir.map(PathBuf::from);
        let mut options = HostOptions::new(host_id.clone(), mcp_program.into(), skills_root.into());
        if let Some(dir) = &data_dir_path {
            options = options.with_data_dir(dir.clone());
        }
        if let Some(path) = path_env {
            options = options.with_path_env(path.into());
        }
        let host = AnulusHost::attach_or_spawn(&config_path, &home_dir, config, options).map_err(
            |error| match error {
                HostError::Invalid(_) => {
                    AnulusFfiError::invalid("invalid host_id, mcp_program, skills_root or data_dir")
                }
                _ => AnulusFfiError::operation("could not start or connect to the shared host"),
            },
        )?;
        let filter = host.runtime_output_filter();
        Ok(Arc::new(Self {
            inner: RwLock::new(Some(Arc::new(OpenHost {
                host,
                config_path,
                home_dir,
                data_dir: data_dir_path,
                host_id,
                filter,
            }))),
            streams: Mutex::new(Vec::new()),
        }))
    }

    #[uniffi::constructor]
    pub fn open_peer(
        config_path: String,
        home_dir: String,
        peer_id: String,
        data_dir: Option<String>,
    ) -> Result<Arc<Self>, AnulusFfiError> {
        let config_path = std::path::absolute(config_path)
            .map_err(|_| AnulusFfiError::invalid("invalid config_path"))?;
        let home_dir = PathBuf::from(home_dir);
        let config = load_config(&config_path, &home_dir)?;
        let data_dir_path = data_dir.map(PathBuf::from);
        let host_id = config.effective_host_id("remote").to_owned();
        let host = AnulusHost::attach_peer(&peer_id, &config, data_dir_path.as_deref()).map_err(
            |error| match error {
                HostError::Invalid(message) => AnulusFfiError::invalid(message),
                HostError::Operation(message) => AnulusFfiError::operation(message),
                HostError::Guardrail(_) => {
                    AnulusFfiError::operation("could not connect to the remote peer")
                }
            },
        )?;
        let filter = host.runtime_output_filter();
        Ok(Arc::new(Self {
            inner: RwLock::new(Some(Arc::new(OpenHost {
                host,
                config_path,
                home_dir,
                data_dir: data_dir_path,
                host_id,
                filter,
            }))),
            streams: Mutex::new(Vec::new()),
        }))
    }

    pub fn is_shared_daemon(&self) -> bool {
        self.with_host(|host| Ok(host.is_remote())).unwrap_or(false)
    }

    pub fn is_remote_peer(&self) -> bool {
        self.with_host(|host| Ok(host.is_remote_peer()))
            .unwrap_or(false)
    }

    pub fn remote_peer_id(&self) -> Option<String> {
        self.with_open(|open| Ok(open.host.remote_peer_id().map(str::to_owned)))
            .ok()
            .flatten()
    }

    pub fn host_hello(&self) -> Result<HostHelloInfo, AnulusFfiError> {
        self.with_host(|host| host.hello()).map(Into::into)
    }

    pub fn configured_peers(&self) -> Vec<PeerEntryInfo> {
        let Ok(open) = self.open_handle() else {
            return Vec::new();
        };
        let Ok(config) = load_config(&open.config_path, &open.home_dir) else {
            return Vec::new();
        };
        config
            .peers
            .into_iter()
            .map(|(peer_id, peer)| {
                let (transport, target) = match peer.transport {
                    PeerTransport::Ssh => ("ssh", peer.ssh_target.unwrap_or_default()),
                    PeerTransport::Tls => ("tls", peer.address.unwrap_or_default()),
                };
                PeerEntryInfo {
                    peer_id,
                    transport: transport.to_owned(),
                    target,
                }
            })
            .collect()
    }

    pub fn list_session_dir(
        &self,
        session_id: String,
        rel_path: String,
        max_entries: u32,
    ) -> Result<RemoteDirListingInfo, AnulusFfiError> {
        self.with_host(|host| host.list_session_dir(&session_id, &rel_path, max_entries as usize))
            .map(Into::into)
    }

    pub fn read_session_file(
        &self,
        session_id: String,
        rel_path: String,
        max_bytes: u64,
    ) -> Result<RemoteFileContentInfo, AnulusFfiError> {
        self.with_open(|open| {
            let limit = usize::try_from(max_bytes).unwrap_or(usize::MAX);
            open.host
                .read_session_file(&session_id, &rel_path, limit)
                .map(|content| RemoteFileContentInfo::from_core(content, &open.filter))
                .map_err(|error| open.error(error))
        })
    }

    pub fn pair_remote_client(&self, label: String) -> Result<PairingBundleInfo, AnulusFfiError> {
        self.with_open(|open| {
            if open.host.is_remote_peer() {
                return Err(AnulusFfiError::invalid(
                    "client pairing is only available on the local host",
                ));
            }
            let data_dir = open.data_dir.as_deref().ok_or_else(|| {
                AnulusFfiError::invalid("data_dir is required for client pairing")
            })?;
            let config = load_config(&open.config_path, &open.home_dir)?;
            let effective_host_id = config.effective_host_id(&open.host_id);
            let bundle = pair_client(
                &open.config_path,
                &config,
                data_dir,
                effective_host_id,
                &label,
            )
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::InvalidInput => AnulusFfiError::invalid(error.to_string()),
                _ => AnulusFfiError::operation(error.to_string()),
            })?;
            Ok(bundle.into())
        })
    }

    pub fn list_paired_clients(&self) -> Result<Vec<PairedClientInfo>, AnulusFfiError> {
        self.with_open(|open| {
            if open.host.is_remote_peer() {
                return Err(AnulusFfiError::invalid(
                    "paired client listing is only available on the local host",
                ));
            }
            let data_dir = open.data_dir.as_deref().ok_or_else(|| {
                AnulusFfiError::invalid("data_dir is required for paired client listing")
            })?;
            let clients = list_paired_clients(data_dir)
                .map_err(|error| AnulusFfiError::operation(error.to_string()))?;
            Ok(clients.into_iter().map(Into::into).collect())
        })
    }

    pub fn revoke_paired_client(&self, client_id: String) -> Result<bool, AnulusFfiError> {
        self.with_open(|open| {
            if open.host.is_remote_peer() {
                return Err(AnulusFfiError::invalid(
                    "paired client revocation is only available on the local host",
                ));
            }
            let data_dir = open.data_dir.as_deref().ok_or_else(|| {
                AnulusFfiError::invalid("data_dir is required for paired client revocation")
            })?;
            let trimmed = client_id.trim();
            if trimmed.is_empty() {
                return Err(AnulusFfiError::invalid("client_id must be non-empty"));
            }
            revoke_paired_client(data_dir, trimmed)
                .map_err(|error| AnulusFfiError::operation(error.to_string()))
        })
    }

    pub fn shutdown_shared_daemon(&self) -> Result<(), AnulusFfiError> {
        self.with_open(|open| {
            open.reject_remote_peer("shutdown_shared_daemon")?;
            open.host
                .shutdown_shared_daemon()
                .map_err(|error| open.error(error))
        })
    }

    pub fn close_host(&self) {
        let open = self.inner.write().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(open) = open {
            open.host.request_session_shutdown();
            for stream in self
                .streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
                .filter_map(|stream| stream.upgrade())
            {
                stream.close_stream();
            }
            drop(open);
        }
    }

    pub fn set_inherited_proxy_env(
        &self,
        env: HashMap<String, String>,
    ) -> Result<(), AnulusFfiError> {
        self.with_open(|open| {
            open.reject_remote_peer("set_inherited_proxy_env")?;
            open.host
                .set_inherited_proxy_env(env.into_iter().collect())
                .map_err(|error| match error {
                    HostError::Invalid(_) => {
                        AnulusFfiError::invalid("invalid inherited proxy environment")
                    }
                    _ => AnulusFfiError::operation("could not update inherited proxy environment"),
                })
        })
    }

    pub fn bus_address(&self) -> Result<String, AnulusFfiError> {
        self.with_open(|open| Ok(open.host.bus_address()))
    }

    pub fn choices(&self) -> Result<HostChoicesInfo, AnulusFfiError> {
        self.with_open(|open| Ok(open.choices()))
    }

    pub fn reload_config(&self) -> Result<HostChoicesInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.reject_remote_peer("reload_config")?;
            let config = load_config(&open.config_path, &open.home_dir)?;
            open.host
                .apply_config(config)
                .map_err(|error| open.settings_error(error))?;
            Ok(open.choices())
        })
    }

    pub fn overview(&self) -> Result<HostOverviewInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .overview_status()
                .map(|overview| HostOverviewInfo::from_core(overview, &open.filter))
                .map_err(|error| open.error(error))
        })
    }

    pub fn overview_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Result<HostOverviewUpdateInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .overview_if_changed(since_revision)
                .map(|update| HostOverviewUpdateInfo {
                    revision: update.revision,
                    overview: update
                        .overview
                        .map(|overview| HostOverviewInfo::from_core(overview, &open.filter)),
                })
                .map_err(|error| open.error(error))
        })
    }

    pub fn federation_overview(&self) -> Result<FederationOverviewInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .federation_overview()
                .map(|overview| FederationOverviewInfo::from_core(overview, &open.filter))
                .map_err(|error| open.error(error))
        })
    }

    pub fn dismiss_exited_session(&self, session_id: String) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.dismiss_exited_session(&session_id))
    }

    pub fn has_active_sessions(&self) -> bool {
        self.with_host(|host| Ok(host.has_active_sessions()))
            .unwrap_or_default()
    }

    pub fn dismiss_undelivered_receipt(&self, receipt_id: String) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.dismiss_undelivered_receipt(&receipt_id))
    }

    pub fn has_running_work(&self) -> bool {
        self.with_host(|host| Ok(host.has_running_work()))
            .unwrap_or_default()
    }

    pub fn confirm_dispatch(&self, job_id: String, allow: bool) -> Result<String, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .confirm_dispatch(&job_id, allow)
                .map(|result| open.filter.scrub_json_lossy(result.to_string()))
                .map_err(|error| open.error(error))
        })
    }

    pub fn record_human_event(
        &self,
        workspace: String,
        task_id: String,
        kind: EventKindInfo,
        report_path: Option<String>,
        artifact_version: Option<String>,
        summary: String,
    ) -> Result<String, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .record_human_event(
                    &workspace,
                    &task_id,
                    kind.into(),
                    report_path.as_deref(),
                    artifact_version.as_deref(),
                    &open.filter.text(summary),
                )
                .map(|value| open.filter.scrub_json_lossy(value.to_string()))
                .map_err(|error| open.error(error))
        })
    }

    pub fn open_session(&self, request: SessionRequestInput) -> Result<String, AnulusFfiError> {
        self.with_host(|host| host.open_session(request.into()))
    }

    pub fn open_session_on_peer(
        &self,
        peer_id: String,
        request: SessionRequestInput,
    ) -> Result<String, AnulusFfiError> {
        self.with_host(|host| host.open_session_on_peer(&peer_id, request.into()))
    }

    pub fn resume_session(
        &self,
        request: SessionRequestInput,
        external_session_id: String,
    ) -> Result<String, AnulusFfiError> {
        self.with_host(|host| {
            host.resume_session(request.into(), EngineSessionId(external_session_id))
        })
    }

    pub fn resume_history_session(
        &self,
        history_session_id: String,
        request: SessionRequestInput,
    ) -> Result<String, AnulusFfiError> {
        self.with_host(|host| host.resume_history_session(&history_session_id, request.into()))
    }

    pub fn submit_turn(&self, session_id: String, text: String) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.submit_turn(&session_id, text))
    }

    pub fn cancel_queued_turn(
        &self,
        session_id: String,
        queued_id: u64,
    ) -> Result<Option<String>, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .cancel_queued_turn(&session_id, queued_id)
                .map(|text| text.map(|text| open.filter.text(text)))
                .map_err(|error| open.error(error))
        })
    }

    pub fn cancel_turn(&self, session_id: String) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.cancel_turn(&session_id))
    }

    pub fn decide_approval(
        &self,
        session_id: String,
        approval_id: u64,
        decision: ApprovalDecisionInput,
    ) -> Result<(), AnulusFfiError> {
        self.with_host(|host| {
            host.decide_approval(&session_id, ApprovalId(approval_id), decision.into())
        })
    }

    pub fn respond_user_input(
        &self,
        session_id: String,
        id: u64,
        answers: Option<Vec<UserInputAnswerInput>>,
    ) -> Result<(), AnulusFfiError> {
        let response = answers.map_or(UserInputResponse::Decline, |answers| {
            UserInputResponse::Submit(answers.into_iter().map(Into::into).collect())
        });
        self.with_host(|host| host.respond_user_input(&session_id, UserInputId(id), response))
    }

    pub fn pending_user_inputs(
        &self,
        session_id: String,
    ) -> Result<Vec<UserInputRequestInfo>, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .pending_user_inputs(&session_id)
                .map(|requests| {
                    requests
                        .into_iter()
                        .map(|request| UserInputRequestInfo::from_core(request, &open.filter))
                        .collect()
                })
                .map_err(|error| open.error(error))
        })
    }

    pub fn set_session_model(
        &self,
        session_id: String,
        model_id: String,
    ) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.set_session_model(&session_id, model_id))
    }

    pub fn set_session_thought_level(
        &self,
        session_id: String,
        level_id: String,
    ) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.set_session_thought_level(&session_id, level_id))
    }

    pub fn set_session_permission_mode(
        &self,
        session_id: String,
        mode: PermissionModeInfo,
    ) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.set_session_permission_mode(&session_id, mode.into()))
    }

    pub fn session_controls(
        &self,
        session_id: String,
    ) -> Result<Option<SessionControlsInfo>, AnulusFfiError> {
        self.with_open(|open| {
            Ok(open
                .host
                .session_controls(&session_id)
                .map(|controls| SessionControlsInfo::from_core(controls, &open.filter)))
        })
    }

    pub fn session_replayed_entries(
        &self,
        session_id: String,
    ) -> Result<Vec<ReplayedEntryInfo>, AnulusFfiError> {
        self.with_open(|open| {
            Ok(open
                .host
                .session_replayed_entries(&session_id)
                .into_iter()
                .map(|entry| ReplayedEntryInfo::from_core(entry, &open.filter))
                .collect())
        })
    }

    pub fn session_protocol(
        &self,
        session_id: String,
    ) -> Result<Option<ProtocolSessionOverviewInfo>, AnulusFfiError> {
        self.with_open(|open| {
            Ok(open
                .host
                .session_protocol(&session_id)
                .map(|state| ProtocolSessionOverviewInfo::from_core(state, &open.filter)))
        })
    }

    pub fn session_observability(
        &self,
        session_id: String,
    ) -> Result<Option<ObservabilityInfo>, AnulusFfiError> {
        self.with_open(|open| {
            Ok(open
                .host
                .session_observability(&session_id)
                .map(|state| ObservabilityInfo::from_core(state, &open.filter)))
        })
    }

    pub fn kill_session(&self, session_id: String) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.kill_session(&session_id))
    }

    pub fn subscribe_session_events(
        &self,
        session_id: String,
    ) -> Result<Arc<SessionEventStream>, AnulusFfiError> {
        let open = self.open_handle()?;
        let stream_slot: Arc<OnceLock<Weak<SessionEventStream>>> = Arc::new(OnceLock::new());
        let wake_slot = stream_slot.clone();
        let wake = Arc::new(move || {
            if let Some(stream) = wake_slot.get().and_then(Weak::upgrade) {
                stream.notify();
            }
        });
        let (initial, receiver, closer) = open
            .host
            .subscribe_session_events_handle(&session_id, Some(wake))
            .ok_or_else(|| AnulusFfiError::invalid("unknown session_id"))?
            .into_parts();
        let stream = Arc::new(SessionEventStream::new_with_closer(
            initial,
            receiver,
            open.filter.clone(),
            closer,
        ));
        let _ = stream_slot.set(Arc::downgrade(&stream));
        stream.notify();
        {
            let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            streams.retain(|stream| stream.strong_count() != 0);
            streams.push(Arc::downgrade(&stream));
        }
        if self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            stream.close_stream();
            return Err(AnulusFfiError::Closed);
        }
        Ok(stream)
    }

    pub fn list_session_history(
        &self,
        workspace: Option<String>,
    ) -> Result<Vec<SessionHistoryEntryInfo>, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .list_session_history(workspace.as_deref())
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|entry| SessionHistoryEntryInfo::from_core(entry, &open.filter))
                        .collect()
                })
                .map_err(|error| open.error(error))
        })
    }

    pub fn save_session_transcript(
        &self,
        session_id: String,
        json: String,
    ) -> Result<(), AnulusFfiError> {
        self.with_host(|host| host.save_session_transcript(&session_id, &json))
    }

    pub fn save_session_transcript_bounded(
        &self,
        session_id: String,
        json: String,
    ) -> Result<bool, AnulusFfiError> {
        self.with_host(|host| host.save_session_transcript_bounded(&session_id, &json))
    }

    pub fn load_session_transcript(
        &self,
        session_id: String,
    ) -> Result<Option<String>, AnulusFfiError> {
        self.with_host(|host| host.load_session_transcript(&session_id))
    }

    pub fn update_session_title(
        &self,
        session_id: String,
        title: String,
    ) -> Result<SessionHistoryEntryInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .update_session_title(&session_id, &open.filter.text(title))
                .map(|entry| SessionHistoryEntryInfo::from_core(entry, &open.filter))
                .map_err(|error| open.error(error))
        })
    }

    /// Local settings, including values needed by the editor.
    pub fn runtime_settings(&self) -> Result<RuntimeSettingsInfo, AnulusFfiError> {
        self.with_open(|open| open.host.runtime_settings().try_into())
    }

    /// Local engine settings, including the configured environment overrides.
    pub fn configured_engines(&self) -> Result<Vec<EngineConfigEntryInfo>, AnulusFfiError> {
        self.with_open(|open| {
            Ok(open
                .host
                .configured_engines()
                .into_iter()
                .map(Into::into)
                .collect())
        })
    }

    pub fn cached_engine_catalog(&self) -> Result<Vec<EngineCatalogEntryInfo>, AnulusFfiError> {
        self.with_open(|open| {
            Ok(open
                .host
                .cached_engine_catalog()
                .into_iter()
                .map(|entry| EngineCatalogEntryInfo::from_core(entry, &open.filter))
                .collect())
        })
    }

    pub fn probe_protocol_engine(
        &self,
        engine: EngineConfigEntryInfo,
        proxy_toml: Option<String>,
        strict_direct: Option<bool>,
        timeout_ms: Option<u32>,
        cancellation: Option<Arc<ProtocolProbeCancellation>>,
    ) -> Result<ProtocolProbeInfo, AnulusFfiError> {
        let (id, engine) = engine.into();
        let timeout =
            Duration::from_millis(u64::from(timeout_ms.unwrap_or(8_000).clamp(500, 30_000)));
        self.with_open(|open| {
            open.reject_remote_peer("probe_protocol_engine")?;
            let outcome = open
                .host
                .probe_protocol_engine(
                    &id,
                    engine,
                    proxy_toml.as_deref(),
                    strict_direct,
                    timeout,
                    cancellation.map(|token| token.flag.clone()),
                )
                .map_err(|error| open.error(error))?;
            Ok(ProtocolProbeInfo {
                protocol: match outcome.adapter {
                    Adapter::Acp => ProtocolKindInfo::Acp,
                    Adapter::Codex => ProtocolKindInfo::Codex,
                },
                server_name: outcome.server.name,
                server_version: outcome.server.version,
                server_title: outcome.server.title,
                capabilities: outcome.capabilities.into(),
                auth_methods: outcome.auth_methods,
            })
        })
    }

    pub fn probe_engine_catalog(
        &self,
        engine: String,
    ) -> Result<EngineCatalogEntryInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.host
                .probe_engine_catalog(&engine)
                .map(|entry| EngineCatalogEntryInfo::from_core(entry, &open.filter))
                .map_err(|error| open.error(error))
        })
    }

    pub fn configured_profiles(&self) -> Result<Vec<ProfileConfigEntryInfo>, AnulusFfiError> {
        self.with_open(|open| {
            let descriptions = open.host.configured_profile_descriptions();
            Ok(open
                .host
                .configured_profiles()
                .into_iter()
                .map(|(id, candidates)| {
                    let description = descriptions.get(&id).cloned();
                    ProfileConfigEntryInfo {
                        id,
                        candidates: candidates.into_iter().map(Into::into).collect(),
                        description,
                    }
                })
                .collect())
        })
    }

    pub fn save_settings_and_engines(
        &self,
        settings: RuntimeSettingsUpdateInput,
        engines: Vec<EngineConfigEntryInfo>,
    ) -> Result<HostChoicesInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.reject_remote_peer("save_settings_and_engines")?;
            let settings = settings.try_into()?;
            let entries = engine_entries(engines)?;
            open.host
                .update_settings_and_engines(settings, entries, Some(&open.config_path))
                .map_err(settings_error)?;
            Ok(open.choices())
        })
    }

    pub fn configured_workspaces(&self) -> Result<WorkspacesConfigInfo, AnulusFfiError> {
        self.with_open(|open| Ok(open.host.configured_workspaces().into()))
    }

    pub fn save_all_settings(
        &self,
        settings: RuntimeSettingsUpdateInput,
        workspaces: WorkspacesConfigInfo,
        engines: Vec<EngineConfigEntryInfo>,
    ) -> Result<HostChoicesInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.reject_remote_peer("save_all_settings")?;
            open.host
                .update_all_settings(
                    settings.try_into()?,
                    workspaces.into(),
                    engine_entries(engines)?,
                    &open.config_path,
                )
                .map_err(|error| open.settings_error(error))?;
            Ok(open.choices())
        })
    }

    pub fn save_full_settings(
        &self,
        settings: RuntimeSettingsUpdateInput,
        workspaces: WorkspacesConfigInfo,
        engines: Vec<EngineConfigEntryInfo>,
        profiles: Vec<ProfileConfigEntryInfo>,
    ) -> Result<HostChoicesInfo, AnulusFfiError> {
        self.with_open(|open| {
            open.reject_remote_peer("save_full_settings")?;
            let (profiles, descriptions) = profile_entries(profiles)?;
            open.host
                .update_full_settings_with_descriptions(
                    settings.try_into()?,
                    workspaces.into(),
                    engine_entries(engines)?,
                    profiles,
                    descriptions,
                    &open.config_path,
                )
                .map_err(|error| open.settings_error(error))?;
            Ok(open.choices())
        })
    }

    pub fn stats_report(
        &self,
        workspace: Option<String>,
        host_filter: Option<String>,
    ) -> Result<StatsReportInfo, AnulusFfiError> {
        self.stats_report_filtered(StatsFilterInput {
            workspace,
            host_filter,
            ..StatsFilterInput::default()
        })
    }

    pub fn export_stats(
        &self,
        format: StatsFormat,
        workspace: Option<String>,
        host_filter: Option<String>,
    ) -> Result<String, AnulusFfiError> {
        self.export_stats_filtered(
            format,
            StatsFilterInput {
                workspace,
                host_filter,
                ..StatsFilterInput::default()
            },
        )
    }

    pub fn stats_report_filtered(
        &self,
        filter: StatsFilterInput,
    ) -> Result<StatsReportInfo, AnulusFfiError> {
        self.with_open(|open| open.stats(&filter).map(Into::into))
    }

    pub fn export_stats_filtered(
        &self,
        format: StatsFormat,
        filter: StatsFilterInput,
    ) -> Result<String, AnulusFfiError> {
        self.with_open(|open| {
            let report = open.stats(&filter)?;
            let error = || AnulusFfiError::operation("could not export statistics");
            match format {
                StatsFormat::Json => export_json(&report).map_err(|_| error()),
                StatsFormat::Csv => export_csv(&report).map_err(|_| error()),
                StatsFormat::Markdown => Ok(export_markdown(&report)),
            }
        })
    }
}

#[uniffi::export]
pub fn parse_peer_session_id(session_id: String) -> Option<PeerSessionRefInfo> {
    anulus_core::parse_peer_session_id(&session_id).map(|(peer_id, raw_session_id)| {
        PeerSessionRefInfo {
            peer_id: peer_id.to_owned(),
            raw_session_id: raw_session_id.to_owned(),
        }
    })
}

impl AnulusHostHandle {
    fn open_handle(&self) -> Result<Arc<OpenHost>, AnulusFfiError> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(AnulusFfiError::Closed)
    }

    fn with_open<T>(
        &self,
        run: impl FnOnce(&OpenHost) -> Result<T, AnulusFfiError>,
    ) -> Result<T, AnulusFfiError> {
        let open = self.open_handle()?;
        run(&open)
    }

    fn with_host<T>(
        &self,
        run: impl FnOnce(&AnulusHost) -> Result<T, HostError>,
    ) -> Result<T, AnulusFfiError> {
        self.with_open(|open| run(&open.host).map_err(|error| open.error(error)))
    }
}

impl Drop for AnulusHostHandle {
    fn drop(&mut self) {
        self.close_host();
    }
}

fn engine_entries(
    engines: Vec<EngineConfigEntryInfo>,
) -> Result<BTreeMap<String, anulus_core::config::EngineConfig>, AnulusFfiError> {
    let mut entries = BTreeMap::new();
    for entry in engines {
        let (id, engine) = entry.into();
        if entries.insert(id, engine).is_some() {
            return Err(AnulusFfiError::invalid("duplicate engines.id"));
        }
    }
    Ok(entries)
}

fn profile_entries(
    profiles: Vec<ProfileConfigEntryInfo>,
) -> Result<(Profiles, ProfileDescriptions), AnulusFfiError> {
    let mut entries = Profiles::new();
    let mut descriptions = ProfileDescriptions::new();
    for profile in profiles {
        let candidates = profile.candidates.into_iter().map(Into::into).collect();
        let id = profile.id;
        if let Some(description) = profile.description {
            if description.contains(['\n', '\r', '\0']) {
                return Err(AnulusFfiError::invalid("invalid profile_descriptions"));
            }
            let trimmed = description.trim();
            if !trimmed.is_empty() {
                descriptions.insert(id.clone(), trimmed.to_owned());
            }
        }
        if entries.insert(id, candidates).is_some() {
            return Err(AnulusFfiError::invalid("duplicate profiles.id"));
        }
    }
    Ok((entries, descriptions))
}

fn convert_error(error: HostError, filter: &RuntimeOutputFilter) -> AnulusFfiError {
    match error {
        HostError::Invalid(message) => AnulusFfiError::invalid(filter.text(message)),
        HostError::Operation(message) => AnulusFfiError::operation(filter.text(message)),
        HostError::Guardrail(error) => AnulusFfiError::Guardrail {
            code: serde_json::to_value(error.error_code)
                .expect("guardrail code is serializable")
                .as_str()
                .expect("guardrail code is a string")
                .into(),
            message: filter.text(error.message),
            next_brief_version: error.next_brief_version.map(brief_version),
        },
    }
}

fn settings_error(error: HostError) -> AnulusFfiError {
    let detail = error.to_string();
    if ["conflict", "modified externally"]
        .iter()
        .any(|part| detail.contains(part))
    {
        AnulusFfiError::invalid("configuration file changed on disk; reload settings before saving")
    } else if ["proxy", "pre_command", "bypass"]
        .iter()
        .any(|part| detail.contains(part))
    {
        AnulusFfiError::invalid("invalid proxy_toml")
    } else if detail.contains("profile description") {
        AnulusFfiError::invalid("invalid profile_descriptions")
    } else if ["profile", "references", "unknown engine"]
        .iter()
        .any(|part| detail.contains(part))
    {
        AnulusFfiError::invalid("invalid engines, profiles or proxy_toml")
    } else if detail.contains("environment") {
        AnulusFfiError::invalid("invalid engines.protocol_env or engines.protocol_env_unset")
    } else if detail.contains("external_editor") {
        AnulusFfiError::invalid("invalid external_editor")
    } else if detail.contains("codex_sandbox") {
        AnulusFfiError::invalid("invalid engines.codex_sandbox")
    } else if detail.contains("codex_approval_policy") {
        AnulusFfiError::invalid("invalid engines.codex_approval_policy")
    } else {
        AnulusFfiError::operation("could not save config_path settings")
    }
}
