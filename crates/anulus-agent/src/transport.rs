use crate::{ExitOutcome, RuntimeResult, SessionConfig, Timeouts};
use std::sync::Arc;
use std::time::Duration;

/// Callback invoked to wake a blocked transport receiver immediately.
pub type TransportWaker = Arc<dyn Fn() + Send + Sync>;

/// Stdout can arrive in any byte-sized fragments. EOF is a session barrier.
pub enum TransportEvent {
    Bytes(Vec<u8>),
    Eof,
}

pub trait Transport: Send {
    /// Send one complete, newline-terminated JSON frame.
    fn send(&mut self, frame: Vec<u8>) -> RuntimeResult<()>;
    fn receive(&mut self, timeout: Duration) -> RuntimeResult<Option<TransportEvent>>;
    /// Optional waker for transports whose `receive` blocks until woken.
    fn waker(&self) -> Option<TransportWaker> {
        None
    }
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
    use std::collections::VecDeque;
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    const WAIT_POLL: Duration = Duration::from_millis(8);
    const STDOUT_DRAIN_GRACE: Duration = Duration::from_millis(125);
    const CHUNK: usize = 8192;
    const OUTPUT_QUEUE_CAPACITY: usize = 32;

    struct WakePipe {
        read: OwnedFd,
        write: OwnedFd,
    }

    impl WakePipe {
        fn new() -> io::Result<Self> {
            let mut fds: [RawFd; 2] = [-1, -1];
            // SAFETY: fds is a valid 2-element writable array.
            if unsafe { libc::pipe(fds.as_mut_ptr()) } == -1 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: pipe succeeded and returned two newly allocated unique fds.
            let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
            let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
            configure_wake_fd(read.as_raw_fd())?;
            configure_wake_fd(write.as_raw_fd())?;
            Ok(Self { read, write })
        }

        fn read_fd(&self) -> RawFd {
            self.read.as_raw_fd()
        }

        fn wake(&self) {
            let byte: u8 = 1;
            // SAFETY: write fd is owned by self and valid for the lifetime of &self.
            let _ = unsafe { libc::write(self.write.as_raw_fd(), (&byte as *const u8).cast(), 1) };
        }
    }

    fn configure_wake_fd(fd: RawFd) -> io::Result<()> {
        // SAFETY: fd is an open descriptor owned by WakePipe.
        let fd_flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if fd_flags == -1 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error());
        }
        let status_flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if status_flags == -1 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFL, status_flags | libc::O_NONBLOCK) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    struct OutputQueueState {
        items: VecDeque<Vec<u8>>,
        closed: bool,
        woken: bool,
    }

    struct OutputQueue {
        state: Mutex<OutputQueueState>,
        not_empty: Condvar,
        not_full: Condvar,
    }

    enum OutputRecv {
        Bytes(Vec<u8>),
        Woken,
        Timeout,
        Disconnected,
    }

    impl OutputQueue {
        fn new() -> Self {
            Self {
                state: Mutex::new(OutputQueueState {
                    items: VecDeque::with_capacity(OUTPUT_QUEUE_CAPACITY),
                    closed: false,
                    woken: false,
                }),
                not_empty: Condvar::new(),
                not_full: Condvar::new(),
            }
        }

        fn push(&self, bytes: Vec<u8>, stop: &AtomicBool) -> bool {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while state.items.len() >= OUTPUT_QUEUE_CAPACITY {
                if state.closed || stop.load(Ordering::Acquire) {
                    return false;
                }
                state = self.not_full.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            if state.closed || stop.load(Ordering::Acquire) {
                return false;
            }
            state.items.push_back(bytes);
            self.not_empty.notify_one();
            true
        }

        fn wake(&self) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.woken = true;
            self.not_empty.notify_one();
        }

        fn close(&self) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            self.not_empty.notify_all();
            self.not_full.notify_all();
        }

        fn recv_timeout(&self, timeout: Duration) -> OutputRecv {
            let deadline = Instant::now() + timeout;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(bytes) = state.items.pop_front() {
                    self.not_full.notify_one();
                    return OutputRecv::Bytes(bytes);
                }
                if state.closed {
                    return OutputRecv::Disconnected;
                }
                if state.woken {
                    state.woken = false;
                    return OutputRecv::Woken;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return OutputRecv::Timeout;
                }
                let (next, _) = self
                    .not_empty
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                state = next;
            }
        }

        fn try_recv(&self) -> Option<Vec<u8>> {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let item = state.items.pop_front();
            if item.is_some() {
                self.not_full.notify_one();
            }
            item
        }

        fn drain_up_to(&self, limit: usize) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut popped = false;
            for _ in 0..limit {
                if state.items.pop_front().is_some() {
                    popped = true;
                } else {
                    break;
                }
            }
            if popped {
                self.not_full.notify_all();
            }
        }
    }

    pub struct ProcessTransport {
        child: Option<Child>,
        input: Option<SyncSender<Vec<u8>>>,
        output: Option<Arc<OutputQueue>>,
        waker_queue: Arc<OutputQueue>,
        write_wake: Arc<WakePipe>,
        read_wake: Arc<WakePipe>,
        root_exit_seen: Option<Instant>,
        stop_writes: Arc<AtomicBool>,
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
            let mut child = command.spawn().map_err(|_| spawn_error())?;
            // Create self-wake pipes strictly after spawn() so children never inherit them.
            let (write_wake, read_wake) = match (WakePipe::new(), WakePipe::new()) {
                (Ok(write_wake), Ok(read_wake)) => (Arc::new(write_wake), Arc::new(read_wake)),
                _ => {
                    let _ = signal_group(child.id() as libc::pid_t, libc::SIGKILL);
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(spawn_error());
                }
            };
            let (input, writes) = mpsc::sync_channel(16);
            let output = Arc::new(OutputQueue::new());
            let mut process = Self {
                child: Some(child),
                input: Some(input),
                output: Some(output.clone()),
                waker_queue: output.clone(),
                write_wake: write_wake.clone(),
                read_wake: read_wake.clone(),
                root_exit_seen: None,
                stop_writes: Arc::new(AtomicBool::new(false)),
                stop: Arc::new(AtomicBool::new(false)),
                writers: Arc::new(AtomicBool::new(false)),
                threads: Vec::new(),
            };
            let child = process.child.as_mut().unwrap();
            let stdin = nonblocking(child.stdin.take().unwrap()).map_err(|_| spawn_error())?;
            let stdout = nonblocking(child.stdout.take().unwrap()).map_err(|_| spawn_error())?;
            let stderr = nonblocking(child.stderr.take().unwrap()).map_err(|_| spawn_error())?;

            let stop_writes = process.stop_writes.clone();
            let writers = process.writers.clone();
            process.launch("agent-stdin", move || {
                write_frames(stdin, writes, &stop_writes, &writers, &write_wake)
            })?;

            let stop = process.stop.clone();
            let stdout_wake = read_wake.clone();
            process.launch("agent-stdout", move || {
                read_stdout(stdout, output, &stop, &stdout_wake)
            })?;

            let stop = process.stop.clone();
            process.launch("agent-stderr", move || {
                drain_stderr(stderr, &stop, &read_wake)
            })?;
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

        fn waker(&self) -> Option<TransportWaker> {
            let queue = self.waker_queue.clone();
            Some(Arc::new(move || queue.wake()))
        }

        fn receive(&mut self, timeout: Duration) -> RuntimeResult<Option<TransportEvent>> {
            let Some(output) = &self.output else {
                return Ok(Some(TransportEvent::Eof));
            };
            let wait = self.root_exit_seen.map_or(timeout, |seen| {
                timeout.min(STDOUT_DRAIN_GRACE.saturating_sub(seen.elapsed()))
            });
            match output.recv_timeout(wait) {
                OutputRecv::Bytes(bytes) => return Ok(Some(TransportEvent::Bytes(bytes))),
                OutputRecv::Woken => return Ok(None),
                OutputRecv::Disconnected => {}
                OutputRecv::Timeout => {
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
                    if let Some(bytes) = output.try_recv() {
                        return Ok(Some(TransportEvent::Bytes(bytes)));
                    }
                }
            }
            self.output = None;
            Ok(Some(TransportEvent::Eof))
        }

        fn shutdown(&mut self, timeouts: &Timeouts) -> RuntimeResult<ExitOutcome> {
            let output = self.output.take();
            self.stop_writes.store(true, Ordering::Release);
            self.input.take();
            self.write_wake.wake();
            let Some(mut child) = self.child.take() else {
                self.stop.store(true, Ordering::Release);
                self.read_wake.wake();
                self.waker_queue.close();
                for thread in self.threads.drain(..) {
                    let _ = thread.join();
                }
                return Ok(ExitOutcome::default());
            };
            let pid = child.id() as libc::pid_t;

            // Keep the root PID reserved until the final group signal. Even if it
            // has exited, its group may still contain a wrapper's descendants.
            let group_drained = || {
                // Keep the pipe open while draining each bounded batch, so final
                // writes can complete without blocking or raising SIGPIPE.
                if let Some(output) = &output {
                    output.drain_up_to(OUTPUT_QUEUE_CAPACITY);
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
            self.read_wake.wake();
            self.waker_queue.close();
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
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags == -1 {
            return Err(io::Error::last_os_error());
        }
        let result = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(pipe)
    }

    fn poll_fd_or_wake(fd: RawFd, events: libc::c_short, wake_fd: RawFd) -> bool {
        let mut fds = [
            libc::pollfd {
                fd,
                events,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: both entries in fds are initialized valid descriptors.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return false;
            }
            return fds[1].revents == 0 && fds[0].revents != 0;
        }
    }

    fn write_frames(
        mut stdin: impl Write + AsRawFd,
        writes: Receiver<Vec<u8>>,
        stop: &AtomicBool,
        failed: &AtomicBool,
        wake: &WakePipe,
    ) {
        let stdin_fd = stdin.as_raw_fd();
        let wake_fd = wake.read_fd();
        while !stop.load(Ordering::Acquire) {
            let Ok(frame) = writes.recv() else {
                return;
            };
            let mut remaining = frame.as_slice();
            while !remaining.is_empty() && !stop.load(Ordering::Acquire) {
                match stdin.write(remaining) {
                    Ok(n) if n != 0 => remaining = &remaining[n..],
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if !poll_fd_or_wake(stdin_fd, libc::POLLOUT, wake_fd) {
                            return;
                        }
                    }
                    _ => {
                        failed.store(true, Ordering::Release);
                        return;
                    }
                }
            }
        }
    }

    fn read_stdout(
        mut stdout: impl Read + AsRawFd,
        output: Arc<OutputQueue>,
        stop: &AtomicBool,
        wake: &WakePipe,
    ) {
        let stdout_fd = stdout.as_raw_fd();
        let wake_fd = wake.read_fd();
        let mut buffer = [0; CHUNK];
        'outer: while !stop.load(Ordering::Acquire) {
            if !poll_fd_or_wake(stdout_fd, libc::POLLIN, wake_fd) {
                break;
            }
            loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => break 'outer,
                    Ok(n) => {
                        if !output.push(buffer[..n].to_vec(), stop) {
                            break 'outer;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => break 'outer,
                }
            }
        }
        // Closing the queue publishes EOF after all enqueued bytes.
        output.close();
    }

    fn drain_stderr(mut stderr: impl Read + AsRawFd, stop: &AtomicBool, wake: &WakePipe) {
        let stderr_fd = stderr.as_raw_fd();
        let wake_fd = wake.read_fd();
        let mut buffer = [0; CHUNK];
        'outer: while !stop.load(Ordering::Acquire) {
            if !poll_fd_or_wake(stderr_fd, libc::POLLIN, wake_fd) {
                break;
            }
            loop {
                match stderr.read(&mut buffer) {
                    Ok(0) => break 'outer,
                    Ok(_) => continue,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => break 'outer,
                }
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
            thread::sleep(WAIT_POLL.min(timeout.saturating_sub(start.elapsed())));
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
