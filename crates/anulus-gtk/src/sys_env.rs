use gtk4::{
    gio,
    prelude::{SettingsExt, SettingsExtManual},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

const LOGIN_ENV_BEGIN: &str = "__ANULUS_LOGIN_ENV_BEGIN__";
const LOGIN_ENV_END: &str = "__ANULUS_LOGIN_ENV_END__";
const LOGIN_ENV_TIMEOUT: Duration = Duration::from_millis(2500);
const LOGIN_ENV_MAX_BYTES: u64 = 64 * 1024;
const ALLOWED_SHELL_BASENAMES: [&str; 6] = ["sh", "bash", "zsh", "fish", "ksh", "dash"];
const LOOPBACK_NO_PROXY: [&str; 3] = ["127.0.0.1", "localhost", "::1"];

pub const ALL_PROXY_KEYS: [&str; 10] = [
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DesktopProxyConfig {
    pub http: Option<String>,
    pub https: Option<String>,
    pub socks: Option<String>,
    pub ftp: Option<String>,
    pub ignore_hosts: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LoginEnvSnapshot {
    pub path: Option<String>,
    pub proxy_env: BTreeMap<String, String>,
}

static LOGIN_ENV_CACHE: OnceLock<LoginEnvSnapshot> = OnceLock::new();

pub fn clean_value(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw.contains('\0') || raw.contains('\n') || raw.contains('\r') {
        return None;
    }
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub fn format_host_port_proxy(scheme: &str, host: &str, port: i32) -> Option<String> {
    let host = clean_value(Some(host))?;
    if !(1..=65535).contains(&port) || host.chars().any(char::is_whitespace) {
        return None;
    }
    let inner = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&host);
    if inner.is_empty()
        || inner.contains('[')
        || inner.contains(']')
        || inner.contains('/')
        || inner.contains('@')
        || inner.contains('?')
        || inner.contains('#')
    {
        return None;
    }
    let formatted_host = if inner.contains(':') {
        format!("[{inner}]")
    } else {
        inner.to_owned()
    };
    Some(format!("{scheme}://{formatted_host}:{port}"))
}

pub fn desktop_proxy_from_gsettings_values(
    mode: &str,
    http: Option<(&str, i32)>,
    https: Option<(&str, i32)>,
    socks: Option<(&str, i32)>,
    ftp: Option<(&str, i32)>,
    ignore_hosts: &[String],
) -> Option<DesktopProxyConfig> {
    if !mode.trim().eq_ignore_ascii_case("manual") {
        return None;
    }
    let http = http.and_then(|(host, port)| format_host_port_proxy("http", host, port));
    let https = https.and_then(|(host, port)| format_host_port_proxy("http", host, port));
    let socks = socks.and_then(|(host, port)| format_host_port_proxy("socks5", host, port));
    let ftp = ftp.and_then(|(host, port)| format_host_port_proxy("http", host, port));
    let ignore_hosts = ignore_hosts
        .iter()
        .filter_map(|entry| clean_value(Some(entry.as_str())))
        .collect();
    Some(DesktopProxyConfig {
        http,
        https,
        socks,
        ftp,
        ignore_hosts,
    })
}

fn lookup_fixed_path_schema(
    source: &gio::SettingsSchemaSource,
    schema_id: &str,
) -> Option<gio::SettingsSchema> {
    let schema = source.lookup(schema_id, true)?;
    schema
        .path()
        .as_deref()
        .is_some_and(|p| !p.is_empty() && p.starts_with('/') && p.ends_with('/'))
        .then_some(schema)
}

fn read_gsettings_endpoint(
    source: &gio::SettingsSchemaSource,
    schema_id: &str,
    backend: Option<&gio::SettingsBackend>,
) -> Option<(String, i32)> {
    let schema = lookup_fixed_path_schema(source, schema_id)?;
    if !schema.has_key("host")
        || !schema.has_key("port")
        || schema.key("host").value_type().as_str() != "s"
        || schema.key("port").value_type().as_str() != "i"
    {
        return None;
    }
    let settings = gio::Settings::new_full(&schema, backend, None);
    Some((settings.string("host").to_string(), settings.int("port")))
}

fn read_gnome_gsettings_proxy_from_source_with_backend(
    source: &gio::SettingsSchemaSource,
    backend: Option<&gio::SettingsBackend>,
) -> Option<DesktopProxyConfig> {
    let root_schema = lookup_fixed_path_schema(source, "org.gnome.system.proxy")?;
    if !root_schema.has_key("mode") || root_schema.key("mode").value_type().as_str() != "s" {
        return None;
    }
    let root = gio::Settings::new_full(&root_schema, backend, None);
    let mode = root.string("mode").to_string();
    if !mode.trim().eq_ignore_ascii_case("manual") {
        return None;
    }
    let http = read_gsettings_endpoint(source, "org.gnome.system.proxy.http", backend);
    let https = read_gsettings_endpoint(source, "org.gnome.system.proxy.https", backend);
    let socks = read_gsettings_endpoint(source, "org.gnome.system.proxy.socks", backend);
    let ftp = read_gsettings_endpoint(source, "org.gnome.system.proxy.ftp", backend);
    let ignore_hosts = if root_schema.has_key("ignore-hosts")
        && root_schema.key("ignore-hosts").value_type().as_str() == "as"
    {
        root.strv("ignore-hosts")
            .iter()
            .map(|item| item.to_string())
            .collect()
    } else {
        Vec::new()
    };
    desktop_proxy_from_gsettings_values(
        &mode,
        http.as_ref().map(|(h, p)| (h.as_str(), *p)),
        https.as_ref().map(|(h, p)| (h.as_str(), *p)),
        socks.as_ref().map(|(h, p)| (h.as_str(), *p)),
        ftp.as_ref().map(|(h, p)| (h.as_str(), *p)),
        &ignore_hosts,
    )
}

pub fn read_gnome_gsettings_proxy_from_source(
    source: &gio::SettingsSchemaSource,
) -> Option<DesktopProxyConfig> {
    read_gnome_gsettings_proxy_from_source_with_backend(source, None)
}

#[cfg(test)]
pub fn read_gnome_gsettings_proxy_from_source_with_memory_backend(
    source: &gio::SettingsSchemaSource,
) -> Option<DesktopProxyConfig> {
    let backend = gio::memory_settings_backend_new();
    read_gnome_gsettings_proxy_from_source_with_backend(source, Some(&backend))
}

pub fn read_gnome_gsettings_proxy() -> Option<DesktopProxyConfig> {
    let source = gio::SettingsSchemaSource::default()?;
    read_gnome_gsettings_proxy_from_source(&source)
}

fn parse_kioslaverc_endpoint(raw: &str, default_scheme: &str) -> Option<String> {
    let cleaned = clean_value(Some(raw))?;
    let (scheme, remainder) = if let Some((raw_scheme, rest)) = cleaned.split_once("://") {
        let lower = raw_scheme.trim().to_ascii_lowercase();
        let normalized = match lower.as_str() {
            "http" => "http",
            "https" => {
                if default_scheme == "http" {
                    "http"
                } else {
                    "https"
                }
            }
            "socks" | "socks5" => "socks5",
            "socks5h" => "socks5h",
            "socks4" => "socks4",
            "socks4a" => "socks4a",
            _ => return None,
        };
        (normalized, rest.trim())
    } else {
        (default_scheme, cleaned.as_str())
    };
    let authority = remainder.trim_end_matches('/');
    if authority.is_empty() || authority.contains(['/', '?', '#']) {
        return None;
    }
    let (userinfo, host_port) = if let Some((creds, rest)) = authority.rsplit_once('@') {
        if creds.is_empty() || creds.chars().any(char::is_whitespace) {
            return None;
        }
        (Some(creds), rest.trim())
    } else {
        (None, authority)
    };
    let (host_raw, port_raw) = if host_port.chars().any(char::is_whitespace) {
        let mut parts = host_port.split_whitespace();
        let host = parts.next()?;
        let port = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        (host, port)
    } else if let Some(rest) = host_port.strip_prefix('[') {
        let (host, port) = rest.split_once("]:")?;
        (host, port)
    } else {
        let (host, port) = host_port.rsplit_once(':')?;
        if host.contains(':') {
            return None;
        }
        (host, port)
    };
    let port: i32 = port_raw.parse().ok()?;
    if !(1..=65535).contains(&port) {
        return None;
    }
    let inner_host = host_raw
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host_raw);
    if inner_host.is_empty()
        || inner_host.chars().any(char::is_whitespace)
        || inner_host.contains(['[', ']', '/', '@', '?', '#'])
    {
        return None;
    }
    let formatted_host = if inner_host.contains(':') {
        format!("[{inner_host}]")
    } else {
        inner_host.to_owned()
    };
    if let Some(creds) = userinfo {
        Some(format!("{scheme}://{creds}@{formatted_host}:{port}"))
    } else {
        Some(format!("{scheme}://{formatted_host}:{port}"))
    }
}

pub fn parse_kioslaverc_proxy(content: &str) -> Option<DesktopProxyConfig> {
    let mut in_section = false;
    let mut proxy_type: Option<i32> = None;
    let mut reversed_exception = false;
    let mut http = None;
    let mut https = None;
    let mut socks = None;
    let mut ftp = None;
    let mut no_proxy = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = line[1..line.len() - 1].trim();
            in_section = header == "Proxy Settings";
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let key = lhs.split('[').next().unwrap_or(lhs).trim();
        let value = rhs.trim();
        match key {
            "ProxyType" => proxy_type = value.parse::<i32>().ok(),
            "ReversedException" => {
                reversed_exception = value.eq_ignore_ascii_case("true") || value == "1";
            }
            "httpProxy" => http = parse_kioslaverc_endpoint(value, "http"),
            "httpsProxy" => https = parse_kioslaverc_endpoint(value, "http"),
            "socksProxy" => socks = parse_kioslaverc_endpoint(value, "socks5"),
            "ftpProxy" => ftp = parse_kioslaverc_endpoint(value, "http"),
            "NoProxyFor" => no_proxy = clean_value(Some(value)),
            _ => {}
        }
    }

    if proxy_type != Some(1) || reversed_exception {
        return None;
    }
    let ignore_hosts = no_proxy
        .into_iter()
        .flat_map(|list| {
            list.split(',')
                .filter_map(|part| clean_value(Some(part)))
                .collect::<Vec<_>>()
        })
        .collect();
    Some(DesktopProxyConfig {
        http,
        https,
        socks,
        ftp,
        ignore_hosts,
    })
}

pub fn resolve_kioslaverc_path(home: &Path, xdg_config_home: Option<&OsStr>) -> PathBuf {
    if let Some(raw) = xdg_config_home {
        if let Some(text) = raw.to_str() {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if trimmed == "~" {
                    return home.join("kioslaverc");
                }
                if let Some(rest) = trimmed.strip_prefix("~/") {
                    return home.join(rest.trim_start_matches('/')).join("kioslaverc");
                }
                return PathBuf::from(trimmed).join("kioslaverc");
            }
        } else if !raw.is_empty() {
            return PathBuf::from(raw).join("kioslaverc");
        }
    }
    home.join(".config").join("kioslaverc")
}

pub fn read_kde_kioslaverc_proxy(
    home: &Path,
    xdg_config_home: Option<&OsStr>,
) -> Option<DesktopProxyConfig> {
    let path = resolve_kioslaverc_path(home, xdg_config_home);
    let content = fs::read_to_string(path).ok()?;
    parse_kioslaverc_proxy(&content)
}

pub fn read_desktop_system_proxy(
    home: &Path,
    xdg_config_home: Option<&OsStr>,
) -> Option<DesktopProxyConfig> {
    read_gnome_gsettings_proxy().or_else(|| read_kde_kioslaverc_proxy(home, xdg_config_home))
}

pub fn resolve_login_shell(configured: Option<&str>) -> String {
    if let Some(cleaned) = clean_value(configured)
        && cleaned.starts_with('/')
        && Path::new(&cleaned)
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| ALLOWED_SHELL_BASENAMES.contains(&name))
    {
        return cleaned;
    }
    "/bin/sh".to_owned()
}

pub fn build_login_shell_command(shell: &str) -> String {
    let is_fish = Path::new(shell)
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name == "fish");
    let mut parts = Vec::with_capacity(ALL_PROXY_KEYS.len() + 3);
    parts.push(format!("printf '\\n{LOGIN_ENV_BEGIN}\\000'"));
    if is_fish {
        parts.push("set -l __anulus_path (string join : -- $PATH)".to_owned());
        parts.push("printf 'PATH=%s\\000' \"$__anulus_path\"".to_owned());
        for key in ALL_PROXY_KEYS {
            parts.push(format!("printf '{key}=%s\\000' \"${key}\""));
        }
    } else {
        parts.push("printf 'PATH=%s\\000' \"${PATH:-}\"".to_owned());
        for key in ALL_PROXY_KEYS {
            parts.push(format!("printf '{key}=%s\\000' \"${{{key}:-}}\""));
        }
    }
    parts.push(format!("printf '{LOGIN_ENV_END}\\n'"));
    parts.join("; ")
}

pub fn parse_login_env_output(text: &str) -> LoginEnvSnapshot {
    let mut snapshot = LoginEnvSnapshot::default();
    let Some(begin_idx) = text.rfind(LOGIN_ENV_BEGIN) else {
        return snapshot;
    };
    let after_begin = &text[begin_idx + LOGIN_ENV_BEGIN.len()..];
    let Some(end_idx) = after_begin.find(LOGIN_ENV_END) else {
        return snapshot;
    };
    let body = &after_begin[..end_idx];
    let fields: Vec<&str> = if body.contains('\0') {
        body.split('\0').collect()
    } else {
        body.lines().collect()
    };
    for field in fields {
        let Some((key, value)) = field.split_once('=') else {
            continue;
        };
        if key == "PATH" {
            if snapshot.path.is_none() {
                snapshot.path = clean_value(Some(value));
            }
        } else if ALL_PROXY_KEYS.contains(&key)
            && let Some(cleaned) = clean_value(Some(value))
        {
            snapshot.proxy_env.insert(key.to_owned(), cleaned);
        }
    }
    snapshot
}

pub fn probe_command_with_timeout(command: &mut Command, timeout: Duration) -> Option<String> {
    let mut out_file = tempfile::NamedTempFile::new().ok()?;
    let stdout_handle = out_file.reopen().ok()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_handle))
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let file = out_file.as_file_mut();
                let size = file.seek(SeekFrom::End(0)).ok()?;
                let start = size.saturating_sub(LOGIN_ENV_MAX_BYTES);
                file.seek(SeekFrom::Start(start)).ok()?;
                let mut buf = Vec::new();
                file.take(LOGIN_ENV_MAX_BYTES).read_to_end(&mut buf).ok()?;
                return Some(String::from_utf8_lossy(&buf).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

pub fn probe_login_shell_env(shell_override: Option<&str>, timeout: Duration) -> LoginEnvSnapshot {
    let shell = resolve_login_shell(shell_override);
    let script = build_login_shell_command(&shell);
    let mut command = Command::new(&shell);
    command.arg("-lc").arg(&script);
    probe_command_with_timeout(&mut command, timeout)
        .map(|output| parse_login_env_output(&output))
        .unwrap_or_default()
}

pub fn cached_login_env(isolated_test: bool) -> LoginEnvSnapshot {
    if isolated_test {
        return LoginEnvSnapshot::default();
    }
    LOGIN_ENV_CACHE
        .get_or_init(|| {
            let shell = std::env::var("SHELL").ok();
            probe_login_shell_env(shell.as_deref(), LOGIN_ENV_TIMEOUT)
        })
        .clone()
}

#[cfg(any(test, feature = "automation"))]
pub fn merge_path_env(
    process_path: Option<&OsStr>,
    login_path: Option<&str>,
) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_unique = |dir: PathBuf| {
        if dir.as_os_str().is_empty() {
            return;
        }
        if dir
            .to_str()
            .is_some_and(|s| s.trim().is_empty() || s.contains(['\0', '\n', '\r']))
        {
            return;
        }
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if let Some(raw) = process_path {
        for dir in std::env::split_paths(raw) {
            push_unique(dir);
        }
    }
    if let Some(raw) = clean_value(login_path) {
        for dir in std::env::split_paths(OsStr::new(&raw)) {
            push_unique(dir);
        }
    }
    if dirs.is_empty() {
        return None;
    }
    std::env::join_paths(&dirs).ok()
}

pub fn current_process_proxy_env() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for key in ALL_PROXY_KEYS {
        if let Ok(value) = std::env::var(key)
            && let Some(cleaned) = clean_value(Some(&value))
        {
            map.insert(key.to_owned(), cleaned);
        }
    }
    map
}

pub fn resolve_proxy_env(
    desktop: Option<&DesktopProxyConfig>,
    process: &BTreeMap<String, String>,
    login: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let desktop_socks = desktop
        .and_then(|d| d.socks.as_deref())
        .and_then(|v| clean_value(Some(v)));
    let desktop_http = desktop
        .and_then(|d| d.http.as_deref())
        .and_then(|v| clean_value(Some(v)))
        .or_else(|| desktop_socks.clone());
    let desktop_https = desktop
        .and_then(|d| d.https.as_deref())
        .and_then(|v| clean_value(Some(v)))
        .or_else(|| desktop_socks.clone());
    let desktop_ftp = desktop
        .and_then(|d| d.ftp.as_deref())
        .and_then(|v| clean_value(Some(v)));

    let mut result = BTreeMap::new();
    for (upper, system_val) in [
        ("HTTP_PROXY", desktop_http),
        ("HTTPS_PROXY", desktop_https),
        ("ALL_PROXY", desktop_socks),
        ("FTP_PROXY", desktop_ftp),
    ] {
        let lower = upper.to_ascii_lowercase();
        let chosen = system_val
            .or_else(|| clean_value(process.get(&lower).map(String::as_str)))
            .or_else(|| clean_value(process.get(upper).map(String::as_str)))
            .or_else(|| clean_value(login.get(&lower).map(String::as_str)))
            .or_else(|| clean_value(login.get(upper).map(String::as_str)));
        if let Some(value) = chosen {
            result.insert(upper.to_owned(), value.clone());
            result.insert(lower, value);
        }
    }

    let mut seen = BTreeSet::new();
    let mut bypass_entries = Vec::new();
    let mut push_bypass_list = |raw: &str| {
        let Some(clean_raw) = clean_value(Some(raw)) else {
            return;
        };
        for part in clean_raw.split(',') {
            if let Some(entry) = clean_value(Some(part))
                && seen.insert(entry.to_ascii_lowercase())
            {
                bypass_entries.push(entry);
            }
        }
    };
    if let Some(desktop) = desktop {
        for host in &desktop.ignore_hosts {
            push_bypass_list(host);
        }
    }
    for source in [process, login] {
        for key in ["NO_PROXY", "no_proxy"] {
            if let Some(raw) = source.get(key) {
                push_bypass_list(raw);
            }
        }
    }
    for loopback in LOOPBACK_NO_PROXY {
        push_bypass_list(loopback);
    }

    let bypass = bypass_entries.join(",");
    result.insert("NO_PROXY".to_owned(), bypass.clone());
    result.insert("no_proxy".to_owned(), bypass);
    result
}

pub fn resolve_live_inherited_proxy_env(
    home: &Path,
    xdg_config_home: Option<&OsStr>,
    login_proxy_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let desktop = read_desktop_system_proxy(home, xdg_config_home);
    let process = current_process_proxy_env();
    resolve_proxy_env(desktop.as_ref(), &process, login_proxy_env)
}
