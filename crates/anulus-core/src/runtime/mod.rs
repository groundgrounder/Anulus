//! Native PTY lifetime, terminal snapshots and the input scheduler.

pub mod approval_detector;
mod injection;
pub use injection::InjectionQueue;

use crate::{
    config::{
        ApprovalDecision, ApprovalMode, ApprovalPolicy, PtyInject, evaluate_approval_command,
    },
    engines::{EngineAdapter, EngineLaunchPlan, Observability},
};
use approval_detector::{ApprovalFrame, ApprovalTarget};
use injection::Pasted;
use nix::{
    errno::Errno,
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

type RuntimeError = Box<dyn std::error::Error + Send + Sync>;

const OUTPUT_GUARD: Duration = Duration::from_millis(100);
const OUTPUT_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PtyExit {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}

impl PtyExit {
    pub fn signal_number(&self) -> Option<i32> {
        let signal = self.signal.as_deref()?;
        let known = [
            "Hangup",
            "Interrupt",
            "Quit",
            "Illegal instruction",
            "Trace/breakpoint trap",
            "Aborted",
            "Bus error",
            "Floating point exception",
            "Killed",
            "User defined signal 1",
            "Segmentation fault",
            "User defined signal 2",
            "Broken pipe",
            "Alarm clock",
            "Terminated",
            "Stack fault",
            "Child exited",
            "Continued",
            "Stopped (signal)",
            "Stopped",
            "Stopped (tty input)",
            "Stopped (tty output)",
            "Urgent I/O condition",
            "CPU time limit exceeded",
            "File size limit exceeded",
            "Virtual timer expired",
            "Profiling timer expired",
            "Window changed",
            "I/O possible",
            "Power failure",
            "Bad system call",
        ];
        known
            .iter()
            .position(|name| *name == signal)
            .map(|index| index as i32 + 1)
            .or_else(|| {
                signal.rsplit_once(' ').and_then(|(prefix, number)| {
                    let number = number.parse::<i32>().ok()?;
                    match prefix {
                        "Signal" | "Unknown signal" => Some(number),
                        "Real-time signal" => Some(34 + number),
                        _ => None,
                    }
                })
            })
            .or_else(|| signal.parse::<Signal>().ok().map(|signal| signal as i32))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PtySnapshot {
    pub awaiting_approval: bool,
    pub approval: ApprovalFrame,
    pub pending_inbox_count: usize,
    pub needs_manual_submit: bool,
    pub editor_empty: bool,
    pub busy: bool,
    pub exit: Option<PtyExit>,
}

struct Capture {
    parser: vt100::Parser,
    last_output_at: Instant,
    subscribers: Vec<mpsc::SyncSender<Vec<u8>>>,
    continuous: Vec<mpsc::Sender<Vec<u8>>>,
    tail: VecDeque<u8>,
    done: bool,
}

pub struct PtySession {
    child: Box<dyn Child + Send + Sync>,
    group: Option<Pid>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    capture: Arc<Mutex<Capture>>,
    reader: Option<JoinHandle<()>>,
    pub injection: InjectionQueue,
    settings: PtyInject,
    adapter: EngineAdapter,
    workspace: PathBuf,
    launch: Option<EngineLaunchPlan>,
    exit: Option<PtyExit>,
    exit_detected: Option<Instant>,
    last_user_input_at: Option<Instant>,
    input_revision: u64,
    editor: Editor,
    busy_override: Option<bool>,
    input_focused: bool,
    last_approval: Option<ApprovalTarget>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Editor {
    Empty,
    Text,
    Unknown,
}

impl PtySession {
    pub fn spawn(
        plan: EngineLaunchPlan,
        size: PtySize,
        settings: PtyInject,
        log: Option<&Path>,
    ) -> Result<Self, RuntimeError> {
        let token = plan
            .environment_value("ANULUS_SESSION_TOKEN")
            .and_then(std::ffi::OsStr::to_str);
        let mut session = Self::spawn_command(
            plan.command.clone(),
            size,
            settings,
            plan.adapter,
            &plan.execution_cwd,
            log,
            token,
        )?;
        session.launch = Some(plan);
        Ok(session)
    }

    pub fn spawn_command(
        command: CommandBuilder,
        size: PtySize,
        settings: PtyInject,
        adapter: EngineAdapter,
        workspace: &Path,
        log: Option<&Path>,
        token: Option<&str>,
    ) -> Result<Self, RuntimeError> {
        if size.rows == 0 || size.cols == 0 || settings.submit_byte == b'\n' {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid PTY dimensions or LF submission",
            )
            .into());
        }
        let log = log
            .map(|path| {
                File::options()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(path)
            })
            .transpose()?;
        let pair = native_pty_system().openpty(size)?;
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let capture = Arc::new(Mutex::new(Capture {
            parser: vt100::Parser::new(size.rows, size.cols, 0),
            last_output_at: Instant::now(),
            subscribers: Vec::new(),
            continuous: Vec::new(),
            tail: VecDeque::new(),
            done: false,
        }));
        let shared = capture.clone();
        let mut child = pair.slave.spawn_command(command)?;
        let group = child
            .process_id()
            .and_then(|id| i32::try_from(id).ok())
            .map(Pid::from_raw);
        drop(pair.slave);
        let mut redactor = Redactor {
            token: token.unwrap_or_default().as_bytes().to_vec(),
            pending: Vec::new(),
        };
        let reader = thread::Builder::new()
            .name("anulus-pty-reader".into())
            .spawn(move || {
                let mut log = log;
                let mut buffer = [0; 8192];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => {
                            let bytes = redactor.push(&buffer[..count], false);
                            capture_bytes(&shared, &mut log, &bytes);
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                capture_bytes(&shared, &mut log, &redactor.push(&[], true));
                let mut capture = shared.lock().unwrap();
                capture.done = true;
                capture.subscribers.clear();
                capture.continuous.clear();
            })
            .inspect_err(|_| {
                let _ = kill_child(&mut child, group);
                let _ = child.wait();
            })?;
        Ok(Self {
            child,
            group,
            writer,
            master: pair.master,
            capture,
            reader: Some(reader),
            injection: InjectionQueue::default(),
            settings,
            adapter,
            workspace: workspace.to_owned(),
            launch: None,
            exit: None,
            exit_detected: None,
            last_user_input_at: None,
            input_revision: 0,
            editor: Editor::Empty,
            busy_override: None,
            input_focused: true,
            last_approval: None,
        })
    }

    pub fn resize(&mut self, size: PtySize) -> Result<(), RuntimeError> {
        if size.rows == 0 || size.cols == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "zero PTY size").into());
        }
        self.master.resize(size)?;
        self.capture
            .lock()
            .unwrap()
            .parser
            .screen_mut()
            .set_size(size.rows, size.cols);
        Ok(())
    }

    pub fn write_user(&mut self, input: &[u8]) -> io::Result<()> {
        self.write(input)?;
        self.last_user_input_at = Some(Instant::now());
        self.input_revision = self.input_revision.wrapping_add(1);
        for &byte in input {
            self.editor = match byte {
                b'\r' | b'\n' | 0x03 | 0x15 => Editor::Empty,
                0x08 | 0x7f => Editor::Unknown,
                0x00..=0x1f => Editor::Unknown,
                _ if self.editor == Editor::Unknown => Editor::Unknown,
                _ => Editor::Text,
            };
        }
        Ok(())
    }

    /// The terminal frontend can provide composer and focus information
    /// that cannot be recovered from arbitrary ANSI application output.
    pub fn set_interaction(&mut self, editor_empty: bool, input_focused: bool, busy: Option<bool>) {
        if self.input_focused != input_focused {
            self.input_revision = self.input_revision.wrapping_add(1);
        }
        self.editor = if editor_empty {
            Editor::Empty
        } else {
            Editor::Text
        };
        self.input_focused = input_focused;
        self.busy_override = busy;
    }

    pub fn last_output_at(&self) -> Instant {
        self.capture.lock().unwrap().last_output_at
    }

    pub fn last_user_input_at(&self) -> Option<Instant> {
        self.last_user_input_at
    }

    pub fn subscribe_output(&self) -> mpsc::Receiver<Vec<u8>> {
        let (sender, receiver) = mpsc::sync_channel(256);
        self.capture.lock().unwrap().subscribers.push(sender);
        receiver
    }

    /// Replay and subscribe under the same capture lock. The live channel
    /// retains every chunk until the receiver drains it or disconnects.
    pub fn subscribe_output_with_tail(&self) -> (Vec<u8>, mpsc::Receiver<Vec<u8>>) {
        let (sender, receiver) = mpsc::channel();
        let mut capture = self.capture.lock().unwrap();
        let tail = capture.tail.iter().copied().collect();
        if !capture.done {
            capture.continuous.push(sender);
        }
        (tail, receiver)
    }

    pub(crate) fn force_delivery(&mut self) {
        self.busy_override = None;
        self.input_focused = true;
        self.injection.force_next();
    }

    pub fn output_tail(&self) -> Vec<u8> {
        self.capture.lock().unwrap().tail.iter().copied().collect()
    }

    pub fn screen(&self) -> vt100::Screen {
        self.capture.lock().unwrap().parser.screen().clone()
    }

    pub fn enqueue(&mut self, line: String) -> io::Result<()> {
        self.injection.enqueue(line, &self.settings)
    }

    pub(crate) fn validate_envelope(&self, line: &str) -> io::Result<()> {
        self.injection.check(line, &self.settings)
    }

    pub fn snapshot(&self) -> PtySnapshot {
        let capture = self.capture.lock().unwrap();
        let screen = capture.parser.screen();
        let approval = approval_detector::detect(self.adapter, screen);
        PtySnapshot {
            awaiting_approval: approval != ApprovalFrame::None,
            approval,
            pending_inbox_count: self.injection.pending_inbox_count(),
            needs_manual_submit: self
                .injection
                .pasted
                .as_ref()
                .is_some_and(|pasted| pasted.paused),
            editor_empty: self.editor == Editor::Empty,
            busy: self.busy_override.unwrap_or_else(|| {
                capture.last_output_at.elapsed() < OUTPUT_GUARD || screen_busy(screen)
            }),
            exit: self.exit.clone(),
        }
    }

    pub fn schedule_input(&mut self, policy: &ApprovalPolicy) -> io::Result<()> {
        let now = Instant::now();
        let snapshot = self.snapshot();
        if self.exit.is_some() || self.exit_detected.is_some() {
            return Ok(());
        }
        if snapshot.awaiting_approval {
            if let Some(pasted) = &mut self.injection.pasted {
                pasted.paused = true;
            }
            return self.handle_approval(snapshot.approval, policy);
        }
        self.last_approval = None;
        if let Some(pasted) = &mut self.injection.pasted {
            if !self.input_focused
                || pasted.input_revision != self.input_revision
                || self.busy_override == Some(true)
            {
                pasted.paused = true;
            }
            if self.input_focused
                && now >= pasted.submit_after
                && (!pasted.paused || self.injection.manual)
            {
                self.submit_if_focused()?;
            }
            return Ok(());
        }
        let user_idle = self.last_user_input_at.is_none_or(|last| {
            now.duration_since(last) >= Duration::from_millis(self.settings.idle_grace_ms)
        });
        if !self.input_focused
            || (!self.injection.manual && (snapshot.busy || !snapshot.editor_empty || !user_idle))
        {
            return Ok(());
        }
        let Some(envelope) = self.injection.front() else {
            return Ok(());
        };
        let bytes = if self.settings.bracketed_paste {
            format!("\x1b[200~{envelope}\x1b[201~").into_bytes()
        } else {
            envelope.as_bytes().to_vec()
        };
        self.write(&bytes)?;
        self.injection.manual = false;
        self.injection.pasted = Some(Pasted {
            submit_after: Instant::now()
                + Duration::from_millis(self.settings.paste_submit_delay_ms),
            input_revision: self.input_revision,
            paused: false,
        });
        Ok(())
    }

    fn submit_if_focused(&mut self) -> io::Result<()> {
        let capture = self.capture.lock().unwrap();
        if approval_detector::detect(self.adapter, capture.parser.screen()) != ApprovalFrame::None {
            if let Some(pasted) = &mut self.injection.pasted {
                pasted.paused = true;
            }
            return Ok(());
        }
        self.writer.write_all(&[self.settings.submit_byte])?;
        self.writer.flush()?;
        drop(capture);
        self.injection.submitted();
        self.editor = Editor::Empty;
        Ok(())
    }

    fn handle_approval(&mut self, frame: ApprovalFrame, policy: &ApprovalPolicy) -> io::Result<()> {
        let ApprovalFrame::Active {
            target,
            single_selected: true,
            confirm,
            ..
        } = &frame
        else {
            return Ok(());
        };
        if self.last_approval.as_ref() == Some(target) || self.injection.pasted.is_some() {
            return Ok(());
        }
        let approved = match target {
            ApprovalTarget::Command(command) => {
                evaluate_approval_command(command, &self.workspace, policy)
                    == ApprovalDecision::Approve
            }
            ApprovalTarget::Tool(tool) => allowed_tool(tool, policy),
        };
        if approved {
            let capture = self.capture.lock().unwrap();
            if capture.last_output_at.elapsed() >= OUTPUT_GUARD
                && approval_detector::detect(self.adapter, capture.parser.screen()) == frame
            {
                self.writer.write_all(&[*confirm])?;
                self.writer.flush()?;
                self.last_approval = Some(target.clone());
            }
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()
    }

    pub fn poll_exit(&mut self) -> io::Result<Option<PtyExit>> {
        if self.exit_detected.is_none()
            && let Some(status) = self.child.try_wait()?
        {
            self.exit = Some(PtyExit {
                exit_code: status
                    .signal()
                    .is_none()
                    .then(|| i32::try_from(status.exit_code()).ok())
                    .flatten(),
                signal: status.signal().map(str::to_owned),
            });
            self.exit_detected = Some(Instant::now());
            // Retire subprocesses in the same session that still hold the slave.
            if let Some(group) = self.group.take() {
                let _ = killpg(group, Signal::SIGKILL);
            }
        }
        if !self.capture.lock().unwrap().done {
            return Ok(None);
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        Ok(self.exit.clone())
    }

    pub fn kill(&mut self) -> io::Result<()> {
        if self.exit_detected.is_none() {
            kill_child(&mut self.child, self.group)?;
        }
        Ok(())
    }

    pub fn observe(&self) -> Observability {
        let bytes = self.output_tail();
        let stream = String::from_utf8_lossy(&bytes);
        let mut observed = if let Some(launch) = &self.launch {
            launch.observe(&stream)
        } else {
            crate::engines::extract_observability(
                self.adapter,
                crate::engines::ObservationInput {
                    stream: &stream,
                    session_records: "",
                },
            )
        };
        if let Some(secret) = self
            .launch
            .as_ref()
            .and_then(|launch| launch.environment_value("ANULUS_SESSION_TOKEN"))
            .and_then(std::ffi::OsStr::to_str)
            .filter(|secret| !secret.is_empty())
        {
            for value in [&mut observed.model, &mut observed.engine_session_id] {
                if value.as_ref().is_some_and(|value| value.contains(secret)) {
                    *value = None;
                }
            }
        }
        observed
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if self.exit_detected.is_none() {
            let _ = self.kill();
            let _ = self.child.wait();
        }
        if self.reader.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(reader) = self.reader.take()
        {
            let _ = reader.join();
        }
    }
}

fn kill_child(child: &mut Box<dyn Child + Send + Sync>, group: Option<Pid>) -> io::Result<()> {
    if let Some(group) = group {
        match killpg(group, Signal::SIGKILL) {
            Ok(()) => return Ok(()),
            Err(Errno::ESRCH) => {}
            Err(error) => return Err(error.into()),
        }
    }
    child.kill()
}

fn allowed_tool(tool: &str, policy: &ApprovalPolicy) -> bool {
    let Some(name) = tool
        .strip_prefix("anulus/")
        .or_else(|| tool.strip_prefix("mcp__anulus__"))
    else {
        return false;
    };
    let forbidden = policy
        .denylist_patterns()
        .any(|pattern| regex::Regex::new(pattern).is_ok_and(|pattern| pattern.is_match(tool)));
    !forbidden
        && name == "anulus_status"
        && match policy.mode {
            ApprovalMode::Manual => false,
            ApprovalMode::Denylist => true,
            ApprovalMode::Allowlist => policy.allowlist_patterns().any(|pattern| {
                regex::Regex::new(pattern).is_ok_and(|pattern| pattern.is_match(tool))
            }),
        }
}

fn screen_busy(screen: &vt100::Screen) -> bool {
    let (rows, columns) = screen.size();
    screen
        .rows(0, columns)
        .skip(usize::from(rows.saturating_sub(6)))
        .any(|line| {
            let text = line.trim().to_ascii_lowercase();
            text.contains("esc to cancel")
                || text.starts_with("working…")
                || text.starts_with("working...")
                || text.contains("esc to interrupt")
        })
}

fn capture_bytes(capture: &Mutex<Capture>, log: &mut Option<File>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    if log
        .as_mut()
        .is_some_and(|file| file.write_all(bytes).is_err())
    {
        *log = None;
    }
    let mut capture = capture.lock().unwrap();
    capture.parser.process(bytes);
    capture.last_output_at = Instant::now();
    capture.tail.extend(bytes);
    let excess = capture.tail.len().saturating_sub(OUTPUT_LIMIT);
    capture.tail.drain(..excess);
    capture
        .continuous
        .retain(|subscriber| subscriber.send(bytes.to_vec()).is_ok());
    capture.subscribers.retain(|subscriber| {
        !matches!(
            subscriber.try_send(bytes.to_vec()),
            Err(mpsc::TrySendError::Disconnected(_))
        )
    });
}

struct Redactor {
    token: Vec<u8>,
    pending: Vec<u8>,
}

impl Redactor {
    fn push(&mut self, bytes: &[u8], final_chunk: bool) -> Vec<u8> {
        if self.token.is_empty() {
            return bytes.to_vec();
        }
        self.pending.extend_from_slice(bytes);
        let mut output = Vec::new();
        let mut offset = 0;
        while offset < self.pending.len() {
            let remaining = &self.pending[offset..];
            if remaining.starts_with(&self.token) {
                output.extend_from_slice(b"[redacted]");
                offset += self.token.len();
            } else if !final_chunk && self.token.starts_with(remaining) {
                break;
            } else {
                output.push(remaining[0]);
                offset += 1;
            }
        }
        self.pending.drain(..offset);
        output
    }
}

#[derive(Default)]
pub struct PtyPool {
    sessions: BTreeMap<String, PtySession>,
}

impl PtyPool {
    pub fn insert(&mut self, id: String, session: PtySession) -> io::Result<()> {
        use std::collections::btree_map::Entry;
        match self.sessions.entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(session);
                Ok(())
            }
            Entry::Occupied(_) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "duplicate PTY session",
            )),
        }
    }

    pub fn get(&self, id: &str) -> Option<&PtySession> {
        self.sessions.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut PtySession> {
        self.sessions.get_mut(id)
    }

    pub fn remove(&mut self, id: &str) -> Option<PtySession> {
        self.sessions.remove(id)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.sessions.keys().map(String::as_str)
    }
}
