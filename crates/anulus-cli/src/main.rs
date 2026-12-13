#![forbid(unsafe_code)]

mod mcp;
mod restricted;

use anulus_core::{
    Config, StatsFilter,
    orchestrator::read_configured_ledgers,
    stats::{aggregate, export_csv, export_json, export_markdown},
};
use std::{
    env,
    error::Error,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "Usage:\n  anulus mcp\n  anulus check-config <config.toml>\n  anulus stats <config.toml> [--format json|csv|markdown] [--workspace <id>] [--host <name>]";

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("anulus: {error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let command = args.next();
    match command.as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("mcp") if args.next().is_none() => {
            mcp::serve(io::stdin().lock(), io::stdout().lock())?
        }
        Some("__exec-read-only") => restricted::exec(args)?,
        Some("check-config") => {
            let path = args
                .next()
                .ok_or("check-config needs a configuration path")?;
            if args.next().is_some() {
                return Err(USAGE.into());
            }
            load(Path::new(&path))?;
            println!("Configuration is valid.");
        }
        Some("stats") => {
            let path = args.next().ok_or("stats needs a configuration path")?;
            let mut format = None;
            let mut workspace = None;
            let mut host = None;
            while let Some(flag) = args.next() {
                let target = match flag.to_str() {
                    Some("--format") => &mut format,
                    Some("--workspace") => &mut workspace,
                    Some("--host") => &mut host,
                    _ => return Err("unknown stats option".into()),
                };
                if target.is_some() {
                    return Err("duplicate stats option".into());
                }
                *target = Some(
                    args.next()
                        .and_then(|arg| arg.into_string().ok())
                        .filter(|value| !value.is_empty() && !value.starts_with("--"))
                        .ok_or("missing stats option value")?,
                );
            }
            let config = load(Path::new(&path))?;
            let events = read_configured_ledgers(&config, workspace.as_deref())?;
            let filter = StatsFilter {
                workspace: workspace.as_deref(),
                host: host.as_deref(),
                ..StatsFilter::default()
            };
            let report = aggregate(&events, filter, config.trial_min_samples)?;
            let output = match format.as_deref().unwrap_or("json") {
                "json" => export_json(&report)?,
                "csv" => export_csv(&report)?,
                "markdown" => export_markdown(&report),
                _ => return Err("invalid stats format, expected json, csv or markdown".into()),
            };
            io::stdout().lock().write_all(output.as_bytes())?;
        }
        Some("-h" | "--help") => println!("{USAGE}"),
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn load(path: &Path) -> Result<Config, Box<dyn Error>> {
    let home =
        env::var_os("HOME").ok_or("HOME is required to resolve local configuration paths")?;
    Ok(Config::load(path, Path::new(&home))?)
}
