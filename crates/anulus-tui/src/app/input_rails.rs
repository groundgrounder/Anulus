//! Keyboard routing and shared item enumeration for the `Sidebar` and `Stream` rails.

use super::{
    actions, settings_actions,
    state::{AppState, CompactPane, Focus, LeftTab, TurnBlock},
    sync::HostSync,
};
use crate::ui::layout::HitAction;
use anulus_core::{
    Role, SessionHistoryEntry,
    agent::SessionState,
    document::{
        location::{
            ResolvedLinkTarget, encode_plain_path_for_markdown, find_paths, location,
            merge_detected_paths, resolve_markdown_link_target,
        },
        markdown_parser::{ParsedBlock, RichTextBlock, parse_document},
    },
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub enum SidebarItem {
    PendingDispatch {
        job_id: String,
    },
    UndeliveredReceipt {
        receipt_id: String,
    },
    Workspace {
        id: String,
    },
    Session {
        session_id: String,
        exited: bool,
        parent_session_id: Option<String>,
    },
    History {
        entry: Box<SessionHistoryEntry>,
    },
}

/// Enumerate focusable sidebar items in exact visual rendering order.
pub fn sidebar_items(state: &AppState) -> Vec<SidebarItem> {
    let mut items = Vec::new();
    match state.left_tab {
        LeftTab::Workspaces => {
            for dispatch in &state.overview.pending_dispatches {
                items.push(SidebarItem::PendingDispatch {
                    job_id: dispatch.job_id.clone(),
                });
            }
            for receipt in &state.overview.undelivered_receipts {
                items.push(SidebarItem::UndeliveredReceipt {
                    receipt_id: receipt.receipt_id.clone(),
                });
            }
            for tier_role in [Role::L1, Role::L2Interactive, Role::L3] {
                for ws in state
                    .overview
                    .workspaces
                    .iter()
                    .filter(|w| w.role == tier_role)
                {
                    items.push(SidebarItem::Workspace { id: ws.id.clone() });
                    for session in state
                        .overview
                        .sessions
                        .iter()
                        .filter(|s| s.workspace == ws.id)
                    {
                        let exited = session.protocol.state == SessionState::Exited
                            || session.protocol.exit.is_some();
                        items.push(SidebarItem::Session {
                            session_id: session.session_id.clone(),
                            exited,
                            parent_session_id: session.parent_session_id.clone(),
                        });
                    }
                }
            }
        }
        LeftTab::History => {
            for entry in &state.history_entries {
                items.push(SidebarItem::History {
                    entry: Box::new(entry.clone()),
                });
            }
        }
    }
    items
}

pub(crate) fn selected_sidebar_item(state: &AppState) -> Option<SidebarItem> {
    let items = sidebar_items(state);
    if items.is_empty() {
        return None;
    }
    items
        .get(state.sidebar_selected.min(items.len() - 1))
        .cloned()
}

pub fn clamp_sidebar_selection(state: &mut AppState) {
    let len = sidebar_items(state).len();
    if len == 0 {
        state.sidebar_selected = 0;
        state.sidebar_scroll = 0;
    } else {
        state.sidebar_selected = state.sidebar_selected.min(len - 1);
        state.sidebar_scroll = state.sidebar_scroll.min(len - 1);
        if state.sidebar_selected < state.sidebar_scroll {
            state.sidebar_scroll = state.sidebar_selected;
        }
    }
}

pub(crate) fn scroll_sidebar(state: &mut AppState, delta: isize) {
    let len = sidebar_items(state).len();
    if len == 0 {
        state.sidebar_selected = 0;
        state.sidebar_scroll = 0;
        return;
    }
    let next = (state.sidebar_selected as isize + delta).clamp(0, len as isize - 1) as usize;
    state.sidebar_selected = next;
    if next < state.sidebar_scroll {
        state.sidebar_scroll = next;
    } else {
        state.sidebar_scroll =
            (state.sidebar_scroll as isize + delta).clamp(0, len as isize - 1) as usize;
    }
}

fn switch_left_tab(sync: &HostSync, state: &mut AppState, next: LeftTab) {
    if state.left_tab == next {
        return;
    }
    state.left_tab = next;
    state.sidebar_selected = 0;
    state.sidebar_scroll = 0;
    if next == LeftTab::History {
        sync.refresh_history(state);
    }
    clamp_sidebar_selection(state);
}

pub(crate) fn handle_sidebar_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if ctrl || alt {
        return true;
    }

    match key.code {
        KeyCode::Char('[') | KeyCode::Left | KeyCode::Char('h') => {
            switch_left_tab(sync, state, LeftTab::Workspaces);
            return true;
        }
        KeyCode::Char(']') | KeyCode::Right | KeyCode::Char('l') => {
            switch_left_tab(sync, state, LeftTab::History);
            return true;
        }
        KeyCode::Char('n') => {
            if let Some((ws_id, peer_id)) =
                super::federation_state::sidebar_remote_only_target(state)
            {
                actions::create_session_on_peer(sync, state, &peer_id, ws_id);
            } else {
                actions::open_new_session_picker(sync, state);
                state.focus = Focus::Composer;
                state.compact_pane = CompactPane::Session;
            }
            return true;
        }
        KeyCode::Char('N') => {
            super::federation_state::open_remote_new_session(sync, state);
            return true;
        }
        _ => {}
    }

    let items = sidebar_items(state);
    if items.is_empty() {
        return true;
    }
    let idx = state.sidebar_selected.min(items.len() - 1);
    state.sidebar_selected = idx;

    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            state.sidebar_selected = idx.saturating_sub(1);
            if state.sidebar_selected < state.sidebar_scroll {
                state.sidebar_scroll = state.sidebar_selected;
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.sidebar_selected = (idx + 1).min(items.len() - 1);
        }
        KeyCode::Enter => match items[idx].clone() {
            SidebarItem::PendingDispatch { job_id } => {
                actions::confirm_dispatch(sync, state, job_id, true);
                clamp_sidebar_selection(state);
            }
            SidebarItem::UndeliveredReceipt { receipt_id } => {
                actions::dismiss_receipt(sync, state, receipt_id);
                clamp_sidebar_selection(state);
            }
            SidebarItem::Workspace { id } => {
                state.select_workspace_guarded(id);
            }
            SidebarItem::Session {
                session_id,
                exited: false,
                ..
            } => {
                if state.select_session_guarded(session_id) {
                    state.focus = Focus::Composer;
                }
            }
            SidebarItem::Session {
                session_id,
                exited: true,
                ..
            } => {
                if actions::retry_exited_session(sync, state, session_id) {
                    clamp_sidebar_selection(state);
                }
            }
            SidebarItem::History { entry } => {
                if actions::activate_history_entry(sync, state, &entry) {
                    state.focus = Focus::Composer;
                }
            }
        },
        KeyCode::Char('y') => {
            if let SidebarItem::PendingDispatch { job_id } = &items[idx] {
                actions::confirm_dispatch(sync, state, job_id.clone(), true);
                clamp_sidebar_selection(state);
            }
        }
        KeyCode::Char('d') => {
            if let SidebarItem::PendingDispatch { job_id } = &items[idx] {
                actions::confirm_dispatch(sync, state, job_id.clone(), false);
                clamp_sidebar_selection(state);
            }
        }
        KeyCode::Char('x') | KeyCode::Delete => match &items[idx] {
            SidebarItem::UndeliveredReceipt { receipt_id } => {
                actions::dismiss_receipt(sync, state, receipt_id.clone());
                clamp_sidebar_selection(state);
            }
            SidebarItem::Session {
                session_id,
                exited: true,
                ..
            } => {
                actions::dismiss_exited_session(sync, state, session_id.clone());
                clamp_sidebar_selection(state);
            }
            _ => {}
        },
        KeyCode::Char('r') => {
            if let SidebarItem::Session {
                session_id,
                exited: true,
                ..
            } = &items[idx]
                && actions::retry_exited_session(sync, state, session_id.clone())
            {
                clamp_sidebar_selection(state);
            }
        }
        KeyCode::Char('p') => {
            if let SidebarItem::Session {
                parent_session_id: Some(parent_id),
                ..
            } = &items[idx]
            {
                let parent_exists = state
                    .overview
                    .sessions
                    .iter()
                    .any(|session| session.session_id == *parent_id);
                if parent_exists && state.select_session_guarded(parent_id.clone()) {
                    state.focus = Focus::Composer;
                }
            }
        }
        _ => {}
    }
    true
}

fn collect_rich_path_hits(
    rich: &RichTextBlock,
    cwd: Option<&Path>,
    home: &Path,
    out: &mut Vec<HitAction>,
) {
    let mut links = rich.links.clone();
    let detected = find_paths(&rich.text, cwd);
    merge_detected_paths(&mut links, detected, encode_plain_path_for_markdown);
    let char_len = rich.text.chars().count();
    let mut prev: Option<(usize, PathBuf, Option<usize>)> = None;
    for link in &links {
        let start = link.start.min(char_len);
        let end = link.end.min(char_len);
        if start >= end {
            continue;
        }
        if let Some(ResolvedLinkTarget::LocalPath(loc)) =
            resolve_markdown_link_target(&link.destination, cwd, home)
        {
            let is_adjacent_dup = prev
                .as_ref()
                .is_some_and(|(pe, pp, pl)| *pe == start && *pp == loc.path && *pl == loc.line);
            if !is_adjacent_dup {
                out.push(HitAction::OpenPath {
                    path: loc.path.clone(),
                    line: loc.line,
                });
            }
            prev = Some((end, loc.path, loc.line));
        }
    }
}

fn collect_stream_turn_targets(state: &AppState) -> Vec<HitAction> {
    let Some(transcript) = state.active_transcript() else {
        return Vec::new();
    };
    let cwd_owned = state.active_session_cwd();
    let cwd = cwd_owned.as_deref();
    let home = state.home_dir.as_deref().unwrap_or_else(|| Path::new("."));
    let path_cwd = cwd.unwrap_or_else(|| Path::new("."));
    let mut out = Vec::new();

    for (turn_idx, block) in transcript.turns.iter().enumerate() {
        let TurnBlock::Assistant {
            thoughts,
            tools,
            text: body,
            ..
        } = block
        else {
            continue;
        };
        for t_idx in 0..thoughts.len() {
            out.push(HitAction::ToggleThought {
                turn: turn_idx,
                thought: t_idx,
            });
        }
        for tool in tools {
            if let Some(output) = &tool.output {
                for line in output.lines().take(3) {
                    for cand in find_paths(line, cwd) {
                        if let Some(loc) = location(&cand.raw, path_cwd, home) {
                            out.push(HitAction::OpenPath {
                                path: loc.path,
                                line: loc.line,
                            });
                        }
                    }
                }
            }
        }
        if !body.is_empty() {
            let doc = parse_document(body, false);
            for parsed in &doc.blocks {
                match parsed {
                    ParsedBlock::RichText(rich) => {
                        collect_rich_path_hits(rich, cwd, home, &mut out);
                    }
                    ParsedBlock::Callout(callout) => {
                        collect_rich_path_hits(&callout.body, cwd, home, &mut out);
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

/// Count interactive targets rendered inside conversation turns (before queued turn strips).
pub fn count_stream_turn_targets(state: &AppState) -> usize {
    collect_stream_turn_targets(state).len()
}

/// Collect every keyboard-reachable target inside the active conversation stream in visual order.
pub fn collect_stream_targets(state: &AppState) -> Vec<HitAction> {
    let mut targets = collect_stream_turn_targets(state);
    if state.history_preview.is_none()
        && let Some(transcript) = state.active_transcript()
    {
        for queued in transcript.queued_turns.iter().take(3) {
            targets.push(HitAction::WithdrawQueued(queued.id));
        }
    }
    targets
}

/// Extract the focused stream target text or latest assistant reply for clipboard copy.
pub(crate) fn extract_copy_text(state: &AppState) -> Option<String> {
    let transcript = state.active_transcript()?;
    if state.focus == Focus::Stream
        && let Some(idx) = state.stream_target_idx
        && let Some(target) = collect_stream_targets(state).get(idx)
    {
        match target {
            HitAction::ToggleThought { turn, thought } => {
                if let Some(TurnBlock::Assistant { thoughts, .. }) = transcript.turns.get(*turn)
                    && let Some(block) = thoughts.get(*thought)
                    && !block.text.is_empty()
                {
                    return Some(block.text.clone());
                }
            }
            HitAction::WithdrawQueued(id) => {
                if let Some(queued) = transcript.queued_turns.iter().find(|q| q.id == *id)
                    && !queued.text.is_empty()
                {
                    return Some(queued.text.clone());
                }
            }
            _ => {}
        }
    }
    for turn in transcript.turns.iter().rev() {
        if let TurnBlock::Assistant { text, .. } = turn
            && !text.is_empty()
        {
            return Some(text.clone());
        }
    }
    for turn in transcript.turns.iter().rev() {
        if let TurnBlock::User { text, .. } = turn
            && !text.is_empty()
        {
            return Some(text.clone());
        }
    }
    None
}

pub(crate) fn handle_stream_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if ctrl || alt {
        return true;
    }

    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(tr) = state.active_transcript_mut() {
                tr.scroll_from_bottom = tr.scroll_from_bottom.saturating_add(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(tr) = state.active_transcript_mut() {
                tr.scroll_from_bottom = tr.scroll_from_bottom.saturating_sub(1);
            }
        }
        KeyCode::PageUp => {
            if let Some(tr) = state.active_transcript_mut() {
                tr.scroll_from_bottom = tr.scroll_from_bottom.saturating_add(10);
            }
        }
        KeyCode::PageDown => {
            if let Some(tr) = state.active_transcript_mut() {
                tr.scroll_from_bottom = tr.scroll_from_bottom.saturating_sub(10);
            }
        }
        KeyCode::Char(']') | KeyCode::Char('n') => {
            let len = collect_stream_targets(state).len();
            if len == 0 {
                state.stream_target_idx = None;
            } else {
                let next = match state.stream_target_idx {
                    Some(i) => (i + 1) % len,
                    None => 0,
                };
                state.stream_target_idx = Some(next);
                crate::ui::stream::ensure_stream_target_visible(state, next);
            }
        }
        KeyCode::Char('[') | KeyCode::Char('p') => {
            let len = collect_stream_targets(state).len();
            if len == 0 {
                state.stream_target_idx = None;
            } else {
                let next = match state.stream_target_idx {
                    Some(i) => (i + len - 1) % len,
                    None => len - 1,
                };
                state.stream_target_idx = Some(next);
                crate::ui::stream::ensure_stream_target_visible(state, next);
            }
        }
        KeyCode::Char('y') => {
            actions::copy_active_message(state);
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            let targets = collect_stream_targets(state);
            if let Some(idx) = state.stream_target_idx
                && let Some(target) = targets.get(idx).cloned()
            {
                match target {
                    HitAction::ToggleThought { turn, thought } => {
                        if let Some(tr) = state.active_transcript_mut() {
                            tr.toggle_thought(turn, thought);
                        }
                    }
                    HitAction::OpenPath { path, line } => {
                        settings_actions::open_inspector_path(state, path, line);
                    }
                    HitAction::WithdrawQueued(id) => {
                        actions::withdraw_queued_turn(sync, state, id);
                        let new_len = collect_stream_targets(state).len();
                        state.stream_target_idx = if new_len == 0 {
                            None
                        } else {
                            Some(idx.min(new_len - 1))
                        };
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    true
}
