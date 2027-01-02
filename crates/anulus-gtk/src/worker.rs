use anulus_core::{
    AnulusHost, Config, EngineCatalogEntry, HostOverview, HostOverviewUpdate, PeerTransport,
    StatsFilter, StatsReport,
    agent::{ReplayedEntry, SessionControls, SubagentInfo},
    daemon::{
        PairedClientInfo, PairingBundle, RemoteDirListing, RemoteFileContent, list_paired_clients,
        pair_client, revoke_paired_client,
    },
    orchestrator::{HostOptions, RuntimeOutputFilter},
};
use std::{
    any::Any,
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    ffi::{OsStr, OsString},
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, ThreadId},
    time::Duration,
};

const WRONG_THREAD_IDLE_LIMIT: u8 = 2;
const RETRY_BACKOFF_INITIAL_MS: u64 = 1;
const RETRY_BACKOFF_MAX_MS: u64 = 16;

type Job = Box<dyn FnOnce(&mut Backend) + Send>;
type PendingCallback = Box<dyn FnOnce(Box<dyn Any + Send>)>;

struct CompletedItem {
    id: u64,
    owner: ThreadId,
    context: glib::MainContext,
    result: Box<dyn Any + Send>,
}

struct CompletedQueueState {
    queue: VecDeque<CompletedItem>,
    scheduled: Vec<(ThreadId, glib::MainContext)>,
    #[cfg(test)]
    retry_schedules: usize,
}

type CompletedQueue = Arc<Mutex<CompletedQueueState>>;
type SharedOutputFilter = Arc<Mutex<Option<Arc<RuntimeOutputFilter>>>>;
pub type Outcome<T> = Result<T, String>;

static NEXT_CALL_ID: AtomicU64 = AtomicU64::new(1);

struct OwnerCallbackState {
    alive: Arc<AtomicBool>,
    pending: RefCell<HashMap<u64, PendingCallback>>,
}

impl OwnerCallbackState {
    fn new() -> Self {
        Self {
            alive: Arc::new(AtomicBool::new(true)),
            pending: RefCell::new(HashMap::new()),
        }
    }
}

impl Drop for OwnerCallbackState {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        drop(pending);
    }
}

thread_local! {
    static OWNER_CALLBACKS: OwnerCallbackState = OwnerCallbackState::new();
}

#[derive(Clone)]
pub struct Worker {
    jobs: mpsc::Sender<Job>,
    completed: CompletedQueue,
    output_filter: SharedOutputFilter,
}

#[derive(Clone, Debug)]
pub struct LaunchEnv {
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub current_exe: PathBuf,
    pub anulus_cli: Option<OsString>,
    pub anulus_skills: Option<OsString>,
    pub anulus_data_dir: Option<OsString>,
    pub xdg_data_home: Option<OsString>,
    pub xdg_data_dirs: Option<OsString>,
    pub xdg_config_home: Option<OsString>,
    pub path: Option<OsString>,
    #[cfg(any(test, feature = "automation"))]
    pub isolated_test: bool,
}

impl LaunchEnv {
    pub fn is_isolated_test(&self) -> bool {
        #[cfg(any(test, feature = "automation"))]
        {
            self.isolated_test
        }
        #[cfg(not(any(test, feature = "automation")))]
        {
            false
        }
    }

    pub fn from_system(home: &Path) -> Outcome<Self> {
        let cwd = std::env::current_dir().map_err(problem)?;
        let current_exe = std::env::current_exe().map_err(problem)?;
        let xdg_data_dirs = std::env::var_os("XDG_DATA_DIRS")
            .and_then(|value| nonblank_env(Some(value.as_os_str())))
            .or_else(|| Some(OsString::from("/usr/local/share:/usr/share")));
        Ok(Self {
            home: home.to_path_buf(),
            cwd,
            current_exe,
            anulus_cli: std::env::var_os("ANULUS_CLI"),
            anulus_skills: std::env::var_os("ANULUS_SKILLS"),
            anulus_data_dir: std::env::var_os("ANULUS_DATA_DIR"),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME"),
            xdg_data_dirs,
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            path: std::env::var_os("PATH"),
            #[cfg(any(test, feature = "automation"))]
            isolated_test: crate::is_isolated_test_env(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerEntry {
    pub peer_id: String,
    pub transport: String,
    pub target: String,
}

#[derive(Clone, Eq, PartialEq)]
pub struct PairingBundleView {
    pub host_id: String,
    pub listen: String,
    pub cert_sha256: String,
    pub client_id: String,
    pub label: String,
    pub token: String,
}

impl std::fmt::Debug for PairingBundleView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PairingBundleView")
            .field("host_id", &self.host_id)
            .field("listen", &self.listen)
            .field("cert_sha256", &self.cert_sha256)
            .field("client_id", &self.client_id)
            .field("label", &self.label)
            .field("token", &"[redacted]")
            .finish()
    }
}

impl From<PairingBundle> for PairingBundleView {
    fn from(bundle: PairingBundle) -> Self {
        Self {
            host_id: bundle.host_id,
            listen: bundle.listen,
            cert_sha256: bundle.cert_sha256,
            client_id: bundle.client_id,
            label: bundle.label,
            token: bundle.token,
        }
    }
}

pub fn extract_configured_peers(config: &Config) -> Vec<PeerEntry> {
    let mut peers: Vec<PeerEntry> = config
        .peers
        .iter()
        .map(|(peer_id, peer)| {
            let (transport, target) = match peer.transport {
                PeerTransport::Ssh => ("ssh", peer.ssh_target.clone().unwrap_or_default()),
                PeerTransport::Tls => ("tls", peer.address.clone().unwrap_or_default()),
            };
            PeerEntry {
                peer_id: peer_id.clone(),
                transport: transport.to_owned(),
                target,
            }
        })
        .collect();
    peers.sort_by(|a, b| a.peer_id.cmp(&b.peer_id));
    peers
}

pub struct Backend {
    pub host: Option<Arc<AnulusHost>>,
    pub config_path: PathBuf,
    pub config_fingerprint: Option<crate::settings::model::ConfigFingerprint>,
    last_overview_host: RefCell<Option<std::sync::Weak<AnulusHost>>>,
    home: PathBuf,
    data_dir: Option<PathBuf>,
    host_id: String,
    configured_peers: Vec<PeerEntry>,
    xdg_config_home: Option<OsString>,
    resolved_path_env: Option<OsString>,
    login_proxy_env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Choices {
    pub profiles: Vec<String>,
    pub engines: Vec<String>,
    pub configured_peers: Vec<PeerEntry>,
    pub is_remote_peer: bool,
    pub remote_peer_id: Option<String>,
}

pub enum StartupOutcome {
    Ready(Choices),
    MissingConfig(PathBuf),
    Error {
        config_path: PathBuf,
        detail: String,
    },
}

#[derive(Debug)]
pub enum InitConfigError {
    AlreadyExists,
    Failed(String),
}

impl Backend {
    pub fn empty() -> Self {
        Self {
            host: None,
            config_path: PathBuf::new(),
            config_fingerprint: None,
            last_overview_host: RefCell::new(None),
            home: PathBuf::new(),
            data_dir: None,
            host_id: String::new(),
            configured_peers: Vec::new(),
            xdg_config_home: None,
            resolved_path_env: None,
            login_proxy_env: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    pub fn with_host(host: Option<Arc<AnulusHost>>, config_path: PathBuf) -> Self {
        let config_fingerprint = (!config_path.as_os_str().is_empty())
            .then(|| crate::settings::model::read_config_fingerprint(&config_path));
        Self {
            host,
            config_path,
            config_fingerprint,
            ..Self::empty()
        }
    }

    #[cfg(test)]
    pub fn set_test_federation_context(
        &mut self,
        home: PathBuf,
        data_dir: Option<PathBuf>,
        host_id: String,
        configured_peers: Vec<PeerEntry>,
    ) {
        self.home = home;
        self.data_dir = data_dir;
        self.host_id = host_id;
        self.configured_peers = configured_peers;
    }

    fn effective_home(&self) -> PathBuf {
        if self.home.as_os_str().is_empty() {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
        } else {
            self.home.clone()
        }
    }

    pub fn is_remote_peer(&self) -> bool {
        self.host.as_deref().is_some_and(AnulusHost::is_remote_peer)
    }

    pub fn remote_peer_id(&self) -> Option<String> {
        self.host
            .as_deref()
            .and_then(AnulusHost::remote_peer_id)
            .map(str::to_owned)
    }

    pub fn configured_peers(&self) -> Vec<PeerEntry> {
        self.configured_peers.clone()
    }

    pub fn current_choices(&self) -> Outcome<Choices> {
        let host = self.host()?;
        Ok(Choices {
            profiles: host.configured_profiles().keys().cloned().collect(),
            engines: host.configured_engines().keys().cloned().collect(),
            configured_peers: self.configured_peers.clone(),
            is_remote_peer: host.is_remote_peer(),
            remote_peer_id: host.remote_peer_id().map(str::to_owned),
        })
    }

    pub fn start_or_detect_missing(&mut self, config_path: PathBuf, home: &Path) -> StartupOutcome {
        self.config_path = config_path;
        self.home = home.to_path_buf();
        if Config::is_file_missing(&self.config_path) {
            return StartupOutcome::MissingConfig(self.config_path.clone());
        }
        match self.start(self.config_path.clone(), home) {
            Ok(choices) => StartupOutcome::Ready(choices),
            Err(detail) => StartupOutcome::Error {
                config_path: self.config_path.clone(),
                detail,
            },
        }
    }

    pub fn initialize_minimal_and_start(
        &mut self,
        level1_path: &str,
    ) -> Result<Choices, InitConfigError> {
        let config_path = self.config_path.clone();
        let home = self.home.clone();
        match Config::initialize_minimal(&config_path, &home, "root", level1_path) {
            Ok(_) => self
                .start(config_path, &home)
                .map_err(InitConfigError::Failed),
            Err(anulus_core::config::ConfigError::Path { source, .. })
                if source.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                Err(InitConfigError::AlreadyExists)
            }
            Err(error) => {
                let raw_secrets = collect_raw_config_secrets(&config_path);
                let detail =
                    sanitize_config_error(redact_literal_secrets(error.to_string(), &raw_secrets));
                Err(InitConfigError::Failed(detail))
            }
        }
    }

    pub fn start(&mut self, config_path: PathBuf, home: &Path) -> Outcome<Choices> {
        self.config_path = config_path;
        let fingerprint = (!self.config_path.as_os_str().is_empty())
            .then(|| crate::settings::model::read_config_fingerprint(&self.config_path));
        let config = Config::load(&self.config_path, home).map_err(|error| {
            let raw_secrets = collect_raw_config_secrets(&self.config_path);
            sanitize_config_error(redact_literal_secrets(error.to_string(), &raw_secrets))
        })?;
        let config_secrets = collect_config_secrets(&config);
        let configured_peers = extract_configured_peers(&config);
        let mut launch_env = LaunchEnv::from_system(home)?;
        let login_env = crate::sys_env::cached_login_env(launch_env.is_isolated_test());
        #[cfg(any(test, feature = "automation"))]
        let merged_path = if launch_env.is_isolated_test() {
            crate::sys_env::merge_path_env(launch_env.path.as_deref(), login_env.path.as_deref())
        } else {
            Some(anulus_core::build_agent_search_paths(
                login_env.path.as_deref().map(OsStr::new),
                launch_env.path.as_deref(),
                Some(home),
            ))
        };
        #[cfg(not(any(test, feature = "automation")))]
        let merged_path = Some(anulus_core::build_agent_search_paths(
            login_env.path.as_deref().map(OsStr::new),
            launch_env.path.as_deref(),
            Some(home),
        ));
        if let Some(path) = merged_path.as_ref() {
            launch_env.path = Some(path.clone());
        }
        let cli_path = resolve_cli_path(&launch_env)?;
        let skills_path = resolve_skills_path(&launch_env)?;
        let data_dir = resolve_data_dir(&launch_env, cfg!(test))?;
        let host_id = anulus_core::ledger::sanitize_host(&glib::host_name());
        let initial_proxies: BTreeMap<OsString, OsString> =
            crate::sys_env::resolve_live_inherited_proxy_env(
                home,
                launch_env.xdg_config_home.as_deref(),
                &login_env.proxy_env,
            )
            .into_iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        let options = HostOptions::new(host_id.clone(), cli_path, skills_path)
            .with_inherited_proxy_env(initial_proxies);
        let options = if let Some(path) = merged_path.clone() {
            options.with_path_env(path)
        } else {
            options
        };
        let options = if let Some(dir) = data_dir.clone() {
            options.with_data_dir(dir)
        } else {
            options
        };
        let use_shared_daemon = !cfg!(test)
            && !launch_env.is_isolated_test()
            && std::env::var("ANULUS_STANDALONE_HOST").as_deref() != Ok("1")
            && config.host.shared_daemon
            && options.data_dir.is_some();
        let host = if use_shared_daemon {
            AnulusHost::attach_or_spawn(&self.config_path, home, config, options)
        } else {
            AnulusHost::new(config, options)
        };
        let host = Arc::new(host.map_err(|error| {
            sanitize_credentials_in_error(redact_literal_secrets(
                error.to_string(),
                &config_secrets,
            ))
        })?);
        let choices = Choices {
            profiles: host.configured_profiles().keys().cloned().collect(),
            engines: host.configured_engines().keys().cloned().collect(),
            configured_peers: configured_peers.clone(),
            is_remote_peer: host.is_remote_peer(),
            remote_peer_id: host.remote_peer_id().map(str::to_owned),
        };
        self.home = home.to_path_buf();
        self.data_dir = data_dir;
        self.host_id = host_id;
        self.configured_peers = configured_peers;
        self.config_fingerprint = fingerprint;
        self.xdg_config_home = launch_env.xdg_config_home;
        self.resolved_path_env = merged_path;
        self.login_proxy_env = login_env.proxy_env;
        self.host = Some(host);
        Ok(choices)
    }

    pub fn switch_host(&mut self, peer_id: Option<String>) -> Outcome<Choices> {
        if self.config_path.as_os_str().is_empty() {
            return Err("configuration path unavailable".to_owned());
        }
        let config_path = self.config_path.clone();
        let home = self.effective_home();
        self.clear_host();
        match peer_id {
            None => self.start(config_path, &home),
            Some(peer_id) => {
                let target_peer = peer_id.trim().to_owned();
                if target_peer.is_empty() {
                    return Err("peer_id must be non-empty".to_owned());
                }
                let fingerprint = crate::settings::model::read_config_fingerprint(&config_path);
                let config = Config::load(&config_path, &home).map_err(|error| {
                    let raw_secrets = collect_raw_config_secrets(&config_path);
                    sanitize_config_error(redact_literal_secrets(error.to_string(), &raw_secrets))
                })?;
                let config_secrets = collect_config_secrets(&config);
                let configured_peers = extract_configured_peers(&config);
                let data_dir = if let Some(dir) = self.data_dir.clone() {
                    Some(dir)
                } else {
                    LaunchEnv::from_system(&home)
                        .ok()
                        .and_then(|env| resolve_data_dir(&env, cfg!(test)).ok().flatten())
                };
                let host = AnulusHost::attach_peer(&target_peer, &config, data_dir.as_deref())
                    .map_err(|error| {
                        let raw_secrets = collect_raw_config_secrets(&config_path);
                        let redacted = redact_literal_secrets(error.to_string(), &config_secrets);
                        let redacted = redact_literal_secrets(redacted, &raw_secrets);
                        sanitize_credentials_in_error(redacted)
                    })?;
                let host = Arc::new(host);
                self.home = home;
                self.data_dir = data_dir;
                self.configured_peers = configured_peers.clone();
                self.config_fingerprint = Some(fingerprint);
                let choices = Choices {
                    profiles: host.configured_profiles().keys().cloned().collect(),
                    engines: host.configured_engines().keys().cloned().collect(),
                    configured_peers,
                    is_remote_peer: host.is_remote_peer(),
                    remote_peer_id: host.remote_peer_id().map(str::to_owned),
                };
                self.host = Some(host);
                Ok(choices)
            }
        }
    }

    pub fn reload_config(&mut self) -> Outcome<Choices> {
        if self.config_path.as_os_str().is_empty() {
            return Err("configuration path unavailable".to_owned());
        }
        let home = self.effective_home();
        if self.is_remote_peer() {
            let fingerprint = crate::settings::model::read_config_fingerprint(&self.config_path);
            let local_config = Config::load(&self.config_path, &home).map_err(|error| {
                let raw_secrets = collect_raw_config_secrets(&self.config_path);
                sanitize_config_error(redact_literal_secrets(error.to_string(), &raw_secrets))
            })?;
            self.configured_peers = extract_configured_peers(&local_config);
            self.config_fingerprint = Some(fingerprint);
            return self.current_choices();
        }
        self.refresh_inherited_proxy_env()?;
        let fingerprint = crate::settings::model::read_config_fingerprint(&self.config_path);
        let refreshed_peers = Config::load(&self.config_path, &home)
            .ok()
            .map(|cfg| extract_configured_peers(&cfg));
        let (profiles, engines, is_remote_peer, remote_peer_id) = {
            let host = self.host()?;
            host.reload_config(&self.config_path).map_err(|error| {
                let raw_secrets = collect_raw_config_secrets(&self.config_path);
                sanitize_config_error(redact_literal_secrets(self.error(error), &raw_secrets))
            })?;
            (
                host.configured_profiles().keys().cloned().collect(),
                host.configured_engines().keys().cloned().collect(),
                host.is_remote_peer(),
                host.remote_peer_id().map(str::to_owned),
            )
        };
        if let Some(peers) = refreshed_peers {
            self.configured_peers = peers;
        }
        let choices = Choices {
            profiles,
            engines,
            configured_peers: self.configured_peers.clone(),
            is_remote_peer,
            remote_peer_id,
        };
        self.config_fingerprint = Some(fingerprint);
        Ok(choices)
    }

    pub fn list_session_dir(
        &self,
        session_id: &str,
        rel_path: &str,
        max_entries: usize,
    ) -> Outcome<RemoteDirListing> {
        let host = self.host()?;
        host.list_session_dir(session_id, rel_path, max_entries)
            .map_err(|error| self.error(error))
    }

    pub fn read_session_file(
        &self,
        session_id: &str,
        rel_path: &str,
        max_bytes: usize,
    ) -> Outcome<RemoteFileContent> {
        let host = self.host()?;
        let mut content = host
            .read_session_file(session_id, rel_path, max_bytes)
            .map_err(|error| self.error(error))?;
        if let Some(text) = content.content.take() {
            let filter = host.runtime_output_filter();
            content.content = Some(filter.text(text));
        }
        Ok(content)
    }

    pub fn list_paired_clients(&self) -> Outcome<Vec<PairedClientInfo>> {
        let host = self.host()?;
        if host.is_remote_peer() {
            return Err("paired client listing is only available on the local host".to_owned());
        }
        let data_dir = self
            .data_dir
            .as_deref()
            .ok_or_else(|| "data_dir is required for paired client listing".to_owned())?;
        list_paired_clients(data_dir)
            .map_err(|error| sanitize_credentials_in_error(error.to_string()))
    }

    pub fn pair_remote_client(&self, label: &str) -> Outcome<PairingBundleView> {
        let host = self.host()?;
        if host.is_remote_peer() {
            return Err("client pairing is only available on the local host".to_owned());
        }
        let data_dir = self
            .data_dir
            .as_deref()
            .ok_or_else(|| "data_dir is required for client pairing".to_owned())?;
        if self.config_path.as_os_str().is_empty() {
            return Err("configuration path unavailable".to_owned());
        }
        let home = self.effective_home();
        let config = Config::load(&self.config_path, &home).map_err(|error| {
            let raw_secrets = collect_raw_config_secrets(&self.config_path);
            sanitize_config_error(redact_literal_secrets(error.to_string(), &raw_secrets))
        })?;
        let fallback_host_id = if self.host_id.trim().is_empty() {
            anulus_core::ledger::sanitize_host(&glib::host_name())
        } else {
            self.host_id.clone()
        };
        pair_client(
            &self.config_path,
            &config,
            data_dir,
            &fallback_host_id,
            label,
        )
        .map(PairingBundleView::from)
        .map_err(|error| sanitize_credentials_in_error(error.to_string()))
    }

    pub fn revoke_paired_client(&self, client_id: &str) -> Outcome<bool> {
        let host = self.host()?;
        if host.is_remote_peer() {
            return Err("paired client revocation is only available on the local host".to_owned());
        }
        let data_dir = self
            .data_dir
            .as_deref()
            .ok_or_else(|| "data_dir is required for paired client revocation".to_owned())?;
        let trimmed = client_id.trim();
        if trimmed.is_empty() {
            return Err("client_id must be non-empty".to_owned());
        }
        revoke_paired_client(data_dir, trimmed)
            .map_err(|error| sanitize_credentials_in_error(error.to_string()))
    }

    pub fn resolved_path_env(&self) -> Option<&OsStr> {
        self.resolved_path_env.as_deref()
    }

    pub fn refresh_inherited_proxy_env(&self) -> Outcome<()> {
        let host = self.host()?;
        let home = if self.home.as_os_str().is_empty() {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
        } else {
            self.home.clone()
        };
        let xdg_config_home = self
            .xdg_config_home
            .clone()
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME"));
        let proxies = crate::sys_env::resolve_live_inherited_proxy_env(
            &home,
            xdg_config_home.as_deref(),
            &self.login_proxy_env,
        );
        host.set_inherited_proxy_env(proxies)
            .map_err(|error| self.error(error))
    }

    pub fn clear_host(&mut self) {
        self.last_overview_host.borrow_mut().take();
        drop(self.host.take());
    }

    pub fn host(&self) -> Outcome<&AnulusHost> {
        self.host
            .as_deref()
            .ok_or_else(|| "host unavailable".to_owned())
    }

    pub fn redact_text(&self, text: String) -> String {
        if let Some(host) = self.host.as_ref() {
            host.runtime_output_filter().text(text)
        } else {
            text
        }
    }

    pub fn error(&self, error: impl std::fmt::Display) -> String {
        sanitize_credentials_in_error(self.redact_text(error.to_string()))
    }

    #[cfg(test)]
    pub fn overview_status(&self) -> Outcome<HostOverview> {
        let host = self.host()?;
        let mut overview = host.overview_status().map_err(|error| self.error(error))?;
        let filter = host.runtime_output_filter();
        scrub_overview(&mut overview, &filter);
        Ok(overview)
    }

    pub fn overview_status_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Outcome<HostOverviewUpdate> {
        let host = self
            .host
            .as_ref()
            .ok_or_else(|| "host unavailable".to_owned())?;
        let same_host = self
            .last_overview_host
            .borrow()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|prev| Arc::ptr_eq(&prev, host));
        let effective_since = if same_host { since_revision } else { None };
        let mut update = host
            .overview_if_changed(effective_since)
            .map_err(|error| self.error(error))?;
        *self.last_overview_host.borrow_mut() = Some(Arc::downgrade(host));
        if let Some(overview) = update.overview.as_mut() {
            let filter = host.runtime_output_filter();
            scrub_overview(overview, &filter);
        }
        Ok(update)
    }

    pub fn dismiss_exited_session(&self, session_id: &str) -> Outcome<()> {
        self.host()?
            .dismiss_exited_session(session_id)
            .map_err(|error| self.error(error))
    }

    pub fn stats_report(&self, filter: &StatsFilter<'_>) -> Outcome<StatsReport> {
        let host = self.host()?;
        let mut report = host
            .stats_report(filter)
            .map_err(|error| self.error(error))?;
        let output_filter = host.runtime_output_filter();
        scrub_stats_report(&mut report, &output_filter);
        Ok(report)
    }

    pub fn scrub_stats(&self, report: &mut StatsReport) {
        if let Some(host) = self.host.as_ref() {
            let filter = host.runtime_output_filter();
            scrub_stats_report(report, &filter);
        }
    }

    pub fn cancel_queued_turn(&self, session_id: &str, queued_id: u64) -> Outcome<Option<String>> {
        let host = self.host()?;
        let withdrawn = host
            .cancel_queued_turn(session_id, queued_id)
            .map_err(|error| self.error(error))?;
        let filter = host.runtime_output_filter();
        Ok(withdrawn.map(|text| filter.text(text)))
    }

    pub fn session_controls(&self, session_id: &str) -> Option<SessionControls> {
        let host = self.host.as_ref()?;
        let mut controls = host.session_controls(session_id)?;
        let filter = host.runtime_output_filter();
        scrub_controls(&mut controls, &filter);
        Some(controls)
    }

    pub fn cached_engine_catalog(&self) -> Vec<EngineCatalogEntry> {
        let Some(host) = self.host.as_ref() else {
            return Vec::new();
        };
        let mut entries = host.cached_engine_catalog();
        let filter = host.runtime_output_filter();
        scrub_engine_catalog(&mut entries, &filter);
        entries
    }

    pub fn host_arc(&self) -> Outcome<Arc<AnulusHost>> {
        self.host
            .as_ref()
            .cloned()
            .ok_or_else(|| "host unavailable".to_owned())
    }

    pub fn session_replayed_entries(&self, session_id: &str) -> Vec<ReplayedEntry> {
        let Some(host) = self.host.as_ref() else {
            return Vec::new();
        };
        let mut entries = host.session_replayed_entries(session_id);
        let filter = host.runtime_output_filter();
        scrub_replayed_entries(&mut entries, Some(&filter));
        entries
    }

    pub fn save_session_transcript_bounded(
        &self,
        session_id: &str,
        json: &str,
    ) -> Outcome<Option<bool>> {
        let Some(host) = self.host.as_ref() else {
            return Ok(None);
        };
        host.save_session_transcript_bounded(session_id, json)
            .map(Some)
            .map_err(|error| self.error(error))
    }

    pub fn pending_user_inputs(
        &self,
        session_id: &str,
    ) -> Vec<anulus_core::agent::UserInputRequest> {
        let Some(host) = self.host.as_ref() else {
            return Vec::new();
        };
        let mut requests = host.pending_user_inputs(session_id).unwrap_or_default();
        let filter = host.runtime_output_filter();
        for request in &mut requests {
            scrub_user_input_request(request, Some(&filter));
        }
        requests
    }

    pub fn respond_user_input(
        &self,
        session_id: &str,
        id: anulus_core::agent::UserInputId,
        response: anulus_core::agent::UserInputResponse,
    ) -> Outcome<()> {
        self.host()?
            .respond_user_input(session_id, id, response)
            .map_err(|error| self.error(error))
    }
}

pub fn problem(error: impl std::fmt::Display) -> String {
    sanitize_credentials_in_error(error.to_string())
}

pub fn scrub_controls(controls: &mut SessionControls, filter: &RuntimeOutputFilter) {
    filter.scrub_controls(controls);
}

pub fn scrub_engine_catalog_entry(entry: &mut EngineCatalogEntry, filter: &RuntimeOutputFilter) {
    entry.engine = redact_runtime_text(&entry.engine, Some(filter));
    for model in &mut entry.models {
        model.id = redact_runtime_text(&model.id, Some(filter));
        model.name = redact_runtime_text(&model.name, Some(filter));
        redact_runtime_opt(&mut model.description, Some(filter));
        redact_runtime_opt(&mut model.default_thought_level_id, Some(filter));
        for thought in &mut model.thought_levels {
            thought.id = redact_runtime_text(&thought.id, Some(filter));
            thought.name = redact_runtime_text(&thought.name, Some(filter));
            redact_runtime_opt(&mut thought.description, Some(filter));
        }
    }
    for thought in &mut entry.thought_levels {
        thought.id = redact_runtime_text(&thought.id, Some(filter));
        thought.name = redact_runtime_text(&thought.name, Some(filter));
        redact_runtime_opt(&mut thought.description, Some(filter));
    }
}

pub fn scrub_engine_catalog(entries: &mut [EngineCatalogEntry], filter: &RuntimeOutputFilter) {
    for entry in entries {
        scrub_engine_catalog_entry(entry, filter);
    }
}

pub fn scrub_overview(overview: &mut HostOverview, filter: &RuntimeOutputFilter) {
    filter.scrub_overview(overview);
}

pub fn scrub_stats_report(report: &mut StatsReport, filter: &RuntimeOutputFilter) {
    filter.scrub_stats_report(report);
}

pub fn redact_runtime_text(value: &str, filter: Option<&RuntimeOutputFilter>) -> String {
    let filtered = match filter {
        Some(filter) => filter.text(value.to_owned()),
        None => value.to_owned(),
    };
    sanitize_credentials_in_error(filtered)
}

fn redact_runtime_opt(value: &mut Option<String>, filter: Option<&RuntimeOutputFilter>) {
    if let Some(text) = value.as_mut() {
        *text = redact_runtime_text(text, filter);
    }
}

pub fn scrub_subagent_info(subagent: &mut SubagentInfo, filter: Option<&RuntimeOutputFilter>) {
    subagent.action = redact_runtime_text(&subagent.action, filter);
    redact_runtime_opt(&mut subagent.role, filter);
    redact_runtime_opt(&mut subagent.agent_type, filter);
    redact_runtime_opt(&mut subagent.agent_id, filter);
    redact_runtime_opt(&mut subagent.prompt, filter);
    redact_runtime_opt(&mut subagent.agent_status, filter);
}

pub fn scrub_user_input_request(
    request: &mut anulus_core::agent::UserInputRequest,
    filter: Option<&RuntimeOutputFilter>,
) {
    redact_runtime_opt(&mut request.title, filter);
    for field in &mut request.fields {
        if field.is_secret {
            field.default_values.clear();
            field.default_bool = None;
        }
        redact_runtime_opt(&mut field.header, filter);
        field.label = redact_runtime_text(&field.label, filter);
        redact_runtime_opt(&mut field.description, filter);
        for option in &mut field.options {
            option.label = redact_runtime_text(&option.label, filter);
            redact_runtime_opt(&mut option.description, filter);
        }
    }
}

pub fn scrub_replayed_entries(entries: &mut [ReplayedEntry], filter: Option<&RuntimeOutputFilter>) {
    for entry in entries {
        entry.id = redact_runtime_text(&entry.id, filter);
        redact_runtime_opt(&mut entry.text, filter);
        redact_runtime_opt(&mut entry.tool_kind, filter);
        redact_runtime_opt(&mut entry.title, filter);
        redact_runtime_opt(&mut entry.status, filter);
        for item in &mut entry.content {
            *item = redact_runtime_text(item, filter);
        }
        if let Some(subagent) = entry.subagent.as_mut() {
            scrub_subagent_info(subagent, filter);
        }
    }
}

fn collect_config_secrets(config: &Config) -> Vec<String> {
    let mut values = Vec::new();
    for value in config
        .engines
        .values()
        .flat_map(|engine| engine.protocol_env.values())
        .chain(
            config
                .proxy
                .profiles
                .values()
                .flat_map(|profile| profile.env.values()),
        )
    {
        let trimmed = value.trim();
        if trimmed.chars().take(6).count() == 6 {
            values.push(trimmed.to_owned());
        }
    }
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    values.dedup();
    values
}

fn collect_raw_config_secrets(path: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut values = Vec::new();
    let mut in_env_section = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = trimmed.trim_matches(|ch| matches!(ch, '[' | ']')).trim();
            in_env_section = header.ends_with(".protocol_env")
                || header.ends_with(".env")
                || header.contains(".protocol_env.")
                || header.contains(".proxy.profiles.");
            continue;
        }
        let Some((lhs, rhs)) = trimmed.split_once('=') else {
            continue;
        };
        let key = lhs
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches(|ch| matches!(ch, '"' | '\''));
        if !in_env_section
            && !is_sensitive_key_word(key)
            && !key.starts_with("ANULUS_")
            && key != "protocol_env"
            && key != "env"
        {
            continue;
        }
        let rhs = rhs.trim();
        let mut cursor = 0;
        let bytes = rhs.as_bytes();
        while cursor < bytes.len() {
            if matches!(bytes[cursor], b'"' | b'\'') {
                let len = value_end(&rhs[cursor..]);
                let slice = &rhs[cursor..cursor + len];
                let inner = slice
                    .strip_prefix("\"\"\"")
                    .and_then(|s| s.strip_suffix("\"\"\""))
                    .or_else(|| {
                        slice
                            .strip_prefix("'''")
                            .and_then(|s| s.strip_suffix("'''"))
                    })
                    .unwrap_or_else(|| slice.trim_matches(|ch| matches!(ch, '"' | '\'')))
                    .trim();
                if inner.chars().take(6).count() == 6 {
                    values.push(inner.to_owned());
                }
                cursor += len.max(1);
            } else {
                let ch = rhs[cursor..].chars().next().unwrap();
                cursor += ch.len_utf8();
            }
        }
        let first_len = value_end(rhs);
        let first = rhs[..first_len]
            .trim_matches(|ch| matches!(ch, '"' | '\''))
            .trim();
        if first.chars().take(6).count() == 6 {
            values.push(first.to_owned());
        }
    }
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    values.dedup();
    values
}

pub fn redact_literal_secrets(mut text: String, secrets: &[String]) -> String {
    for secret in secrets {
        if !secret.is_empty() && text.contains(secret.as_str()) {
            text = text.replace(secret.as_str(), "[redacted]");
        }
    }
    text
}

pub fn sanitize_credentials_in_error(raw: String) -> String {
    let step1 = redact_url_userinfo(&raw);
    let step2 = redact_anulus_env_assignments(&step1);
    let step3 = redact_bearer_tokens(&step2);
    redact_sensitive_kv(&step3)
}

pub fn sanitize_config_error(raw: String) -> String {
    let sanitized = sanitize_credentials_in_error(raw);
    let mut out = String::with_capacity(sanitized.len());
    for segment in sanitized.split_inclusive('\n') {
        let (line, newline) = segment
            .strip_suffix('\n')
            .map_or((segment, ""), |l| (l, "\n"));
        let (line, cr) = line.strip_suffix('\r').map_or((line, ""), |l| (l, "\r"));
        if let Some(bar_idx) = line.find('|') {
            let gutter = line[..bar_idx].trim();
            if !gutter.is_empty() && gutter.bytes().all(|b| b.is_ascii_digit()) {
                out.push_str(&line[..=bar_idx]);
                out.push_str(" [redacted]");
                out.push_str(cr);
                out.push_str(newline);
                continue;
            }
        }
        out.push_str(line);
        out.push_str(cr);
        out.push_str(newline);
    }
    out
}

fn redact_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = input[cursor..].find("://") {
        let scheme_end = cursor + rel;
        let authority_start = scheme_end + 3;
        let valid_scheme = input[cursor..scheme_end]
            .rsplit(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')))
            .next()
            .is_some_and(|scheme| scheme.starts_with(|ch: char| ch.is_ascii_alphabetic()));
        if !valid_scheme {
            out.push_str(&input[cursor..authority_start]);
            cursor = authority_start;
            continue;
        }
        let authority_end = input[authority_start..]
            .find(|ch: char| {
                ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '"' | '\'' | ')' | ']' | '>')
            })
            .map_or(input.len(), |offset| authority_start + offset);
        let authority = &input[authority_start..authority_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str(&input[cursor..authority_start]);
            out.push_str("[redacted]");
            out.push_str(&authority[at..]);
        } else {
            out.push_str(&input[cursor..authority_end]);
        }
        cursor = authority_end;
    }
    out.push_str(&input[cursor..]);
    out
}

fn value_end(rest: &str) -> usize {
    if rest.starts_with("[redacted]") {
        return "[redacted]".len();
    }
    if rest.starts_with("\"\"\"") {
        let mut escaped = false;
        let mut idx = 3;
        let bytes = rest.as_bytes();
        while idx < bytes.len() {
            if escaped {
                escaped = false;
                idx += 1;
                continue;
            }
            if bytes[idx] == b'\\' {
                escaped = true;
                idx += 1;
                continue;
            }
            if rest[idx..].starts_with("\"\"\"") {
                return idx + 3;
            }
            idx += rest[idx..].chars().next().unwrap().len_utf8();
        }
        return rest.len();
    }
    if let Some(after) = rest.strip_prefix("'''") {
        if let Some(rel) = after.find("'''") {
            return 3 + rel + 3;
        }
        return rest.len();
    }
    if let Some(quote) = rest.chars().next().filter(|ch| matches!(ch, '"' | '\'')) {
        let mut escaped = false;
        for (idx, ch) in rest[quote.len_utf8()..].char_indices() {
            if ch == '\n' || ch == '\r' {
                return quote.len_utf8() + idx;
            }
            if escaped {
                escaped = false;
                continue;
            }
            if quote == '"' && ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == quote {
                return quote.len_utf8() + idx + ch.len_utf8();
            }
        }
        return rest.len();
    }
    rest.find(|ch: char| {
        ch.is_whitespace() || matches!(ch, ',' | ';' | '"' | '\'' | ')' | ']' | '}' | '>')
    })
    .unwrap_or(rest.len())
}

fn is_assignment_line_prefix(input: &str, key_start: usize) -> bool {
    let line_start = input[..key_start].rfind('\n').map_or(0, |pos| pos + 1);
    let mut prefix = input[line_start..key_start].trim();
    if let Some((gutter, rest)) = prefix.split_once('|') {
        let gutter = gutter.trim();
        if !gutter.is_empty() && gutter.bytes().all(|b| b.is_ascii_digit()) {
            prefix = rest.trim();
        }
    }
    let prefix = prefix.trim_end_matches(['"', '\'']);
    prefix.is_empty()
        || (prefix.ends_with('.')
            && prefix.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'"' | b'\'')
            }))
}

fn redact_anulus_env_assignments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    let mut search = 0;
    while let Some(rel) = input[search..].find("ANULUS_") {
        let start = search + rel;
        let after_prefix = start + "ANULUS_".len();
        let name_len = input[after_prefix..]
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        let mut sep = after_prefix + name_len;
        let key_token_start = if start > 0
            && matches!(bytes[start - 1], b'"' | b'\'')
            && sep < bytes.len()
            && bytes[sep] == bytes[start - 1]
        {
            sep += 1;
            start - 1
        } else {
            start
        };
        while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t') {
            sep += 1;
        }
        if name_len > 0 && sep < bytes.len() && bytes[sep] == b'=' {
            sep += 1;
            while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t') {
                sep += 1;
            }
            let val_len = if is_assignment_line_prefix(input, key_token_start) {
                input[sep..].find(['\n', '\r']).unwrap_or(input.len() - sep)
            } else {
                value_end(&input[sep..])
            };
            if val_len > 0 && &input[sep..sep + val_len] != "[redacted]" {
                out.push_str(&input[cursor..sep]);
                out.push_str("[redacted]");
                cursor = sep + val_len;
                search = cursor;
                continue;
            }
        }
        search = after_prefix;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find("bearer") {
        let start = cursor + rel;
        let word_start_ok = start == 0
            || !input[..start]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_');
        let after_word = start + "bearer".len();
        let rest = &input[after_word..];
        let ws_len = rest
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        if word_start_ok && ws_len > 0 {
            let tok_start = after_word + ws_len;
            let tok_len = value_end(&input[tok_start..]);
            if tok_len > 0 {
                out.push_str(&input[cursor..tok_start]);
                out.push_str("[redacted]");
                cursor = tok_start + tok_len;
                continue;
            }
        }
        out.push_str(&input[cursor..after_word]);
        cursor = after_word;
    }
    out.push_str(&input[cursor..]);
    out
}

fn is_sensitive_key_word(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    const EXACT_OR_SUFFIX: &[&str] = &[
        "api_key",
        "api-key",
        "apikey",
        "access_token",
        "access-token",
        "session_token",
        "session-token",
        "auth_token",
        "auth-token",
        "authorization",
        "token",
        "password",
        "passwd",
        "secret",
        "private_key",
        "private-key",
        "cookie",
        "credential",
    ];
    EXACT_OR_SUFFIX.iter().any(|pat| {
        lower == *pat || lower.ends_with(&format!("_{pat}")) || lower.ends_with(&format!("-{pat}"))
    }) || lower.ends_with("_token")
        || lower.ends_with("-token")
        || lower.ends_with("_secret")
        || lower.ends_with("-secret")
        || lower.ends_with("_key")
        || lower.ends_with("-key")
        || lower.ends_with("_pass")
        || lower.ends_with("-pass")
        || lower.ends_with("_password")
        || lower.ends_with("-password")
}

fn redact_sensitive_kv(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() {
            let word_start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
            {
                i += 1;
            }
            let word = &input[word_start..i];
            if is_sensitive_key_word(word) {
                let mut sep = i;
                let key_token_start = if word_start > 0
                    && matches!(bytes[word_start - 1], b'"' | b'\'')
                    && sep < bytes.len()
                    && bytes[sep] == bytes[word_start - 1]
                {
                    sep += 1;
                    word_start - 1
                } else {
                    word_start
                };
                while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t') {
                    sep += 1;
                }
                if sep < bytes.len() && matches!(bytes[sep], b'=' | b':') {
                    let sep_char = bytes[sep];
                    sep += 1;
                    while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t') {
                        sep += 1;
                    }
                    let val_len =
                        if sep_char == b'=' && is_assignment_line_prefix(input, key_token_start) {
                            input[sep..].find(['\n', '\r']).unwrap_or(input.len() - sep)
                        } else {
                            value_end(&input[sep..])
                        };
                    if val_len > 0 && &input[sep..sep + val_len] != "[redacted]" {
                        out.push_str(&input[cursor..sep]);
                        out.push_str("[redacted]");
                        cursor = sep + val_len;
                        i = cursor;
                        continue;
                    }
                }
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
    }
    out.push_str(&input[cursor..]);
    out
}

fn nonblank_env(value: Option<&OsStr>) -> Option<OsString> {
    let raw = value?;
    if let Some(text) = raw.to_str() {
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| OsString::from(trimmed))
    } else {
        (!raw.is_empty()).then(|| raw.to_os_string())
    }
}

fn normalize_absolute_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    normalized.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_))
                ) {
                    normalized.pop();
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

pub fn expand_and_absolutize(raw: &OsStr, home: &Path, cwd: &Path) -> Outcome<PathBuf> {
    if let Some(text) = raw.to_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("path must not be empty".to_owned());
        }
        if trimmed == "~" {
            return Ok(normalize_absolute_path(home));
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return Ok(normalize_absolute_path(
                &home.join(rest.trim_start_matches('/')),
            ));
        }
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        Ok(normalize_absolute_path(path))
    } else {
        Ok(normalize_absolute_path(&cwd.join(path)))
    }
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

fn find_executable_in_path(
    name: &OsStr,
    path_env: Option<&OsStr>,
    home: &Path,
    cwd: &Path,
) -> Option<PathBuf> {
    let path_env = path_env?;
    for dir in std::env::split_paths(path_env) {
        let Some(clean_dir) = nonblank_env(Some(dir.as_os_str())) else {
            continue;
        };
        let Ok(base) = expand_and_absolutize(&clean_dir, home, cwd) else {
            continue;
        };
        let candidate = base.join(name);
        if is_executable_file(&candidate) {
            return Some(normalize_absolute_path(&candidate));
        }
    }
    None
}

pub fn resolve_cli_path(env: &LaunchEnv) -> Outcome<PathBuf> {
    if let Some(explicit) = nonblank_env(env.anulus_cli.as_deref()) {
        let is_bare = explicit
            .to_str()
            .is_some_and(|text| !text.contains('/') && !text.starts_with('~'));
        if is_bare
            && let Some(found) =
                find_executable_in_path(&explicit, env.path.as_deref(), &env.home, &env.cwd)
        {
            return Ok(found);
        }
        let resolved = expand_and_absolutize(&explicit, &env.home, &env.cwd)?;
        if resolved.is_dir() {
            return Err("ANULUS_CLI points to a directory, expected an executable file".to_owned());
        }
        return Ok(resolved);
    }

    let sibling = normalize_absolute_path(&env.current_exe.with_file_name("anulus"));
    if is_executable_file(&sibling) {
        return Ok(sibling);
    }
    if let Ok(canon_exe) = env.current_exe.canonicalize() {
        let canon_sibling = normalize_absolute_path(&canon_exe.with_file_name("anulus"));
        if is_executable_file(&canon_sibling) {
            return Ok(canon_sibling);
        }
    }
    if let Some(found) = find_executable_in_path(
        OsStr::new("anulus"),
        env.path.as_deref(),
        &env.home,
        &env.cwd,
    ) {
        return Ok(found);
    }
    if sibling.is_dir() {
        return Err("default anulus CLI path resolves to a directory".to_owned());
    }
    Ok(sibling)
}

fn is_skills_tree(path: &Path) -> bool {
    path.is_dir() && path.join("level2-core/SKILL.md").is_file()
}

pub fn resolve_skills_path(env: &LaunchEnv) -> Outcome<PathBuf> {
    if let Some(explicit) = nonblank_env(env.anulus_skills.as_deref()) {
        return expand_and_absolutize(&explicit, &env.home, &env.cwd);
    }

    let mut candidates = Vec::new();
    let mut push_unique = |candidate: PathBuf| {
        let normalized = normalize_absolute_path(&candidate);
        if !candidates.contains(&normalized) {
            candidates.push(normalized);
        }
    };

    // 1. Executable install tree: <exe_dir>/../share/anulus/skills
    if let Some(exe_dir) = env.current_exe.parent() {
        push_unique(exe_dir.join("../share/anulus/skills"));
    }
    let canon_exe = env.current_exe.canonicalize().ok();
    if let Some(exe_dir) = canon_exe.as_deref().and_then(Path::parent) {
        push_unique(exe_dir.join("../share/anulus/skills"));
    }

    // 2. XDG_DATA_DIRS entries: <dir>/anulus/skills
    if let Some(data_dirs) = nonblank_env(env.xdg_data_dirs.as_deref()) {
        for dir in std::env::split_paths(&data_dirs) {
            if let Some(clean) = nonblank_env(Some(dir.as_os_str()))
                && let Ok(base) = expand_and_absolutize(&clean, &env.home, &env.cwd)
            {
                push_unique(base.join("anulus/skills"));
            }
        }
    }

    // 3. XDG_CONFIG_HOME/anulus/skills (default ~/.config/anulus/skills)
    let config_home = nonblank_env(env.xdg_config_home.as_deref())
        .and_then(|value| expand_and_absolutize(&value, &env.home, &env.cwd).ok())
        .unwrap_or_else(|| normalize_absolute_path(&env.home.join(".config")));
    push_unique(config_home.join("anulus/skills"));

    // 4. Source ancestor directories: <ancestor>/workflow/skills
    for ancestor in env.cwd.ancestors() {
        push_unique(ancestor.join("workflow/skills"));
    }
    if let Some(exe_dir) = canon_exe.as_deref().and_then(Path::parent) {
        for ancestor in exe_dir.ancestors() {
            push_unique(ancestor.join("workflow/skills"));
        }
    }

    if let Some(found) = candidates.iter().find(|path| is_skills_tree(path)) {
        return Ok(found.canonicalize().unwrap_or_else(|_| found.clone()));
    }
    if let Some(found) = candidates.iter().find(|path| path.is_dir()) {
        return Ok(found.canonicalize().unwrap_or_else(|_| found.clone()));
    }
    Ok(normalize_absolute_path(&env.cwd.join("workflow/skills")))
}

pub fn resolve_data_dir(env: &LaunchEnv, is_test_build: bool) -> Outcome<Option<PathBuf>> {
    if let Some(explicit) = nonblank_env(env.anulus_data_dir.as_deref()) {
        return Ok(Some(expand_and_absolutize(&explicit, &env.home, &env.cwd)?));
    }
    let xdg_data = nonblank_env(env.xdg_data_home.as_deref())
        .map(|value| expand_and_absolutize(&value, &env.home, &env.cwd).map(|p| p.join("anulus")))
        .transpose()?;
    if env.is_isolated_test() {
        Ok(xdg_data)
    } else if is_test_build {
        Ok(None)
    } else {
        Ok(Some(xdg_data.unwrap_or_else(|| {
            normalize_absolute_path(&env.home.join(".local/share/anulus"))
        })))
    }
}

fn purge_dead_owner(guard: &mut CompletedQueueState, owner: ThreadId) -> Vec<CompletedItem> {
    guard.scheduled.retain(|(tid, _)| *tid != owner);
    let mut dropped = Vec::new();
    let mut idx = 0;
    while idx < guard.queue.len() {
        if guard.queue[idx].owner == owner {
            if let Some(item) = guard.queue.remove(idx) {
                dropped.push(item);
            }
        } else {
            idx += 1;
        }
    }
    dropped
}

enum DrainMode<'a> {
    Idle(&'a mut u8),
    Retry { delay_ms: u64 },
}

enum SourceOutcome {
    Continue,
    Break,
    ScheduleRetry(u64),
}

struct DrainPanicGuard<'a> {
    completed: &'a CompletedQueue,
    context: &'a glib::MainContext,
    owner: ThreadId,
    owner_alive: &'a Arc<AtomicBool>,
    finished: bool,
}

impl Drop for DrainPanicGuard<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let reschedule = {
            let mut guard = self.completed.lock().unwrap_or_else(|e| e.into_inner());
            if !self.owner_alive.load(Ordering::Acquire) {
                let dropped = purge_dead_owner(&mut guard, self.owner);
                drop(guard);
                drop(dropped);
                return;
            }
            let has_more = guard
                .queue
                .iter()
                .any(|item| item.owner == self.owner && item.context == *self.context);
            if !has_more {
                guard
                    .scheduled
                    .retain(|(tid, ctx)| !(*tid == self.owner && ctx == self.context));
            }
            has_more
        };
        if reschedule {
            attach_idle_drain(
                self.completed.clone(),
                self.context.clone(),
                self.owner,
                self.owner_alive.clone(),
            );
        }
    }
}

fn drain_owner_queue(
    completed: &CompletedQueue,
    context: &glib::MainContext,
    owner: ThreadId,
    owner_alive: &Arc<AtomicBool>,
) {
    let mut panic_guard = DrainPanicGuard {
        completed,
        context,
        owner,
        owner_alive,
        finished: false,
    };
    loop {
        let next = {
            let mut guard = completed.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = guard
                .queue
                .iter()
                .position(|item| item.owner == owner && item.context == *context)
            {
                guard.queue.remove(pos)
            } else {
                guard
                    .scheduled
                    .retain(|(tid, ctx)| !(*tid == owner && ctx == context));
                None
            }
        };
        let Some(item) = next else {
            panic_guard.finished = true;
            break;
        };
        let callback = OWNER_CALLBACKS
            .try_with(|state| state.pending.borrow_mut().remove(&item.id))
            .ok()
            .flatten();
        if let Some(callback) = callback {
            callback(item.result);
        }
    }
}

fn handle_drain_tick(
    completed: &CompletedQueue,
    context: &glib::MainContext,
    expected_owner: ThreadId,
    owner_alive: &Arc<AtomicBool>,
    mode: DrainMode<'_>,
) -> SourceOutcome {
    if !owner_alive.load(Ordering::Acquire) {
        let dropped = {
            let mut guard = completed.lock().unwrap_or_else(|e| e.into_inner());
            purge_dead_owner(&mut guard, expected_owner)
        };
        drop(dropped);
        return SourceOutcome::Break;
    }

    let current_thread = thread::current().id();
    if current_thread != expected_owner {
        let mut guard = completed.lock().unwrap_or_else(|e| e.into_inner());
        if !owner_alive.load(Ordering::Acquire) {
            let dropped = purge_dead_owner(&mut guard, expected_owner);
            drop(guard);
            drop(dropped);
            return SourceOutcome::Break;
        }
        let has_pending = guard
            .queue
            .iter()
            .any(|item| item.owner == expected_owner && item.context == *context);
        if !has_pending {
            guard
                .scheduled
                .retain(|(tid, ctx)| !(*tid == expected_owner && ctx == context));
            return SourceOutcome::Break;
        }
        return match mode {
            DrainMode::Idle(wrong_thread_hits) => {
                if *wrong_thread_hits < WRONG_THREAD_IDLE_LIMIT {
                    *wrong_thread_hits += 1;
                    SourceOutcome::Continue
                } else {
                    #[cfg(test)]
                    {
                        guard.retry_schedules += 1;
                    }
                    SourceOutcome::ScheduleRetry(RETRY_BACKOFF_INITIAL_MS)
                }
            }
            DrainMode::Retry { delay_ms } => {
                #[cfg(test)]
                {
                    guard.retry_schedules += 1;
                }
                let next_delay = delay_ms
                    .saturating_mul(2)
                    .clamp(RETRY_BACKOFF_INITIAL_MS, RETRY_BACKOFF_MAX_MS);
                SourceOutcome::ScheduleRetry(next_delay)
            }
        };
    }

    drain_owner_queue(completed, context, expected_owner, owner_alive);
    SourceOutcome::Break
}

fn attach_idle_drain(
    completed: CompletedQueue,
    context: glib::MainContext,
    expected_owner: ThreadId,
    owner_alive: Arc<AtomicBool>,
) {
    let attach_ctx = context.clone();
    let mut wrong_thread_hits: u8 = 0;
    let source =
        glib::idle_source_new(
            None,
            glib::Priority::DEFAULT,
            move || match handle_drain_tick(
                &completed,
                &context,
                expected_owner,
                &owner_alive,
                DrainMode::Idle(&mut wrong_thread_hits),
            ) {
                SourceOutcome::Continue => glib::ControlFlow::Continue,
                SourceOutcome::Break => glib::ControlFlow::Break,
                SourceOutcome::ScheduleRetry(delay_ms) => {
                    attach_retry_drain(
                        completed.clone(),
                        context.clone(),
                        expected_owner,
                        owner_alive.clone(),
                        delay_ms,
                    );
                    glib::ControlFlow::Break
                }
            },
        );
    source.attach(Some(&attach_ctx));
}

fn attach_retry_drain(
    completed: CompletedQueue,
    context: glib::MainContext,
    expected_owner: ThreadId,
    owner_alive: Arc<AtomicBool>,
    delay_ms: u64,
) {
    let attach_ctx = context.clone();
    let source = glib::timeout_source_new(
        Duration::from_millis(delay_ms),
        None,
        glib::Priority::DEFAULT,
        move || match handle_drain_tick(
            &completed,
            &context,
            expected_owner,
            &owner_alive,
            DrainMode::Retry { delay_ms },
        ) {
            SourceOutcome::Continue => glib::ControlFlow::Continue,
            SourceOutcome::Break => glib::ControlFlow::Break,
            SourceOutcome::ScheduleRetry(next_delay_ms) => {
                attach_retry_drain(
                    completed.clone(),
                    context.clone(),
                    expected_owner,
                    owner_alive.clone(),
                    next_delay_ms,
                );
                glib::ControlFlow::Break
            }
        },
    );
    source.attach(Some(&attach_ctx));
}

impl Worker {
    pub fn new() -> Self {
        let (jobs_tx, jobs_rx) = mpsc::channel::<Job>();
        let completed: CompletedQueue = Arc::new(Mutex::new(CompletedQueueState {
            queue: VecDeque::new(),
            scheduled: Vec::new(),
            #[cfg(test)]
            retry_schedules: 0,
        }));
        let output_filter: SharedOutputFilter = Arc::new(Mutex::new(None));
        let worker_filter = output_filter.clone();
        thread::Builder::new()
            .name("anulus-desktop".into())
            .spawn(move || {
                let mut state = Backend::empty();
                let mut cached_host: Option<std::sync::Weak<AnulusHost>> = None;
                for request in jobs_rx {
                    request(&mut state);
                    let same_host = match (&state.host, &cached_host) {
                        (None, None) => true,
                        (Some(host), Some(prev)) => {
                            prev.upgrade().is_some_and(|prev| Arc::ptr_eq(&prev, host))
                        }
                        _ => false,
                    };
                    if !same_host {
                        let next_filter =
                            state.host.as_ref().map(|host| host.runtime_output_filter());
                        *worker_filter.lock().unwrap() = next_filter;
                        cached_host = state.host.as_ref().map(Arc::downgrade);
                    }
                }
            })
            .expect("start desktop worker");
        Self {
            jobs: jobs_tx,
            completed,
            output_filter,
        }
    }

    pub fn output_filter(&self) -> Option<Arc<RuntimeOutputFilter>> {
        self.output_filter.lock().unwrap().clone()
    }

    pub fn redact_text(&self, text: String) -> String {
        if let Some(filter) = self.output_filter() {
            filter.text(text)
        } else {
            text
        }
    }

    pub fn post(&self, job: impl FnOnce(&mut Backend) + Send + 'static) {
        let _ = self.jobs.send(Box::new(job));
    }

    pub fn call<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Backend) -> T + Send + 'static,
        done: impl FnOnce(T) + 'static,
    ) {
        let id = NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed);
        let owner = thread::current().id();
        let context = glib::MainContext::ref_thread_default();
        let completed = self.completed.clone();
        let Ok(owner_alive) = OWNER_CALLBACKS.try_with(|state| {
            state.pending.borrow_mut().insert(
                id,
                Box::new(move |value| {
                    let result = *value
                        .downcast::<T>()
                        .expect("worker callback result type matches");
                    done(result);
                }),
            );
            state.alive.clone()
        }) else {
            return;
        };
        self.post(move |state| {
            let result: Box<dyn Any + Send> = Box::new(job(state));
            let (should_schedule, dropped_items) = {
                let mut guard = completed.lock().unwrap_or_else(|e| e.into_inner());
                if !owner_alive.load(Ordering::Acquire) {
                    let dropped = purge_dead_owner(&mut guard, owner);
                    (false, dropped)
                } else {
                    guard.queue.push_back(CompletedItem {
                        id,
                        owner,
                        context: context.clone(),
                        result,
                    });
                    if guard
                        .scheduled
                        .iter()
                        .any(|(tid, ctx)| *tid == owner && ctx == &context)
                    {
                        (false, Vec::new())
                    } else {
                        guard.scheduled.push((owner, context.clone()));
                        (true, Vec::new())
                    }
                }
            };
            drop(dropped_items);
            if should_schedule {
                attach_idle_drain(completed, context, owner, owner_alive);
            }
        });
    }

    pub fn probe_engine_catalog_detached<T: Send + 'static>(
        &self,
        engine_id: String,
        job: impl FnOnce(Arc<AnulusHost>, Arc<RuntimeOutputFilter>, u64) -> T + Send + 'static,
        done: impl FnOnce(Outcome<T>) + 'static,
    ) {
        let id = NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed);
        let owner = thread::current().id();
        let context = glib::MainContext::ref_thread_default();
        let completed = self.completed.clone();
        let output_filter = self.output_filter.clone();
        let Ok(owner_alive) = OWNER_CALLBACKS.try_with(|state| {
            state.pending.borrow_mut().insert(
                id,
                Box::new(move |value| {
                    let result = *value
                        .downcast::<Outcome<T>>()
                        .expect("detached worker callback result type matches");
                    done(result);
                }),
            );
            state.alive.clone()
        }) else {
            return;
        };
        let deliver = Arc::new(Mutex::new(Some(Box::new(move |result: Outcome<T>| {
            let boxed: Box<dyn Any + Send> = Box::new(result);
            let (should_schedule, dropped_items) = {
                let mut guard = completed.lock().unwrap_or_else(|e| e.into_inner());
                if !owner_alive.load(Ordering::Acquire) {
                    let dropped = purge_dead_owner(&mut guard, owner);
                    (false, dropped)
                } else {
                    guard.queue.push_back(CompletedItem {
                        id,
                        owner,
                        context: context.clone(),
                        result: boxed,
                    });
                    if guard
                        .scheduled
                        .iter()
                        .any(|(tid, ctx)| *tid == owner && ctx == &context)
                    {
                        (false, Vec::new())
                    } else {
                        guard.scheduled.push((owner, context.clone()));
                        (true, Vec::new())
                    }
                }
            };
            drop(dropped_items);
            if should_schedule {
                attach_idle_drain(completed, context, owner, owner_alive);
            }
        })
            as Box<dyn FnOnce(Outcome<T>) + Send>)));
        self.post(move |state| match state.host_arc() {
            Ok(host) => {
                let probe_epoch = host.begin_engine_catalog_probe(&engine_id);
                let cached_filter = output_filter.lock().unwrap().clone();
                let thread_deliver = deliver.clone();
                if let Err(error) =
                    thread::Builder::new()
                        .name("anulus-probe".into())
                        .spawn(move || {
                            let filter =
                                cached_filter.unwrap_or_else(|| host.runtime_output_filter());
                            let value = job(host, filter, probe_epoch);
                            if let Some(send) = thread_deliver.lock().unwrap().take() {
                                send(Ok(value));
                            }
                        })
                    && let Some(send) = deliver.lock().unwrap().take()
                {
                    send(Err(sanitize_credentials_in_error(error.to_string())));
                }
            }
            Err(error) => {
                if let Some(send) = deliver.lock().unwrap().take() {
                    send(Err(error));
                }
            }
        });
    }

    pub fn probe_protocol_engine_detached<T: Send + 'static>(
        &self,
        cancellation: Arc<AtomicBool>,
        job: impl FnOnce(Arc<AnulusHost>, Arc<RuntimeOutputFilter>, Arc<AtomicBool>) -> T
        + Send
        + 'static,
        done: impl FnOnce(Outcome<T>) + 'static,
    ) {
        let id = NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed);
        let owner = thread::current().id();
        let context = glib::MainContext::ref_thread_default();
        let completed = self.completed.clone();
        let output_filter = self.output_filter.clone();
        let Ok(owner_alive) = OWNER_CALLBACKS.try_with(|state| {
            state.pending.borrow_mut().insert(
                id,
                Box::new(move |value| {
                    let result = *value
                        .downcast::<Outcome<T>>()
                        .expect("detached connection probe callback result type matches");
                    done(result);
                }),
            );
            state.alive.clone()
        }) else {
            return;
        };
        let deliver = Arc::new(Mutex::new(Some(Box::new(move |result: Outcome<T>| {
            let boxed: Box<dyn Any + Send> = Box::new(result);
            let (should_schedule, dropped_items) = {
                let mut guard = completed.lock().unwrap_or_else(|e| e.into_inner());
                if !owner_alive.load(Ordering::Acquire) {
                    let dropped = purge_dead_owner(&mut guard, owner);
                    (false, dropped)
                } else {
                    guard.queue.push_back(CompletedItem {
                        id,
                        owner,
                        context: context.clone(),
                        result: boxed,
                    });
                    if guard
                        .scheduled
                        .iter()
                        .any(|(tid, ctx)| *tid == owner && ctx == &context)
                    {
                        (false, Vec::new())
                    } else {
                        guard.scheduled.push((owner, context.clone()));
                        (true, Vec::new())
                    }
                }
            };
            drop(dropped_items);
            if should_schedule {
                attach_idle_drain(completed, context, owner, owner_alive);
            }
        })
            as Box<dyn FnOnce(Outcome<T>) + Send>)));
        self.post(move |state| {
            if cancellation.load(Ordering::Acquire) {
                if let Some(send) = deliver.lock().unwrap().take() {
                    send(Err("cancelled".to_owned()));
                }
                return;
            }
            match state.host_arc() {
                Ok(host) => {
                    let cached_filter = output_filter.lock().unwrap().clone();
                    let thread_deliver = deliver.clone();
                    if let Err(error) = thread::Builder::new()
                        .name("anulus-conn-probe".into())
                        .spawn(move || {
                            let filter =
                                cached_filter.unwrap_or_else(|| host.runtime_output_filter());
                            let value = job(host, filter, cancellation);
                            if let Some(send) = thread_deliver.lock().unwrap().take() {
                                send(Ok(value));
                            }
                        })
                        && let Some(send) = deliver.lock().unwrap().take()
                    {
                        send(Err(sanitize_credentials_in_error(error.to_string())));
                    }
                }
                Err(error) => {
                    if let Some(send) = deliver.lock().unwrap().take() {
                        send(Err(error));
                    }
                }
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn test_completed_state(&self) -> (usize, usize, usize) {
        let guard = self.completed.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.queue.len(),
            guard.scheduled.len(),
            guard.retry_schedules,
        )
    }
}
