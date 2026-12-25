use crate::{ExitOutcome, RuntimeResult, SessionConfig, Timeouts};
use std::time::Duration;

/// Stdout can arrive in any byte-sized fragments. EOF is a session barrier.
pub enum TransportEvent {
    Bytes(Vec<u8>),
    Eof,
}

pub trait Transport: Send {
    /// Send one complete, newline-terminated JSON frame.
    fn send(&mut self, frame: Vec<u8>) -> RuntimeResult<()>;
    fn receive(&mut self, timeout: Duration) -> RuntimeResult<Option<TransportEvent>>;
    /// Shut down stdin and reap the transport even after an error.
    fn shutdown(&mut self, timeouts: &Timeouts) -> RuntimeResult<ExitOutcome>;
}

pub trait TransportFactory: Send {
    fn spawn(&mut self, config: &SessionConfig) -> RuntimeResult<Box<dyn Transport>>;
}

impl<F> TransportFactory for F
where
    F: FnMut(&SessionConfig) -> RuntimeResult<Box<dyn Transport>> + Send,
{
    fn spawn(&mut self, config: &SessionConfig) -> RuntimeResult<Box<dyn Transport>> {
        self(config)
    }
}

#[cfg(unix)]
pub use unix::ProcessTransport;

#[cfg(not(unix))]
pub struct ProcessTransport;

#[cfg(not(unix))]
impl ProcessTransport {
    pub fn spawn(_: &SessionConfig) -> RuntimeResult<Box<dyn Transport>> {
        Err(crate::RuntimeError::new(
            crate::ErrorCode::UnsupportedCapability,
            "process",
        ))
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::{ErrorCode, ProxyEndpoint, RuntimeError, build_environment};
    use std::io::{self, Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{
        self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError,
    };
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    const POLL: Duration = Duration::from_millis(8);
    const STDOUT_DRAIN_GRACE: Duration = Duration::from_millis(125);
    const CHUNK: usize = 8192;

    pub struct ProcessTransport {
        child: Option<Child>,
        input: Option<SyncSender<Vec<u8>>>,
        output: Option<Receiver<Vec<u8>>>,
        root_exit_seen: Option<Instant>,
        stop: Arc<AtomicBool>,
        writers: Arc<AtomicBool>,
        threads: Vec<JoinHandle<()>>,
    }

    impl ProcessTransport {
        pub fn spawn(config: &SessionConfig) -> RuntimeResult<Box<dyn Transport>> {
            Self::with_matched_proxy(config, None)
                .map(|process| Box::new(process) as Box<dyn Transport>)
        }

        pub fn with_matched_proxy(
            config: &SessionConfig,
            matched: Option<&ProxyEndpoint>,
        ) -> RuntimeResult<Self> {
            let (env, _) = build_environment(
                &std::env::vars_os().collect(),
                &config.env,
                &config.proxy,
                matched,
            );
            let mut command = Command::new(&config.command);
            command
                .args(&config.args)
                .current_dir(&config.cwd)
                .env_clear()
                .envs(env);
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // SAFETY: only async-signal-safe system calls run between fork and exec.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let (input, writes) = mpsc::sync_channel(16);
            let (reads, output) = mpsc::sync_channel(32);
            let mut process = Self {
                child: Some(command.spawn().map_err(|_| spawn_error())?),
                input: Some(input),
                output: Some(output),
                root_exit_seen: None,
                stop: Arc::new(AtomicBool::new(false)),
                writers: Arc::new(AtomicBool::new(false)),
                threads: Vec::new(),
            };
            let child = process.child.as_mut().unwrap();
            let stdin = nonblocking(child.stdin.take().unwrap()).map_err(|_| spawn_error())?;
            let stdout = nonblocking(child.stdout.take().unwrap()).map_err(|_| spawn_error())?;
            let stderr = nonblocking(child.stderr.take().unwrap()).map_err(|_| spawn_error())?;

            let stop = process.stop.clone();
            let writers = process.writers.clone();
            process.launch("agent-stdin", move || {
                write_frames(stdin, writes, &stop, &writers)
            })?;

            let stop = process.stop.clone();
            process.launch("agent-stdout", move || read_stdout(stdout, reads, &stop))?;

            let stop = process.stop.clone();
            process.launch("agent-stderr", move || drain_stderr(stderr, &stop))?;
            Ok(process)
        }

        fn launch(
            &mut self,
            name: &str,
            work: impl FnOnce() + Send + 'static,
        ) -> RuntimeResult<()> {
            let thread = thread::Builder::new()
                .name(name.into())
                .spawn(work)
                .map_err(|_| spawn_error())?;
            self.threads.push(thread);
            Ok(())
        }
    }

    impl Transport for ProcessTransport {
        fn send(&mut self, frame: Vec<u8>) -> RuntimeResult<()> {
            if frame.len() > crate::wire::MAX_FRAME + 1 || frame.last() != Some(&b'\n') {
                return Err(RuntimeError::new(ErrorCode::InvalidInput, "frame_size"));
            }
            if self.writers.load(Ordering::Acquire) {
                return Err(closed("write"));
            }
            match self
                .input
                .as_ref()
                .ok_or_else(|| closed("write"))?
                .try_send(frame)
            {
                Ok(()) => Ok(()),
                Err(TrySendError::Full(_)) => Err(RuntimeError::new(ErrorCode::QueueFull, "write")),
                Err(TrySendError::Disconnected(_)) => Err(closed("write")),
            }
        }

        fn receive(&mut self, timeout: Duration) -> RuntimeResult<Option<TransportEvent>> {
            let Some(output) = &self.output else {
                return Ok(Some(TransportEvent::Eof));
            };
            let wait = self.root_exit_seen.map_or(timeout, |seen| {
                timeout.min(STDOUT_DRAIN_GRACE.saturating_sub(seen.elapsed()))
            });
            match output.recv_timeout(wait) {
                Ok(bytes) => return Ok(Some(TransportEvent::Bytes(bytes))),
                Err(RecvTimeoutError::Disconnected) => {}
                Err(RecvTimeoutError::Timeout) => {
                    if self.root_exit_seen.is_none()
                        && self
                            .child
                            .as_ref()
                            .is_none_or(|child| root_exited(child.id() as i32))
                    {
                        self.root_exit_seen = Some(Instant::now());
                    }
                    // A descendant may still hold stdout. Allow the reader time to
                    // drain the root's bytes before treating an empty pipe as EOF.
                    if self
                        .root_exit_seen
                        .is_none_or(|seen| seen.elapsed() < STDOUT_DRAIN_GRACE)
                    {
                        return Ok(None);
                    }
                    match output.try_recv() {
                        Ok(bytes) => return Ok(Some(TransportEvent::Bytes(bytes))),
                        Err(TryRecvError::Empty | TryRecvError::Disconnected) => {}
                    }
                }
            }
            self.output = None;
            Ok(Some(TransportEvent::Eof))
        }

        fn shutdown(&mut self, timeouts: &Timeouts) -> RuntimeResult<ExitOutcome> {
            let output = self.output.take();
            self.input.take();
            let Some(mut child) = self.child.take() else {
                return Ok(ExitOutcome::default());
            };
            let pid = child.id() as libc::pid_t;

            // Keep the root PID reserved until the final group signal. Even if it
            // has exited, its group may still contain a wrapper's descendants.
            let group_drained = || {
                // Keep the pipe open while draining each bounded batch, so final
                // writes can complete without blocking or raising SIGPIPE.
                if let Some(output) = &output {
                    output.try_iter().take(32).for_each(drop);
                }
                root_exited(pid) && !group_has_descendants(pid)
            };
            let mut signalled = true;
            let mut drained = wait_for(timeouts.exit_grace, group_drained);
            if !drained {
                signalled = signal_group(pid, libc::SIGTERM);
                drained = wait_for(timeouts.term_grace, group_drained);
                if !drained {
                    signalled = signal_group(pid, libc::SIGKILL) && signalled;
                    if !root_exited(pid) {
                        let _ = child.kill();
                    }
                    drained = wait_for(timeouts.term_grace, group_drained);
                }
            }
            let status = child.wait();
            self.stop.store(true, Ordering::Release);
            for thread in self.threads.drain(..) {
                let _ = thread.join();
            }

            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let group_reaped = drained;
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let group_reaped = drained || wait_for(timeouts.term_grace, || !group_exists(pid));
            let status = status.map_err(|_| closed("reap"))?;
            if !signalled || !group_reaped {
                return Err(closed("reap_group"));
            }
            Ok(ExitOutcome {
                code: status.code(),
                signal: status.signal(),
                group_reaped,
                requested: false,
            })
        }
    }

    impl Drop for ProcessTransport {
        fn drop(&mut self) {
            let _ = self.shutdown(&Timeouts::default());
        }
    }

    fn spawn_error() -> RuntimeError {
        RuntimeError::new(ErrorCode::SpawnFailed, "process")
    }

    fn closed(stage: &'static str) -> RuntimeError {
        RuntimeError::new(ErrorCode::TransportClosed, stage)
    }

    fn nonblocking<T: AsRawFd>(pipe: T) -> io::Result<T> {
        let fd = pipe.as_raw_fd();
        // SAFETY: fd is owned by the supplied pipe.
        let result = unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(pipe)
    }

    fn write_frames(
        mut stdin: impl Write,
        writes: Receiver<Vec<u8>>,
        stop: &AtomicBool,
        failed: &AtomicBool,
    ) {
        while !stop.load(Ordering::Acquire) {
            match writes.recv_timeout(POLL) {
                Ok(frame) => {
                    let mut remaining = frame.as_slice();
                    while !remaining.is_empty() && !stop.load(Ordering::Acquire) {
                        match stdin.write(remaining) {
                            Ok(n) if n != 0 => remaining = &remaining[n..],
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(POLL)
                            }
                            _ => {
                                failed.store(true, Ordering::Release);
                                return;
                            }
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn read_stdout(mut stdout: impl Read + AsRawFd, send: SyncSender<Vec<u8>>, stop: &AtomicBool) {
        let mut fd = libc::pollfd {
            fd: stdout.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let mut buffer = [0; CHUNK];
        while !stop.load(Ordering::Acquire) {
            // SAFETY: fd is owned by stdout and poll accesses one initialized entry.
            let ready = unsafe { libc::poll(&mut fd, 1, POLL.as_millis() as libc::c_int) };
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if ready == 0 {
                continue;
            }
            let mut bytes = match stdout.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => buffer[..n].to_vec(),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(_) => break,
            };
            loop {
                match send.try_send(bytes) {
                    Ok(()) => break,
                    Err(TrySendError::Full(retry)) if !stop.load(Ordering::Acquire) => {
                        bytes = retry;
                        thread::sleep(POLL);
                    }
                    Err(_) => return,
                }
            }
        }
        // Dropping the sender publishes EOF after all enqueued bytes.
    }

    fn drain_stderr(mut stderr: impl Read, stop: &AtomicBool) {
        let mut buffer = [0; CHUNK];
        while !stop.load(Ordering::Acquire) {
            match stderr.read(&mut buffer) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                Err(_) => break,
            }
        }
    }

    fn wait_for(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        loop {
            if condition() {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            thread::sleep(POLL.min(timeout.saturating_sub(start.elapsed())));
        }
    }

    fn root_exited(pid: libc::pid_t) -> bool {
        // SAFETY: a zeroed siginfo is a valid writable output buffer for waitid.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == 0 {
            // POSIX sets si_pid to zero if WNOHANG finds no exited child.
            unsafe { info.si_pid() != 0 }
        } else {
            io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
        }
    }

    #[cfg(target_os = "linux")]
    fn group_has_descendants(pid: libc::pid_t) -> bool {
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return true;
        };
        processes.filter_map(Result::ok).any(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<libc::pid_t>().ok())
                .is_some_and(|other| {
                    other > 0 && other != pid && unsafe { libc::getpgid(other) == pid }
                })
        })
    }

    #[cfg(target_os = "macos")]
    fn group_has_descendants(pid: libc::pid_t) -> bool {
        // One slot for the reserved root and one to establish whether any
        // descendants remain. libproc returns the number of PID entries.
        let mut members = [0 as libc::pid_t; 2];
        let count = unsafe {
            libc::proc_listpgrppids(
                pid,
                members.as_mut_ptr().cast(),
                std::mem::size_of_val(&members) as libc::c_int,
            )
        };
        count < 0 || members.iter().any(|member| *member != 0 && *member != pid)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn group_has_descendants(_: libc::pid_t) -> bool {
        // If group membership cannot be distinguished from the reserved root,
        // conservatively give the whole group both shutdown grace periods.
        true
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn group_exists(pid: libc::pid_t) -> bool {
        (unsafe { libc::kill(-pid, 0) == 0 })
            || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    fn signal_group(pid: libc::pid_t, signal: libc::c_int) -> bool {
        (unsafe { libc::kill(-pid, signal) == 0 })
            || io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}
