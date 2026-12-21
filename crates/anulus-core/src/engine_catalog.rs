//! Local persistent cache for engine-reported models and thought levels.

use crate::orchestrator::{HostError, RuntimeOutputFilter};
use anulus_agent::{ModelOption, SessionControls, ThoughtLevelOption};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

type Result<T> = std::result::Result<T, HostError>;

const CATALOG_FILENAME: &str = "engine_catalog.json";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EngineCatalogEntry {
    pub engine: String,
    pub models: Vec<ModelOption>,
    pub thought_levels: Vec<ThoughtLevelOption>,
    pub updated_at_ms: i64,
}

/// Thread-safe cache storing engine model/thought catalogs with atomic `0o600` persistence.
pub struct EngineCatalogStore {
    path: Option<PathBuf>,
    io_lock: Mutex<()>,
    entries: Mutex<BTreeMap<String, EngineCatalogEntry>>,
    next_probe_epoch: AtomicU64,
    active_probe_epochs: Mutex<BTreeMap<String, u64>>,
}

impl EngineCatalogStore {
    /// Open a catalog store under `data_dir`, or operate purely in memory when `None`.
    ///
    /// Missing or unparseable catalog files never fail startup; the store falls back
    /// to an empty map and allows subsequent writes to recover the file.
    pub fn open(data_dir: Option<&Path>) -> Self {
        let path = data_dir.map(|dir| dir.join(CATALOG_FILENAME));
        let entries = path.as_deref().map(load_catalog).unwrap_or_default();
        Self {
            path,
            io_lock: Mutex::new(()),
            entries: Mutex::new(entries),
            next_probe_epoch: AtomicU64::new(1),
            active_probe_epochs: Mutex::new(BTreeMap::new()),
        }
    }

    /// Allocate a strictly increasing epoch for an explicit catalog probe of `engine`.
    pub fn begin_probe(&self, engine: &str) -> u64 {
        let mut epochs = self.active_probe_epochs.lock().unwrap();
        let epoch = self.next_probe_epoch.fetch_add(1, Ordering::AcqRel);
        epochs.insert(engine.to_owned(), epoch);
        epoch
    }

    /// Return whether `epoch` is still the latest active probe epoch for `engine`.
    pub fn is_probe_current(&self, engine: &str, epoch: u64) -> bool {
        self.active_probe_epochs
            .lock()
            .unwrap()
            .get(engine)
            .copied()
            == Some(epoch)
    }

    /// Return the current active probe epoch for `engine`, if any.
    pub fn active_probe_epoch(&self, engine: &str) -> Option<u64> {
        self.active_probe_epochs
            .lock()
            .unwrap()
            .get(engine)
            .copied()
    }

    /// Clear the active probe epoch for `engine` only if it still matches `epoch`.
    pub fn clear_probe_epoch(&self, engine: &str, epoch: u64) {
        let mut epochs = self.active_probe_epochs.lock().unwrap();
        if epochs.get(engine).copied() == Some(epoch) {
            epochs.remove(engine);
        }
    }

    /// Permanently invalidate all in-flight explicit catalog probes.
    pub fn invalidate_probes(&self) {
        let mut epochs = self.active_probe_epochs.lock().unwrap();
        let _ = self.next_probe_epoch.fetch_add(1, Ordering::AcqRel);
        epochs.clear();
    }

    /// Return all cached entries sorted lexicographically by engine ID, scrubbed via `filter`.
    pub fn list(&self, filter: &RuntimeOutputFilter) -> Vec<EngineCatalogEntry> {
        self.entries
            .lock()
            .unwrap()
            .values()
            .cloned()
            .map(|mut entry| {
                scrub_entry(&mut entry, filter);
                entry
            })
            .collect()
    }

    /// Record a session's controls for `engine` if `controls.models` is non-empty.
    ///
    /// Empty model lists return `Ok(None)` without modifying existing cache entries.
    pub fn record(
        &self,
        engine: &str,
        controls: &SessionControls,
        filter: &RuntimeOutputFilter,
    ) -> Result<Option<EngineCatalogEntry>> {
        if controls.models.is_empty() {
            return Ok(None);
        }
        let models = controls
            .models
            .iter()
            .map(|model| scrub_model(model, filter))
            .collect();
        let thought_levels = controls
            .thought_levels
            .iter()
            .map(|level| scrub_thought_level(level, filter))
            .collect();
        self.record_scrubbed(engine, models, thought_levels)
    }

    /// Passive update for normal sessions: skips disk I/O when the scrubbed
    /// models and thought levels match the currently cached entry.
    pub fn record_if_changed(
        &self,
        engine: &str,
        controls: &SessionControls,
        filter: &RuntimeOutputFilter,
    ) -> Result<Option<EngineCatalogEntry>> {
        if controls.models.is_empty() {
            return Ok(None);
        }
        let models: Vec<_> = controls
            .models
            .iter()
            .map(|model| scrub_model(model, filter))
            .collect();
        let thought_levels: Vec<_> = controls
            .thought_levels
            .iter()
            .map(|level| scrub_thought_level(level, filter))
            .collect();
        {
            let entries = self.entries.lock().unwrap();
            if let Some(existing) = entries.get(engine)
                && existing.models == models
                && existing.thought_levels == thought_levels
            {
                return Ok(None);
            }
        }
        self.record_scrubbed(engine, models, thought_levels)
    }

    /// Record an explicit probe's controls for `engine` only if `epoch` is still current.
    ///
    /// Serializes disk persistence via `io_lock` and the catalog `.lock` file without holding
    /// in-memory mutexes across filesystem I/O, re-verifying the probe epoch before reading and
    /// again after staging/`sync_all` prior to atomic persistence. Stale or invalidated probes
    /// return a cancellation error without touching the persisted or in-memory cache.
    pub fn record_probe(
        &self,
        engine: &str,
        epoch: u64,
        controls: &SessionControls,
        filter: &RuntimeOutputFilter,
    ) -> Result<Option<EngineCatalogEntry>> {
        if !self.is_probe_current(engine, epoch) {
            return Err(HostError::operation("engine catalog probe cancelled"));
        }
        if controls.models.is_empty() {
            return Ok(None);
        }
        let models = controls
            .models
            .iter()
            .map(|model| scrub_model(model, filter))
            .collect();
        let thought_levels = controls
            .thought_levels
            .iter()
            .map(|level| scrub_thought_level(level, filter))
            .collect();
        self.record_scrubbed_with_epoch(engine, models, thought_levels, Some(epoch))
    }

    fn record_scrubbed(
        &self,
        engine: &str,
        models: Vec<ModelOption>,
        thought_levels: Vec<ThoughtLevelOption>,
    ) -> Result<Option<EngineCatalogEntry>> {
        self.record_scrubbed_with_epoch(engine, models, thought_levels, None)
    }

    fn record_scrubbed_with_epoch(
        &self,
        engine: &str,
        models: Vec<ModelOption>,
        thought_levels: Vec<ThoughtLevelOption>,
        probe_epoch: Option<u64>,
    ) -> Result<Option<EngineCatalogEntry>> {
        if engine.trim().is_empty() {
            return Err(HostError::invalid("engine id must not be blank"));
        }
        let entry = EngineCatalogEntry {
            engine: engine.to_owned(),
            models,
            thought_levels,
            updated_at_ms: DateTime::<Utc>::from(SystemTime::now()).timestamp_millis(),
        };
        if let Some(path) = &self.path {
            let _io_guard = self.io_lock.lock().unwrap();
            let directory = path.parent().expect("catalog storage directory");
            fs::create_dir_all(directory).map_err(HostError::operation)?;
            let lock = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(path.with_extension("lock"))
                .map_err(HostError::operation)?;
            lock.lock().map_err(HostError::operation)?;
            if let Some(epoch) = probe_epoch
                && !self.is_probe_current(engine, epoch)
            {
                return Err(HostError::operation("engine catalog probe cancelled"));
            }
            let mut merged = load_catalog(path);
            merged.insert(entry.engine.clone(), entry.clone());
            let staged = stage_catalog_file(directory, &merged)?;
            if let Some(epoch) = probe_epoch
                && !self.is_probe_current(engine, epoch)
            {
                return Err(HostError::operation("engine catalog probe cancelled"));
            }
            staged
                .persist(path)
                .map_err(|error| HostError::operation(error.error))?;
            *self.entries.lock().unwrap() = merged;
        } else {
            let _epoch_guard = if let Some(epoch) = probe_epoch {
                let epochs = self.active_probe_epochs.lock().unwrap();
                if epochs.get(engine).copied() != Some(epoch) {
                    return Err(HostError::operation("engine catalog probe cancelled"));
                }
                Some(epochs)
            } else {
                None
            };
            self.entries
                .lock()
                .unwrap()
                .insert(entry.engine.clone(), entry.clone());
        }
        Ok(Some(entry))
    }
}

fn load_catalog(path: &Path) -> BTreeMap<String, EngineCatalogEntry> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return BTreeMap::new(),
        Err(_) => return BTreeMap::new(),
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn stage_catalog_file(
    directory: &Path,
    entries: &BTreeMap<String, EngineCatalogEntry>,
) -> Result<tempfile::NamedTempFile> {
    let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(HostError::operation)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(HostError::operation)?;
    serde_json::to_writer(&mut staged, entries).map_err(HostError::operation)?;
    staged.write_all(b"\n").map_err(HostError::operation)?;
    staged.as_file().sync_all().map_err(HostError::operation)?;
    Ok(staged)
}

fn scrub_thought_level(
    level: &ThoughtLevelOption,
    filter: &RuntimeOutputFilter,
) -> ThoughtLevelOption {
    ThoughtLevelOption {
        id: filter.text(level.id.clone()),
        name: filter.text(level.name.clone()),
        description: level
            .description
            .as_ref()
            .map(|text| filter.text(text.clone())),
    }
}

fn scrub_model(model: &ModelOption, filter: &RuntimeOutputFilter) -> ModelOption {
    ModelOption {
        id: filter.text(model.id.clone()),
        name: filter.text(model.name.clone()),
        description: model
            .description
            .as_ref()
            .map(|text| filter.text(text.clone())),
        thought_levels: model
            .thought_levels
            .iter()
            .map(|level| scrub_thought_level(level, filter))
            .collect(),
        default_thought_level_id: model
            .default_thought_level_id
            .as_ref()
            .map(|text| filter.text(text.clone())),
    }
}

fn scrub_entry(entry: &mut EngineCatalogEntry, filter: &RuntimeOutputFilter) {
    for model in &mut entry.models {
        *model = scrub_model(model, filter);
    }
    for level in &mut entry.thought_levels {
        *level = scrub_thought_level(level, filter);
    }
}
