//! State models for the frameless `Quick Jump`, `Statistics`, and `Settings` overlays.

use crate::theme::{PRESET_NAMES, preset_by_name};
use anulus_core::{
    HostDaemonConfig, ProfileDescriptions, SessionHistoryEntry, StatsReport, TuiConfig,
    config::DiscoveredProtocolAgent, ledger::Timestamp, routing::Profiles,
};
use chrono::DateTime;
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug)]
pub enum OverlayState {
    QuickJump(QuickJumpState),
    Stats(Box<StatsState>),
    Settings(SettingsState),
}

// ── Quick Jump ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuickJumpKind {
    Session,
    History,
    File,
}

#[derive(Clone, Debug)]
pub enum QuickJumpTarget {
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
        if self.filtered.is_empty() {
            self.selected = 0;
            return;
        }
        let max = self.filtered.len() - 1;
        self.selected = (self.selected as isize + delta).clamp(0, max as isize) as usize;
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
    pub fields: Vec<(String, String)>,
    pub selected: usize,
    pub editing: bool,
    pub error: Option<String>,
}

impl CustomThemeEditor {
    pub const PALETTE_KEYS: &'static [&'static str] = &[
        "bg", "mantle", "surface", "fg", "accent", "heading", "link", "ok", "warn", "err",
    ];

    pub fn load_or_default(config_dir: Option<&Path>) -> Self {
        let mut inherits = "catppuccin_mocha".to_owned();
        let mut fields: Vec<(String, String)> = Self::PALETTE_KEYS
            .iter()
            .map(|k| ((*k).to_owned(), String::new()))
            .collect();
        if let Some(dir) = config_dir {
            let path = dir.join("themes").join("custom.toml");
            if let Ok(raw) = std::fs::read_to_string(&path)
                && let Ok(table) = raw.parse::<toml::Table>()
            {
                if let Some(base) = table.get("inherits").and_then(toml::Value::as_str)
                    && preset_by_name(base).is_some()
                {
                    inherits = base.to_owned();
                }
                if let Some(palette) = table.get("palette").and_then(toml::Value::as_table) {
                    for (k, v) in &mut fields {
                        if let Some(hex) = palette.get(k).and_then(toml::Value::as_str) {
                            *v = hex.to_owned();
                        }
                    }
                }
            }
        }
        Self {
            inherits,
            fields,
            selected: 0,
            editing: false,
            error: None,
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
    }

    pub fn to_toml(&self) -> String {
        let mut out = format!("inherits = \"{}\"\n\n[palette]\n", self.inherits);
        for (key, value) in &self.fields {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                out.push_str(&format!("{key} = \"{trimmed}\"\n"));
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
pub struct SettingsState {
    pub tab: SettingsTab,
    pub selected: usize,
    pub tui_draft: TuiConfig,
    pub host_draft: HostDaemonConfig,
    pub tools: Vec<ToolRow>,
    pub profiles: Profiles,
    pub profile_descriptions: ProfileDescriptions,
    pub routing_profile_idx: usize,
    pub routing_candidate_idx: usize,
    pub custom_theme_editor: Option<CustomThemeEditor>,
    pub notice: Option<String>,
}

impl SettingsState {
    pub fn build_tools(
        configured_ids: &[String],
        discovered: Vec<DiscoveredProtocolAgent>,
    ) -> Vec<ToolRow> {
        let mut rows = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for id in configured_ids {
            let disc = discovered.iter().find(|d| d.id == *id);
            rows.push(ToolRow {
                id: id.clone(),
                configured: true,
                discovered_path: disc.map(|d| d.resolved_path.clone()),
                probe: ProbeStatus::Idle,
            });
            seen.insert(id.clone());
        }
        for agent in discovered {
            if seen.insert(agent.id.clone()) {
                rows.push(ToolRow {
                    id: agent.id,
                    configured: false,
                    discovered_path: Some(agent.resolved_path),
                    probe: ProbeStatus::Idle,
                });
            }
        }
        rows
    }

    pub fn theme_options() -> Vec<String> {
        let mut options: Vec<String> = PRESET_NAMES.iter().map(|s| (*s).to_owned()).collect();
        options.push("ansi".into());
        options.push("custom".into());
        options
    }

    pub fn profile_keys(&self) -> Vec<String> {
        self.profiles.keys().cloned().collect()
    }
}
