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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EngineControlPref {
    pub model_id: Option<String>,
    pub thought_level_id: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct UiPrefsFile {
    last_manual_engine: Option<String>,
    engines: BTreeMap<String, EngineControlPref>,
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

    pub fn save_engine_thought(&self, engine: &str, thought_level_id: &str, model_id: Option<&str>) {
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
    Some(UiPrefsFile {
        last_manual_engine,
        engines,
    })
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
