use anulus_core::{
    AnulusHost, HostSessionEvent, ProtocolPermissionMode, Role, StackCandidate,
    agent::{
        AgentEvent, ApprovalDecision, ApprovalId, ItemId, SessionState, TerminationSignalGuard,
        UserInputAnswer, UserInputField, UserInputFieldKind, UserInputId, UserInputRequest,
        UserInputResponse,
    },
    orchestrator::{HostError, HostOptions, RuntimeOutputFilter, SessionRequest, TurnOrigin},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env,
    error::Error,
    ffi::OsString,
    io::{self, BufRead, IsTerminal, Write},
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

const OPTIONS: &[&str] = &[
    "--workspace",
    "--engine",
    "--profile",
    "--model",
    "--thought",
    "--permission",
    "--resume",
    "--title",
    "--skills-root",
];
const COMMANDS: &str = "/help  /status  /cancel  /skip  /dismiss <receipt_id>  /quit  /exit";

pub(super) fn execute(mut args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let path = args.next().ok_or("run needs a configuration path")?;
    if path == "--help" {
        println!(
            "Usage: anulus run <config.toml> --workspace <id>\nOptions: {}\n{COMMANDS}",
            OPTIONS.join(", ")
        );
        return Ok(());
    }
    let mut opts = super::options(args, OPTIONS, &[])?;
    let workspace = opts.remove("--workspace").ok_or("required: --workspace")?;
    let config = super::load(Path::new(&path))?;
    let role = if config.level1.id == workspace {
        Role::L1
    } else if config.level2.iter().any(|area| area.id == workspace) {
        Role::L2Interactive
    } else {
        return Err("run requires a configured governance workspace".into());
    };
    let mut request = SessionRequest::new(
        role,
        &workspace,
        opts.remove("--profile").unwrap_or_else(|| "general".into()),
    );
    request.label = opts.remove("--title");
    request.permission_mode = match opts.remove("--permission").as_deref() {
        None => None,
        Some("interactive") => Some(ProtocolPermissionMode::Interactive),
        Some("auto_approve") => Some(ProtocolPermissionMode::AutoApprove),
        Some(_) => return Err("invalid permission mode".into()),
    };
    let model = opts.remove("--model");
    let thought = opts.remove("--thought");
    let engine = opts.remove("--engine");
    let resume = opts.remove("--resume");
    let route = if thought.is_some() && engine.is_none() && resume.is_none() {
        Some(anulus_core::routing::select_l3_candidate(
            &config,
            &request.profile,
            None,
            model.as_deref(),
        )?)
    } else {
        None
    };
    let program = env::current_exe()?;
    let skills = skills_root(&program, opts.remove("--skills-root"))?;
    let signals = TerminationSignalGuard::install()?;
    let host = AnulusHost::new(
        config,
        HostOptions::new(super::local_host(), program, skills).with_data_dir(data_dir()?),
    )?;
    let filter = host.runtime_output_filter();
    let result = (|| {
        if signals.triggered() {
            return Ok(());
        }
        let saved = if let Some(id) = &resume {
            Some(
                host.list_session_history(Some(&workspace))?
                    .into_iter()
                    .find(|entry| &entry.session_id == id)
                    .ok_or("no saved session with that ID in this workspace")?,
            )
        } else {
            None
        };
        if let Some(engine) = engine.or_else(|| saved.as_ref().map(|entry| entry.engine.clone())) {
            request.stack_override.push(StackCandidate {
                engine,
                model,
                model_family: None,
                thought_level: thought,
            });
        } else if let Some(route) = route {
            request.stack_override.push(StackCandidate {
                engine: route.engine,
                model: route.model,
                model_family: Some(route.model_family),
                thought_level: thought,
            });
        } else {
            request.model_override = model;
        }
        if signals.triggered() {
            return Ok(());
        }
        let session = if let Some(id) = &resume {
            host.resume_history_session(id, request)?
        } else {
            host.open_session(request)?
        };
        let stop = || signals.triggered();
        Terminal::new(&host, filter.clone(), workspace, session, &stop).run()
    })();
    host.request_session_shutdown();
    drop(host);
    drop(signals);
    result.map_err(|error: Box<dyn Error>| safe(&filter, error.to_string(), false).into())
}

fn skills_root(exe: &Path, option: Option<String>) -> io::Result<PathBuf> {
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

fn data_dir() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("ANULUS_DATA_DIR").filter(|path| !path.is_empty()) {
        return std::path::absolute(path);
    }
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("HOME is required"))?;
    if cfg!(target_os = "macos") {
        Ok(home.join("Library/Application Support/Anulus Terminal"))
    } else {
        let root = env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"));
        Ok(root.join("anulus-terminal"))
    }
}

#[derive(Clone, Eq, PartialEq)]
enum Approval {
    Engine(String, ApprovalId),
    Dispatch(String),
}

struct PendingInput {
    session: String,
    request: UserInputRequest,
    index: usize,
    answers: Vec<UserInputAnswer>,
    prompted: bool,
}

struct TerminalEcho {
    child: Child,
    control: Option<ChildStdin>,
}

impl TerminalEcho {
    fn disable() -> io::Result<Option<Self>> {
        if !io::stdin().is_terminal() {
            return Ok(None);
        }
        // The helper restores echo when the control pipe closes, including on interruption.
        let terminal = io::stdin().as_fd().try_clone_to_owned()?;
        let mut child = Command::new("sh")
            .args([
                "-c",
                r#"
settings=$(stty -g <&2) || exit 1
trap 'stty "$settings" <&2' EXIT
trap 'exit 0' HUP INT TERM
stty -echo <&2 || exit 1
printf 'ready\n'
IFS= read -r control
"#,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(terminal))
            .spawn()?;
        let output = child.stdout.take().expect("terminal helper stdout");
        let control = child.stdin.take();
        let guard = Self { child, control };
        let mut line = String::new();
        io::BufReader::new(output).read_line(&mut line)?;
        if line != "ready\n" {
            return Err(io::Error::other("Cannot hide terminal input"));
        }
        Ok(Some(guard))
    }
}

impl Drop for TerminalEcho {
    fn drop(&mut self) {
        self.control.take();
        let _ = self.child.wait();
    }
}

struct EchoGuard {
    _terminal: Option<TerminalEcho>,
}

impl EchoGuard {
    fn disable() -> io::Result<Option<Self>> {
        Ok(TerminalEcho::disable()?.map(|terminal| Self {
            _terminal: Some(terminal),
        }))
    }

    #[cfg(test)]
    fn mock() -> Self {
        Self { _terminal: None }
    }
}

struct Terminal<'a> {
    host: &'a AnulusHost,
    filter: Arc<RuntimeOutputFilter>,
    workspace: String,
    session: String,
    should_stop: &'a dyn Fn() -> bool,
    streams: BTreeMap<String, mpsc::Receiver<HostSessionEvent>>,
    seen: BTreeSet<String>,
    approvals: VecDeque<(Approval, String)>,
    user_inputs: VecDeque<PendingInput>,
    echo: Option<EchoGuard>,
    cancelling_secret: Option<(String, UserInputId)>,
    discard_answer: bool,
    tool_states: BTreeMap<(String, ItemId), String>,
    prompted: Option<Approval>,
}

impl<'a> Terminal<'a> {
    fn new(
        host: &'a AnulusHost,
        filter: Arc<RuntimeOutputFilter>,
        workspace: String,
        session: String,
        should_stop: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            host,
            filter,
            workspace,
            session,
            should_stop,
            streams: BTreeMap::new(),
            seen: BTreeSet::new(),
            approvals: VecDeque::new(),
            user_inputs: VecDeque::new(),
            echo: None,
            cancelling_secret: None,
            discard_answer: false,
            tool_states: BTreeMap::new(),
            prompted: None,
        }
    }

    fn run(&mut self) -> Result<(), Box<dyn Error>> {
        let (send, input) = mpsc::sync_channel(16);
        thread::Builder::new()
            .name("anulus-terminal-input".into())
            .spawn(move || {
                for line in io::stdin().lock().lines() {
                    if send.send(line).is_err() {
                        break;
                    }
                }
            })?;
        self.line(&format!(
            "Session {} in {}. /help shows commands.",
            self.session, self.workspace
        ))?;
        let mut stdin_closed = false;
        let mut interrupted = false;
        loop {
            if (self.should_stop)() {
                interrupted = true;
                break;
            }
            self.poll()?;
            let Some(protocol) = self.host.session_protocol(&self.session) else {
                break;
            };
            if protocol.state == SessionState::Exited {
                break;
            }
            if stdin_closed {
                if !self.host.has_running_work() {
                    self.poll()?;
                    break;
                }
                thread::sleep(Duration::from_millis(30));
                continue;
            }
            match input.recv_timeout(Duration::from_millis(30)) {
                Ok(Ok(line)) => {
                    if self.input(line)? {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Ok(Err(error)) => return Err(error.into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    stdin_closed = true;
                    if !self.host.has_running_work() {
                        self.poll()?;
                        break;
                    }
                }
            }
        }
        let _ = self.restore_echo();
        if interrupted {
            let _ = self.line("Session closed.");
        } else {
            self.line("Session closed.")?;
        }
        Ok(())
    }

    fn poll(&mut self) -> Result<(), Box<dyn Error>> {
        let (sessions, pending) = self.host.interactive_activity();
        for id in sessions {
            if self.seen.insert(id.clone())
                && let Some((history, stream)) = self.host.subscribe_session_events(&id)
            {
                self.streams.insert(id.clone(), stream);
                for event in history {
                    self.event(&id, event)?;
                }
                if let Ok(requests) = self.host.pending_user_inputs(&id) {
                    for request in requests {
                        self.queue_user_input(&id, request);
                    }
                }
            }
        }
        let mut events = Vec::new();
        self.streams.retain(|id, stream| {
            for _ in 0..256 {
                match stream.try_recv() {
                    Ok(event) => events.push((id.clone(), event)),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return false,
                }
            }
            true
        });
        for (id, event) in events {
            self.event(&id, event)?;
        }
        for request in &pending {
            let approval = Approval::Dispatch(request.job_id.clone());
            if !self
                .approvals
                .iter()
                .any(|(existing, _)| *existing == approval)
            {
                self.approvals.push_back((
                    approval,
                    format!(
                        "Dispatch {} {} to {}?",
                        request.role, request.task_id, request.target
                    ),
                ));
            }
        }
        self.approvals.retain(|(approval, _)| match approval {
            Approval::Dispatch(id) => pending.iter().any(|request| request.job_id == *id),
            Approval::Engine(_, _) => true,
        });
        if self.discard_answer {
            return Ok(());
        }
        if self.user_inputs.front().is_some() {
            self.prompt_user_input()?;
        } else if let Some((approval, prompt)) = self.approvals.front()
            && self.prompted.as_ref() != Some(approval)
        {
            self.line(&format!("[approval] {prompt} [y/N]"))?;
            self.prompted = Some(approval.clone());
        }
        Ok(())
    }

    fn input(&mut self, line: String) -> Result<bool, Box<dyn Error>> {
        if std::mem::take(&mut self.discard_answer) {
            self.restore_echo()?;
            return Ok(false);
        }
        let command = line.trim();
        match command {
            "/quit" | "/exit" => return Ok(true),
            "/help" => self.line(COMMANDS)?,
            "/status" => self.status()?,
            "/cancel" => {
                let pending_secret = self
                    .current_secret_input()
                    .map(|(session, id)| (session.to_owned(), id));
                if pending_secret.is_none() {
                    self.restore_echo()?;
                }
                let session = self
                    .user_inputs
                    .front()
                    .map_or(&self.session, |pending| &pending.session)
                    .clone();
                match self.host.cancel_turn(&session) {
                    Ok(()) => {
                        if let Some(secret) = pending_secret {
                            self.cancelling_secret = Some(secret);
                        }
                    }
                    Err(error) => self.line(&format!("[error] {error}"))?,
                }
            }
            _ if command.starts_with("/dismiss ") => {
                let id = command["/dismiss ".len()..].trim();
                let overview = self.host.overview_status()?;
                if overview
                    .undelivered_receipts
                    .iter()
                    .any(|receipt| receipt.workspace == self.workspace && receipt.receipt_id == id)
                {
                    self.report(self.host.dismiss_undelivered_receipt(id))?;
                } else {
                    self.line("Receipt is unavailable in this workspace.")?;
                }
            }
            "/skip" if self.user_inputs.front().is_some() => {
                self.cancelling_secret = None;
                self.restore_echo()?;
                self.submit_user_input(UserInputResponse::Decline)?;
            }
            _ if self.user_inputs.front().is_some() => self.answer_user_input(line)?,
            _ if !self.approvals.is_empty() => {
                let allow = match command.to_ascii_lowercase().as_str() {
                    "y" | "yes" => true,
                    "" | "n" | "no" => false,
                    _ => {
                        self.line("Answer the pending approval with y or n.")?;
                        return Ok(false);
                    }
                };
                let (approval, _) = self.approvals.pop_front().expect("pending approval");
                self.prompted = None;
                match approval {
                    Approval::Engine(session, id) => self.report(self.host.decide_approval(
                        &session,
                        id,
                        if allow {
                            ApprovalDecision::AllowOnce
                        } else {
                            ApprovalDecision::Deny
                        },
                    ))?,
                    Approval::Dispatch(id) => match self.host.confirm_dispatch(&id, allow) {
                        Ok(result) => self.line(&result.to_string())?,
                        Err(error) => self.line(&error.to_string())?,
                    },
                }
            }
            _ if !command.is_empty() => self.report(self.host.submit_turn(&self.session, line))?,
            _ => {}
        }
        Ok(false)
    }

    fn queue_user_input(&mut self, session: &str, request: UserInputRequest) {
        if !self
            .user_inputs
            .iter()
            .any(|pending| pending.session == session && pending.request.id == request.id)
        {
            self.user_inputs.push_back(PendingInput {
                session: session.into(),
                request,
                index: 0,
                answers: Vec::new(),
                prompted: false,
            });
            self.prompted = None;
        }
    }

    fn prompt_user_input(&mut self) -> io::Result<()> {
        let pending = self.user_inputs.front_mut().unwrap();
        if pending.prompted {
            return Ok(());
        }
        let field = &pending.request.fields[pending.index];
        if field.is_secret {
            self.echo = EchoGuard::disable()?;
        }
        pending.prompted = true;
        let mut lines = Vec::new();
        if pending.index == 0 {
            let title = pending
                .request
                .title
                .as_deref()
                .unwrap_or("The agent has a question");
            lines.push(format!("[input] {title}"));
        }
        if let Some(header) = &field.header {
            lines.push(header.clone());
        }
        lines.push(field.label.clone());
        lines.extend(field.description.iter().cloned());
        for (index, option) in field.options.iter().enumerate() {
            let mut label = format!("  {}. {}", index + 1, option.label);
            if let Some(description) = &option.description {
                label.push_str(&format!(" ({description})"));
            }
            lines.push(label);
        }
        let hint = match field.kind {
            UserInputFieldKind::SingleSelect if field.allow_other => {
                "Enter an option number or your own answer"
            }
            UserInputFieldKind::SingleSelect => "Enter an option number",
            UserInputFieldKind::MultiSelect => "Enter option numbers separated by commas",
            UserInputFieldKind::Boolean => "Enter yes or no",
            UserInputFieldKind::Integer => "Enter a whole number",
            UserInputFieldKind::Number => "Enter a number",
            UserInputFieldKind::Text => "Enter your answer",
        };
        lines.push(hint.into());
        if field.kind == UserInputFieldKind::MultiSelect {
            lines.extend(field.min_items.map(|min| format!("Choose at least {min}.")));
            lines.extend(field.max_items.map(|max| format!("Choose at most {max}.")));
        }
        if let Some(default) = field
            .default_bool
            .map(|value| value.to_string())
            .or_else(|| {
                (!field.default_values.is_empty()).then(|| {
                    field
                        .default_values
                        .iter()
                        .map(|value| {
                            field
                                .options
                                .iter()
                                .find(|option| option.value == *value)
                                .map_or(value.as_str(), |option| option.label.as_str())
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
            })
        {
            lines.push(format!("Press Enter for the default ({default})."));
        } else if !field.required {
            lines.push("Press Enter to leave this field blank.".into());
        }
        lines.push("Type /skip to decline the request.".into());
        if field.kind == UserInputFieldKind::Text || field.allow_other {
            lines.push("Use // to enter a literal leading slash.".into());
        }
        for line in lines {
            self.line(&line)?;
        }
        Ok(())
    }

    fn current_secret_input(&self) -> Option<(&str, UserInputId)> {
        self.user_inputs.front().and_then(|pending| {
            (pending.prompted && pending.request.fields[pending.index].is_secret)
                .then_some((pending.session.as_str(), pending.request.id))
        })
    }

    fn restore_echo(&mut self) -> io::Result<()> {
        if let Some(echo) = self.echo.take() {
            drop(echo);
            self.line("")?;
        }
        Ok(())
    }

    fn answer_user_input(&mut self, mut line: String) -> io::Result<()> {
        self.cancelling_secret = None;
        self.restore_echo()?;
        let pending = self.user_inputs.front_mut().unwrap();
        pending.prompted = false;
        let field = &pending.request.fields[pending.index];
        if line.starts_with("//") {
            line.remove(0);
        }
        match field_answer(field, line) {
            Ok(answer) => pending.answers.extend(answer),
            Err(message) => return self.line(message),
        }
        pending.index += 1;
        if pending.index == pending.request.fields.len() {
            let answers = std::mem::take(&mut pending.answers);
            self.submit_user_input(UserInputResponse::Submit(answers))?;
        }
        Ok(())
    }

    fn submit_user_input(&mut self, response: UserInputResponse) -> io::Result<()> {
        let pending = self.user_inputs.front_mut().unwrap();
        match self
            .host
            .respond_user_input(&pending.session, pending.request.id, response)
        {
            Ok(()) => {
                self.user_inputs.pop_front();
            }
            Err(error) => {
                pending.index = 0;
                pending.answers.clear();
                pending.prompted = false;
                return self.line(&format!("[error] {error}"));
            }
        }
        Ok(())
    }

    fn status(&self) -> io::Result<()> {
        let overview = match self.host.overview_status() {
            Ok(overview) => overview,
            Err(error) => return self.line(&error.to_string()),
        };
        let jobs: Vec<_> = overview.sessions.into_iter().filter_map(|session| {
            if session.protocol.state == SessionState::Exited { return None; }
            Some(json!({"session_id":session.session_id,"job_id":session.job_id?,
                "task_id":session.task_id,"role":session.role,"state":session.protocol.state}))
        }).chain(overview.pending_dispatches.into_iter().map(|request| json!({
            "job_id":request.job_id,"task_id":request.task_id,"role":request.role,"state":"awaiting_approval"
        }))).collect();
        let locks: Vec<_> = overview.locks.into_iter().map(|lock| {
            json!({"job_id":lock.job_id,"path":lock.path,"role":lock.role,"access_mode":lock.access_mode})
        }).collect();
        let receipts: Vec<_> = overview
            .undelivered_receipts
            .into_iter()
            .filter(|receipt| receipt.workspace == self.workspace)
            .collect();
        self.line(
            &json!({
                "active_jobs":jobs,
                "locks":locks,
                "undelivered_receipts":receipts,
                "pending_user_inputs":self.user_inputs.len(),
            })
            .to_string(),
        )
    }

    fn event(&mut self, id: &str, event: HostSessionEvent) -> Result<(), Box<dyn Error>> {
        match event {
            HostSessionEvent::TurnSubmitted {
                text,
                origin: TurnOrigin::Receipt,
                ..
            } => self.line(&text)?,
            HostSessionEvent::Agent(event) => match event {
                AgentEvent::TextDelta { text, .. } => {
                    let mut out = io::stdout().lock();
                    out.write_all(safe(&self.filter, text, true).as_bytes())?;
                    out.flush()?;
                }
                AgentEvent::Ready { .. } if id == self.session => self.line("[ready]")?,
                AgentEvent::ToolUpdated(tool) => {
                    let status = tool.status.as_deref().unwrap_or("running");
                    let key = (id.to_owned(), tool.item);
                    if self.tool_states.get(&key).is_none_or(|last| last != status) {
                        self.tool_states.insert(key, status.into());
                        let name = tool
                            .title
                            .as_deref()
                            .or(tool.kind.as_deref())
                            .unwrap_or("tool");
                        let label = tool.subagent.as_ref().map_or_else(
                            || "[tool]".into(),
                            |agent| format!("[subagent {}]", agent.action),
                        );
                        self.line(&format!(
                            "{label} {status} {}",
                            name.chars().take(160).collect::<String>()
                        ))?;
                    }
                }
                AgentEvent::PlanUpdated { entries, .. } => {
                    for entry in entries.iter().take(8) {
                        self.line(&format!(
                            "[plan] {:?} {}",
                            entry.status,
                            entry.content.chars().take(160).collect::<String>()
                        ))?;
                    }
                }
                AgentEvent::ApprovalRequested(request) => {
                    self.approvals.push_back((
                        Approval::Engine(id.into(), request.id),
                        request
                            .title
                            .unwrap_or_else(|| "Allow the tool request?".into()),
                    ));
                }
                AgentEvent::ApprovalResolved {
                    id: approval_id, ..
                } => {
                    let approval = Approval::Engine(id.into(), approval_id);
                    self.approvals.retain(|(existing, _)| *existing != approval);
                }
                AgentEvent::UserInputRequested(request) => self.queue_user_input(id, request),
                AgentEvent::UserInputResolved { id: input, .. } => {
                    let was_cancelling = self
                        .cancelling_secret
                        .as_ref()
                        .is_some_and(|(session, pending_id)| session == id && *pending_id == input);
                    if was_cancelling {
                        self.cancelling_secret = None;
                    }
                    let resolved_active_secret = self.echo.is_some()
                        && self
                            .current_secret_input()
                            .is_some_and(|(session, pending_id)| {
                                session == id && pending_id == input
                            });
                    self.user_inputs
                        .retain(|pending| pending.session != id || pending.request.id != input);
                    if resolved_active_secret {
                        if was_cancelling {
                            self.restore_echo()?;
                        } else {
                            self.discard_answer = true;
                            self.line("This question closed. Press Enter to continue.")?;
                        }
                    }
                }
                AgentEvent::Error(error) => {
                    let message = error.to_string();
                    let lower = message.to_ascii_lowercase();
                    if error.protocol_code == Some(429)
                        || [
                            "rate limit",
                            "quota exhausted",
                            "quota reached",
                            "usage limit",
                            "resource_exhausted",
                        ]
                        .iter()
                        .any(|term| lower.contains(term))
                    {
                        return Err(format!("Engine limit reached. {message}").into());
                    }
                    self.line(&format!("[error] {message}"))?;
                }
                AgentEvent::TurnFinished { status, .. } => {
                    self.tool_states.retain(|(session, _), _| session != id);
                    if self
                        .cancelling_secret
                        .as_ref()
                        .is_some_and(|(session, _)| session == id)
                    {
                        self.cancelling_secret = None;
                        if !self.discard_answer && self.current_secret_input().is_none() {
                            self.restore_echo()?;
                        }
                    }
                    self.line(&format!("\n[turn {status:?}]"))?;
                }
                AgentEvent::Exited(outcome)
                    if id == self.session && !outcome.requested && outcome.code != Some(0) =>
                {
                    return Err(format!(
                        "Engine exited (code {:?}, signal {:?})",
                        outcome.code, outcome.signal
                    )
                    .into());
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn report(&self, result: Result<(), HostError>) -> io::Result<()> {
        match result {
            Ok(()) => Ok(()),
            Err(error) => self.line(&format!("[error] {error}")),
        }
    }

    fn line(&self, text: &str) -> io::Result<()> {
        let mut out = io::stdout().lock();
        writeln!(out, "{}", safe(&self.filter, text.into(), true))?;
        out.flush()
    }
}

fn field_answer(
    field: &UserInputField,
    line: String,
) -> Result<Option<UserInputAnswer>, &'static str> {
    use UserInputFieldKind::*;
    let option = |text: &str| {
        let index = text.trim().parse::<usize>().ok()?.checked_sub(1)?;
        Some(field.options.get(index)?.value.clone())
    };
    let mut answer = UserInputAnswer {
        field_id: field.id.clone(),
        values: Vec::new(),
        bool_value: None,
    };
    if line.is_empty() && (!field.default_values.is_empty() || field.default_bool.is_some()) {
        answer.values.clone_from(&field.default_values);
        answer.bool_value = field.default_bool;
    } else if line.is_empty() && !field.required {
        return Ok(None);
    } else {
        match field.kind {
            SingleSelect => {
                let value = option(&line).or_else(|| field.allow_other.then_some(line));
                answer
                    .values
                    .push(value.ok_or("Choose one of the numbered options.")?);
            }
            MultiSelect => {
                if !line.trim().is_empty() {
                    answer.values = line
                        .split(',')
                        .map(option)
                        .collect::<Option<_>>()
                        .ok_or("Enter the listed option numbers, separated by commas.")?;
                }
                let count = answer.values.len();
                if count < field.min_items.unwrap_or(0)
                    || count > field.max_items.unwrap_or(field.options.len())
                    || answer.values.iter().collect::<BTreeSet<_>>().len() != count
                {
                    return Err("Choose the required number of distinct options.");
                }
            }
            Boolean => {
                answer.bool_value = Some(match line.trim().to_ascii_lowercase().as_str() {
                    "y" | "yes" | "true" => true,
                    "n" | "no" | "false" => false,
                    _ => return Err("Enter yes or no."),
                });
            }
            Integer if line.trim().parse::<i64>().is_err() => return Err("Enter a whole number."),
            Number if !line.trim().parse::<f64>().is_ok_and(f64::is_finite) => {
                return Err("Enter a finite number.");
            }
            Text | Integer | Number => answer.values.push(line),
        }
    }
    Ok(Some(answer))
}

fn safe(filter: &RuntimeOutputFilter, text: String, multiline: bool) -> String {
    filter
        .text(text)
        .chars()
        .filter(|ch| !ch.is_control() || (multiline && matches!(ch, '\n' | '\t')))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anulus_core::{Config, agent::TurnId};
    use std::fs;

    fn test_host(dir: &Path) -> AnulusHost {
        let root = dir.join("root");
        let area = dir.join("area");
        let work = dir.join("work");
        let skills = dir.join("skills");
        for path in [
            root.join("runs"),
            area.join("runs"),
            area.join("prompts"),
            area.join("reports"),
            area.join("handoffs"),
            work.clone(),
            skills.join("level2-core"),
        ] {
            fs::create_dir_all(&path).unwrap();
        }
        fs::write(skills.join("level2-core/SKILL.md"), "# skill\n").unwrap();
        let config_path = dir.join("config.toml");
        fs::write(
            &config_path,
            r#"
evidence_root = "evidence"

[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[[level3]]
id = "area/work"
path = "work"
level2 = "area"

[engines.acp]
program = "true"
protocol = "acp"

[profiles]
general = [{engine = "acp"}]
build = [{engine = "acp"}]
verify_strict = [{engine = "acp"}]
verify_standard = [{engine = "acp"}]
"#,
        )
        .unwrap();
        let config = Config::load(&config_path, dir).unwrap();
        AnulusHost::new(
            config,
            HostOptions::new("test-host", env::current_exe().unwrap(), skills)
                .with_data_dir(dir.join("data")),
        )
        .unwrap()
    }

    fn secret_request(id: u64) -> UserInputRequest {
        UserInputRequest {
            id: UserInputId(id),
            turn: TurnId(1),
            item: None,
            title: Some("Credentials".into()),
            fields: vec![UserInputField {
                id: "secret".into(),
                header: None,
                label: "Enter passphrase".into(),
                description: None,
                kind: UserInputFieldKind::Text,
                required: true,
                allow_other: false,
                is_secret: true,
                options: Vec::new(),
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            }],
        }
    }

    #[test]
    fn cancel_preserves_hidden_echo_until_secret_user_input_resolves() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path());
        let filter = host.runtime_output_filter();
        let never_stop = || false;
        let mut terminal =
            Terminal::new(&host, filter, "area".into(), "sess-1".into(), &never_stop);

        // Prompted secret input has terminal echo hidden.
        terminal.queue_user_input("sess-1", secret_request(7));
        terminal.user_inputs.front_mut().unwrap().prompted = true;
        terminal.echo = Some(EchoGuard::mock());

        // /cancel when cancel_turn fails must NOT prematurely restore echo.
        assert!(!terminal.input("/cancel".into()).unwrap());
        assert!(terminal.echo.is_some());
        assert!(terminal.cancelling_secret.is_none());

        // Even after /cancel succeeds and awaits UserInputResolved, echo stays hidden.
        terminal.cancelling_secret = Some(("sess-1".into(), UserInputId(7)));
        assert!(terminal.echo.is_some());

        // Once UserInputResolved arrives for that cancelled secret prompt, echo is restored.
        terminal
            .event(
                "sess-1",
                HostSessionEvent::Agent(AgentEvent::UserInputResolved {
                    id: UserInputId(7),
                    disposition: anulus_core::agent::UserInputDisposition::Cancelled,
                }),
            )
            .unwrap();
        assert!(terminal.echo.is_none());
        assert!(!terminal.discard_answer);
        assert!(terminal.user_inputs.is_empty());

        // Unsolicited UserInputResolved (not from /cancel) keeps echo hidden until Enter.
        terminal.queue_user_input("sess-1", secret_request(8));
        terminal.user_inputs.front_mut().unwrap().prompted = true;
        terminal.echo = Some(EchoGuard::mock());
        terminal
            .event(
                "sess-1",
                HostSessionEvent::Agent(AgentEvent::UserInputResolved {
                    id: UserInputId(8),
                    disposition: anulus_core::agent::UserInputDisposition::Cancelled,
                }),
            )
            .unwrap();
        assert!(terminal.echo.is_some());
        assert!(terminal.discard_answer);
        assert!(!terminal.input("partial-secret".into()).unwrap());
        assert!(terminal.echo.is_none());
        assert!(!terminal.discard_answer);
    }
}
