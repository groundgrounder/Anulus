#![forbid(unsafe_code)]

mod daemon;
mod mcp;
mod record;
mod restricted;
mod run;
mod tui;

use anulus_core::{
    Config, StatsFilter,
    orchestrator::read_configured_ledgers,
    stats::{aggregate, export_csv, export_json, export_markdown},
};
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "Usage:\n  anulus mcp\n  anulus check-config <config.toml>\n  anulus stats <config.toml> [--format json|csv|markdown] [--workspace <id>] [--host <name>]\n  anulus record <config.toml> --workspace <id> --task <task_id> --event <kind> [options]\n  anulus run <config.toml> --workspace <id> [options]\n  anulus daemon <serve|status|stop|bridge|pair|clients> [config.toml] [options]\n  anulus tui [config.toml] [options]";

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
        Some("record") => record::execute(args)?,
        Some("run") => run::execute(args)?,
        Some("daemon") => daemon::execute(args)?,
        Some("tui") => tui::execute(args)?,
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
                engines: Some(&config.engines),
                ..StatsFilter::default()
            };
            let report = aggregate(&events, filter)?;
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

fn options(
    mut args: impl Iterator<Item = OsString>,
    valued: &[&str],
    switches: &[&str],
) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let mut options = BTreeMap::new();
    while let Some(flag) = args.next() {
        let flag = flag.to_str().ok_or("expected a UTF-8 option")?;
        let value = if valued.contains(&flag) {
            args.next()
                .and_then(|arg| arg.into_string().ok())
                .filter(|value| !value.is_empty() && !value.starts_with("--"))
                .ok_or_else(|| format!("missing value for {flag}"))?
        } else if switches.contains(&flag) {
            String::new()
        } else {
            return Err("unknown option".into());
        };
        if options.insert(flag.into(), value).is_some() {
            return Err(format!("duplicate option {flag}").into());
        }
    }
    Ok(options)
}

enum ParsedOptions {
    Help,
    Values {
        config_path: Option<PathBuf>,
        options: BTreeMap<String, String>,
    },
}

fn options_with_config(
    mut args: impl Iterator<Item = OsString>,
    valued: &[&str],
    switches: &[&str],
) -> Result<ParsedOptions, Box<dyn Error>> {
    let mut config_path = None;
    let mut options = BTreeMap::new();
    let mut positional_only = false;
    while let Some(arg) = args.next() {
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && (arg == "-h" || arg == "--help") {
            return Ok(ParsedOptions::Help);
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
        if config_path.is_some() {
            return Err("unexpected extra positional argument".into());
        }
        config_path = Some(PathBuf::from(arg));
    }
    Ok(ParsedOptions::Values {
        config_path,
        options,
    })
}

fn resolve_skills_root(exe: &Path, explicit: Option<String>) -> io::Result<PathBuf> {
    resolve_skills_root_checked(exe, explicit, false)
}

fn resolve_skills_root_strict(exe: &Path, explicit: Option<String>) -> io::Result<PathBuf> {
    resolve_skills_root_checked(exe, explicit, true)
}

fn resolve_skills_root_checked(
    exe: &Path,
    explicit: Option<String>,
    require_manifest: bool,
) -> io::Result<PathBuf> {
    if let Some(path) = explicit
        .map(PathBuf::from)
        .or_else(|| env::var_os("ANULUS_SKILLS").map(PathBuf::from))
    {
        let resolved = anulus_core::normalize_lexical_absolute(&path)?;
        if require_manifest && !resolved.join("level2-core/SKILL.md").is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "workflow skills directory is invalid (missing level2-core/SKILL.md): {}",
                    resolved.display()
                ),
            ));
        }
        return Ok(resolved);
    }
    let mut bins = Vec::new();
    if let Some(dir) = exe
        .canonicalize()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
    {
        bins.push(dir);
    }
    if let Some(dir) = exe.parent().map(Path::to_path_buf)
        && !bins.contains(&dir)
    {
        bins.push(dir);
    }
    let mut candidates = Vec::new();
    for bin in &bins {
        candidates.push(bin.join("../Resources/workflow/skills"));
        candidates.push(bin.join("../share/anulus/skills"));
        for ancestor in bin.ancestors().take(4) {
            candidates.push(ancestor.join("workflow/skills"));
        }
    }
    candidates.push(PathBuf::from("workflow/skills"));
    candidates.push(PathBuf::from("../../workflow/skills"));
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env::var_os("HOME") {
            candidates.push(
                PathBuf::from(home)
                    .join("Applications/Anulus.app/Contents/Resources/workflow/skills"),
            );
        }
        candidates.push(PathBuf::from(
            "/Applications/Anulus.app/Contents/Resources/workflow/skills",
        ));
    }
    #[cfg(unix)]
    {
        candidates.push(PathBuf::from("/usr/local/share/anulus/skills"));
        candidates.push(PathBuf::from("/usr/share/anulus/skills"));
    }
    candidates
        .into_iter()
        .find(|path| path.join("level2-core/SKILL.md").is_file())
        .ok_or_else(|| {
            io::Error::other(
                "workflow skills were not found, set ANULUS_SKILLS or pass --skills-root",
            )
        })
        .and_then(|path| path.canonicalize())
}

fn local_host() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map_or_else(
            || "localhost".into(),
            |name| anulus_core::ledger::sanitize_host(&name),
        )
}

fn load(path: &Path) -> Result<Config, Box<dyn Error>> {
    let home =
        env::var_os("HOME").ok_or("HOME is required to resolve local configuration paths")?;
    let normalized_path = anulus_core::normalize_lexical_absolute(path)?;
    let normalized_home = anulus_core::normalize_lexical_absolute(Path::new(&home))?;
    Ok(Config::load(&normalized_path, &normalized_home)?)
}
