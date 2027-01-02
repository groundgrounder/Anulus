//! Top-level application state, picker models, and focus fallback logic.

pub use super::{
    composer_state::{ComposerState, PastedBlock, next_char_boundary, prev_char_boundary},
    editor_state::{SaveOutcome, SourceEditorState},
    external_editor::PendingEditorLaunch,
    federation_state::{RemotePeerPicker, resolve_session_peer_id},
    inspector_state::{InspectorState, InspectorTab, PreviewMode, SourceModeToggleError, TreeRow},
    overlays::{
        CustomThemeEditor, OverlayState, ProbeStatus, QuickJumpCommand, QuickJumpItem,
        QuickJumpKind, QuickJumpState, QuickJumpTarget, SettingsState, SettingsTab,
        StatsExportFormat, StatsState, StatsTab, StatsWindow, ToolRow,
    },
    settings_actions::ProbeOutcomeMessage,
    transcript::{
        ApprovalRecord, FieldDraft, HistoryPreview, SessionTranscript, SubmitAttempt, ThoughtBlock,
        ToolBlock, TurnBlock, UserInputFormState,
    },
    vim::{CursorShape, ExCommand, VimMode, VimState},
};

use crate::{
    diagram::{DEFAULT_CELL_PX, DiagramCache, EffectiveProtocol, kitty::ImageRegistry},
    i18n::{Key, TuiLanguage},
    theme::Theme,
};
use anulus_core::{
    FederationOverview, HostOverview, ProtocolPermissionMode, Role, SessionHistoryEntry,
    TuiGraphicsProtocol, TuiKeymapMode,
    agent::{PermissionMode, SessionState},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::Instant,
};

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
    Jump,
    Stats,
    Settings,
    Editor,
    History,
    Copy,
    Mouse,
    Cancel,
    Withdraw,
    Detach,
    Help,
}

impl SlashCommand {
    pub const ALL: &'static [Self] = &[
        Self::Model,
        Self::Think,
        Self::Mode,
        Self::New,
        Self::Jump,
        Self::Stats,
        Self::Settings,
        Self::Editor,
        Self::History,
        Self::Copy,
        Self::Mouse,
        Self::Cancel,
        Self::Withdraw,
        Self::Detach,
        Self::Help,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Model => "/model",
            Self::Think => "/think",
            Self::Mode => "/mode",
            Self::New => "/new",
            Self::Jump => "/jump",
            Self::Stats => "/stats",
            Self::Settings => "/settings",
            Self::Editor => "/editor",
            Self::History => "/history",
            Self::Copy => "/copy",
            Self::Mouse => "/mouse",
            Self::Cancel => "/cancel",
            Self::Withdraw => "/withdraw",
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
            Self::Jump => Key::SlashCmdJumpDesc,
            Self::Stats => Key::SlashCmdStatsDesc,
            Self::Settings => Key::SlashCmdSettingsDesc,
            Self::Editor => Key::SlashCmdEditorDesc,
            Self::History => Key::SlashCmdHistoryDesc,
            Self::Copy => Key::SlashCmdCopyDesc,
            Self::Mouse => Key::SlashCmdMouseDesc,
            Self::Cancel => Key::SlashCmdCancelDesc,
            Self::Withdraw => Key::SlashCmdWithdrawDesc,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DirtyConfirmKind {
    Quit,
    OpenFile(PathBuf),
    ReloadFile,
    OpenEditor,
    SwitchSession(String),
    SwitchWorkspace(String),
    RevokeClient(String),
}

pub struct AppState {
    pub lang: TuiLanguage,
    pub lang_override: Option<TuiLanguage>,
    pub theme: Theme,
    pub theme_spec: String,
    pub theme_override: bool,
    pub proto: TuiGraphicsProtocol,
    pub proto_override: bool,
    pub keymap_mode: TuiKeymapMode,
    pub keymap_override: Option<TuiKeymapMode>,
    pub mouse_enabled: bool,
    pub mouse_override: bool,
    pub vim: VimState,
    pub config_dir: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub is_remote_host: bool,
    pub is_remote_peer: bool,
    pub remote_peer_id: Option<String>,
    pub federation: FederationOverview,
    pub configured_peers: Vec<(String, String, String)>,
    pub paired_clients: Vec<anulus_core::daemon::PairedClientInfo>,
    pub last_pairing: Option<anulus_core::daemon::PairingBundle>,
    pub left_visible: bool,
    pub right_visible: bool,
    pub dual_show_right: bool,
    pub compact_pane: CompactPane,
    pub left_tab: LeftTab,
    pub focus: Focus,
    pub overview: HostOverview,
    pub overview_revision: Option<u64>,
    pub configured_engines: Vec<String>,
    pub tool_probes: BTreeMap<String, ProbeStatus>,
    pub history_entries: Vec<SessionHistoryEntry>,
    pub selected_workspace: Option<String>,
    pub active_session_id: Option<String>,
    pub history_preview: Option<HistoryPreview>,
    pub transcripts: BTreeMap<String, SessionTranscript>,
    pub pending_initial_drafts: BTreeMap<String, String>,
    pub applied_initial_drafts: BTreeSet<String>,
    pub sidebar_scroll: usize,
    pub sidebar_selected: usize,
    pub stream_target_idx: Option<usize>,
    pub approval_selected: usize,
    pub cancel_armed_until: Option<Instant>,
    pub dirty_confirm: Option<(DirtyConfirmKind, Instant)>,
    pub viewport_cols: u16,
    pub viewport_rows: u16,
    pub composer: ComposerState,
    pub picker: Option<PickerState>,
    pub remote_peer_picker: Option<RemotePeerPicker>,
    pub overlay: Option<OverlayState>,
    pub inspector: InspectorState,
    pub toast: Option<(String, Option<Instant>)>,
    pub should_quit: bool,
    pub last_session_parent: Option<String>,
    pub last_session_workspace: Option<String>,
    pub initial_session_hint: Option<String>,
    pub pending_editor: Option<PendingEditorLaunch>,
    pub pending_clipboard: Option<String>,
    pub probe_tx: Option<mpsc::Sender<ProbeOutcomeMessage>>,
    pub effective_protocol: EffectiveProtocol,
    pub dump_frame_mode: bool,
    pub cell_px: (u16, u16),
    pub diagram_cache: Arc<DiagramCache>,
    pub image_registry: Arc<Mutex<ImageRegistry>>,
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
        let theme_spec = theme.name.clone();
        Self {
            lang,
            lang_override: None,
            theme,
            theme_spec,
            theme_override: false,
            proto,
            proto_override: false,
            keymap_mode: TuiKeymapMode::Default,
            keymap_override: None,
            mouse_enabled: true,
            mouse_override: false,
            vim: VimState::for_keymap(TuiKeymapMode::Default),
            config_dir: None,
            config_path: None,
            home_dir: None,
            data_dir: None,
            is_remote_host,
            is_remote_peer: false,
            remote_peer_id: None,
            federation: FederationOverview::default(),
            configured_peers: Vec::new(),
            paired_clients: Vec::new(),
            last_pairing: None,
            left_visible: true,
            right_visible: true,
            dual_show_right: false,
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
            tool_probes: BTreeMap::new(),
            history_entries: Vec::new(),
            selected_workspace: workspace_hint,
            active_session_id: None,
            history_preview: None,
            transcripts: BTreeMap::new(),
            pending_initial_drafts: BTreeMap::new(),
            applied_initial_drafts: BTreeSet::new(),
            sidebar_scroll: 0,
            sidebar_selected: 0,
            stream_target_idx: None,
            approval_selected: 0,
            cancel_armed_until: None,
            dirty_confirm: None,
            viewport_cols: 156,
            viewport_rows: 36,
            composer: ComposerState::default(),
            picker: None,
            remote_peer_picker: None,
            overlay: None,
            inspector: InspectorState::default(),
            toast: None,
            should_quit: false,
            last_session_parent: None,
            last_session_workspace: None,
            initial_session_hint: session_hint,
            pending_editor: None,
            pending_clipboard: None,
            probe_tx: None,
            effective_protocol: EffectiveProtocol::Ascii,
            dump_frame_mode: false,
            cell_px: DEFAULT_CELL_PX,
            diagram_cache: Arc::new(DiagramCache::new()),
            image_registry: Arc::new(Mutex::new(ImageRegistry::default())),
        }
    }

    pub fn active_session_cwd(&self) -> Option<PathBuf> {
        if let Some(session) = self.active_session() {
            return Some(session.cwd.clone());
        }
        if let Some(root) = &self.inspector.root {
            return Some(root.clone());
        }
        self.overview.workspaces.first().map(|w| w.path.clone())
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
        if let Some((_, deadline)) = &self.dirty_confirm
            && Instant::now() >= *deadline
        {
            self.dirty_confirm = None;
        }
        if let Some((_, Some(deadline))) = &self.toast
            && Instant::now() >= *deadline
        {
            self.toast = None;
            return true;
        }
        false
    }

    pub fn arm_dirty_confirm(&mut self, kind: DirtyConfirmKind) {
        self.dirty_confirm = Some((kind, Instant::now() + std::time::Duration::from_secs(5)));
    }

    pub fn consume_dirty_confirm(&mut self, kind: &DirtyConfirmKind) -> bool {
        let now = Instant::now();
        if let Some((armed, deadline)) = &self.dirty_confirm {
            if armed == kind && now < *deadline {
                self.dirty_confirm = None;
                return true;
            }
            if now >= *deadline {
                self.dirty_confirm = None;
            }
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

    pub fn has_read_only_preview(&self) -> bool {
        self.history_preview.is_some()
    }

    pub fn is_composer_disabled(&self) -> bool {
        if self.has_read_only_preview() {
            return true;
        }
        let Some(session) = self.active_session() else {
            return false;
        };
        session.protocol.state == SessionState::Exited || session.protocol.exit.is_some()
    }

    /// True when the active focus owns an editable text buffer (Composer or Source editor).
    pub fn is_editable_focus(&self) -> bool {
        match self.focus {
            Focus::Composer => !self.is_composer_disabled(),
            Focus::Files => {
                self.inspector.tab == InspectorTab::Preview
                    && self.inspector.mode == PreviewMode::Source
                    && self.inspector.editor.is_some()
            }
            Focus::Sidebar | Focus::Stream => false,
        }
    }

    /// Return the honest terminal cursor shape for the active input context.
    pub fn effective_cursor_shape(&self) -> CursorShape {
        let prompt_or_modal_input = matches!(self.overlay, Some(OverlayState::QuickJump(_)))
            || matches!(
                &self.overlay,
                Some(OverlayState::Settings(s)) if s.custom_theme_editor.is_some()
            )
            || self.vim.prompt_text().is_some();
        if prompt_or_modal_input {
            return CursorShape::Bar;
        }
        if self.keymap_mode != TuiKeymapMode::Vim {
            return CursorShape::Default;
        }
        if !self.is_editable_focus() {
            return CursorShape::Default;
        }
        match self.vim.mode {
            VimMode::Normal => CursorShape::Block,
            VimMode::Insert => CursorShape::Bar,
        }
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

    /// Resolve the owning peer ID for `session_id`, returning `None` for local sessions.
    pub fn session_peer_id<'a>(&'a self, session_id: &'a str) -> Option<&'a str> {
        resolve_session_peer_id(
            self.is_remote_peer,
            self.remote_peer_id.as_deref(),
            &self.federation,
            session_id,
        )
    }

    pub fn apply_active_initial_draft(&mut self) -> bool {
        let Some(active_id) = self.active_session_id.clone() else {
            return false;
        };
        if self.applied_initial_drafts.contains(&active_id) || !self.composer.is_empty() {
            return false;
        }
        let has_turns = self
            .transcripts
            .get(&active_id)
            .is_some_and(|tr| !tr.turns.is_empty());
        if has_turns {
            self.applied_initial_drafts.insert(active_id);
            return false;
        }
        let Some(draft) = self.pending_initial_drafts.get(&active_id).cloned() else {
            return false;
        };
        if draft.trim().is_empty() {
            self.applied_initial_drafts.insert(active_id);
            return false;
        }
        self.composer.insert_str(&draft);
        self.applied_initial_drafts.insert(active_id);
        true
    }

    fn would_change_inspector_for_session(&self, session_id: &str) -> bool {
        let Some(session) = self
            .overview
            .sessions
            .iter()
            .find(|s| s.session_id == session_id)
        else {
            return false;
        };
        if self.is_remote_peer || self.session_peer_id(session_id).is_some() {
            self.inspector.remote_session_id.as_deref() != Some(session_id)
        } else {
            self.inspector.remote_session_id.is_some()
                || self.inspector.root.as_ref() != Some(&session.cwd)
        }
    }

    fn would_change_inspector_for_workspace(&self, workspace_id: &str) -> bool {
        if self.is_remote_peer {
            return false;
        }
        let Some(ws) = self
            .overview
            .workspaces
            .iter()
            .find(|w| w.id == workspace_id)
        else {
            return false;
        };
        if self.federation.remote_only_peer(ws.role, &ws.id).is_some() {
            self.inspector.remote_session_id.is_some() || self.inspector.root.is_some()
        } else {
            self.inspector.remote_session_id.is_some()
                || self.inspector.root.as_ref() != Some(&ws.path)
        }
    }

    /// Guarded user-initiated session switch that confirms before discarding dirty inspector edits.
    pub fn select_session_guarded(&mut self, session_id: String) -> bool {
        if self.inspector.editor_dirty()
            && self.would_change_inspector_for_session(&session_id)
            && !self.consume_dirty_confirm(&DirtyConfirmKind::SwitchSession(session_id.clone()))
        {
            self.arm_dirty_confirm(DirtyConfirmKind::SwitchSession(session_id));
            self.set_toast(
                crate::i18n::text(self.lang, Key::StatusUnsavedSwitchConfirm),
                false,
            );
            return false;
        }
        self.select_session(session_id);
        true
    }

    /// Guarded user-initiated workspace switch that confirms before discarding dirty inspector edits.
    pub fn select_workspace_guarded(&mut self, workspace_id: String) -> bool {
        if self.inspector.editor_dirty()
            && self.would_change_inspector_for_workspace(&workspace_id)
            && !self.consume_dirty_confirm(&DirtyConfirmKind::SwitchWorkspace(workspace_id.clone()))
        {
            self.arm_dirty_confirm(DirtyConfirmKind::SwitchWorkspace(workspace_id));
            self.set_toast(
                crate::i18n::text(self.lang, Key::StatusUnsavedSwitchConfirm),
                false,
            );
            return false;
        }
        self.selected_workspace = Some(workspace_id);
        self.refresh_inspector_root();
        true
    }

    pub fn select_session(&mut self, session_id: String) {
        self.select_session_inner(session_id, true);
    }

    fn select_session_inner(&mut self, session_id: String, allow_inspector_replace: bool) {
        self.history_preview = None;
        if let Some(session) = self
            .overview
            .sessions
            .iter()
            .find(|s| s.session_id == session_id)
        {
            let sid = session.session_id.clone();
            let cwd = session.cwd.clone();
            let ws = session.workspace.clone();
            let parent = session.parent_session_id.clone();
            self.selected_workspace = Some(ws.clone());
            self.last_session_parent = parent;
            self.last_session_workspace = Some(ws);
            if allow_inspector_replace || !self.inspector.editor_dirty() {
                if self.is_remote_peer || self.session_peer_id(&sid).is_some() {
                    self.inspector.load_remote_session(sid, cwd);
                } else {
                    self.inspector.load_root(cwd);
                }
            }
        }
        self.active_session_id = Some(session_id);
        self.stream_target_idx = None;
        self.approval_selected = 0;
        self.cancel_armed_until = None;
        self.compact_pane = CompactPane::Session;
        self.apply_active_initial_draft();
    }

    /// Update inspector root from active session or selected workspace.
    pub fn refresh_inspector_root(&mut self) {
        self.refresh_inspector_root_inner(true);
    }

    fn refresh_inspector_root_inner(&mut self, allow_dirty_replace: bool) {
        if !allow_dirty_replace && self.inspector.editor_dirty() {
            return;
        }
        if self.is_remote_peer {
            if let Some(session) = self.active_session() {
                let sid = session.session_id.clone();
                let cwd = session.cwd.clone();
                self.inspector.load_remote_session(sid, cwd);
            } else {
                self.inspector.clear_remote_session();
            }
            return;
        }
        if let Some(session) = self.active_session() {
            let sid = session.session_id.clone();
            let cwd = session.cwd.clone();
            if self.session_peer_id(&sid).is_some() {
                self.inspector.load_remote_session(sid, cwd);
            } else {
                self.inspector.load_root(cwd);
            }
            return;
        }
        if let Some(ws_id) = self.selected_workspace.as_deref()
            && let Some(ws) = self.overview.workspaces.iter().find(|w| w.id == ws_id)
        {
            if self.federation.remote_only_peer(ws.role, &ws.id).is_some() {
                self.inspector.clear_remote_session();
            } else {
                let path = ws.path.clone();
                self.inspector.load_root(path);
            }
        } else if let Some(ws) = self.overview.workspaces.first() {
            if self.federation.remote_only_peer(ws.role, &ws.id).is_some() {
                self.inspector.clear_remote_session();
            } else {
                let path = ws.path.clone();
                self.inspector.load_root(path);
            }
        }
    }

    /// Apply a new `HostOverview` snapshot and perform 3-level focus fallback on clean exit.
    /// Passive overview updates never clear or overwrite a dirty right-column editor buffer.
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
            self.select_session_inner(hint, false);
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
                    self.select_session_inner(next_id, false);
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
            self.select_session_inner(first, false);
        }

        self.refresh_inspector_root_inner(false);
    }
}

pub fn workspace_role_for(overview: &HostOverview, workspace_id: &str) -> Option<Role> {
    overview
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .map(|w| w.role)
}
