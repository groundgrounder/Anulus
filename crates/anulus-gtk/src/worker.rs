use anulus_core::{
    AnulusHost, Config, HostOverview, StatsFilter, StatsReport,
    agent::{ReplayedEntry, SessionControls},
    orchestrator::{HostOptions, RuntimeOutputFilter},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, TryRecvError},
    },
    thread,
    time::Duration,
};

type Job = Box<dyn FnOnce(&mut Backend) + Send>;
pub type Outcome<T> = Result<T, String>;

#[derive(Clone)]
pub struct Worker {
    jobs: mpsc::Sender<Job>,
}

pub struct Backend {
    pub host: Option<Arc<AnulusHost>>,
    pub config_path: PathBuf,
}

pub struct Choices {
    pub profiles: Vec<String>,
    pub engines: Vec<String>,
}

impl Backend {
    pub fn start(&mut self, config_path: PathBuf, home: &Path) -> Outcome<Choices> {
        self.config_path = config_path;
        let config = Config::load(&self.config_path, home)
            .map_err(|error| sanitize_credentials_in_error(error.to_string()))?;
        let config_secrets = collect_config_secrets(&config);
        let choices = Choices {
            profiles: config.profiles.keys().cloned().collect(),
            engines: config.engines.keys().cloned().collect(),
        };
        let local_path = |var, default: &str| -> Outcome<PathBuf> {
            if let Some(explicit) = std::env::var_os(var) {
                return std::path::absolute(explicit).map_err(problem);
            }
            let current = std::env::current_exe().map_err(problem)?;
            let sibling = current.with_file_name(default);
            if default == "anulus"
                && !sibling.is_file()
                && let Some(found) = glib::find_program_in_path(default)
            {
                return Ok(found);
            }
            if default == "anulus" {
                Ok(sibling)
            } else {
                std::path::absolute(default).map_err(problem)
            }
        };
        let hostname = glib::host_name();
        let host_id: String = hostname
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || "._-".contains(ch) {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        let options = HostOptions::new(
            host_id,
            local_path("ANULUS_CLI", "anulus")?,
            local_path("ANULUS_SKILLS", "workflow/skills")?,
        );
        let data_dir = if std::env::var_os("ANULUS_GTK_ISOLATED_TEST").as_deref()
            == Some("1".as_ref())
        {
            std::env::var_os("ANULUS_DATA_DIR")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("XDG_DATA_HOME").map(|path| PathBuf::from(path).join("anulus"))
                })
        } else if cfg!(test) {
            None
        } else {
            Some(
                std::env::var_os("ANULUS_DATA_DIR")
                    .map(PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("XDG_DATA_HOME")
                            .map(|path| PathBuf::from(path).join("anulus"))
                    })
                    .unwrap_or_else(|| home.join(".local/share/anulus")),
            )
        };
        let options = if let Some(dir) = data_dir {
            options.with_data_dir(dir)
        } else {
            options
        };
        let host = Arc::new(AnulusHost::new(config, options).map_err(|error| {
            sanitize_credentials_in_error(redact_literal_secrets(
                error.to_string(),
                &config_secrets,
            ))
        })?);
        self.host = Some(host);
        Ok(choices)
    }

    pub fn clear_host(&mut self) {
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

    pub fn overview_status(&self) -> Outcome<HostOverview> {
        let host = self.host()?;
        let mut overview = host
            .overview_status()
            .map_err(|error| self.error(error))?;
        let filter = host.runtime_output_filter();
        scrub_overview(&mut overview, &filter);
        Ok(overview)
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

    pub fn session_replayed_entries(&self, session_id: &str) -> Vec<ReplayedEntry> {
        let Some(host) = self.host.as_ref() else {
            return Vec::new();
        };
        let mut entries = host.session_replayed_entries(session_id);
        let filter = host.runtime_output_filter();
        scrub_replayed_entries(&mut entries, &filter);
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
}

pub fn problem(error: impl std::fmt::Display) -> String {
    sanitize_credentials_in_error(error.to_string())
}

fn scrub_opt(value: &mut Option<String>, filter: &RuntimeOutputFilter) {
    if let Some(text) = value.as_mut() {
        *text = filter.text(std::mem::take(text));
    }
}

pub fn scrub_controls(controls: &mut SessionControls, filter: &RuntimeOutputFilter) {
    for model in &mut controls.models {
        model.name = filter.text(std::mem::take(&mut model.name));
        scrub_opt(&mut model.description, filter);
        for thought in &mut model.thought_levels {
            thought.name = filter.text(std::mem::take(&mut thought.name));
            scrub_opt(&mut thought.description, filter);
        }
    }
    for thought in &mut controls.thought_levels {
        thought.name = filter.text(std::mem::take(&mut thought.name));
        scrub_opt(&mut thought.description, filter);
    }
}

pub fn scrub_overview(overview: &mut HostOverview, filter: &RuntimeOutputFilter) {
    for session in &mut overview.sessions {
        scrub_opt(&mut session.label, filter);
        scrub_opt(&mut session.title, filter);
        scrub_opt(&mut session.brief_version, filter);
        scrub_opt(&mut session.model, filter);
        scrub_opt(&mut session.requested_model, filter);
        scrub_opt(&mut session.protocol.engine_session_id, filter);
        for turn in &mut session.protocol.queued_user_turns {
            turn.text = filter.text(std::mem::take(&mut turn.text));
        }
        scrub_controls(&mut session.protocol.controls, filter);
    }
    for task in &mut overview.tasks {
        task.title = filter.text(std::mem::take(&mut task.title));
        scrub_opt(&mut task.project, filter);
        scrub_opt(&mut task.plan_path, filter);
    }
    let diagnostics = std::mem::take(&mut overview.diagnostics);
    overview.diagnostics = diagnostics
        .into_iter()
        .map(|(key, value)| (filter.text(key), filter.text(value)))
        .collect::<BTreeMap<_, _>>();
    for receipt in &mut overview.undelivered_receipts {
        receipt.receipt_id = filter.text(std::mem::take(&mut receipt.receipt_id));
        receipt.workspace = filter.text(std::mem::take(&mut receipt.workspace));
        receipt.caller_session_id = filter.text(std::mem::take(&mut receipt.caller_session_id));
        receipt.job_id = filter.text(std::mem::take(&mut receipt.job_id));
        scrub_opt(&mut receipt.batch_id, filter);
        receipt.task_id = filter.text(std::mem::take(&mut receipt.task_id));
        receipt.brief_version = receipt
            .brief_version
            .and_then(|version| filter.text(version.to_string()).parse().ok());
        receipt.status = filter.text(std::mem::take(&mut receipt.status));
        receipt.engine = filter.text(std::mem::take(&mut receipt.engine));
        scrub_opt(&mut receipt.model, filter);
        if let Some(path) = receipt.report_path.take() {
            receipt.report_path = Some(PathBuf::from(
                filter.text(path.to_string_lossy().into_owned()),
            ));
        }
        scrub_opt(&mut receipt.artifact_version, filter);
        let cwd = std::mem::take(&mut receipt.execution_cwd);
        receipt.execution_cwd = PathBuf::from(filter.text(cwd.to_string_lossy().into_owned()));
        receipt.summary = filter.text(std::mem::take(&mut receipt.summary));
        receipt.envelope = filter.text(std::mem::take(&mut receipt.envelope));
    }
}

pub fn scrub_stats_report(report: &mut StatsReport, filter: &RuntimeOutputFilter) {
    for family in &mut report.by_model_family {
        family.name = filter.text(std::mem::take(&mut family.name));
        for model in &mut family.models {
            scrub_opt(&mut model.name, filter);
        }
    }
    for model in &mut report.by_model {
        scrub_opt(&mut model.name, filter);
    }
    for group in report
        .by_engine
        .iter_mut()
        .chain(&mut report.by_profile)
        .chain(&mut report.by_workspace)
    {
        scrub_opt(&mut group.name, filter);
    }
    for record in &mut report.l3_attributed_quality {
        record.model_family = filter.text(std::mem::take(&mut record.model_family));
        scrub_opt(&mut record.model, filter);
    }
    for run in &mut report.runs {
        run.brief_version = run
            .brief_version
            .and_then(|version| filter.text(version.into()).parse().ok());
        for field in [
            &mut run.workspace,
            &mut run.host,
            &mut run.task_id,
            &mut run.event_id,
        ] {
            *field = filter.text(std::mem::take(field));
        }
        for field in [
            &mut run.job_id,
            &mut run.engine,
            &mut run.model,
            &mut run.model_family,
            &mut run.profile,
            &mut run.summary,
        ] {
            scrub_opt(field, filter);
        }
    }
}

pub fn scrub_replayed_entries(entries: &mut [ReplayedEntry], filter: &RuntimeOutputFilter) {
    for entry in entries {
        entry.id = filter.text(std::mem::take(&mut entry.id));
        scrub_opt(&mut entry.text, filter);
        scrub_opt(&mut entry.tool_kind, filter);
        scrub_opt(&mut entry.title, filter);
        scrub_opt(&mut entry.status, filter);
        for item in &mut entry.content {
            *item = filter.text(std::mem::take(item));
        }
        if let Some(subagent) = entry.subagent.as_mut() {
            subagent.action = filter.text(std::mem::take(&mut subagent.action));
            scrub_opt(&mut subagent.role, filter);
            scrub_opt(&mut subagent.agent_type, filter);
            scrub_opt(&mut subagent.agent_id, filter);
            scrub_opt(&mut subagent.prompt, filter);
            scrub_opt(&mut subagent.agent_status, filter);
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
    if let Some(quote) = rest.chars().next().filter(|ch| matches!(ch, '"' | '\'')) {
        let mut escaped = false;
        for (idx, ch) in rest[quote.len_utf8()..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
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

fn redact_anulus_env_assignments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = input[cursor..].find("ANULUS_") {
        let start = cursor + rel;
        let after_prefix = start + "ANULUS_".len();
        let name_len = input[after_prefix..]
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        let eq_pos = after_prefix + name_len;
        if name_len > 0 && input[eq_pos..].starts_with('=') {
            let val_start = eq_pos + 1;
            let val_len = value_end(&input[val_start..]);
            if val_len > 0 {
                out.push_str(&input[cursor..val_start]);
                out.push_str("[redacted]");
                cursor = val_start + val_len;
                continue;
            }
        }
        out.push_str(&input[cursor..after_prefix]);
        cursor = after_prefix;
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
        "password",
        "passwd",
        "secret",
        "private_key",
        "private-key",
        "cookie",
        "credential",
    ];
    EXACT_OR_SUFFIX.iter().any(|pat| {
        lower == *pat
            || lower.ends_with(&format!("_{pat}"))
            || lower.ends_with(&format!("-{pat}"))
    }) || lower.ends_with("_token")
        || lower.ends_with("_secret")
        || lower.ends_with("_key")
        || lower.ends_with("_pass")
        || lower.ends_with("_password")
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
                while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t') {
                    sep += 1;
                }
                if sep < bytes.len() && matches!(bytes[sep], b'=' | b':') {
                    sep += 1;
                    while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t') {
                        sep += 1;
                    }
                    let val_len = value_end(&input[sep..]);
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

impl Worker {
    pub fn new() -> Self {
        let (jobs_tx, jobs_rx) = mpsc::channel::<Job>();
        thread::Builder::new()
            .name("anulus-desktop".into())
            .spawn(move || {
                let mut state = Backend {
                    host: None,
                    config_path: PathBuf::new(),
                };
                for request in jobs_rx {
                    request(&mut state);
                }
            })
            .expect("start desktop worker");
        Self { jobs: jobs_tx }
    }

    pub fn post(&self, job: impl FnOnce(&mut Backend) + Send + 'static) {
        let _ = self.jobs.send(Box::new(job));
    }

    pub fn call<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Backend) -> T + Send + 'static,
        done: impl FnOnce(T) + 'static,
    ) {
        let (send, receive) = mpsc::sync_channel(1);
        self.post(move |state| {
            let _ = send.send(job(state));
        });
        let mut done = Some(done);
        glib::timeout_add_local(Duration::from_millis(12), move || {
            match receive.try_recv() {
                Ok(result) => {
                    done.take().expect("callback called once")(result);
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
            }
        });
    }
}
