use anulus_core::{
    AnulusHost, HostSessionEvent, ProtocolPermissionMode, Role, StackCandidate,
    agent::{AgentEvent, ApprovalDecision, ApprovalId, ItemId, SessionState},
    orchestrator::{HostError, HostOptions, RuntimeOutputFilter, SessionRequest, TurnOrigin},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env,
    error::Error,
    ffi::OsString,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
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
const COMMANDS: &str = "/help  /status  /cancel  /dismiss <receipt_id>  /quit  /exit";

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
    let host = AnulusHost::new(
        config,
        HostOptions::new(super::local_host(), program, skills).with_data_dir(data_dir()?),
    )?;
    let filter = host.runtime_output_filter();
    let result = (|| {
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
        let session = if let Some(id) = &resume {
            host.resume_history_session(id, request)?
        } else {
            host.open_session(request)?
        };
        Terminal::new(&host, filter.clone(), workspace, session).run()
    })();
    host.request_session_shutdown();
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

struct Terminal<'a> {
    host: &'a AnulusHost,
    filter: Arc<RuntimeOutputFilter>,
    workspace: String,
    session: String,
    streams: BTreeMap<String, mpsc::Receiver<HostSessionEvent>>,
    seen: BTreeSet<String>,
    approvals: VecDeque<(Approval, String)>,
    tool_states: BTreeMap<(String, ItemId), String>,
    prompted: Option<Approval>,
}

impl<'a> Terminal<'a> {
    fn new(
        host: &'a AnulusHost,
        filter: Arc<RuntimeOutputFilter>,
        workspace: String,
        session: String,
    ) -> Self {
        Self {
            host,
            filter,
            workspace,
            session,
            streams: BTreeMap::new(),
            seen: BTreeSet::new(),
            approvals: VecDeque::new(),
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
        loop {
            self.poll()?;
            let Some(protocol) = self.host.session_protocol(&self.session) else {
                break;
            };
            if protocol.state == SessionState::Exited {
                break;
            }
            match input.recv_timeout(Duration::from_millis(30)) {
                Ok(Ok(line)) => {
                    if self.input(line)? {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Ok(Err(error)) => return Err(error.into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        self.line("Session closed.")?;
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
        if let Some((approval, prompt)) = self.approvals.front()
            && self.prompted.as_ref() != Some(approval)
        {
            self.line(&format!("[approval] {prompt} [y/N]"))?;
            self.prompted = Some(approval.clone());
        }
        Ok(())
    }

    fn input(&mut self, line: String) -> Result<bool, Box<dyn Error>> {
        let command = line.trim();
        match command {
            "/quit" | "/exit" => return Ok(true),
            "/help" => self.line(COMMANDS)?,
            "/status" => self.status()?,
            "/cancel" => self.report(self.host.cancel_turn(&self.session))?,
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
            &json!({"active_jobs":jobs,"locks":locks,"undelivered_receipts":receipts}).to_string(),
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

fn safe(filter: &RuntimeOutputFilter, text: String, multiline: bool) -> String {
    filter
        .text(text)
        .chars()
        .filter(|ch| !ch.is_control() || (multiline && matches!(ch, '\n' | '\t')))
        .collect()
}
