use std::fs::File;
use std::io;
use std::path::Path;

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Mutex, MutexGuard};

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
        _lock: MutexGuard<'static, ()>,
    }

    impl TerminationSignalGuard {
        pub fn install() -> io::Result<Self> {
            let lock = INSTALL_LOCK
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
            Ok(Self {
                previous,
                _lock: lock,
            })
        }

        pub fn triggered(&self) -> bool {
            TERMINATION_SIGNAL.load(Ordering::Acquire) != 0
        }

        pub fn signal(&self) -> Option<i32> {
            let signal = TERMINATION_SIGNAL.load(Ordering::Acquire);
            (signal != 0).then_some(signal)
        }
    }

    impl Drop for TerminationSignalGuard {
        fn drop(&mut self) {
            for (signal, old_action) in self.previous.drain(..).rev() {
                // SAFETY: restoring previously saved valid sigaction.
                unsafe {
                    libc::sigaction(signal, &old_action, std::ptr::null_mut());
                }
            }
            TERMINATION_SIGNAL.store(0, Ordering::SeqCst);
        }
    }

    pub fn open_directory_nofollow(path: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
    }

    pub fn open_char_device_nofollow(path: &Path) -> io::Result<File> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)?;
        if !file.metadata()?.file_type().is_char_device() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a character device",
            ));
        }
        Ok(file)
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
    }

    pub fn open_directory_nofollow(_path: &Path) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "directory nofollow open requires Unix",
        ))
    }

    pub fn open_char_device_nofollow(_path: &Path) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "character device nofollow open requires Unix",
        ))
    }
}

pub use imp::{TerminationSignalGuard, open_char_device_nofollow, open_directory_nofollow};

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
}
