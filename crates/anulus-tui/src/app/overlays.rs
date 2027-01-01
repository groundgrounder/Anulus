//! State models for the frameless `Quick Jump`, `Statistics`, and `Settings` overlays.

use crate::theme::{PRESET_NAMES, preset_by_name, resolve_custom_theme_path};
use anulus_core::{
    HostDaemonConfig, ProfileDescriptions, SessionHistoryEntry, StatsReport, TuiConfig,
    config::DiscoveredProtocolAgent, ledger::Timestamp, routing::Profiles,
};
use chrono::DateTime;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use toml_edit::{DocumentMut, Item, Table, value as toml_value};

#[derive(Clone, Debug)]
pub enum OverlayState {
    QuickJump(QuickJumpState),
    Stats(Box<StatsState>),
    Settings(SettingsState),
}

// ── Quick Jump ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuickJumpKind {
    Command,
    Session,
    History,
    File,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuickJumpCommand {
    OpenSettings,
    OpenStats,
    CycleTheme,
    NewSession,
    Detach,
}

#[derive(Clone, Debug)]
pub enum QuickJumpTarget {
    Command(QuickJumpCommand),
    Session(String),
    History(Box<SessionHistoryEntry>),
    File(PathBuf),
}

#[derive(Clone, Debug)]
pub struct QuickJumpItem {
    pub kind: QuickJumpKind,
    pub label: String,
    pub detail: String,
    pub search_blob: String,
    pub target: QuickJumpTarget,
}

#[derive(Clone, Debug)]
pub struct QuickJumpState {
    pub query: String,
    pub items: Vec<QuickJumpItem>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    pub scroll: usize,
}

impl QuickJumpState {
    pub fn new(items: Vec<QuickJumpItem>) -> Self {
        let filtered = (0..items.len()).collect();
        Self {
            query: String::new(),
            items,
            filtered,
            selected: 0,
            scroll: 0,
        }
    }

    pub fn refilter(&mut self) {
        let needle = self.query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            self.filtered = (0..self.items.len()).collect();
        } else {
            let terms: Vec<&str> = needle.split_whitespace().collect();
            self.filtered = self
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| terms.iter().all(|t| item.search_blob.contains(t)))
                .map(|(idx, _)| idx)
                .collect();
        }
        self.selected = 0;
        self.scroll = 0;
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.filtered.len();
        if len == 0 {
            self.selected = 0;
            self.scroll = 0;
            return;
        }
        let len_i = len as isize;
        let next = (self.selected as isize + delta).rem_euclid(len_i) as usize;
        self.selected = next;
    }

    pub fn page_move(&mut self, delta: isize) {
        let len = self.filtered.len();
        if len == 0 {
            self.selected = 0;
            self.scroll = 0;
            return;
        }
        let max = len - 1;
        self.selected = (self.selected as isize + delta).clamp(0, max as isize) as usize;
    }

    pub fn select_first(&mut self) {
        self.selected = 0;
        self.scroll = 0;
    }

    pub fn select_last(&mut self) {
        self.selected = self.filtered.len().saturating_sub(1);
    }

    pub fn selected_item(&self) -> Option<&QuickJumpItem> {
        let idx = *self.filtered.get(self.selected)?;
        self.items.get(idx)
    }

    pub fn push_char(&mut self, ch: char) {
        self.query.push(ch);
        self.refilter();
    }

    pub fn backspace(&mut self) {
        if self.query.pop().is_some() {
            self.refilter();
        }
    }
}

// ── Statistics ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StatsTab {
    #[default]
    Families,
    Models,
    Tools,
    Workspaces,
}

impl StatsTab {
    pub const ALL: &'static [Self] = &[Self::Families, Self::Models, Self::Tools, Self::Workspaces];

    pub fn next(self) -> Self {
        match self {
            Self::Families => Self::Models,
            Self::Models => Self::Tools,
            Self::Tools => Self::Workspaces,
            Self::Workspaces => Self::Families,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Families => Self::Workspaces,
            Self::Models => Self::Families,
            Self::Tools => Self::Models,
            Self::Workspaces => Self::Tools,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StatsWindow {
    Days7,
    Days15,
    #[default]
    Days30,
    All,
}

impl StatsWindow {
    pub const ALL: &'static [Self] = &[Self::Days7, Self::Days15, Self::Days30, Self::All];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Days7 => "7d",
            Self::Days15 => "15d",
            Self::Days30 => "30d",
            Self::All => "all",
        }
    }

    pub fn start_timestamp(self) -> Option<Timestamp> {
        let days: i64 = match self {
            Self::Days7 => 7,
            Self::Days15 => 15,
            Self::Days30 => 30,
            Self::All => return None,
        };
        let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let start_secs = now_secs.saturating_sub(days * 86_400);
        DateTime::from_timestamp(start_secs, 0).map(|dt| dt.fixed_offset())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatsExportFormat {
    Markdown,
    Csv,
    Json,
}

impl StatsExportFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct StatsState {
    pub tab: StatsTab,
    pub window: StatsWindow,
    pub report: Option<StatsReport>,
    pub error: Option<String>,
    pub scroll: usize,
    pub last_export: Option<PathBuf>,
}

impl StatsState {
    pub fn row_count(&self) -> usize {
        let Some(report) = &self.report else {
            return 0;
        };
        match self.tab {
            StatsTab::Families => report.by_model_family.len(),
            StatsTab::Models => report.by_model.len(),
            StatsTab::Tools => report.by_engine.len(),
            StatsTab::Workspaces => report.by_workspace.len(),
        }
    }

    pub fn max_scroll(&self, visible_rows: usize) -> usize {
        self.row_count().saturating_sub(visible_rows)
    }

    pub fn clamp_scroll(&mut self, visible_rows: usize) {
        self.scroll = self.scroll.min(self.max_scroll(visible_rows));
    }
}

// ── Settings ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SettingsTab {
    #[default]
    Appearance,
    HostSync,
    Tools,
    Routing,
}

impl SettingsTab {
    pub const ALL: &'static [Self] =
        &[Self::Appearance, Self::HostSync, Self::Tools, Self::Routing];

    pub fn next(self) -> Self {
        match self {
            Self::Appearance => Self::HostSync,
            Self::HostSync => Self::Tools,
            Self::Tools => Self::Routing,
            Self::Routing => Self::Appearance,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Appearance => Self::Routing,
            Self::HostSync => Self::Appearance,
            Self::Tools => Self::HostSync,
            Self::Routing => Self::Tools,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ProbeStatus {
    Idle,
    Probing,
    Ok { server: String, model_count: usize },
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct ToolRow {
    pub id: String,
    pub configured: bool,
    pub discovered_path: Option<PathBuf>,
    pub probe: ProbeStatus,
}

#[derive(Clone, Debug)]
pub struct CustomThemeEditor {
    pub inherits: String,
    pub inherits_modified: bool,
    pub fields: Vec<(String, String)>,
    pub modified_fields: BTreeSet<String>,
    pub selected: usize,
    pub cursor: usize,
    pub scroll: usize,
    pub editing: bool,
    pub discard_armed: bool,
    pub error: Option<String>,
    pub original_doc: Option<DocumentMut>,
    initial_inherits: String,
    initial_fields: Vec<(String, String)>,
}

impl CustomThemeEditor {
    pub const PALETTE_KEYS: &'static [&'static str] = &[
        "bg", "mantle", "surface", "fg", "accent", "heading", "link", "ok", "warn", "err",
    ];

    pub fn load_or_default(config_dir: Option<&Path>) -> Self {
        Self::load_or_default_with_path(config_dir, None)
    }

    pub fn load_or_default_with_path(
        config_dir: Option<&Path>,
        config_path: Option<&Path>,
    ) -> Self {
        let mut inherits = "catppuccin_mocha".to_owned();
        let mut fields: Vec<(String, String)> = Self::PALETTE_KEYS
            .iter()
            .map(|k| ((*k).to_owned(), String::new()))
            .collect();
        let mut original_doc = None;
        let mut error = None;

        if let Some(path) = resolve_custom_theme_path(config_dir, config_path)
            && path.is_file()
        {
            match std::fs::read_to_string(&path) {
                Ok(raw) => match raw.parse::<DocumentMut>() {
                    Ok(doc) => {
                        if let Some(base) = doc.get("inherits").and_then(Item::as_str)
                            && preset_by_name(base).is_some()
                        {
                            inherits = base.to_owned();
                        }
                        if let Some(palette) = doc.get("palette").and_then(Item::as_table) {
                            for (k, v) in &mut fields {
                                if let Some(hex) = palette.get(k).and_then(Item::as_str) {
                                    *v = hex.to_owned();
                                }
                            }
                        }
                        original_doc = Some(doc);
                    }
                    Err(err) => {
                        error = Some(err.to_string());
                    }
                },
                Err(err) => {
                    error = Some(err.to_string());
                }
            }
        }

        let initial_inherits = inherits.clone();
        let initial_fields = fields.clone();
        Self {
            inherits,
            inherits_modified: false,
            fields,
            modified_fields: BTreeSet::new(),
            selected: 0,
            cursor: 0,
            scroll: 0,
            editing: false,
            discard_armed: false,
            error,
            original_doc,
            initial_inherits,
            initial_fields,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.inherits != self.initial_inherits || self.fields != self.initial_fields
    }

    pub fn select_row(&mut self, row: usize) {
        let clamped = row.min(self.fields.len());
        self.selected = clamped;
        self.editing = false;
        self.discard_armed = false;
        if clamped == 0 {
            self.cursor = 0;
        } else if let Some((_, val)) = self.fields.get(clamped - 1) {
            self.cursor = val.chars().count();
        }
    }

    pub fn active_value(&self) -> Option<&str> {
        if self.selected == 0 {
            None
        } else {
            self.fields.get(self.selected - 1).map(|(_, v)| v.as_str())
        }
    }

    fn mark_field_modified(&mut self, idx: usize) {
        if let Some((key, value)) = self.fields.get(idx) {
            let init_val = self
                .initial_fields
                .get(idx)
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            if value == init_val {
                self.modified_fields.remove(key);
            } else {
                self.modified_fields.insert(key.clone());
            }
        }
    }

    pub fn cycle_inherits(&mut self, forward: bool) {
        let idx = PRESET_NAMES
            .iter()
            .position(|name| *name == self.inherits)
            .unwrap_or(0);
        let len = PRESET_NAMES.len();
        let next = if forward {
            (idx + 1) % len
        } else {
            (idx + len - 1) % len
        };
        self.inherits = PRESET_NAMES[next].to_owned();
        self.inherits_modified = self.inherits != self.initial_inherits;
        self.discard_armed = false;
    }

    pub fn move_cursor_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_cursor_right(&mut self) {
        if let Some(val) = self.active_value() {
            let len = val.chars().count();
            self.cursor = (self.cursor + 1).min(len);
        }
    }

    pub fn move_cursor_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_cursor_end(&mut self) {
        if let Some(val) = self.active_value() {
            self.cursor = val.chars().count();
        }
    }

    pub fn insert_hex_char(&mut self, ch: char) {
        if self.selected == 0 {
            return;
        }
        let field_idx = self.selected - 1;
        if let Some((_, val)) = self.fields.get_mut(field_idx) {
            let char_len = val.chars().count();
            if char_len >= 7 {
                return;
            }
            let pos = self.cursor.min(char_len);
            let byte_pos = char_to_byte_idx(val, pos);
            val.insert(byte_pos, ch);
            self.cursor = pos + 1;
            self.editing = true;
            self.discard_armed = false;
            self.error = None;
        }
        self.mark_field_modified(field_idx);
    }

    pub fn backspace_char(&mut self) {
        if self.selected == 0 || self.cursor == 0 {
            return;
        }
        let field_idx = self.selected - 1;
        if let Some((_, val)) = self.fields.get_mut(field_idx) {
            let char_len = val.chars().count();
            let pos = self.cursor.min(char_len);
            if pos == 0 {
                return;
            }
            let start = char_to_byte_idx(val, pos - 1);
            let end = char_to_byte_idx(val, pos);
            val.drain(start..end);
            self.cursor = pos - 1;
            self.editing = true;
            self.discard_armed = false;
        }
        self.mark_field_modified(field_idx);
    }

    pub fn delete_char(&mut self) {
        if self.selected == 0 {
            return;
        }
        let field_idx = self.selected - 1;
        if let Some((_, val)) = self.fields.get_mut(field_idx) {
            let char_len = val.chars().count();
            let pos = self.cursor.min(char_len);
            if pos >= char_len {
                return;
            }
            let start = char_to_byte_idx(val, pos);
            let end = char_to_byte_idx(val, pos + 1);
            val.drain(start..end);
            self.editing = true;
            self.discard_armed = false;
        }
        self.mark_field_modified(field_idx);
    }

    pub fn paste_hex(&mut self, raw: &str) -> bool {
        if self.selected == 0 {
            return false;
        }
        let filtered: String = raw
            .chars()
            .filter(|ch| *ch == '#' || ch.is_ascii_hexdigit())
            .collect();
        if filtered.is_empty() {
            return false;
        }
        let field_idx = self.selected - 1;
        if let Some((_, val)) = self.fields.get_mut(field_idx) {
            self.editing = true;
            self.discard_armed = false;
            self.error = None;
            if filtered.starts_with('#') {
                val.clear();
                self.cursor = 0;
            }
            for ch in filtered.chars() {
                if val.chars().count() >= 7 {
                    break;
                }
                let pos = self.cursor.min(val.chars().count());
                let byte_pos = char_to_byte_idx(val, pos);
                val.insert(byte_pos, ch);
                self.cursor = pos + 1;
            }
        }
        self.mark_field_modified(field_idx);
        true
    }

    /// Re-sync baseline tracking when programmatic test code edits `fields` directly.
    fn effectively_modified(&self, key: &str, value: &str) -> bool {
        if self.modified_fields.contains(key) {
            return true;
        }
        self.initial_fields
            .iter()
            .find(|(k, _)| k == key)
            .is_some_and(|(_, init)| init != value)
    }

    /// Serialize the theme while preserving every untouched table, key, and comment.
    pub fn to_toml(&self) -> String {
        let mut doc = self.original_doc.clone().unwrap_or_default();
        if self.inherits_modified
            || self.inherits != self.initial_inherits
            || !doc.contains_key("inherits")
        {
            doc["inherits"] = toml_value(self.inherits.as_str());
        }

        let any_palette_edit = self
            .fields
            .iter()
            .any(|(k, v)| self.effectively_modified(k, v));
        if any_palette_edit || self.original_doc.is_none() {
            if !doc.contains_key("palette") {
                doc.insert("palette", Item::Table(Table::new()));
            }
            if let Some(palette) = doc.get_mut("palette").and_then(Item::as_table_mut) {
                for (key, value) in &self.fields {
                    if !self.effectively_modified(key, value) && self.original_doc.is_some() {
                        continue;
                    }
                    let trimmed = value.trim();
                    if trimmed.is_empty() {
                        palette.remove(key);
                    } else {
                        palette.insert(key, toml_value(trimmed));
                    }
                }
            }
        }

        doc.to_string()
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(b, _)| b)
}

#[derive(Clone, Debug)]
pub struct SettingsState {
    pub tab: SettingsTab,
    pub selected: usize,
    pub scroll: usize,
    pub tui_draft: TuiConfig,
    pub host_draft: HostDaemonConfig,
    pub theme_options: Vec<String>,
    pub tools: Vec<ToolRow>,
    pub profiles: Profiles,
    pub profile_descriptions: ProfileDescriptions,
    pub routing_profile_idx: usize,
    pub routing_candidate_idx: usize,
    pub routing_scroll: usize,
    pub custom_theme_editor: Option<Box<CustomThemeEditor>>,
}

impl SettingsState {
    pub fn build_tools(
        configured_ids: &[String],
        discovered: Vec<DiscoveredProtocolAgent>,
        probes: &BTreeMap<String, ProbeStatus>,
    ) -> Vec<ToolRow> {
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();
        for id in configured_ids {
            let disc = discovered.iter().find(|d| d.id == *id);
            rows.push(ToolRow {
                id: id.clone(),
                configured: true,
                discovered_path: disc.map(|d| d.resolved_path.clone()),
                probe: probes.get(id).cloned().unwrap_or(ProbeStatus::Idle),
            });
            seen.insert(id.clone());
        }
        for agent in discovered {
            if seen.insert(agent.id.clone()) {
                let probe = probes.get(&agent.id).cloned().unwrap_or(ProbeStatus::Idle);
                rows.push(ToolRow {
                    id: agent.id,
                    configured: false,
                    discovered_path: Some(agent.resolved_path),
                    probe,
                });
            }
        }
        rows
    }

    pub fn profile_keys(&self) -> Vec<String> {
        self.profiles.keys().cloned().collect()
    }
}
