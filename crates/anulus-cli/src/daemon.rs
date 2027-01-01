use anulus_core::{
    Config,
    agent::TerminationSignalGuard,
    config::{resolve_default_config_path, resolve_default_data_dir},
    daemon::{
        BridgeOptions, DaemonServeOptions, bridge_stdio, list_paired_clients, pair_client,
        query_status, revoke_paired_client, serve_daemon, stop_daemon,
    },
    orchestrator::HostOptions,
};
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

const USAGE: &str = "Usage:\n  anulus daemon serve [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--host-id <id>] [--skills-root <dir>] [--path-env <path>] [--idle-timeout-ms <ms>]\n  anulus daemon status [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--json]\n  anulus daemon stop [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--json]\n  anulus daemon bridge [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--host-id <id>] [--skills-root <dir>] [--path-env <path>]\n  anulus daemon pair [config.toml] --label <name> [--data-dir <dir>] [--home-dir <dir>] [--host-id <id>] [--json]\n  anulus daemon clients list [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--json]\n  anulus daemon clients revoke <client_id> [config.toml] [--data-dir <dir>] [--home-dir <dir>] [--json]";

const SERVE_OPTIONS: &[&str] = &[
    "--data-dir",
    "--home-dir",
    "--host-id",
    "--skills-root",
    "--path-env",
    "--idle-timeout-ms",
];
const BRIDGE_OPTIONS: &[&str] = &[
    "--data-dir",
    "--home-dir",
    "--host-id",
    "--skills-root",
    "--path-env",
];
const PAIR_OPTIONS: &[&str] = &["--label", "--data-dir", "--home-dir", "--host-id"];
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

    match subcommand {
        "serve" => {
            let (explicit_config, mut opts) =
                match super::options_with_config(args, SERVE_OPTIONS, &[])? {
                    super::ParsedOptions::Help => {
                        println!("{USAGE}");
                        return Ok(());
                    }
                    super::ParsedOptions::Values {
                        config_path,
                        options,
                    } => (config_path, options),
                };
            let home_dir = resolve_home_dir(opts.remove("--home-dir"))?;
            let config_path = resolve_config_path(explicit_config.as_deref(), &home_dir)?;
            let data_dir = resolve_data_dir(opts.remove("--data-dir"), &home_dir)?;
            let host_id = opts.remove("--host-id").unwrap_or_else(super::local_host);
            let exe = env::current_exe()?;
            let skills_root =
                super::resolve_skills_root_strict(&exe, opts.remove("--skills-root"))?;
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
            let (explicit_config, mut opts) =
                match super::options_with_config(args, STATUS_STOP_OPTIONS, &["--json"])? {
                    super::ParsedOptions::Help => {
                        println!("{USAGE}");
                        return Ok(());
                    }
                    super::ParsedOptions::Values {
                        config_path,
                        options,
                    } => (config_path, options),
                };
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
            let (explicit_config, mut opts) =
                match super::options_with_config(args, STATUS_STOP_OPTIONS, &["--json"])? {
                    super::ParsedOptions::Help => {
                        println!("{USAGE}");
                        return Ok(());
                    }
                    super::ParsedOptions::Values {
                        config_path,
                        options,
                    } => (config_path, options),
                };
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
        "bridge" => {
            let (explicit_config, mut opts) =
                match super::options_with_config(args, BRIDGE_OPTIONS, &[])? {
                    super::ParsedOptions::Help => {
                        println!("{USAGE}");
                        return Ok(());
                    }
                    super::ParsedOptions::Values {
                        config_path,
                        options,
                    } => (config_path, options),
                };
            let home_dir = resolve_home_dir(opts.remove("--home-dir"))?;
            let config_path = resolve_config_path(explicit_config.as_deref(), &home_dir)?;
            let data_dir = resolve_data_dir(opts.remove("--data-dir"), &home_dir)?;
            let host_id = opts.remove("--host-id").unwrap_or_else(super::local_host);
            let exe = env::current_exe()?;
            let skills_root =
                super::resolve_skills_root_strict(&exe, opts.remove("--skills-root"))?;
            let path_env = opts.remove("--path-env").map(OsString::from);
            bridge_stdio(
                BridgeOptions {
                    config_path,
                    home_dir,
                    data_dir,
                    host_id,
                    mcp_program: exe,
                    skills_root,
                    path_env,
                },
                io::stdin(),
                io::stdout(),
            )?;
            Ok(())
        }
        "pair" => {
            let (explicit_config, mut opts) =
                match super::options_with_config(args, PAIR_OPTIONS, &["--json"])? {
                    super::ParsedOptions::Help => {
                        println!("{USAGE}");
                        return Ok(());
                    }
                    super::ParsedOptions::Values {
                        config_path,
                        options,
                    } => (config_path, options),
                };
            let json_output = opts.remove("--json").is_some();
            let label = opts.remove("--label").ok_or("pair requires --label")?;
            let home_dir = resolve_home_dir(opts.remove("--home-dir"))?;
            let config_path = resolve_config_path(explicit_config.as_deref(), &home_dir)?;
            let data_dir = resolve_data_dir(opts.remove("--data-dir"), &home_dir)?;
            let explicit_host_id = opts.remove("--host-id");
            let config = Config::load(&config_path, &home_dir)?;
            let fallback_host = super::local_host();
            let host_id = explicit_host_id
                .as_deref()
                .unwrap_or_else(|| config.effective_host_id(&fallback_host));
            let bundle = pair_client(&config_path, &config, &data_dir, host_id, &label)?;
            if json_output {
                println!("{}", serde_json::to_string(&bundle)?);
            } else {
                println!("host_id={}", bundle.host_id);
                println!("listen={}", bundle.listen);
                println!("cert_sha256={}", bundle.cert_sha256);
                println!("client_id={}", bundle.client_id);
                println!("label={}", bundle.label);
                println!("token={}", bundle.token);
            }
            Ok(())
        }
        "clients" => {
            let Some(action) = args.next() else {
                return Err(USAGE.into());
            };
            match action.to_str() {
                Some("list") => {
                    let (explicit_config, mut opts) =
                        match super::options_with_config(args, STATUS_STOP_OPTIONS, &["--json"])? {
                            super::ParsedOptions::Help => {
                                println!("{USAGE}");
                                return Ok(());
                            }
                            super::ParsedOptions::Values {
                                config_path,
                                options,
                            } => (config_path, options),
                        };
                    let json_output = opts.remove("--json").is_some();
                    let home_dir = resolve_home_dir(opts.remove("--home-dir"))?;
                    let _config_path = resolve_config_path(explicit_config.as_deref(), &home_dir)?;
                    let data_dir = resolve_data_dir(opts.remove("--data-dir"), &home_dir)?;
                    let clients = list_paired_clients(&data_dir)?;
                    if json_output {
                        println!("{}", serde_json::to_string(&clients)?);
                    } else if clients.is_empty() {
                        println!("no paired clients");
                    } else {
                        for client in clients {
                            let state = if client.revoked { "revoked" } else { "active" };
                            println!(
                                "{} {} {} {}",
                                client.client_id, state, client.created_at, client.label
                            );
                        }
                    }
                    Ok(())
                }
                Some("revoke") => {
                    let Some(parsed) =
                        parse_positionals_and_options(args, STATUS_STOP_OPTIONS, &["--json"])?
                    else {
                        println!("{USAGE}");
                        return Ok(());
                    };
                    let positionals = parsed.positionals;
                    let mut opts = parsed.options;
                    let Some(client_id) = positionals.first() else {
                        return Err("clients revoke requires a client_id".into());
                    };
                    if positionals.len() > 2 {
                        return Err("unexpected extra positional argument".into());
                    }
                    let explicit_config = positionals.get(1).map(Path::new);
                    let json_output = opts.remove("--json").is_some();
                    let home_dir = resolve_home_dir(opts.remove("--home-dir"))?;
                    let _config_path = resolve_config_path(explicit_config, &home_dir)?;
                    let data_dir = resolve_data_dir(opts.remove("--data-dir"), &home_dir)?;
                    let revoked = revoke_paired_client(&data_dir, client_id)?;
                    if !revoked {
                        return Err(format!("paired client not found: {client_id}").into());
                    }
                    if json_output {
                        println!(
                            "{}",
                            serde_json::json!({
                                "client_id": client_id,
                                "revoked": true,
                            })
                        );
                    } else {
                        println!("revoked {client_id}");
                    }
                    Ok(())
                }
                Some("-h" | "--help") => {
                    println!("{USAGE}");
                    Ok(())
                }
                _ => Err(USAGE.into()),
            }
        }
        _ => Err(USAGE.into()),
    }
}

struct ParsedCommandArgs {
    positionals: Vec<String>,
    options: BTreeMap<String, String>,
}

fn parse_positionals_and_options(
    mut args: impl Iterator<Item = OsString>,
    valued: &[&str],
    switches: &[&str],
) -> Result<Option<ParsedCommandArgs>, Box<dyn Error>> {
    let mut positionals = Vec::new();
    let mut options = BTreeMap::new();
    let mut positional_only = false;
    while let Some(arg) = args.next() {
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && (arg == "-h" || arg == "--help") {
            return Ok(None);
        }
        if !positional_only
            && let Some(flag) = arg.to_str()
            && flag.starts_with('-')
            && flag != "-"
        {
            let value = if valued.contains(&flag) {
                args.next()
                    .and_then(|next| next.into_string().ok())
                    .filter(|value| !value.is_empty() && !value.starts_with("--"))
                    .ok_or_else(|| format!("missing value for {flag}"))?
            } else if switches.contains(&flag) {
                String::new()
            } else {
                return Err(format!("unknown option: {flag}").into());
            };
            if options.insert(flag.into(), value).is_some() {
                return Err(format!("duplicate option {flag}").into());
            }
            continue;
        }
        let text = arg
            .into_string()
            .map_err(|_| "expected UTF-8 positional argument")?;
        positionals.push(text);
    }
    Ok(Some(ParsedCommandArgs {
        positionals,
        options,
    }))
}

fn resolve_home_dir(explicit: Option<String>) -> Result<PathBuf, Box<dyn Error>> {
    let raw = match explicit {
        Some(value) => PathBuf::from(value),
        None => env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("HOME is required to resolve daemon paths")?,
    };
    Ok(anulus_core::normalize_lexical_absolute(&raw)?)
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
    Ok(anulus_core::normalize_lexical_absolute(&path)?)
}

fn resolve_data_dir(explicit: Option<String>, home_dir: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let env_data = env::var_os("ANULUS_DATA_DIR");
    let xdg_data = env::var_os("XDG_DATA_HOME");
    let path = match explicit {
        Some(value) => PathBuf::from(value),
        None => resolve_default_data_dir(env_data.as_deref(), xdg_data.as_deref(), home_dir),
    };
    Ok(anulus_core::normalize_lexical_absolute(&path)?)
}
