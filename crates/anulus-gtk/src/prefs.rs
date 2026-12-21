use crate::worker::LaunchEnv;
use serde_json::{Map, Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::{self, DirBuilder},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

const PREFS_VERSION: u64 = 1;
pub const MAX_SESSION_PREFS: usize = 200;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EngineControlPref {
    pub model_id: Option<String>,
    pub thought_level_id: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct SessionControlRecord {
    pref: EngineControlPref,
    seq: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct UiPrefsFile {
    last_manual_engine: Option<String>,
    engines: BTreeMap<String, EngineControlPref>,
    sessions: BTreeMap<String, SessionControlRecord>,
    next_session_seq: u64,
}

pub fn resolve_ui_prefs_path(env: &LaunchEnv, is_test_build: bool) -> Option<PathBuf> {
    if let Some(raw) = env.xdg_data_home.as_deref()
        && let Ok(base) = crate::worker::expand_and_absolutize(raw, &env.home, &env.cwd)
    {
        return Some(base.join("anulus").join("ui-prefs.json"));
    }
    if env.isolated_test || is_test_build {
        return None;
    }
    Some(
        env.home
            .join(".local")
            .join("share")
            .join("anulus")
            .join("ui-prefs.json"),
    )
}

pub struct UiPrefsStore {
    path: Option<PathBuf>,
    state: RefCell<UiPrefsFile>,
}

impl UiPrefsStore {
    pub fn open_for_home(home: &Path) -> Self {
        let path = LaunchEnv::from_system(home)
            .ok()
            .and_then(|env| resolve_ui_prefs_path(&env, cfg!(test)));
        Self::open_path(path)
    }

    pub fn open_path(path: Option<PathBuf>) -> Self {
        let initial = path
            .as_deref()
            .and_then(load_prefs_file)
            .unwrap_or_default();
        Self {
            path,
            state: RefCell::new(initial),
        }
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::open_path(None)
    }

    #[cfg(test)]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn last_manual_engine(&self) -> Option<String> {
        self.state.borrow().last_manual_engine.clone()
    }

    pub fn set_last_manual_engine(&self, engine: &str) {
        let trimmed = engine.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut state = self.state.borrow_mut();
        if state.last_manual_engine.as_deref() == Some(trimmed) {
            return;
        }
        state.last_manual_engine = Some(trimmed.to_owned());
        self.persist_locked(&state);
    }

    pub fn engine_controls(&self, engine: &str) -> Option<EngineControlPref> {
        let trimmed = engine.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.state.borrow().engines.get(trimmed).cloned()
    }

    pub fn session_controls(&self, session_id: &str) -> Option<EngineControlPref> {
        let trimmed = session_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.state
            .borrow()
            .sessions
            .get(trimmed)
            .map(|record| record.pref.clone())
    }

    pub fn save_session_controls(
        &self,
        session_id: &str,
        model_id: Option<&str>,
        thought_level_id: Option<&str>,
    ) {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return;
        }
        let model_id = model_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let thought_level_id = thought_level_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        if model_id.is_none() && thought_level_id.is_none() {
            return;
        }
        let next_pref = EngineControlPref {
            model_id,
            thought_level_id,
        };
        let mut state = self.state.borrow_mut();
        if state
            .sessions
            .get(session_id)
            .is_some_and(|existing| existing.pref == next_pref)
        {
            return;
        }
        state.next_session_seq = state.next_session_seq.saturating_add(1);
        let seq = state.next_session_seq;
        state.sessions.insert(
            session_id.to_owned(),
            SessionControlRecord {
                pref: next_pref,
                seq,
            },
        );
        trim_sessions(&mut state.sessions);
        self.persist_locked(&state);
    }

    #[cfg(test)]
    pub fn session_controls_len(&self) -> usize {
        self.state.borrow().sessions.len()
    }

    pub fn save_engine_model(
        &self,
        engine: &str,
        model_id: &str,
        thought_level_id: Option<&str>,
        clear_thought_if_unsupported: bool,
    ) {
        let engine = engine.trim();
        let model_id = model_id.trim();
        if engine.is_empty() || model_id.is_empty() {
            return;
        }
        let mut state = self.state.borrow_mut();
        let entry = state.engines.entry(engine.to_owned()).or_default();
        let mut changed = false;
        if entry.model_id.as_deref() != Some(model_id) {
            entry.model_id = Some(model_id.to_owned());
            changed = true;
        }
        if let Some(thought) = thought_level_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if entry.thought_level_id.as_deref() != Some(thought) {
                entry.thought_level_id = Some(thought.to_owned());
                changed = true;
            }
        } else if clear_thought_if_unsupported && entry.thought_level_id.is_some() {
            entry.thought_level_id = None;
            changed = true;
        }
        if changed {
            self.persist_locked(&state);
        }
    }

    pub fn save_engine_thought(
        &self,
        engine: &str,
        thought_level_id: &str,
        model_id: Option<&str>,
    ) {
        let engine = engine.trim();
        let thought_level_id = thought_level_id.trim();
        if engine.is_empty() || thought_level_id.is_empty() {
            return;
        }
        let mut state = self.state.borrow_mut();
        let entry = state.engines.entry(engine.to_owned()).or_default();
        let mut changed = false;
        if let Some(model) = model_id.map(str::trim).filter(|value| !value.is_empty())
            && entry.model_id.as_deref() != Some(model)
        {
            entry.model_id = Some(model.to_owned());
            changed = true;
        }
        if entry.thought_level_id.as_deref() != Some(thought_level_id) {
            entry.thought_level_id = Some(thought_level_id.to_owned());
            changed = true;
        }
        if changed {
            self.persist_locked(&state);
        }
    }

    fn persist_locked(&self, state: &UiPrefsFile) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        let _ = write_prefs_atomic(path, state);
    }
}

fn nonblank_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn decode_prefs(raw: &[u8]) -> Option<UiPrefsFile> {
    let value = serde_json::from_slice::<Value>(raw).ok()?;
    if value.get("version").and_then(Value::as_u64) != Some(PREFS_VERSION) {
        return None;
    }
    let last_manual_engine = nonblank_str(value.get("last_manual_engine"));
    let mut engines = BTreeMap::new();
    if let Some(map) = value.get("engines").and_then(Value::as_object) {
        for (engine_id, entry) in map {
            let key = engine_id.trim();
            if key.is_empty() {
                continue;
            }
            let model_id = nonblank_str(entry.get("model_id"));
            let thought_level_id = nonblank_str(entry.get("thought_level_id"));
            if model_id.is_some() || thought_level_id.is_some() {
                engines.insert(
                    key.to_owned(),
                    EngineControlPref {
                        model_id,
                        thought_level_id,
                    },
                );
            }
        }
    }
    let mut sessions = BTreeMap::new();
    let mut next_session_seq = 0u64;
    if let Some(map) = value.get("sessions").and_then(Value::as_object) {
        for (session_id, entry) in map {
            let key = session_id.trim();
            if key.is_empty() {
                continue;
            }
            let model_id = nonblank_str(entry.get("model_id"));
            let thought_level_id = nonblank_str(entry.get("thought_level_id"));
            if model_id.is_some() || thought_level_id.is_some() {
                let seq = entry.get("seq").and_then(Value::as_u64).unwrap_or_else(|| {
                    next_session_seq = next_session_seq.saturating_add(1);
                    next_session_seq
                });
                next_session_seq = next_session_seq.max(seq);
                sessions.insert(
                    key.to_owned(),
                    SessionControlRecord {
                        pref: EngineControlPref {
                            model_id,
                            thought_level_id,
                        },
                        seq,
                    },
                );
            }
        }
    }
    trim_sessions(&mut sessions);
    Some(UiPrefsFile {
        last_manual_engine,
        engines,
        sessions,
        next_session_seq,
    })
}

fn trim_sessions(sessions: &mut BTreeMap<String, SessionControlRecord>) {
    if sessions.len() <= MAX_SESSION_PREFS {
        return;
    }
    let mut ordered: Vec<(u64, String)> = sessions
        .iter()
        .map(|(id, record)| (record.seq, id.clone()))
        .collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let overflow = sessions.len() - MAX_SESSION_PREFS;
    for (_, id) in ordered.into_iter().take(overflow) {
        sessions.remove(&id);
    }
}

fn encode_prefs(prefs: &UiPrefsFile) -> Value {
    let mut root = Map::new();
    root.insert("version".into(), json!(PREFS_VERSION));
    if let Some(engine) = &prefs.last_manual_engine {
        root.insert("last_manual_engine".into(), Value::String(engine.clone()));
    }
    let mut engines = Map::new();
    for (engine_id, entry) in &prefs.engines {
        let mut obj = Map::new();
        if let Some(model_id) = &entry.model_id {
            obj.insert("model_id".into(), Value::String(model_id.clone()));
        }
        if let Some(thought_level_id) = &entry.thought_level_id {
            obj.insert(
                "thought_level_id".into(),
                Value::String(thought_level_id.clone()),
            );
        }
        if !obj.is_empty() {
            engines.insert(engine_id.clone(), Value::Object(obj));
        }
    }
    root.insert("engines".into(), Value::Object(engines));
    if !prefs.sessions.is_empty() {
        let mut sessions = Map::new();
        for (session_id, record) in &prefs.sessions {
            let mut obj = Map::new();
            if let Some(model_id) = &record.pref.model_id {
                obj.insert("model_id".into(), Value::String(model_id.clone()));
            }
            if let Some(thought_level_id) = &record.pref.thought_level_id {
                obj.insert(
                    "thought_level_id".into(),
                    Value::String(thought_level_id.clone()),
                );
            }
            if !obj.is_empty() {
                obj.insert("seq".into(), json!(record.seq));
                sessions.insert(session_id.clone(), Value::Object(obj));
            }
        }
        if !sessions.is_empty() {
            root.insert("sessions".into(), Value::Object(sessions));
        }
    }
    Value::Object(root)
}

fn load_prefs_file(path: &Path) -> Option<UiPrefsFile> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(_) => return None,
    };
    decode_prefs(&bytes)
}

fn write_prefs_atomic(path: &Path, prefs: &UiPrefsFile) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "missing parent directory"))?;
    match DirBuilder::new().recursive(true).mode(0o700).create(parent) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    let encoded = encode_prefs(prefs);
    serde_json::to_writer_pretty(&mut staged, &encoded)
        .map_err(|error| std::io::Error::new(ErrorKind::InvalidData, error))?;
    staged.write_all(b"\n")?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}
