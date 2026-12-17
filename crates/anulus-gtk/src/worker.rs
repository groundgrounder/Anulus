use anulus_core::{AnulusHost, Config, orchestrator::HostOptions};
use std::{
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
        let host = Arc::new(AnulusHost::new(config, options).map_err(problem)?);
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
}

pub fn problem(error: impl std::fmt::Display) -> String {
    error.to_string()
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
