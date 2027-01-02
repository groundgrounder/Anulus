use anulus_core::{
    AnulusHost, Config, TuiGraphicsProtocol, TuiKeymapMode,
    config::{resolve_default_config_path, resolve_default_data_dir},
    orchestrator::HostOptions,
};
use anulus_tui::{TuiLaunchOptions, i18n::parse_language_arg};
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    ffi::OsString,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

const USAGE: &str = "Usage:\n  anulus tui [config.toml] [--lang <en|zh>] [--theme <name|ansi|path.toml>] [--keymap <default|vim>] [--proto <auto|kitty_unicode|ascii>] [--no-mouse] [--standalone] [--peer <id>] [--workspace <id>] [--session <id>] [--skills-root <dir>] [--dump-frame <COLS>x<ROWS>]";

const VALUED_OPTIONS: &[&str] = &[
    "--lang",
    "--theme",
    "--keymap",
    "--proto",
    "--peer",
    "--workspace",
    "--session",
    "--skills-root",
    "--dump-frame",
];
const SWITCH_OPTIONS: &[&str] = &["--no-mouse", "--standalone"];

pub(super) fn execute(args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let (explicit_config, mut opts) =
        match super::options_with_config(args, VALUED_OPTIONS, SWITCH_OPTIONS)? {
            super::ParsedOptions::Help => {
                println!("{USAGE}");
                return Ok(());
            }
            super::ParsedOptions::Values {
                config_path,
                options,
            } => (config_path, options),
        };
    let lang_override = opts
        .remove("--lang")
        .map(|raw| {
            parse_language_arg(&raw)
                .ok_or_else(|| format!("invalid --lang value '{raw}', expected en or zh"))
        })
        .transpose()?;
    let theme_override = opts.remove("--theme");
    let keymap_override = opts
        .remove("--keymap")
        .map(|raw| parse_keymap_arg(&raw))
        .transpose()?;
    let proto_override = opts
        .remove("--proto")
        .map(|raw| parse_proto_arg(&raw))
        .transpose()?;
    let no_mouse = opts.remove("--no-mouse").is_some();
    let standalone_flag = opts.remove("--standalone").is_some();
    let peer_id = opts.remove("--peer");
    if peer_id.is_some() && standalone_flag {
        return Err("--peer cannot be combined with --standalone".into());
    }
    let workspace_hint = opts.remove("--workspace");
    let session_hint = opts.remove("--session");
    let skills_root_option = opts.remove("--skills-root");
    let dump_frame = opts
        .remove("--dump-frame")
        .map(|raw| parse_dimensions(&raw))
        .transpose()?;

    if dump_frame.is_none() && (!io::stdin().is_terminal() || !io::stdout().is_terminal()) {
        return Err(
            "anulus tui requires an interactive terminal (pass --dump-frame COLSxROWS for offscreen output)"
                .into(),
        );
    }

    let home_dir = resolve_home_dir()?;
    let config_path = resolve_config_path(explicit_config.as_deref(), &home_dir)?;
    let data_dir = resolve_data_dir(&home_dir)?;
    let config = Config::load(&config_path, &home_dir)?;

    let env_standalone = env::var("ANULUS_STANDALONE_HOST")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
    let standalone = standalone_flag || env_standalone || !config.host.shared_daemon;

    let exe = env::current_exe()?;
    let skills_root = if peer_id.is_some() {
        super::resolve_skills_root(&exe, skills_root_option).unwrap_or_else(|_| home_dir.clone())
    } else {
        super::resolve_skills_root_strict(&exe, skills_root_option)?
    };
    let mut host_options = HostOptions::new(super::local_host(), exe, skills_root);
    host_options = host_options.with_data_dir(data_dir.clone());
    if let Some(path_env) = env::var_os("PATH") {
        host_options = host_options.with_path_env(path_env);
    }
    let inherited_proxy_env = collect_inherited_proxy_env();
    if !inherited_proxy_env.is_empty() {
        host_options = host_options.with_inherited_proxy_env(inherited_proxy_env);
    }

    let launch_options = TuiLaunchOptions {
        lang_override,
        config_language: config.tui.language,
        theme_override: theme_override.is_some(),
        theme_spec: theme_override.unwrap_or_else(|| config.tui.theme.clone()),
        config_dir: config_path.parent().map(Path::to_path_buf),
        config_path: Some(config_path.clone()),
        home_dir: Some(home_dir.clone()),
        proto_override: proto_override.is_some(),
        proto: proto_override.unwrap_or(config.tui.graphics_protocol),
        keymap_override,
        config_keymap: config.tui.keymap,
        mouse_override: no_mouse,
        mouse_enabled: if no_mouse { false } else { config.tui.mouse },
        workspace_hint,
        session_hint,
        peer_id: peer_id.clone(),
    };

    let host = if let Some(peer) = peer_id.as_deref() {
        Arc::new(AnulusHost::attach_peer(peer, &config, Some(&data_dir))?)
    } else if standalone {
        Arc::new(AnulusHost::new(config, host_options)?)
    } else if dump_frame.is_some() {
        Arc::new(AnulusHost::attach_existing_or_standalone(
            &config_path,
            &home_dir,
            config,
            host_options,
        )?)
    } else {
        Arc::new(AnulusHost::attach_or_spawn(
            &config_path,
            &home_dir,
            config,
            host_options,
        )?)
    };

    let result = if let Some((cols, rows)) = dump_frame {
        let frame = anulus_tui::dump_frame(host.clone(), &launch_options, cols, rows)?;
        let mut out = io::stdout().lock();
        out.write_all(frame.as_bytes())?;
        out.write_all(b"\n")?;
        out.flush()?;
        Ok(())
    } else {
        anulus_tui::run(host.clone(), &launch_options)
    };

    if !host.is_remote() {
        host.request_session_shutdown();
    }
    drop(host);
    result?;
    Ok(())
}

fn parse_keymap_arg(raw: &str) -> Result<TuiKeymapMode, Box<dyn Error>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "default" => Ok(TuiKeymapMode::Default),
        "vim" => Ok(TuiKeymapMode::Vim),
        _ => Err(format!("invalid --keymap value '{raw}', expected default or vim").into()),
    }
}

fn parse_proto_arg(raw: &str) -> Result<TuiGraphicsProtocol, Box<dyn Error>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(TuiGraphicsProtocol::Auto),
        "kitty_unicode" | "kitty-unicode" | "kitty" => Ok(TuiGraphicsProtocol::KittyUnicode),
        "ascii" => Ok(TuiGraphicsProtocol::Ascii),
        _ => Err(
            format!("invalid --proto value '{raw}', expected auto, kitty_unicode, or ascii").into(),
        ),
    }
}

fn parse_dimensions(raw: &str) -> Result<(u16, u16), Box<dyn Error>> {
    let normalized = raw.trim().to_ascii_lowercase();
    let Some((w, h)) = normalized.split_once('x') else {
        return Err(format!("invalid --dump-frame value '{raw}', expected COLSxROWS").into());
    };
    let cols = w
        .parse::<u16>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| format!("invalid column count in '{raw}'"))?;
    let rows = h
        .parse::<u16>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| format!("invalid row count in '{raw}'"))?;
    Ok((cols, rows))
}

fn collect_inherited_proxy_env() -> BTreeMap<OsString, OsString> {
    const KEYS: &[&str] = &[
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "FTP_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "ftp_proxy",
        "no_proxy",
    ];
    let mut out = BTreeMap::new();
    for key in KEYS {
        if let Some(value) = env::var_os(key)
            && !value.as_encoded_bytes().contains(&0)
        {
            out.insert(OsString::from(key), value);
        }
    }
    out
}

fn resolve_home_dir() -> Result<PathBuf, Box<dyn Error>> {
    let raw = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("HOME is required to resolve configuration paths")?;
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

fn resolve_data_dir(home_dir: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let env_data = env::var_os("ANULUS_DATA_DIR");
    let xdg_data = env::var_os("XDG_DATA_HOME");
    let path = resolve_default_data_dir(env_data.as_deref(), xdg_data.as_deref(), home_dir);
    Ok(anulus_core::normalize_lexical_absolute(&path)?)
}
