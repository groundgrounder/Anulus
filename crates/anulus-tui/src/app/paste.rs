//! Bracketed-paste dispatch across all editable terminal UI contexts.

use super::{
    input_prompts,
    overlays::OverlayState,
    state::{AppState, FieldDraft, Focus, InspectorTab, PreviewMode},
};
use anulus_core::agent::UserInputFieldKind;

const MAX_USER_INPUT_TEXT_BYTES: usize = 4096;

fn strip_newlines_single_line(raw: &str) -> String {
    raw.replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .chars()
        .filter(|ch| !ch.is_control())
        .collect()
}

fn strip_newlines_compact(raw: &str) -> String {
    raw.chars()
        .filter(|ch| *ch != '\r' && *ch != '\n' && !ch.is_control())
        .collect()
}

fn append_bounded_utf8(dst: &mut String, extra: &str, max_bytes: usize) -> bool {
    let remaining = max_bytes.saturating_sub(dst.len());
    if remaining == 0 {
        return false;
    }
    let mut end = extra.len().min(remaining);
    while end > 0 && !extra.is_char_boundary(end) {
        end -= 1;
    }
    if end == 0 {
        return false;
    }
    dst.push_str(&extra[..end]);
    true
}

/// Route bracketed-paste text to the active editable control, overlay field, prompt, or composer.
pub fn handle_paste(state: &mut AppState, raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }

    // Layer 1: top-level overlay text inputs.
    if let Some(overlay) = &mut state.overlay {
        return match overlay {
            OverlayState::QuickJump(qj) => {
                let cleaned = strip_newlines_single_line(raw);
                if cleaned.is_empty() {
                    return false;
                }
                qj.query.push_str(&cleaned);
                qj.refilter();
                true
            }
            OverlayState::Settings(s) => {
                let Some(editor) = s.custom_theme_editor.as_mut() else {
                    return false;
                };
                if editor.selected == 0 {
                    return false;
                }
                let filtered: String = raw
                    .chars()
                    .filter(|ch| *ch == '#' || ch.is_ascii_hexdigit())
                    .collect();
                if filtered.is_empty() {
                    return false;
                }
                let Some((_, val)) = editor.fields.get_mut(editor.selected - 1) else {
                    return false;
                };
                editor.editing = true;
                if filtered.starts_with('#') {
                    val.clear();
                }
                for ch in filtered.chars() {
                    if val.len() >= 7 {
                        break;
                    }
                    val.push(ch);
                }
                true
            }
            OverlayState::Stats(_) => false,
        };
    }

    // Layer 2: active Vim `:` command or `/` search prompt.
    if let Some(cmd) = &mut state.vim.command_input {
        let cleaned = strip_newlines_compact(raw);
        if cleaned.is_empty() {
            return false;
        }
        cmd.push_str(&cleaned);
        return true;
    }
    if let Some(query) = &mut state.vim.search_input {
        let cleaned = strip_newlines_compact(raw);
        if cleaned.is_empty() {
            return false;
        }
        query.push_str(&cleaned);
        return true;
    }

    // Layer 3: Inspector Source editor accepts multi-line paste verbatim (normalized LF).
    if state.focus == Focus::Files
        && state.inspector.tab == InspectorTab::Preview
        && state.inspector.mode == PreviewMode::Source
    {
        if let Some(editor) = &mut state.inspector.editor {
            editor.insert_str(raw);
            return true;
        }
        return false;
    }

    // Non-Composer rails never swallow paste into Composer.
    if state.focus != Focus::Composer || state.is_composer_disabled() {
        return false;
    }

    // Layer 4: active UserInput form text / number / Other field.
    if state.history_preview.is_none() && input_prompts::has_pending_user_input(state) {
        return paste_into_user_input(state, raw);
    }

    // Layer 5: main Composer (folds >= 4 lines into chips).
    state.composer.handle_paste(raw);
    input_prompts::sync_slash_picker(state);
    true
}

fn paste_into_user_input(state: &mut AppState, raw: &str) -> bool {
    let Some(transcript) = state.active_transcript_mut() else {
        return false;
    };
    let Some(form) = transcript.pending_user_inputs.values_mut().next() else {
        return false;
    };
    let field_idx = form.field_cursor;
    let Some(field) = form.request.fields.get(field_idx).cloned() else {
        return false;
    };
    let changed = match (field.kind, form.drafts.get_mut(field_idx)) {
        (UserInputFieldKind::Text, Some(FieldDraft::Text { value })) => {
            let cleaned = strip_newlines_single_line(raw);
            append_bounded_utf8(value, &cleaned, MAX_USER_INPUT_TEXT_BYTES)
        }
        (
            UserInputFieldKind::Integer | UserInputFieldKind::Number,
            Some(FieldDraft::Number { value }),
        ) => {
            let filtered: String = raw
                .chars()
                .filter(|ch| ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.'))
                .collect();
            append_bounded_utf8(value, &filtered, MAX_USER_INPUT_TEXT_BYTES)
        }
        (
            UserInputFieldKind::SingleSelect,
            Some(FieldDraft::SingleSelect {
                selected,
                using_other,
                other_text,
            }),
        ) if field.allow_other => {
            let cleaned = strip_newlines_single_line(raw);
            if cleaned.is_empty() {
                false
            } else {
                *selected = None;
                *using_other = true;
                append_bounded_utf8(other_text, &cleaned, MAX_USER_INPUT_TEXT_BYTES)
            }
        }
        _ => false,
    };
    if changed {
        form.clear_confirm();
    }
    changed
}
