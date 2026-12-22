use super::*;
use crate::config::{
    EngineConfig, ProtocolKind, ProxyConfig, ProxyPlan, apply_proxy_to_protocol_with_inherited,
    proxy::launch_program,
};
use anulus_agent::{
    AccessScope, Adapter, AgentRuntime, HomeMode, PermissionMode, ProbeOutcome, ProxyPolicy,
    SessionConfig, Timeouts,
};
use std::os::unix::fs::PermissionsExt;

impl AnulusHost {
    /// Test a settings draft with an initialize exchange in a temporary working directory.
    pub fn probe_protocol_engine(
        &self,
        engine_id: &str,
        engine: EngineConfig,
        proxy_toml: Option<&str>,
        strict_direct: Option<bool>,
        timeout: Duration,
        cancellation: Option<Arc<AtomicBool>>,
    ) -> Result<ProbeOutcome> {
        engine
            .validate(engine_id)
            .map_err(|_| HostError::invalid("invalid protocol engine draft"))?;
        let protocol = engine
            .resolve_protocol(engine_id)
            .map_err(|_| HostError::invalid("invalid protocol engine draft"))?;
        let (proxy, options, home_dir, mut secrets) = {
            let state = self.state.lock().unwrap();
            let mut proxy = if let Some(source) = proxy_toml {
                let proxy: ProxyConfig =
                    toml::from_str(source).map_err(|_| HostError::invalid("invalid proxy_toml"))?;
                let mut engines = state.config.engines.clone();
                engines.insert(engine_id.to_owned(), engine.clone());
                proxy
                    .validate(&engines)
                    .map_err(|_| HostError::invalid("invalid proxy_toml"))?;
                proxy
            } else {
                state.config.proxy.clone()
            };
            if let Some(strict) = strict_direct {
                proxy.strict_direct = strict;
            }
            let plan = resolve_proxy_plan(
                &proxy,
                engine_id,
                None,
                None,
                engine.default_family.as_deref(),
                &ProxyOverride::FollowRules,
            )
            .map_err(|_| HostError::invalid("invalid proxy_toml"))?;
            (
                plan,
                state.options.clone(),
                state.config.home_dir().to_path_buf(),
                state.output_filter.secrets.read().unwrap().clone(),
            )
        };
        if self.shutdown_requested.load(Ordering::Acquire) || self.stopping.load(Ordering::Acquire)
        {
            return Err(HostError::operation("host is shutting down"));
        }

        let cwd = tempfile::Builder::new()
            .prefix("anulus-probe-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .map_err(|_| HostError::operation("could not create protocol probe directory"))?;
        let parent: BTreeMap<_, _> = std::env::vars_os().collect();
        let mut env: BTreeMap<OsString, Option<OsString>> = parent
            .keys()
            .filter(|key| key.as_encoded_bytes().starts_with(b"ANULUS_"))
            .map(|key| (key.clone(), None))
            .collect();
        env.insert("HOME".into(), Some(home_dir.into_os_string()));
        if let Some(path) = options.path_env {
            env.insert("PATH".into(), Some(path));
        }
        env.extend(
            engine
                .protocol_env
                .iter()
                .map(|(key, value)| (key.into(), Some(value.into()))),
        );
        env.extend(
            engine
                .protocol_env_unset
                .iter()
                .map(|key| (key.into(), None)),
        );

        for value in engine.protocol_env.values() {
            remember_secret(&mut secrets, value);
        }
        if let ProxyPlan::Enabled(profile) = &proxy {
            for (key, value) in &profile.env {
                remember_secret(&mut secrets, value);
                remember_env_value(&mut secrets, key, value);
            }
        }
        let command = apply_proxy_to_protocol_with_inherited(
            launch_program(&engine.program, cwd.path()),
            engine
                .protocol_args
                .into_iter()
                .map(OsString::from)
                .collect(),
            &proxy,
            &parent,
            env,
            &options.inherited_proxy_env,
        );
        let filter = RuntimeOutputFilter {
            secrets: RwLock::new(secrets),
        };
        filter.remember_environment(
            parent
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        filter.remember_environment(
            command
                .env
                .iter()
                .filter_map(|(key, value)| Some((key.clone(), value.clone()?))),
        );
        let launch_values: Vec<_> = command.env.values().flatten().cloned().collect();
        let config = SessionConfig {
            adapter: match protocol {
                ProtocolKind::Acp => Adapter::Acp,
                ProtocolKind::Codex => Adapter::Codex,
            },
            command: command.program,
            args: command.args,
            cwd: cwd.path().to_path_buf(),
            env: command.env,
            proxy: ProxyPolicy::Follow,
            home_mode: HomeMode::Native,
            permission_mode: PermissionMode::Interactive,
            access_scope: AccessScope::ReadOnly,
            writable_roots: Vec::new(),
            mcp: Vec::new(),
            model: None,
            thought_level: None,
            codex_sandbox: None,
            codex_approval_policy: None,
            codex_extra_config: BTreeMap::new(),
        };
        let runtime = AgentRuntime::new().with_timeouts(Timeouts {
            handshake: timeout,
            ..Timeouts::default()
        });
        let outcome = match cancellation {
            Some(flag) => runtime.probe_cancellable(config, flag),
            None => runtime.probe(config),
        };
        cwd.close()
            .map_err(|_| HostError::operation("could not remove protocol probe directory"))?;
        let mut outcome = outcome.map_err(|mut error| {
            {
                let mut secrets = filter.secrets.write().unwrap();
                for value in parent.into_values().chain(launch_values) {
                    if let Some(value) = value.to_str() {
                        remember_secret(&mut secrets, value);
                    }
                }
            }
            filter.redact_error(&mut error);
            HostError::operation(error)
        })?;
        for label in [
            &mut outcome.server.name,
            &mut outcome.server.version,
            &mut outcome.server.title,
        ]
        .into_iter()
        .flatten()
        .chain(&mut outcome.auth_methods)
        {
            // A 256-byte UTF-8 field can end up to three bytes below its limit.
            let finished = label.len() < 253;
            *label = filter.take_text(label, finished);
        }
        Ok(outcome)
    }
}
