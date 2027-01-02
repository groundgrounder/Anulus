use std::fs::File;
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus};

#[cfg(unix)]
mod imp {
    use super::*;
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::Component;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI32, Ordering};

    const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
    static TERMINATION_SIGNAL: AtomicI32 = AtomicI32::new(0);
    static INSTALL_LOCK: Mutex<()> = Mutex::new(());

    extern "C" fn handle_termination_signal(signal: libc::c_int) {
        let _ = TERMINATION_SIGNAL.compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// Async-signal-safe registration for `SIGINT`, `SIGTERM`, and `SIGHUP`.
    /// Restores previous signal dispositions when dropped.
    pub struct TerminationSignalGuard {
        previous: Vec<(libc::c_int, libc::sigaction)>,
    }

    impl TerminationSignalGuard {
        pub fn install() -> io::Result<Self> {
            let _lock = INSTALL_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            TERMINATION_SIGNAL.store(0, Ordering::SeqCst);
            let mut previous = Vec::with_capacity(SIGNALS.len());
            // SAFETY: zeroed sigaction is initialized before passing to sigaction(2).
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = handle_termination_signal as *const () as usize;
            action.sa_flags = libc::SA_RESTART;
            // SAFETY: action.sa_mask is a valid writable sigset_t.
            if unsafe { libc::sigemptyset(&mut action.sa_mask) } != 0 {
                return Err(io::Error::last_os_error());
            }
            for signal in SIGNALS {
                // SAFETY: zeroed sigaction receives the previous disposition.
                let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
                // SAFETY: querying current disposition with a null new action is safe.
                if signal == libc::SIGHUP {
                    if unsafe { libc::sigaction(signal, std::ptr::null(), &mut old) } != 0 {
                        let error = io::Error::last_os_error();
                        for (installed, old_action) in previous.into_iter().rev() {
                            // SAFETY: restoring previously saved valid sigaction.
                            unsafe {
                                libc::sigaction(installed, &old_action, std::ptr::null_mut());
                            }
                        }
                        return Err(error);
                    }
                    if old.sa_sigaction == libc::SIG_IGN {
                        continue;
                    }
                }
                // SAFETY: handle_termination_signal only performs a lock-free atomic store.
                if unsafe { libc::sigaction(signal, &action, &mut old) } != 0 {
                    let error = io::Error::last_os_error();
                    for (installed, old_action) in previous.into_iter().rev() {
                        // SAFETY: restoring previously saved valid sigaction.
                        unsafe {
                            libc::sigaction(installed, &old_action, std::ptr::null_mut());
                        }
                    }
                    return Err(error);
                }
                previous.push((signal, old));
            }
            Ok(Self { previous })
        }

        pub fn triggered(&self) -> bool {
            TERMINATION_SIGNAL.load(Ordering::Acquire) != 0
        }

        pub fn signal(&self) -> Option<i32> {
            let signal = TERMINATION_SIGNAL.load(Ordering::Acquire);
            (signal != 0).then_some(signal)
        }

        /// Return the pending termination signal observed by the installed handler, if any.
        pub fn pending() -> Option<i32> {
            let signal = TERMINATION_SIGNAL.load(Ordering::Acquire);
            (signal != 0).then_some(signal)
        }

        /// Wait up to `timeout_ms` for `stdin` readability while detecting hangup/EOF directly.
        /// Returns `Ok(Some(true))` when readable, `Ok(Some(false))` on timeout/`EINTR`,
        /// and `Ok(None)` when `stdin` reports `POLLHUP`, `POLLERR`, or `POLLNVAL`.
        pub fn wait_stdin_ready(timeout_ms: i32) -> io::Result<Option<bool>> {
            let mut pfd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: pfd points to a valid single initialized pollfd struct.
            let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    return Ok(Some(false));
                }
                return Err(err);
            }
            if rc == 0 {
                return Ok(Some(false));
            }
            if (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                return Ok(None);
            }
            Ok(Some((pfd.revents & libc::POLLIN) != 0))
        }
    }

    impl Drop for TerminationSignalGuard {
        fn drop(&mut self) {
            let _lock = INSTALL_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (signal, old_action) in self.previous.drain(..).rev() {
                // SAFETY: restoring previously saved valid sigaction.
                unsafe {
                    libc::sigaction(signal, &old_action, std::ptr::null_mut());
                }
            }
            TERMINATION_SIGNAL.store(0, Ordering::SeqCst);
        }
    }

    fn open_parent_directory_nofollow(path: &Path) -> io::Result<(OwnedFd, CString)> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "nofollow path must be absolute",
            ));
        }
        let mut parts = Vec::new();
        for component in path.components() {
            match component {
                Component::RootDir => {}
                Component::Normal(part) => {
                    let c_part = CString::new(part.as_bytes()).map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte")
                    })?;
                    parts.push(c_part);
                }
                Component::CurDir | Component::ParentDir | Component::Prefix(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "nofollow path must not contain relative or traversal components",
                    ));
                }
            }
        }
        let last = parts.pop().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "nofollow path must not be root",
            )
        })?;
        // SAFETY: "/" is a valid static NUL-terminated path passed to open(2).
        let root_fd = unsafe {
            libc::open(
                c"/".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if root_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: root_fd is a newly opened valid file descriptor.
        let mut current = unsafe { OwnedFd::from_raw_fd(root_fd) };
        for part in parts {
            // SAFETY: current is a valid open directory FD and part is a NUL-terminated component.
            let next_fd = unsafe {
                libc::openat(
                    current.as_raw_fd(),
                    part.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if next_fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: next_fd is a newly opened valid file descriptor.
            current = unsafe { OwnedFd::from_raw_fd(next_fd) };
        }
        Ok((current, last))
    }

    pub fn open_directory_nofollow(path: &Path) -> io::Result<File> {
        let (parent, last) = open_parent_directory_nofollow(path)?;
        // SAFETY: parent is a valid open directory FD and last is a NUL-terminated component.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                last.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is a newly opened valid file descriptor.
        Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub fn open_regular_file_nofollow(path: &Path) -> io::Result<File> {
        let (parent, last) = open_parent_directory_nofollow(path)?;
        // SAFETY: parent is a valid open directory FD and last is a NUL-terminated component.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                last.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is a newly opened valid file descriptor.
        let file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        if !file.metadata()?.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        Ok(file)
    }

    pub fn open_char_device_nofollow(path: &Path) -> io::Result<File> {
        let (parent, last) = open_parent_directory_nofollow(path)?;
        // SAFETY: parent is a valid open directory FD and last is a NUL-terminated component.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                last.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is a newly opened valid file descriptor.
        let file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        if !file.metadata()?.file_type().is_char_device() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a character device",
            ));
        }
        Ok(file)
    }

    pub fn open_regular_file_nonblocking(path: &Path) -> io::Result<File> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let ft = file.metadata()?.file_type();
        if !ft.is_file() {
            let msg = if ft.is_dir() {
                "cannot open directory as a file"
            } else if ft.is_fifo() {
                "cannot open named pipe (FIFO)"
            } else if ft.is_socket() {
                "cannot open socket"
            } else {
                "cannot open special device file"
            };
            return Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
        }
        Ok(file)
    }

    pub fn is_path_writable(path: &Path) -> io::Result<bool> {
        let meta = std::fs::metadata(path)?;
        if meta.permissions().readonly() {
            return Ok(false);
        }
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))?;
        // SAFETY: c_path is a valid NUL-terminated C string passed to access(2).
        if unsafe { libc::access(c_path.as_ptr(), libc::W_OK) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if matches!(error.raw_os_error(), Some(libc::EACCES) | Some(libc::EROFS)) {
            Ok(false)
        } else {
            Err(error)
        }
    }

    pub fn run_interactive_command_ignoring_sigint(
        command: &mut Command,
    ) -> io::Result<ExitStatus> {
        const IGNORED: [libc::c_int; 2] = [libc::SIGINT, libc::SIGQUIT];
        let _lock = INSTALL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut previous = Vec::with_capacity(IGNORED.len());
        // SAFETY: zeroed sigaction is initialized before passing to sigaction(2).
        let mut ignore: libc::sigaction = unsafe { std::mem::zeroed() };
        ignore.sa_sigaction = libc::SIG_IGN;
        // SAFETY: ignore.sa_mask is a valid writable sigset_t.
        if unsafe { libc::sigemptyset(&mut ignore.sa_mask) } != 0 {
            return Err(io::Error::last_os_error());
        }
        for signal in IGNORED {
            // SAFETY: zeroed sigaction receives the previous disposition.
            let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
            // SAFETY: setting SIG_IGN is always safe for SIGINT/SIGQUIT.
            if unsafe { libc::sigaction(signal, &ignore, &mut old) } != 0 {
                let error = io::Error::last_os_error();
                for (installed, old_action) in previous.into_iter().rev() {
                    // SAFETY: restoring previously saved valid sigaction.
                    unsafe {
                        libc::sigaction(installed, &old_action, std::ptr::null_mut());
                    }
                }
                return Err(error);
            }
            previous.push((signal, old));
        }

        struct RestoreSignals(Vec<(libc::c_int, libc::sigaction)>);
        impl Drop for RestoreSignals {
            fn drop(&mut self) {
                for (signal, old_action) in self.0.drain(..).rev() {
                    // SAFETY: restoring previously saved valid sigaction.
                    unsafe {
                        libc::sigaction(signal, &old_action, std::ptr::null_mut());
                    }
                }
            }
        }
        let _restore = RestoreSignals(previous);

        // SAFETY: pre_exec closure only invokes async-signal-safe sigemptyset/sigaction
        // with SIG_DFL and performs no allocation.
        unsafe {
            command.pre_exec(|| {
                let mut dfl: libc::sigaction = std::mem::zeroed();
                dfl.sa_sigaction = libc::SIG_DFL;
                if libc::sigemptyset(&mut dfl.sa_mask) != 0 {
                    return Err(io::Error::last_os_error());
                }
                for signal in [libc::SIGINT, libc::SIGQUIT] {
                    if libc::sigaction(signal, &dfl, std::ptr::null_mut()) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        command.status()
    }
}

#[cfg(not(unix))]
mod imp {
    use super::*;

    pub struct TerminationSignalGuard;

    impl TerminationSignalGuard {
        pub fn install() -> io::Result<Self> {
            Ok(Self)
        }

        pub fn triggered(&self) -> bool {
            false
        }

        pub fn signal(&self) -> Option<i32> {
            None
        }

        pub fn pending() -> Option<i32> {
            None
        }

        pub fn wait_stdin_ready(_timeout_ms: i32) -> io::Result<Option<bool>> {
            Ok(Some(true))
        }
    }

    pub fn open_directory_nofollow(_path: &Path) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "directory nofollow open requires Unix",
        ))
    }

    pub fn open_regular_file_nofollow(_path: &Path) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "regular file nofollow open requires Unix",
        ))
    }

    pub fn open_char_device_nofollow(_path: &Path) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "character device nofollow open requires Unix",
        ))
    }

    pub fn open_regular_file_nonblocking(path: &Path) -> io::Result<File> {
        if !std::fs::metadata(path)?.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        File::open(path)
    }

    pub fn is_path_writable(path: &Path) -> io::Result<bool> {
        Ok(!std::fs::metadata(path)?.permissions().readonly())
    }

    pub fn run_interactive_command_ignoring_sigint(
        command: &mut Command,
    ) -> io::Result<ExitStatus> {
        command.status()
    }
}

pub use imp::{
    TerminationSignalGuard, is_path_writable, open_char_device_nofollow, open_directory_nofollow,
    open_regular_file_nofollow, open_regular_file_nonblocking,
    run_interactive_command_ignoring_sigint,
};

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn termination_signal_guard_records_signal_and_restores_cleanly() {
        let guard = TerminationSignalGuard::install().unwrap();
        assert!(!guard.triggered());
        assert_eq!(guard.signal(), None);
        // SAFETY: sending SIGTERM to self while our handler is installed only sets the atomic flag.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
        assert!(guard.triggered());
        assert_eq!(guard.signal(), Some(libc::SIGTERM));
        drop(guard);

        let next = TerminationSignalGuard::install().unwrap();
        assert!(!next.triggered());
        assert_eq!(next.signal(), None);
    }

    #[test]
    fn step_by_step_nofollow_rejects_intermediate_and_leaf_symlinks() {
        use std::os::unix::fs::symlink;
        use std::path::PathBuf;

        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("anulus-nofollow-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let _clean = CleanDir(base.clone());
        let root = base.canonicalize().unwrap();
        let real_dir = root.join("real");
        let nested_dir = real_dir.join("nested");
        std::fs::create_dir_all(&nested_dir).unwrap();
        let real_file = nested_dir.join("report.md");
        std::fs::write(&real_file, "ok").unwrap();

        let dir_link = root.join("dir_link");
        symlink(&real_dir, &dir_link).unwrap();
        let file_link = nested_dir.join("file_link.md");
        symlink(&real_file, &file_link).unwrap();

        assert!(open_directory_nofollow(&nested_dir).is_ok());
        assert!(open_regular_file_nofollow(&real_file).is_ok());

        // Intermediate symlink component must be rejected (Linux returns ENOTDIR or ELOOP for O_DIRECTORY|O_NOFOLLOW).
        let err_dir = open_directory_nofollow(&dir_link.join("nested")).unwrap_err();
        assert!(
            matches!(err_dir.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)),
            "unexpected errno for intermediate symlink dir: {err_dir}"
        );
        let err_file = open_regular_file_nofollow(&dir_link.join("nested/report.md")).unwrap_err();
        assert!(
            matches!(err_file.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)),
            "unexpected errno for intermediate symlink file: {err_file}"
        );

        // Leaf symlink must be rejected.
        let err_leaf_dir = open_directory_nofollow(&dir_link).unwrap_err();
        assert!(
            matches!(
                err_leaf_dir.raw_os_error(),
                Some(libc::ELOOP | libc::ENOTDIR)
            ),
            "unexpected errno for leaf symlink dir: {err_leaf_dir}"
        );
        let err_leaf_file = open_regular_file_nofollow(&file_link).unwrap_err();
        assert_eq!(err_leaf_file.raw_os_error(), Some(libc::ELOOP));

        // Directory passed to open_regular_file_nofollow must be rejected.
        assert!(open_regular_file_nofollow(&nested_dir).is_err());
        // Regular file passed to open_directory_nofollow must be rejected.
        assert!(open_directory_nofollow(&real_file).is_err());
    }
}
