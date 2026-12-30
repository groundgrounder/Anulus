use anulus_core::{
    Config,
    agent::TerminationSignalGuard,
    config::{resolve_default_config_path, resolve_default_data_dir},
    daemon::{DaemonServeOptions, query_status, serve_daemon, stop_daemon},
    orchestrator::HostOptions,
};
use std::{
    env,
    error::Error,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

const USAGE: &str = "Usage:\n  anulus daemon serve [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--host-id <id>] [--skills-root <dir>] [--path-env <path>] [--idle-timeout-ms <ms>]\n  anulus daemon status [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--json]\n  anulus daemon stop [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--json]";

const SERVE_OPTIONS: &[&str] = &[
    "--data-dir",
    "--home-dir",
    "--host-id",
    "--skills-root",
    "--path-env",
    "--idle-timeout-ms",
];
const STATUS_STOP_OPTIONS: &[&str] = &["--data-dir", "--home-dir"];
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn execute(mut args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let subcommand = args.next();
    let Some(subcommand) = subcommand.as_deref().and_then(std::ffi::OsStr::to_str) else {
        return Err(USAGE.into());
    };
    if matches!(subcommand, "-h" | "--help") {
        println!("{USAGE}");
        return Ok(());
    }

    let first = args.next();
    let (explicit_config, remaining): (Option<PathBuf>, Vec<OsString>) = match first {
        Some(arg) if arg == "-h" || arg == "--help" => {
            println!("{USAGE}");
            return Ok(());
        }
        Some(arg) if !arg.to_string_lossy().starts_with("--") => {
            (Some(PathBuf::from(arg)), args.collect())
        }
        Some(arg) => {
            let mut rest = Vec::with_capacity(1);
            rest.push(arg);
            rest.extend(args);
            (None, rest)
        }
        None => (None, Vec::new()),
    };

    match subcommand {
        "serve" => {
            let mut opts = super::options(remaining.into_iter(), SERVE_OPTIONS, &[])?;
            let home_dir = resolve_home_dir(opts.remove("--home-dir"))?;
            let config_path = resolve_config_path(explicit_config.as_deref(), &home_dir)?;
            let data_dir = resolve_data_dir(opts.remove("--data-dir"), &home_dir)?;
            let host_id = opts.remove("--host-id").unwrap_or_else(super::local_host);
            let exe = env::current_exe()?;
            let skills_root = resolve_skills_root(&exe, opts.remove("--skills-root"))?;
            let path_env = opts.remove("--path-env").map(OsString::from);
            let idle_timeout_ms = opts
                .remove("--idle-timeout-ms")
                .map(|raw| {
                    raw.parse::<u64>()
                        .ok()
                        .filter(|value| *value > 0)
                        .ok_or("idle-timeout-ms must be a positive integer")
                })
                .transpose()?;
            let config = Config::load(&config_path, &home_dir)?;
            let idle_timeout = match idle_timeout_ms {
                Some(ms) => Duration::from_millis(ms),
                None => Duration::from_secs(config.host.idle_timeout_sec),
            };
            let mut host_options =
                HostOptions::new(host_id, exe, skills_root).with_data_dir(data_dir);
            if let Some(path) = path_env {
                host_options = host_options.with_path_env(path);
            }
            let signals = TerminationSignalGuard::install()?;
            serve_daemon(
                DaemonServeOptions {
                    config_path,
                    home_dir,
                    config,
                    options: host_options,
                    idle_timeout,
                },
                || signals.triggered(),
            )?;
            Ok(())
        }
        "status" => {
            let mut opts = super::options(remaining.into_iter(), STATUS_STOP_OPTIONS, &["--json"])?;
            let json_output = opts.remove("--json").is_some();
            let home_dir = resolve_home_dir(opts.remove("--home-dir"))?;
            let config_path = resolve_config_path(explicit_config.as_deref(), &home_dir)?;
            let data_dir = resolve_data_dir(opts.remove("--data-dir"), &home_dir)?;
            let status = query_status(&config_path, &data_dir)?;
            if json_output {
                println!("{}", serde_json::to_string(&status)?);
            } else if status.running {
                println!(
                    "running pid={} active_sessions={} connected_clients={}",
                    status.pid.unwrap_or(0),
                    status.active_sessions,
                    status.connected_clients
                );
            } else {
                println!("stopped");
            }
            Ok(())
        }
        "stop" => {
            let mut opts = super::options(remaining.into_iter(), STATUS_STOP_OPTIONS, &["--json"])?;
            let json_output = opts.remove("--json").is_some();
            let home_dir = resolve_home_dir(opts.remove("--home-dir"))?;
            let config_path = resolve_config_path(explicit_config.as_deref(), &home_dir)?;
            let data_dir = resolve_data_dir(opts.remove("--data-dir"), &home_dir)?;
            let stopped = stop_daemon(&config_path, &data_dir, STOP_TIMEOUT)?;
            if json_output {
                println!(
                    "{}",
                    serde_json::json!({
                        "status": "stopped",
                        "was_running": stopped,
                    })
                );
            } else {
                println!("stopped");
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn resolve_home_dir(explicit: Option<String>) -> Result<PathBuf, Box<dyn Error>> {
    let raw = match explicit {
        Some(value) => PathBuf::from(value),
        None => env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("HOME is required to resolve daemon paths")?,
    };
    Ok(std::path::absolute(raw)?)
}

fn resolve_config_path(
    explicit: Option<&Path>,
    home_dir: &Path,
) -> Result<PathBuf, Box<dyn Error>> {
    let path = resolve_default_config_path(
        explicit,
        env::var_os("ANULUS_CONFIG").as_deref(),
        env::var_os("XDG_CONFIG_HOME").as_deref(),
        home_dir,
    );
    Ok(std::path::absolute(path)?)
}

fn resolve_data_dir(explicit: Option<String>, home_dir: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let env_data = env::var_os("ANULUS_DATA_DIR");
    let xdg_data = env::var_os("XDG_DATA_HOME");
    let path = match explicit {
        Some(value) => PathBuf::from(value),
        None => resolve_default_data_dir(env_data.as_deref(), xdg_data.as_deref(), home_dir),
    };
    Ok(std::path::absolute(path)?)
}

fn resolve_skills_root(exe: &Path, option: Option<String>) -> io::Result<PathBuf> {
    if let Some(path) = option
        .map(PathBuf::from)
        .or_else(|| env::var_os("ANULUS_SKILLS").map(Into::into))
    {
        return std::path::absolute(path);
    }
    let bin = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing executable directory"))?;
    let candidates = [
        bin.join("../Resources/workflow/skills"),
        bin.join("../share/anulus/skills"),
        PathBuf::from("workflow/skills"),
    ];
    candidates
        .into_iter()
        .find(|path| path.join("level2-core/SKILL.md").is_file())
        .ok_or_else(|| io::Error::other("workflow skills were not found, specify --skills-root"))
        .and_then(|path| path.canonicalize())
}
