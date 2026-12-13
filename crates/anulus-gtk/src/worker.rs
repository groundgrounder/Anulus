use anulus_core::{AnulusHost, Config, orchestrator::HostOptions};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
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
    input: mpsc::Sender<(String, Vec<u8>)>,
}

pub struct Backend {
    pub host: Option<Arc<AnulusHost>>,
    shared_host: Arc<Mutex<Option<Arc<AnulusHost>>>>,
    pub config_path: PathBuf,
}

pub struct Choices {
    pub profiles: Vec<String>,
    pub engines: Vec<String>,
}

impl Backend {
    pub fn start(&mut self, config_path: PathBuf, home: &Path) -> Outcome<Choices> {
        self.config_path = config_path;
        let config = Config::load(&self.config_path, home).map_err(problem)?;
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
        let mut options = HostOptions::new(
            host_id,
            local_path("ANULUS_CLI", "anulus")?,
            local_path("ANULUS_SKILLS", "workflow/skills")?,
        );
        options.pty_size.cols = 72;
        options.pty_size.rows = 36;
        let host = Arc::new(AnulusHost::new(config, options).map_err(problem)?);
        *self.shared_host.lock().unwrap() = Some(host.clone());
        self.host = Some(host);
        Ok(choices)
    }

    pub fn clear_host(&mut self) {
        *self.shared_host.lock().unwrap() = None;
        drop(self.host.take());
    }

    pub fn host(&self) -> Outcome<&AnulusHost> {
        self.host
            .as_deref()
            .ok_or_else(|| "host unavailable".to_owned())
    }
}

pub fn problem(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Worker {
    pub fn new() -> Self {
        let (jobs_tx, jobs_rx) = mpsc::channel::<Job>();
        let (input_tx, input_rx) = mpsc::channel::<(String, Vec<u8>)>();
        let shared_host: Arc<Mutex<Option<Arc<AnulusHost>>>> = Arc::new(Mutex::new(None));
        let input_host = shared_host.clone();
        thread::Builder::new()
            .name("anulus-input".into())
            .spawn(move || {
                for (session, data) in input_rx {
                    let host = input_host.lock().unwrap().clone();
                    if let Some(host) = host {
                        let _ = host.write_user(&session, &data);
                    }
                }
            })
            .expect("start input worker");
        thread::Builder::new()
            .name("anulus-desktop".into())
            .spawn(move || {
                let mut state = Backend {
                    host: None,
                    shared_host,
                    config_path: PathBuf::new(),
                };
                for request in jobs_rx {
                    request(&mut state);
                }
            })
            .expect("start desktop worker");
        Self {
            jobs: jobs_tx,
            input: input_tx,
        }
    }

    pub fn write_input(&self, session: String, data: Vec<u8>) {
        let _ = self.input.send((session, data));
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
