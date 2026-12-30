//! Top-level application state, picker models, and focus fallback logic.

pub use super::{
    composer_state::{ComposerState, PastedBlock, next_char_boundary, prev_char_boundary},
    inspector_state::{InspectorEntry, InspectorState},
    transcript::{
        ApprovalRecord, FieldDraft, HistoryPreview, SessionTranscript, SubmitAttempt, ThoughtBlock,
        ToolBlock, TurnBlock, UserInputFormState,
    },
};

use crate::{
    i18n::{Key, TuiLanguage},
    theme::Theme,
};
use anulus_core::{
    HostOverview, ProtocolPermissionMode, Role, SessionHistoryEntry, TuiGraphicsProtocol,
    agent::{PermissionMode, SessionState},
};
use std::{collections::BTreeMap, time::Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeftTab {
    Workspaces,
    History,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompactPane {
    Workspaces,
    Session,
    Files,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Focus {
    Sidebar,
    Stream,
    Composer,
    Files,
}

#[derive(Clone, Debug)]
pub enum PickerState {
    Model {
        selected: usize,
        items: Vec<(String, String)>,
    },
    Thought {
        selected: usize,
        items: Vec<(String, String)>,
    },
    Permission {
        selected: usize,
    },
    Slash {
        selected: usize,
        filter: String,
    },
    NewSession {
        step: NewSessionStep,
        selected: usize,
        workspace: Option<String>,
        workspaces: Vec<(String, Role)>,
        engines: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NewSessionStep {
    Workspace,
    Tool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlashCommand {
    Model,
    Think,
    Mode,
    New,
    History,
    Cancel,
    Detach,
    Help,
}

impl SlashCommand {
    pub const ALL: &'static [Self] = &[
        Self::Model,
        Self::Think,
        Self::Mode,
        Self::New,
        Self::History,
        Self::Cancel,
        Self::Detach,
        Self::Help,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Model => "/model",
            Self::Think => "/think",
            Self::Mode => "/mode",
            Self::New => "/new",
            Self::History => "/history",
            Self::Cancel => "/cancel",
            Self::Detach => "/detach",
            Self::Help => "/help",
        }
    }

    pub const fn desc_key(self) -> Key {
        match self {
            Self::Model => Key::SlashCmdModelDesc,
            Self::Think => Key::SlashCmdThinkDesc,
            Self::Mode => Key::SlashCmdModeDesc,
            Self::New => Key::SlashCmdNewDesc,
            Self::History => Key::SlashCmdHistoryDesc,
            Self::Cancel => Key::SlashCmdCancelDesc,
            Self::Detach => Key::SlashCmdDetachDesc,
            Self::Help => Key::SlashCmdHelpDesc,
        }
    }

    pub fn filtered(filter: &str) -> Vec<Self> {
        let needle = filter.trim().to_ascii_lowercase();
        if needle.is_empty() || needle == "/" {
            return Self::ALL.to_vec();
        }
        let stripped = needle.strip_prefix('/').unwrap_or(&needle);
        Self::ALL
            .iter()
            .copied()
            .filter(|cmd| cmd.name()[1..].starts_with(stripped))
            .collect()
    }
}

pub struct AppState {
    pub lang: TuiLanguage,
    pub theme: Theme,
    pub proto: TuiGraphicsProtocol,
    pub is_remote_host: bool,
    pub left_visible: bool,
    pub right_visible: bool,
    pub compact_pane: CompactPane,
    pub left_tab: LeftTab,
    pub focus: Focus,
    pub overview: HostOverview,
    pub overview_revision: Option<u64>,
    pub configured_engines: Vec<String>,
    pub history_entries: Vec<SessionHistoryEntry>,
    pub selected_workspace: Option<String>,
    pub active_session_id: Option<String>,
    pub history_preview: Option<HistoryPreview>,
    pub transcripts: BTreeMap<String, SessionTranscript>,
    pub sidebar_scroll: usize,
    pub composer: ComposerState,
    pub picker: Option<PickerState>,
    pub inspector: InspectorState,
    pub toast: Option<(String, Option<Instant>)>,
    pub should_quit: bool,
    pub last_session_parent: Option<String>,
    pub last_session_workspace: Option<String>,
    pub initial_session_hint: Option<String>,
}

impl AppState {
    pub fn new(
        lang: TuiLanguage,
        theme: Theme,
        proto: TuiGraphicsProtocol,
        is_remote_host: bool,
        workspace_hint: Option<String>,
        session_hint: Option<String>,
    ) -> Self {
        Self {
            lang,
            theme,
            proto,
            is_remote_host,
            left_visible: true,
            right_visible: true,
            compact_pane: CompactPane::Session,
            left_tab: LeftTab::Workspaces,
            focus: Focus::Composer,
            overview: HostOverview {
                workspaces: Vec::new(),
                tasks: Vec::new(),
                sessions: Vec::new(),
                pending_dispatches: Vec::new(),
                batches: Vec::new(),
                locks: Vec::new(),
                undelivered_receipts: Vec::new(),
                diagnostics: BTreeMap::new(),
            },
            overview_revision: None,
            configured_engines: Vec::new(),
            history_entries: Vec::new(),
            selected_workspace: workspace_hint,
            active_session_id: None,
            history_preview: None,
            transcripts: BTreeMap::new(),
            sidebar_scroll: 0,
            composer: ComposerState::default(),
            picker: None,
            inspector: InspectorState::default(),
            toast: None,
            should_quit: false,
            last_session_parent: None,
            last_session_workspace: None,
            initial_session_hint: session_hint,
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, sticky: bool) {
        let expires = if sticky {
            None
        } else {
            Some(Instant::now() + std::time::Duration::from_secs(4))
        };
        self.toast = Some((msg.into(), expires));
    }

    pub fn expire_toast(&mut self) -> bool {
        if let Some((_, Some(deadline))) = &self.toast
            && Instant::now() >= *deadline
        {
            self.toast = None;
            return true;
        }
        false
    }

    pub fn active_session(&self) -> Option<&anulus_core::SessionOverview> {
        let id = self.active_session_id.as_deref()?;
        self.overview.sessions.iter().find(|s| s.session_id == id)
    }

    pub fn active_transcript(&self) -> Option<&SessionTranscript> {
        if let Some(preview) = &self.history_preview {
            return Some(&preview.transcript);
        }
        let id = self.active_session_id.as_deref()?;
        self.transcripts.get(id)
    }

    pub fn active_transcript_mut(&mut self) -> Option<&mut SessionTranscript> {
        if let Some(preview) = &mut self.history_preview {
            return Some(&mut preview.transcript);
        }
        let id = self.active_session_id.as_deref()?;
        self.transcripts.get_mut(id)
    }

    pub fn is_composer_disabled(&self) -> bool {
        if self.history_preview.is_some() {
            return true;
        }
        let Some(session) = self.active_session() else {
            return false;
        };
        session.protocol.state == SessionState::Exited || session.protocol.exit.is_some()
    }

    pub fn current_permission_mode(&self) -> ProtocolPermissionMode {
        self.active_session()
            .map_or(ProtocolPermissionMode::Interactive, |s| {
                match s.protocol.permission_mode {
                    PermissionMode::Interactive => ProtocolPermissionMode::Interactive,
                    PermissionMode::AutoApprove => ProtocolPermissionMode::AutoApprove,
                }
            })
    }

    pub fn select_session(&mut self, session_id: String) {
        self.history_preview = None;
        if let Some(session) = self
            .overview
            .sessions
            .iter()
            .find(|s| s.session_id == session_id)
        {
            self.selected_workspace = Some(session.workspace.clone());
            self.last_session_parent = session.parent_session_id.clone();
            self.last_session_workspace = Some(session.workspace.clone());
            self.inspector.load_root(session.cwd.clone());
        }
        self.active_session_id = Some(session_id);
        self.compact_pane = CompactPane::Session;
    }

    /// Update inspector root from active session or selected workspace.
    pub fn refresh_inspector_root(&mut self) {
        if let Some(session) = self.active_session() {
            let cwd = session.cwd.clone();
            self.inspector.load_root(cwd);
            return;
        }
        if let Some(ws_id) = self.selected_workspace.as_deref()
            && let Some(ws) = self.overview.workspaces.iter().find(|w| w.id == ws_id)
        {
            let path = ws.path.clone();
            self.inspector.load_root(path);
        } else if let Some(ws) = self.overview.workspaces.first() {
            let path = ws.path.clone();
            self.inspector.load_root(path);
        }
    }

    /// Apply a new `HostOverview` snapshot and perform 3-level focus fallback on clean exit.
    pub fn apply_overview(&mut self, overview: HostOverview) {
        let prev_active = self.active_session_id.clone();
        let prev_parent = self.last_session_parent.clone();
        let prev_workspace = self.last_session_workspace.clone();

        self.overview = overview;

        if self.selected_workspace.is_none() {
            self.selected_workspace = self.overview.workspaces.first().map(|w| w.id.clone());
        }

        for session in &self.overview.sessions {
            let entry = self
                .transcripts
                .entry(session.session_id.clone())
                .or_default();
            entry.controls = session.protocol.controls.clone();
            entry.queued_turns = session.protocol.queued_user_turns.clone();
            entry.permission_mode = session.protocol.permission_mode;
            entry.permission_locked = session.protocol.permission_locked;
            entry.can_switch_permission_live = session.protocol.can_switch_permission_live;
            entry.exit = session.protocol.exit.clone();
            if session.protocol.active_turn.is_none() {
                entry.active_turn = None;
            }
        }

        if let Some(hint) = self.initial_session_hint.take()
            && self.overview.sessions.iter().any(|s| s.session_id == hint)
        {
            self.select_session(hint);
            return;
        }

        if let Some(active_id) = prev_active {
            if let Some(current) = self
                .overview
                .sessions
                .iter()
                .find(|s| s.session_id == active_id)
            {
                self.last_session_parent = current.parent_session_id.clone();
                self.last_session_workspace = Some(current.workspace.clone());
            } else if self.history_preview.is_none() {
                // Three-level fallback when focused session exited cleanly and left overview:
                // 1) surviving parent -> 2) surviving sibling in same workspace -> 3) welcome empty state
                let parent_candidate = prev_parent.filter(|pid| {
                    self.overview
                        .sessions
                        .iter()
                        .any(|s| s.session_id == *pid && s.protocol.exit.is_none())
                });
                let sibling_candidate = prev_workspace.as_deref().and_then(|ws| {
                    self.overview
                        .sessions
                        .iter()
                        .find(|s| s.workspace == ws && s.protocol.exit.is_none())
                        .map(|s| s.session_id.clone())
                });
                if let Some(next_id) = parent_candidate.or(sibling_candidate) {
                    self.select_session(next_id);
                } else {
                    self.active_session_id = None;
                    self.last_session_parent = None;
                    self.last_session_workspace = None;
                }
            }
        } else if self.history_preview.is_none()
            && let Some(first) = self
                .overview
                .sessions
                .iter()
                .find(|s| {
                    self.selected_workspace
                        .as_deref()
                        .is_none_or(|ws| s.workspace == ws)
                        && s.protocol.exit.is_none()
                })
                .or_else(|| {
                    self.overview
                        .sessions
                        .iter()
                        .find(|s| s.protocol.exit.is_none())
                })
                .map(|s| s.session_id.clone())
        {
            self.select_session(first);
        }

        self.refresh_inspector_root();
    }
}

pub fn workspace_role_for(overview: &HostOverview, workspace_id: &str) -> Option<Role> {
    overview
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .map(|w| w.role)
}
