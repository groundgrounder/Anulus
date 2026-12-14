//! Per-session launch plans and structured engine observations.

mod observe;
pub use observe::{Observability, ObservationInput, extract_observability};

use crate::{
    Role,
    bus::IDENTITY_ENV,
    config::{HomeMode, ProxyPlan, apply_proxy_to_command, proxy::launch_program},
    routing::{LaunchMode, LaunchSpec},
};
use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, Permissions},
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineAdapter {
    Agy,
    Codex,
    Omp,
    #[serde(rename = "generic", alias = "configured")]
    Configured,
}

impl EngineAdapter {
    pub fn for_engine(engine: &str) -> Self {
        match engine {
            "agy" => Self::Agy,
            "codex" => Self::Codex,
            "omp" => Self::Omp,
            _ => Self::Configured,
        }
    }

    pub fn resolve(engine: &str, program: &str, explicit: Option<Self>) -> Self {
        if let Some(adapter) = explicit {
            return adapter;
        }
        match Self::for_engine(engine) {
            Self::Configured => Path::new(program)
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .map(Self::for_engine)
                .unwrap_or(Self::Configured),
            inferred => inferred,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LaunchOptions<'a> {
    pub home_mode: HomeMode,
    pub launch_mode: LaunchMode,
    pub initial_prompt: Option<&'a str>,
    pub initial_prompt_arg: Option<&'a str>,
    pub observe_home: Option<&'a Path>,
}

pub struct EngineLaunchPlan {
    pub adapter: EngineAdapter,
    pub home_mode: HomeMode,
    pub execution_cwd: PathBuf,
    pub configured_cwd: PathBuf,
    pub config_file: Option<PathBuf>,
    pub prompt_delivered_via_cli: bool,
    pub agy_mcp_warmup: bool,
    pub(crate) command: CommandBuilder,
    pub(crate) expected_engine_session_id: Option<String>,
    pub(crate) started_at: SystemTime,
    pub(crate) observe_home: PathBuf,
    pub(crate) codex_home: Option<PathBuf>,
    pub(crate) omp_agent_dir: Option<PathBuf>,
    pub(crate) session_markers: Vec<String>,
    directory: tempfile::TempDir,
}

impl EngineLaunchPlan {
    pub fn prepare(
        adapter: EngineAdapter,
        spec: LaunchSpec,
        execution_cwd: &Path,
        mcp_program: &Path,
        environment: BTreeMap<String, String>,
        proxy: &ProxyPlan,
    ) -> io::Result<Self> {
        Self::prepare_with_options(
            adapter,
            spec,
            execution_cwd,
            mcp_program,
            environment,
            proxy,
            LaunchOptions::default(),
        )
    }

    pub fn prepare_with_options(
        adapter: EngineAdapter,
        spec: LaunchSpec,
        execution_cwd: &Path,
        mcp_program: &Path,
        mut environment: BTreeMap<String, String>,
        proxy: &ProxyPlan,
        options: LaunchOptions<'_>,
    ) -> io::Result<Self> {
        if !execution_cwd.is_absolute() || !execution_cwd.is_dir() || !mcp_program.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "launch requires an existing absolute working directory and an absolute MCP executable",
            ));
        }
        let program = mcp_program.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "MCP executable path is not UTF-8",
            )
        })?;
        let directory = tempfile::Builder::new()
            .prefix("anulus-engine-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let configured_cwd = execution_cwd.to_owned();
        let mut args = spec.args;
        let mut expected_engine_session_id = None;
        let mut session_markers = Vec::new();
        for key in ["ANULUS_SESSION_ID", "ANULUS_JOB_ID"] {
            if let Some(value) = environment
                .get(key)
                .filter(|value| !value.trim().is_empty())
            {
                session_markers.push(value.clone());
            }
        }
        if let Some(prompt) = options.initial_prompt {
            let excerpt: String = prompt.chars().take(96).collect();
            if !excerpt.trim().is_empty() {
                session_markers.push(excerpt);
            }
        }

        let (config_file, isolated_env, observe_home, codex_home, omp_agent_dir) = match options
            .home_mode
        {
            HomeMode::Isolated => {
                let home = directory.path().join("home");
                let xdg = home.join(".config");
                let cache = home.join(".cache");
                let data = home.join(".local/share");
                let state = home.join(".local/state");
                let temp = directory.path().join("tmp");
                for dir in [&xdg, &cache, &data, &state, &temp] {
                    fs::create_dir_all(dir)?;
                }
                let config_file = match adapter {
                    EngineAdapter::Agy => {
                        let path = home.join(".gemini/config/mcp_config.json");
                        let bytes = serde_json::to_vec_pretty(&json!({
                            "mcpServers": {"anulus": {"command": program, "args": ["mcp"]}}
                        }))?;
                        write_private(&path, &bytes)?;
                        configure_agy_settings(directory.path(), &mut args)?;
                        Some(path)
                    }
                    EngineAdapter::Codex => {
                        let path = home.join(".codex/config.toml");
                        write_private(
                                &path,
                                format!(
                                    "[mcp_servers.anulus]\ncommand = {}\nargs = [\"mcp\"]\nenv_vars = {}\nrequired = true\ndefault_tools_approval_mode = \"approve\"\n",
                                    json!(program),
                                    json!(IDENTITY_ENV),
                                )
                                .as_bytes(),
                            )?;
                        Some(path)
                    }
                    EngineAdapter::Omp => {
                        let (mcp_path, session_id) =
                            configure_omp_plugin(directory.path(), program, &mut args)?;
                        expected_engine_session_id = session_id;
                        Some(mcp_path)
                    }
                    EngineAdapter::Configured => None,
                };
                let codex_dir = home.join(".codex");
                let omp_dir = home.join(".omp/agent");
                let isolated = vec![
                    ("HOME", home.clone()),
                    ("CODEX_HOME", codex_dir.clone()),
                    ("XDG_CONFIG_HOME", xdg),
                    ("XDG_CACHE_HOME", cache),
                    ("XDG_DATA_HOME", data),
                    ("XDG_STATE_HOME", state),
                    ("TMPDIR", temp),
                ];
                (
                    config_file,
                    Some(isolated),
                    home,
                    Some(codex_dir),
                    Some(omp_dir),
                )
            }
            HomeMode::Native => {
                let config_file = match adapter {
                    EngineAdapter::Codex => {
                        configure_codex_native_args(program, execution_cwd, &mut args);
                        None
                    }
                    EngineAdapter::Agy => {
                        let mcp_path =
                            configure_agy_native_plugin(directory.path(), program, &mut args)?;
                        Some(mcp_path)
                    }
                    EngineAdapter::Omp => {
                        let (mcp_path, session_id) =
                            configure_omp_plugin(directory.path(), program, &mut args)?;
                        expected_engine_session_id = session_id;
                        Some(mcp_path)
                    }
                    EngineAdapter::Configured => None,
                };
                let observe_home = options
                    .observe_home
                    .map(Path::to_owned)
                    .or_else(|| {
                        env::var_os("HOME")
                            .filter(|v| !v.is_empty())
                            .map(PathBuf::from)
                    })
                    .unwrap_or_else(|| directory.path().to_owned());
                let codex_home = env::var_os("CODEX_HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .or_else(|| Some(observe_home.join(".codex")));
                let omp_agent_dir = env::var_os("PI_CODING_AGENT_DIR")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .or_else(|| Some(observe_home.join(".omp/agent")));
                (config_file, None, observe_home, codex_home, omp_agent_dir)
            }
        };

        let can_warmup = adapter == EngineAdapter::Agy
            && options.home_mode == HomeMode::Native
            && options.launch_mode == LaunchMode::Tui
            && options.initial_prompt_arg.is_none();
        let mut prompt_delivered_via_cli = false;
        if let Some(prompt) = options.initial_prompt {
            if let Some(flag) = options.initial_prompt_arg {
                if flag.ends_with('=') {
                    args.push(format!("{flag}{prompt}"));
                } else {
                    args.push(flag.to_owned());
                    args.push(prompt.to_owned());
                }
                prompt_delivered_via_cli = true;
            } else {
                match adapter {
                    EngineAdapter::Agy => {
                        if !can_warmup {
                            let flag = match options.launch_mode {
                                LaunchMode::Tui => "-i",
                                LaunchMode::Exec => "-p",
                            };
                            args.push(flag.into());
                            args.push(prompt.to_owned());
                            prompt_delivered_via_cli = true;
                        }
                    }
                    EngineAdapter::Codex | EngineAdapter::Omp => {
                        args.push(prompt.to_owned());
                        prompt_delivered_via_cli = true;
                    }
                    EngineAdapter::Configured => {}
                }
            }
        }
        let agy_mcp_warmup = can_warmup && !prompt_delivered_via_cli;

        environment.insert(
            "ANULUS_EXECUTION_CWD".into(),
            execution_cwd.to_string_lossy().into(),
        );
        environment.insert("ANULUS_MCP_PROGRAM".into(), program.into());

        let mut command = CommandBuilder::new(launch_program(&spec.program, execution_cwd));
        command.args(args);
        command.cwd(&configured_cwd);
        apply_proxy_to_command(&mut command, proxy);
        if let Some(isolated) = isolated_env {
            for key in [
                "GEMINI_HOME",
                "GEMINI_CLI_HOME",
                "GEMINI_CONFIG_DIR",
                "OMP_AGENT_DIR",
                "PI_CODING_AGENT_DIR",
            ] {
                command.env_remove(key);
            }
            for (key, path) in isolated {
                command.env(key, path);
            }
        }
        for (key, value) in environment {
            command.env(key, value);
        }
        Ok(Self {
            adapter,
            home_mode: options.home_mode,
            execution_cwd: execution_cwd.to_owned(),
            configured_cwd,
            config_file,
            prompt_delivered_via_cli,
            agy_mcp_warmup,
            command,
            expected_engine_session_id,
            started_at: SystemTime::now(),
            observe_home,
            codex_home,
            omp_agent_dir,
            session_markers,
            directory,
        })
    }

    /// The CLI applies Landlock in the launched process before executing the
    /// engine. Writable runtime and output paths must be outside the checkout.
    pub(crate) fn protect_execution(
        &mut self,
        launcher: &Path,
        writable: &[&Path],
    ) -> io::Result<()> {
        let mut args = vec![launcher.as_os_str().to_owned()];
        args.extend(read_only_arguments(
            &self.execution_cwd,
            self.directory(),
            writable,
        )?);
        let argv = self.command.get_argv_mut();
        args.append(argv);
        *argv = args;
        Ok(())
    }

    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    pub fn argv(&self) -> &[std::ffi::OsString] {
        self.command.get_argv()
    }

    pub fn environment_value(&self, key: &str) -> Option<&std::ffi::OsStr> {
        self.command.get_env(key)
    }

    /// The first prompt names only the artifacts and operating constraints.
    pub fn build_session_prompt(
        role: Role,
        execution_cwd: &Path,
        environment: &BTreeMap<String, String>,
    ) -> String {
        let job_part = environment
            .get("ANULUS_JOB_ID")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(|id| format!(" job={id}"))
            .unwrap_or_default();
        if role == Role::L2Handoff {
            let paths = [
                "ANULUS_SKILL_PATH",
                "ANULUS_HANDOFF_PATH",
                "ANULUS_HANDOFF_KIND",
                "ANULUS_HANDOFF_ORIGIN",
            ]
            .into_iter()
            .filter_map(|key| {
                let value = environment.get(key)?.trim();
                (!value.is_empty()).then_some((key, value))
            })
            .collect::<BTreeMap<_, _>>();
            let origin = environment
                .get("ANULUS_HANDOFF_ORIGIN")
                .map(|value| value.trim())
                .unwrap_or_default();
            let kind = environment
                .get("ANULUS_HANDOFF_KIND")
                .map(|value| value.trim())
                .unwrap_or_default();
            return format!(
                "[ANULUS START] role={role}{job_part} origin={origin} kind={kind} execution_cwd={} paths={} | Read the level2-core skill and the read-only handoff report at ANULUS_HANDOFF_PATH without modifying it. Independently assess scope and schedule: if valid, write a brief in this workspace and dispatch L3 with access_mode=\"write\" and auto_verify=true (host isolates writes into a sibling git worktree), then call anulus_report_outcome(status=\"delivered\", reason_code=\"ok\", ...); if out of scope, conflicting, or blocked, call anulus_report_outcome(status=\"escalated\", ...). Never call anulus_handoff.",
                json!(execution_cwd),
                json!(paths)
            );
        }
        let paths = [
            "ANULUS_SKILL_PATH",
            "ANULUS_BRIEF_PATH",
            "ANULUS_REPORT_PATH",
            "ANULUS_VERIFY_REPORT_PATH",
            "ANULUS_EVIDENCE_DIR",
            "ANULUS_ACCESS_MODE",
        ]
        .into_iter()
        .filter_map(|key| {
            let value = environment.get(key)?.trim();
            (!value.is_empty()).then_some((key, value))
        })
        .collect::<BTreeMap<_, _>>();
        format!(
            "[ANULUS START] role={role}{job_part} execution_cwd={} paths={} | Read the skill and brief at the supplied paths. Follow the access mode. Use the Anulus MCP outcome tool for this job.",
            json!(execution_cwd),
            json!(paths)
        )
    }
}

pub(crate) fn read_only_arguments(
    cwd: &Path,
    directory: &Path,
    writable: &[&Path],
) -> io::Result<Vec<std::ffi::OsString>> {
    let mut args = vec!["__exec-read-only".into()];
    for path in std::iter::once(directory).chain(writable.iter().copied()) {
        fs::create_dir_all(path)?;
        let path = path.canonicalize()?;
        if cwd.starts_with(&path) || path.starts_with(cwd) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read-only job needs report, evidence and runtime paths outside its checkout",
            ));
        }
        args.push(path.into_os_string());
    }
    args.push("--".into());
    Ok(args)
}

fn configure_codex_native_args(program: &str, execution_cwd: &Path, args: &mut Vec<String>) {
    let mut trusted = vec![execution_cwd.to_string_lossy().into_owned()];
    if let Some(repo_root) = git_common_repo_root(execution_cwd)
        && repo_root != execution_cwd
    {
        trusted.push(repo_root.to_string_lossy().into_owned());
    }
    let projects_table = trusted
        .iter()
        .map(|path| format!("{}={{trust_level=\"trusted\"}}", json!(path)))
        .collect::<Vec<_>>()
        .join(",");
    let overrides = [
        format!("mcp_servers.anulus.command={}", json!(program)),
        "mcp_servers.anulus.args=[\"mcp\"]".to_owned(),
        format!("mcp_servers.anulus.env_vars={}", json!(IDENTITY_ENV)),
        "mcp_servers.anulus.required=true".to_owned(),
        "mcp_servers.anulus.default_tools_approval_mode=\"approve\"".to_owned(),
        format!("projects={{{projects_table}}}"),
    ];
    for entry in overrides {
        args.push("-c".into());
        args.push(entry);
    }
}

fn git_common_repo_root(cwd: &Path) -> Option<PathBuf> {
    let canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    for ancestor in canonical.ancestors() {
        let marker = ancestor.join(".git");
        let Ok(meta) = fs::metadata(&marker) else {
            continue;
        };
        if meta.is_dir() {
            return Some(ancestor.to_path_buf());
        }
        if meta.is_file() {
            let pointer = fs::read_to_string(&marker).ok()?;
            let gitdir_rel = pointer.trim().strip_prefix("gitdir:")?.trim();
            let gitdir = ancestor.join(gitdir_rel).canonicalize().ok()?;
            if let Ok(common_raw) = fs::read_to_string(gitdir.join("commondir")) {
                let common = gitdir.join(common_raw.trim()).canonicalize().ok()?;
                if common.file_name().and_then(std::ffi::OsStr::to_str) == Some(".git")
                    && let Some(parent) = common.parent()
                {
                    return Some(parent.to_path_buf());
                }
            }
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn configure_agy_native_plugin(
    root: &Path,
    program: &str,
    args: &mut Vec<String>,
) -> io::Result<PathBuf> {
    let plugin_root = root.join("agy-plugin-root");
    let plugin_dir = plugin_root.join(".agents/plugins/anulus");
    let manifest_path = plugin_dir.join("plugin.json");
    let mcp_path = plugin_dir.join("mcp_config.json");
    write_private(
        &manifest_path,
        &serde_json::to_vec_pretty(&json!({
            "name": "anulus",
            "version": "0.1.0",
            "description": "Anulus host MCP bridge"
        }))?,
    )?;
    write_private(
        &mcp_path,
        &serde_json::to_vec_pretty(&json!({
            "mcpServers": {
                "anulus": {
                    "command": program,
                    "args": ["mcp"]
                }
            }
        }))?,
    )?;
    args.push("--add-dir".into());
    args.push(plugin_root.to_string_lossy().into_owned());
    configure_agy_settings(root, args)?;
    Ok(mcp_path)
}

fn configure_agy_settings(root: &Path, args: &mut Vec<String>) -> io::Result<()> {
    let mut existing_value = None;
    let mut kept = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--settings" {
            if let Some(next) = args.get(index + 1) {
                existing_value = Some(next.clone());
            }
            index += 2;
        } else if let Some(rest) = args[index].strip_prefix("--settings=") {
            existing_value = Some(rest.to_owned());
            index += 1;
        } else {
            kept.push(args[index].clone());
            index += 1;
        }
    }
    *args = kept;

    let mut document = existing_value
        .and_then(|raw| {
            serde_json::from_str::<Value>(&raw).ok().or_else(|| {
                fs::read_to_string(&raw)
                    .ok()
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            })
        })
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));

    let permissions = document
        .as_object_mut()
        .expect("object")
        .entry("permissions")
        .or_insert_with(|| json!({}));
    if !permissions.is_object() {
        *permissions = json!({});
    }
    let allow = permissions
        .as_object_mut()
        .expect("permissions object")
        .entry("allow")
        .or_insert_with(|| json!([]));
    if !allow.is_array() {
        *allow = json!([]);
    }
    let rules = allow.as_array_mut().expect("allow array");
    for rule in [
        "mcp(anulus_anulus)",
        "mcp(anulus_anulus/*)",
        "mcp(anulus_anulus/anulus_dispatch)",
        "mcp(anulus_anulus/anulus_reply)",
        "mcp(anulus_anulus/anulus_report_outcome)",
        "mcp(anulus_anulus/anulus_record_event)",
        "mcp(anulus_anulus/anulus_status)",
        "mcp(anulus_anulus/anulus_handoff)",
        "mcp(anulus)",
        "mcp(anulus/*)",
        "mcp(anulus/anulus_dispatch)",
        "mcp(anulus/anulus_reply)",
        "mcp(anulus/anulus_report_outcome)",
        "mcp(anulus/anulus_record_event)",
        "mcp(anulus/anulus_status)",
        "mcp(anulus/anulus_handoff)",
    ] {
        if !rules.iter().any(|item| item.as_str() == Some(rule)) {
            rules.push(Value::String(rule.into()));
        }
    }

    let settings_path = root.join("agy-settings.json");
    write_private(&settings_path, &serde_json::to_vec_pretty(&document)?)?;
    args.push("--settings".into());
    args.push(settings_path.to_string_lossy().into_owned());
    Ok(())
}

fn configure_omp_plugin(
    root: &Path,
    program: &str,
    args: &mut Vec<String>,
) -> io::Result<(PathBuf, Option<String>)> {
    let plugin_dir = root.join("omp-plugin");
    let manifest_path = plugin_dir.join("plugin.json");
    let mcp_path = plugin_dir.join("mcp.json");
    let wrapper_path = plugin_dir.join("anulus-mcp.sh");
    let overlay_path = root.join("omp-overlay.yml");

    write_private(
        &manifest_path,
        &serde_json::to_vec_pretty(&json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
            "name": "anulus",
            "version": "0.1.0",
            "description": "Anulus host MCP bridge"
        }))?,
    )?;
    let script = format!(
        "#!/bin/sh\nexec {} mcp \"$@\"\n",
        shell_words::quote(program)
    );
    write_private_mode(&wrapper_path, script.as_bytes(), 0o700)?;
    write_private(
        &mcp_path,
        &serde_json::to_vec_pretty(&json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers": {
                "anulus": {
                    "type": "stdio",
                    "command": "./anulus-mcp.sh",
                    "args": []
                }
            }
        }))?,
    )?;
    write_private(
        &overlay_path,
        b"mcp:\n  shared: false\n  startupTimeoutMs: 5000\n",
    )?;

    ensure_omp_only_mcp(args);
    args.push(format!("--config={}", overlay_path.display()));
    args.push("--plugin-dir".into());
    args.push(plugin_dir.to_string_lossy().into_owned());
    let session_id = match extract_omp_session_id(args) {
        Some(existing) => existing,
        None => {
            let uuid = random_uuid_v4()?;
            args.push(format!("--session-id={uuid}"));
            Some(uuid)
        }
    };
    Ok((mcp_path, session_id))
}

fn extract_omp_session_id(args: &[String]) -> Option<Option<String>> {
    let mut index = 0;
    while index < args.len() {
        if let Some(rest) = args[index].strip_prefix("--session-id=") {
            let trimmed = rest.trim();
            return Some((!trimmed.is_empty()).then(|| trimmed.to_owned()));
        }
        if args[index] == "--session-id" {
            let value = args
                .get(index + 1)
                .map(|item| item.trim())
                .filter(|item| !item.is_empty())
                .map(str::to_owned);
            return Some(value);
        }
        index += 1;
    }
    None
}

fn ensure_omp_only_mcp(args: &mut Vec<String>) {
    const TARGET: &str = "anulus:anulus";
    let mut found = false;
    let mut index = 0;
    while index < args.len() {
        if let Some(rest) = args[index].strip_prefix("--only-mcp=") {
            found = true;
            let updated = normalize_only_mcp_list(rest, TARGET);
            args[index] = format!("--only-mcp={updated}");
            index += 1;
        } else if args[index] == "--only-mcp" {
            found = true;
            if let Some(next) = args.get_mut(index + 1) {
                *next = normalize_only_mcp_list(next, TARGET);
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    if !found {
        args.push(format!("--only-mcp={TARGET}"));
    }
}

fn normalize_only_mcp_list(raw: &str, target: &str) -> String {
    let mut items: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            if entry == "anulus" {
                target.to_owned()
            } else {
                entry.to_owned()
            }
        })
        .collect();
    if !items.iter().any(|entry| entry == target) {
        items.push(target.to_owned());
    }
    items.join(",")
}

fn random_uuid_v4() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("OS randomness unavailable"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    ))
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_private_mode(path, bytes, 0o600)
}

fn write_private_mode(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    File::options()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?
        .write_all(bytes)
}
