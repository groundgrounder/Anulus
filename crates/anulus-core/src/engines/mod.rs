//! Per-session launch plans and structured engine observations.

mod observe;
pub use observe::{Observability, ObservationInput, extract_observability};

use crate::{
    Role,
    bus::IDENTITY_ENV,
    config::{ProxyPlan, apply_proxy_to_command, proxy::launch_program},
    routing::LaunchSpec,
};
use portable_pty::CommandBuilder;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs::{self, File, Permissions},
    io,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EngineAdapter {
    Agy,
    Codex,
    Omp,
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
}

pub struct EngineLaunchPlan {
    pub adapter: EngineAdapter,
    pub execution_cwd: PathBuf,
    pub configured_cwd: PathBuf,
    pub config_file: Option<PathBuf>,
    pub(crate) command: CommandBuilder,
    directory: tempfile::TempDir,
}

impl EngineLaunchPlan {
    pub fn prepare(
        adapter: EngineAdapter,
        spec: LaunchSpec,
        execution_cwd: &Path,
        mcp_program: &Path,
        mut environment: BTreeMap<String, String>,
        proxy: &ProxyPlan,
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
        let home = directory.path().join("home");
        let xdg = home.join(".config");
        let cache = home.join(".cache");
        let data = home.join(".local/share");
        let state = home.join(".local/state");
        let temp = directory.path().join("tmp");
        for dir in [&xdg, &cache, &data, &state, &temp] {
            fs::create_dir_all(dir)?;
        }
        let mut configured_cwd = execution_cwd.to_owned();
        let mut args = spec.args;
        let config_file = match adapter {
            EngineAdapter::Agy | EngineAdapter::Omp => {
                let keys: BTreeMap<_, _> = IDENTITY_ENV
                    .iter()
                    .filter_map(|&key| Some((key, environment.get(key)?)))
                    .collect();
                let bytes = serde_json::to_vec_pretty(&json!({
                    "mcpServers": {"anulus": {"command":program, "args":["mcp"], "env":keys}}
                }))?;
                let path = if adapter == EngineAdapter::Agy {
                    home.join(".gemini/config/mcp_config.json")
                } else {
                    configured_cwd = directory.path().join("workspace");
                    fs::create_dir(&configured_cwd)?;
                    args.retain(|arg| !arg.starts_with("--only-mcp="));
                    args.push("--only-mcp=anulus".into());
                    args.push(format!("--add-dir={}", execution_cwd.display()));
                    configured_cwd.join(".mcp.json")
                };
                write_private(&path, &bytes)?;
                Some(path)
            }
            EngineAdapter::Codex => {
                let path = home.join(".codex/config.toml");
                write_private(&path, format!(
                    "[mcp_servers.anulus]\ncommand = {}\nargs = [\"mcp\"]\nenv_vars = {}\nrequired = true\n",
                    json!(program), json!(IDENTITY_ENV),
                ).as_bytes())?;
                Some(path)
            }
            EngineAdapter::Configured => None,
        };
        environment.insert(
            "ANULUS_EXECUTION_CWD".into(),
            execution_cwd.to_string_lossy().into(),
        );
        environment.insert("ANULUS_MCP_PROGRAM".into(), program.into());

        let mut command = CommandBuilder::new(launch_program(&spec.program, execution_cwd));
        command.args(args);
        command.cwd(&configured_cwd);
        apply_proxy_to_command(&mut command, proxy);
        for key in [
            "GEMINI_HOME",
            "GEMINI_CLI_HOME",
            "GEMINI_CONFIG_DIR",
            "OMP_AGENT_DIR",
            "PI_CODING_AGENT_DIR",
        ] {
            command.env_remove(key);
        }
        for (key, path) in [
            ("HOME", &home),
            ("CODEX_HOME", &home.join(".codex")),
            ("XDG_CONFIG_HOME", &xdg),
            ("XDG_CACHE_HOME", &cache),
            ("XDG_DATA_HOME", &data),
            ("XDG_STATE_HOME", &state),
            ("TMPDIR", &temp),
        ] {
            command.env(key, path);
        }
        for (key, value) in environment {
            command.env(key, value);
        }
        Ok(Self {
            adapter,
            execution_cwd: execution_cwd.to_owned(),
            configured_cwd,
            config_file,
            command,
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
        let mut args = vec![launcher.as_os_str().to_owned(), "__exec-read-only".into()];
        for path in std::iter::once(self.directory()).chain(writable.iter().copied()) {
            fs::create_dir_all(path)?;
            let path = path.canonicalize()?;
            if self.execution_cwd.starts_with(&path) || path.starts_with(&self.execution_cwd) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "read-only job needs report, evidence and runtime paths outside its checkout",
                ));
            }
            args.push(path.into_os_string());
        }
        let argv = self.command.get_argv_mut();
        args.push("--".into());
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

    /// The first PTY message names only the artifacts and operating constraints.
    pub(crate) fn session_prompt(&self, role: Role) -> String {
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
            let value = self.environment_value(key)?.to_str()?.trim();
            (!value.is_empty()).then_some((key, value))
        })
        .collect::<BTreeMap<_, _>>();
        format!(
            "[ANULUS START] role={role} execution_cwd={} paths={} | Read the skill and brief at the supplied paths. Follow the access mode. Use the Anulus MCP outcome tool for this job.",
            json!(self.execution_cwd),
            json!(paths)
        )
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(bytes)
}
