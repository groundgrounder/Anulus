use crate::i18n::{Key, text};
use anulus_core::agent::{
    UserInputAnswer, UserInputDisposition, UserInputField, UserInputFieldKind, UserInputId,
    UserInputRequest,
};
use gtk4::{pango, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_OPTIONS: usize = 64;
pub const MAX_FORM_BYTES: usize = 128 * 1024;
const SUMMARY_TRUNCATE_CHARS: usize = 48;

pub type UserInputSubmitCallback = Rc<dyn Fn(UserInputId, Vec<UserInputAnswer>, String)>;
pub type UserInputDeclineCallback = Rc<dyn Fn(UserInputId)>;

/// Per-field mutable draft kept off widget tree internals where needed
/// and wiped immediately upon resolve, cancel, or teardown.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct UserInputFieldDraft {
    /// Selected index in `0..field.options.len()` for `SingleSelect` (immune to duplicate labels).
    pub selected_single_index: Option<usize>,
    /// True when the user selects the synthetic "Other" option (`field.allow_other == true`).
    pub using_other: bool,
    /// Text entered for the "Other" option.
    pub other_text: String,
    /// Selected indices in `0..field.options.len()` for `MultiSelect`.
    pub selected_multi_indices: BTreeSet<usize>,
    /// Tri-state selection for `Boolean` (`None` = unselected, `Some(true)` = Yes, `Some(false)` = No).
    pub bool_value: Option<bool>,
    /// Text input for `Text`, `Integer`, and `Number`.
    pub text_value: String,
}

impl std::fmt::Debug for UserInputFieldDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserInputFieldDraft")
            .field("selected_single_index", &self.selected_single_index)
            .field("using_other", &self.using_other)
            .field("selected_multi_count", &self.selected_multi_indices.len())
            .field("bool_value", &self.bool_value)
            .finish_non_exhaustive()
    }
}

impl UserInputFieldDraft {
    pub fn from_field(field: &UserInputField) -> Self {
        let mut draft = Self::default();
        // Secret fields must never prefill defaults.
        if field.is_secret {
            return draft;
        }
        match field.kind {
            UserInputFieldKind::SingleSelect => {
                if let Some(initial) = field.default_values.first() {
                    if let Some(idx) = field.options.iter().position(|opt| opt.value == *initial) {
                        draft.selected_single_index = Some(idx);
                    } else if field.allow_other {
                        draft.using_other = true;
                        draft.other_text = initial.clone();
                    }
                }
            }
            UserInputFieldKind::MultiSelect => {
                let mut used = BTreeSet::new();
                for value in &field.default_values {
                    if let Some(idx) = field
                        .options
                        .iter()
                        .enumerate()
                        .position(|(i, opt)| !used.contains(&i) && opt.value == *value)
                    {
                        used.insert(idx);
                    }
                }
                draft.selected_multi_indices = used;
            }
            UserInputFieldKind::Boolean => {
                draft.bool_value = field.default_bool;
            }
            UserInputFieldKind::Text | UserInputFieldKind::Integer | UserInputFieldKind::Number => {
                if let Some(initial) = field.default_values.first() {
                    draft.text_value = initial.clone();
                }
            }
        }
        draft
    }

    pub fn clear(&mut self) {
        self.selected_single_index = None;
        self.using_other = false;
        self.other_text.clear();
        self.other_text.shrink_to_fit();
        self.selected_multi_indices.clear();
        self.bool_value = None;
        self.text_value.clear();
        self.text_value.shrink_to_fit();
    }
}

/// Complete mutable draft for one pending `UserInputRequest`.
/// Custom `Debug` deliberately omits entered values so secrets never leak in logs.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct UserInputFormDraft {
    pub fields: BTreeMap<String, UserInputFieldDraft>,
}

impl std::fmt::Debug for UserInputFormDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserInputFormDraft")
            .field("field_count", &self.fields.len())
            .finish()
    }
}

impl UserInputFormDraft {
    pub fn from_request(request: &UserInputRequest) -> Self {
        let fields = request
            .fields
            .iter()
            .map(|field| (field.id.clone(), UserInputFieldDraft::from_field(field)))
            .collect();
        Self { fields }
    }

    pub fn clear(&mut self) {
        for field in self.fields.values_mut() {
            field.clear();
        }
        self.fields.clear();
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UserInputValidationError {
    pub field_errors: BTreeMap<String, String>,
    pub form_error: Option<String>,
}

/// Defensively strips `default_values` and `default_bool` from any secret field
/// so hidden defaults cannot remain attached to the view model.
pub fn sanitized_request(request: &UserInputRequest) -> UserInputRequest {
    let mut sanitized = request.clone();
    for field in &mut sanitized.fields {
        if field.is_secret {
            field.default_values.clear();
            field.default_bool = None;
        }
    }
    sanitized
}

pub fn validate_form(
    request: &UserInputRequest,
    draft: &UserInputFormDraft,
) -> Result<Vec<UserInputAnswer>, UserInputValidationError> {
    let mut answers = Vec::new();
    let mut field_errors = BTreeMap::new();
    let mut total_bytes: usize = 0;

    for field in &request.fields {
        let default_draft;
        let field_draft = match draft.fields.get(&field.id) {
            Some(existing) => existing,
            None => {
                default_draft = UserInputFieldDraft::from_field(field);
                &default_draft
            }
        };

        match field.kind {
            UserInputFieldKind::SingleSelect => {
                if field_draft.using_other && field.allow_other {
                    let raw = &field_draft.other_text;
                    let trimmed = raw.trim();
                    if raw.len() > MAX_TEXT_BYTES {
                        field_errors.insert(
                            field.id.clone(),
                            text(Key::ChatUserInputErrTextTooLong).to_owned(),
                        );
                    } else if trimmed.is_empty() {
                        if field.required {
                            field_errors.insert(
                                field.id.clone(),
                                text(Key::ChatUserInputErrOtherRequired).to_owned(),
                            );
                        }
                    } else {
                        let submitted = if field.is_secret {
                            raw.clone()
                        } else {
                            trimmed.to_owned()
                        };
                        total_bytes = total_bytes.saturating_add(submitted.len());
                        answers.push(UserInputAnswer {
                            field_id: field.id.clone(),
                            values: vec![submitted],
                            bool_value: None,
                        });
                    }
                } else if let Some(idx) = field_draft.selected_single_index
                    && let Some(option) = field.options.get(idx)
                {
                    if option.value.len() > MAX_TEXT_BYTES {
                        field_errors.insert(
                            field.id.clone(),
                            text(Key::ChatUserInputErrTextTooLong).to_owned(),
                        );
                    } else {
                        total_bytes = total_bytes.saturating_add(option.value.len());
                        answers.push(UserInputAnswer {
                            field_id: field.id.clone(),
                            values: vec![option.value.clone()],
                            bool_value: None,
                        });
                    }
                } else if field.required {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrRequired).to_owned(),
                    );
                }
            }
            UserInputFieldKind::MultiSelect => {
                let values: Vec<String> = field_draft
                    .selected_multi_indices
                    .iter()
                    .filter_map(|&idx| field.options.get(idx).map(|opt| opt.value.clone()))
                    .collect();
                let min_allowed = field.min_items.unwrap_or(0);
                let max_allowed = field.max_items.unwrap_or(MAX_OPTIONS).min(MAX_OPTIONS);
                let unique_count = values.iter().collect::<BTreeSet<_>>().len();

                if values.is_empty() {
                    if field.required {
                        if field.min_items == Some(0) {
                            answers.push(UserInputAnswer {
                                field_id: field.id.clone(),
                                values: Vec::new(),
                                bool_value: None,
                            });
                        } else if let Some(min_items) = field.min_items
                            && min_items > 0
                        {
                            field_errors.insert(field.id.clone(), min_items_error(min_items));
                        } else {
                            field_errors.insert(
                                field.id.clone(),
                                text(Key::ChatUserInputErrRequired).to_owned(),
                            );
                        }
                    }
                } else if unique_count != values.len() {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrInvalidSelection).to_owned(),
                    );
                } else if values.len() < min_allowed {
                    field_errors.insert(field.id.clone(), min_items_error(min_allowed));
                } else if values.len() > max_allowed {
                    field_errors.insert(field.id.clone(), max_items_error(max_allowed));
                } else if values.iter().any(|value| value.len() > MAX_TEXT_BYTES) {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrTextTooLong).to_owned(),
                    );
                } else {
                    for value in &values {
                        total_bytes = total_bytes.saturating_add(value.len());
                    }
                    answers.push(UserInputAnswer {
                        field_id: field.id.clone(),
                        values,
                        bool_value: None,
                    });
                }
            }
            UserInputFieldKind::Boolean => {
                if let Some(bool_value) = field_draft.bool_value {
                    answers.push(UserInputAnswer {
                        field_id: field.id.clone(),
                        values: Vec::new(),
                        bool_value: Some(bool_value),
                    });
                } else if field.required {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrRequired).to_owned(),
                    );
                }
            }
            UserInputFieldKind::Text => {
                let raw = &field_draft.text_value;
                if raw.len() > MAX_TEXT_BYTES {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrTextTooLong).to_owned(),
                    );
                } else if raw.trim().is_empty() {
                    if field.required {
                        field_errors.insert(
                            field.id.clone(),
                            text(Key::ChatUserInputErrRequired).to_owned(),
                        );
                    }
                } else {
                    total_bytes = total_bytes.saturating_add(raw.len());
                    answers.push(UserInputAnswer {
                        field_id: field.id.clone(),
                        values: vec![raw.clone()],
                        bool_value: None,
                    });
                }
            }
            UserInputFieldKind::Integer => {
                let trimmed = field_draft.text_value.trim();
                if trimmed.is_empty() {
                    if field.required {
                        field_errors.insert(
                            field.id.clone(),
                            text(Key::ChatUserInputErrRequired).to_owned(),
                        );
                    }
                } else if trimmed.len() > MAX_TEXT_BYTES {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrTextTooLong).to_owned(),
                    );
                } else if trimmed.parse::<i64>().is_err() {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrInvalidInteger).to_owned(),
                    );
                } else {
                    total_bytes = total_bytes.saturating_add(trimmed.len());
                    answers.push(UserInputAnswer {
                        field_id: field.id.clone(),
                        values: vec![trimmed.to_owned()],
                        bool_value: None,
                    });
                }
            }
            UserInputFieldKind::Number => {
                let trimmed = field_draft.text_value.trim();
                if trimmed.is_empty() {
                    if field.required {
                        field_errors.insert(
                            field.id.clone(),
                            text(Key::ChatUserInputErrRequired).to_owned(),
                        );
                    }
                } else if trimmed.len() > MAX_TEXT_BYTES {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrTextTooLong).to_owned(),
                    );
                } else if !is_valid_decimal_number(trimmed) {
                    field_errors.insert(
                        field.id.clone(),
                        text(Key::ChatUserInputErrInvalidNumber).to_owned(),
                    );
                } else {
                    total_bytes = total_bytes.saturating_add(trimmed.len());
                    answers.push(UserInputAnswer {
                        field_id: field.id.clone(),
                        values: vec![trimmed.to_owned()],
                        bool_value: None,
                    });
                }
            }
        }
    }

    if !field_errors.is_empty() {
        return Err(UserInputValidationError {
            field_errors,
            form_error: None,
        });
    }
    if total_bytes > MAX_FORM_BYTES {
        return Err(UserInputValidationError {
            field_errors: BTreeMap::new(),
            form_error: Some(text(Key::ChatUserInputErrFormTooLarge).to_owned()),
        });
    }
    Ok(answers)
}

pub fn redacted_summary(request: &UserInputRequest, answers: &[UserInputAnswer]) -> String {
    let by_field: BTreeMap<&str, &UserInputAnswer> = answers
        .iter()
        .map(|answer| (answer.field_id.as_str(), answer))
        .collect();
    let mut parts = Vec::new();
    for field in &request.fields {
        let Some(answer) = by_field.get(field.id.as_str()) else {
            continue;
        };
        if field.is_secret {
            parts.push(text(Key::ChatUserInputSecretMasked).to_owned());
            continue;
        }
        match field.kind {
            UserInputFieldKind::Boolean => {
                if let Some(value) = answer.bool_value {
                    parts.push(
                        text(if value {
                            Key::ChatUserInputYesBtn
                        } else {
                            Key::ChatUserInputNoBtn
                        })
                        .to_owned(),
                    );
                }
            }
            UserInputFieldKind::SingleSelect => {
                if let Some(value) = answer.values.first() {
                    let label = field
                        .options
                        .iter()
                        .find(|opt| opt.value == *value)
                        .map_or(value.as_str(), |opt| opt.label.as_str());
                    parts.push(truncate_single_line(label, SUMMARY_TRUNCATE_CHARS));
                }
            }
            UserInputFieldKind::MultiSelect => {
                let labels: Vec<&str> = answer
                    .values
                    .iter()
                    .map(|value| {
                        field
                            .options
                            .iter()
                            .find(|opt| opt.value == *value)
                            .map_or(value.as_str(), |opt| opt.label.as_str())
                    })
                    .collect();
                if !labels.is_empty() {
                    parts.push(truncate_single_line(
                        &labels.join(", "),
                        SUMMARY_TRUNCATE_CHARS,
                    ));
                }
            }
            UserInputFieldKind::Text | UserInputFieldKind::Integer | UserInputFieldKind::Number => {
                if let Some(value) = answer.values.first()
                    && !value.is_empty()
                {
                    parts.push(truncate_single_line(value, SUMMARY_TRUNCATE_CHARS));
                }
            }
        }
    }
    parts.join(" · ")
}

fn min_items_error(count: usize) -> String {
    format!(
        "{} {count} {}",
        text(Key::ChatUserInputErrMinPrefix),
        text(Key::ChatUserInputItemUnit)
    )
}

fn max_items_error(count: usize) -> String {
    format!(
        "{} {count} {}",
        text(Key::ChatUserInputErrMaxPrefix),
        text(Key::ChatUserInputItemUnit)
    )
}

fn multi_select_constraint_text(field: &UserInputField, selected_count: usize) -> String {
    let mut parts = Vec::new();
    parts.push(format!(
        "{} {selected_count} {}",
        text(Key::ChatUserInputSelectedPrefix),
        text(Key::ChatUserInputItemUnit)
    ));
    match (field.min_items, field.max_items) {
        (Some(min), Some(max)) => {
            parts.push(format!("{min}–{max} {}", text(Key::ChatUserInputItemUnit)))
        }
        (Some(min), None) => parts.push(min_items_error(min)),
        (None, Some(max)) => parts.push(max_items_error(max)),
        (None, None) => {}
    }
    parts.join(" · ")
}

/// Strictly validates finite decimal / scientific-notation numbers (rejects `NaN`, `inf`, hex, etc.).
fn is_valid_decimal_number(input: &str) -> bool {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    if matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut digits_before = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        digits_before += 1;
        i += 1;
    }
    let mut digits_after = 0;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            digits_after += 1;
            i += 1;
        }
    }
    if digits_before == 0 && digits_after == 0 {
        return false;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let mut exp_digits = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            exp_digits += 1;
            i += 1;
        }
        if exp_digits == 0 {
            return false;
        }
    }
    if i != bytes.len() {
        return false;
    }
    input.parse::<f64>().is_ok_and(f64::is_finite)
}

fn truncate_single_line(value: &str, limit: usize) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let count = chars.clone().count();
    if count <= limit {
        return collapsed;
    }
    let prefix: String = chars.by_ref().take(limit.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn nonblank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

#[derive(Clone)]
enum TextControl {
    Plain(gtk4::Entry),
    Secret(gtk4::PasswordEntry),
}

impl TextControl {
    fn widget(&self) -> gtk4::Widget {
        match self {
            Self::Plain(entry) => entry.clone().upcast(),
            Self::Secret(entry) => entry.clone().upcast(),
        }
    }

    fn clear_text(&self) {
        match self {
            Self::Plain(entry) => entry.set_text(""),
            Self::Secret(entry) => entry.set_text(""),
        }
    }

    fn set_sensitive(&self, sensitive: bool) {
        match self {
            Self::Plain(entry) => entry.set_sensitive(sensitive),
            Self::Secret(entry) => entry.set_sensitive(sensitive),
        }
    }

    fn is_focused(&self) -> bool {
        let w = self.widget();
        if w.has_focus() {
            return true;
        }
        w.root()
            .and_then(|root| root.focus())
            .is_some_and(|focused| focused == w || focused.is_ancestor(&w))
    }

    #[cfg(test)]
    fn set_text(&self, value: &str) {
        match self {
            Self::Plain(entry) => entry.set_text(value),
            Self::Secret(entry) => entry.set_text(value),
        }
    }

    #[cfg(test)]
    fn text(&self) -> String {
        match self {
            Self::Plain(entry) => entry.text().to_string(),
            Self::Secret(entry) => entry.text().to_string(),
        }
    }

    #[cfg(test)]
    fn is_secret(&self) -> bool {
        matches!(self, Self::Secret(_))
    }
}

struct FieldWidgets {
    field: UserInputField,
    error_box: gtk4::Box,
    error_label: gtk4::Label,
    constraint_label: Option<gtk4::Label>,
    interactive_widgets: Vec<gtk4::Widget>,
    text_control: Option<TextControl>,
    other_control: Option<TextControl>,
    single_option_buttons: Vec<(gtk4::Button, gtk4::Box)>,
    other_button: Option<(gtk4::Button, gtk4::Box)>,
    multi_option_buttons: Vec<(gtk4::Button, gtk4::Box)>,
    bool_buttons: Option<(gtk4::ToggleButton, gtk4::ToggleButton)>,
}

/// Native GTK4 / libadwaita inline card for interactive agent user-input prompts.
/// Collapses to a single calm summary row once submitted, skipped, or cancelled.
pub struct UserInputCard {
    pub widget: gtk4::Box,
    request_id: UserInputId,
    request: UserInputRequest,
    display_title: String,
    draft: RefCell<UserInputFormDraft>,
    pending_box: gtk4::Box,
    resolved_box: gtk4::Box,
    resolved_title: gtk4::Label,
    resolved_sep: gtk4::Label,
    resolved_summary_label: gtk4::Label,
    resolved_status: gtk4::Label,
    form_error_box: gtk4::Box,
    form_error_label: gtk4::Label,
    skip_btn: gtk4::Button,
    submit_btn: gtk4::Button,
    fields: RefCell<Vec<FieldWidgets>>,
    syncing_controls: Cell<bool>,
    submitting: Cell<bool>,
    disposition: Cell<Option<UserInputDisposition>>,
    on_submit: UserInputSubmitCallback,
    on_decline: UserInputDeclineCallback,
}

impl UserInputCard {
    pub fn new(
        request: &UserInputRequest,
        on_submit: UserInputSubmitCallback,
        on_decline: UserInputDeclineCallback,
    ) -> Rc<Self> {
        let sanitized = sanitized_request(request);
        let initial_draft = UserInputFormDraft::from_request(&sanitized);
        let display_title = nonblank(sanitized.title.as_deref())
            .unwrap_or_else(|| text(Key::ChatUserInputDefaultTitle))
            .to_owned();

        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("chat-user-input-card");
        widget.set_hexpand(true);
        widget.set_vexpand(false);

        // Resolved calm single-line summary row.
        let resolved_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        resolved_box.add_css_class("chat-user-input-resolved");
        resolved_box.set_hexpand(true);
        resolved_box.set_visible(false);

        let resolved_title = gtk4::Label::new(Some(&display_title));
        resolved_title.add_css_class("chat-user-input-resolved-title");
        resolved_title.set_xalign(0.0);
        resolved_title.set_single_line_mode(true);
        resolved_title.set_ellipsize(pango::EllipsizeMode::End);
        resolved_title.set_valign(gtk4::Align::Center);
        resolved_box.append(&resolved_title);

        let resolved_sep = gtk4::Label::new(Some("·"));
        resolved_sep.add_css_class("chat-user-input-resolved-sep");
        resolved_sep.set_valign(gtk4::Align::Center);
        resolved_sep.set_visible(false);
        resolved_box.append(&resolved_sep);

        let resolved_summary_label = gtk4::Label::new(None);
        resolved_summary_label.add_css_class("chat-user-input-resolved-summary");
        resolved_summary_label.set_xalign(0.0);
        resolved_summary_label.set_hexpand(true);
        resolved_summary_label.set_single_line_mode(true);
        resolved_summary_label.set_ellipsize(pango::EllipsizeMode::End);
        resolved_summary_label.set_valign(gtk4::Align::Center);
        resolved_summary_label.set_visible(false);
        resolved_box.append(&resolved_summary_label);

        let resolved_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        resolved_spacer.set_hexpand(true);
        resolved_box.append(&resolved_spacer);

        let resolved_status = gtk4::Label::new(None);
        resolved_status.add_css_class("chat-user-input-resolved-status");
        resolved_status.set_single_line_mode(true);
        resolved_status.set_valign(gtk4::Align::Center);
        resolved_box.append(&resolved_status);

        // Pending interactive form container.
        let pending_box = gtk4::Box::new(gtk4::Orientation::Vertical, 7);
        pending_box.add_css_class("chat-user-input-body");
        pending_box.set_hexpand(true);

        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        header.add_css_class("chat-user-input-title-row");
        let icon = gtk4::Image::from_icon_name("dialog-question-symbolic");
        icon.set_pixel_size(15);
        icon.add_css_class("chat-user-input-icon");
        icon.set_valign(gtk4::Align::Center);
        header.append(&icon);

        let title_label = gtk4::Label::new(Some(&display_title));
        title_label.add_css_class("chat-user-input-title");
        title_label.set_xalign(0.0);
        title_label.set_hexpand(true);
        title_label.set_wrap(true);
        title_label.set_wrap_mode(pango::WrapMode::WordChar);
        header.append(&title_label);
        pending_box.append(&header);

        let top_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        top_sep.add_css_class("chat-user-input-sep");
        pending_box.append(&top_sep);

        let fields_box = gtk4::Box::new(gtk4::Orientation::Vertical, 7);
        fields_box.add_css_class("chat-user-input-fields");
        pending_box.append(&fields_box);

        let form_error_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        form_error_box.add_css_class("chat-user-input-form-error");
        let form_error_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
        form_error_icon.set_pixel_size(13);
        form_error_icon.set_valign(gtk4::Align::Start);
        form_error_icon.set_margin_top(1);
        let form_error_label = gtk4::Label::new(None);
        form_error_label.set_xalign(0.0);
        form_error_label.set_hexpand(true);
        form_error_label.set_wrap(true);
        form_error_label.set_wrap_mode(pango::WrapMode::WordChar);
        form_error_box.append(&form_error_icon);
        form_error_box.append(&form_error_label);
        form_error_box.set_visible(false);
        pending_box.append(&form_error_box);

        let bottom_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        bottom_sep.add_css_class("chat-user-input-sep");
        pending_box.append(&bottom_sep);

        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions.add_css_class("chat-user-input-actions");

        let skip_btn = gtk4::Button::with_label(text(Key::ChatUserInputSkipBtn));
        skip_btn.add_css_class("compact-btn");
        skip_btn.add_css_class("chat-user-input-skip");
        actions.append(&skip_btn);

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        actions.append(&spacer);

        let submit_btn = gtk4::Button::with_label(text(Key::ChatUserInputSubmitBtn));
        submit_btn.add_css_class("compact-btn");
        submit_btn.add_css_class("suggested-action");
        submit_btn.add_css_class("chat-user-input-submit");
        actions.append(&submit_btn);
        pending_box.append(&actions);

        widget.append(&pending_box);
        widget.append(&resolved_box);

        let card = Rc::new(Self {
            widget,
            request_id: sanitized.id,
            request: sanitized,
            display_title,
            draft: RefCell::new(initial_draft),
            pending_box,
            resolved_box,
            resolved_title,
            resolved_sep,
            resolved_summary_label,
            resolved_status,
            form_error_box,
            form_error_label,
            skip_btn: skip_btn.clone(),
            submit_btn: submit_btn.clone(),
            fields: RefCell::new(Vec::new()),
            syncing_controls: Cell::new(false),
            submitting: Cell::new(false),
            disposition: Cell::new(None),
            on_submit,
            on_decline,
        });

        card.build_fields(&fields_box);

        submit_btn.connect_clicked(glib::clone!(
            #[weak]
            card,
            move |_| card.handle_submit_clicked()
        ));
        skip_btn.connect_clicked(glib::clone!(
            #[weak]
            card,
            move |_| card.handle_skip_clicked()
        ));

        card
    }

    fn build_fields(self: &Rc<Self>, container: &gtk4::Box) {
        let mut field_widgets = Vec::with_capacity(self.request.fields.len());
        for (index, field) in self.request.fields.iter().enumerate() {
            if index > 0 {
                let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
                sep.add_css_class("chat-user-input-sep");
                container.append(&sep);
            }
            let fw = self.build_field_section(container, field);
            field_widgets.push(fw);
        }
        *self.fields.borrow_mut() = field_widgets;
        self.sync_controls_from_draft();
    }

    fn build_field_section(
        self: &Rc<Self>,
        container: &gtk4::Box,
        field: &UserInputField,
    ) -> FieldWidgets {
        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        section.add_css_class("chat-user-input-field");
        section.set_hexpand(true);

        let meta_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let mut has_meta = false;
        if let Some(header) = nonblank(field.header.as_deref()) {
            let chip = gtk4::Label::new(Some(header));
            chip.add_css_class("chat-user-input-header");
            chip.set_single_line_mode(true);
            chip.set_valign(gtk4::Align::Center);
            meta_row.append(&chip);
            has_meta = true;
        }
        if field.required {
            let req = gtk4::Label::new(Some(text(Key::ChatUserInputRequiredLabel)));
            req.add_css_class("chat-user-input-required");
            req.set_single_line_mode(true);
            req.set_valign(gtk4::Align::Center);
            meta_row.append(&req);
            has_meta = true;
        }
        let constraint_label = if field.kind == UserInputFieldKind::MultiSelect {
            let initial_count = self
                .draft
                .borrow()
                .fields
                .get(&field.id)
                .map_or(0, |d| d.selected_multi_indices.len());
            let label = gtk4::Label::new(Some(&multi_select_constraint_text(field, initial_count)));
            label.add_css_class("chat-user-input-constraint");
            label.add_css_class("numeric");
            label.set_single_line_mode(true);
            label.set_valign(gtk4::Align::Center);
            meta_row.append(&label);
            has_meta = true;
            Some(label)
        } else {
            None
        };
        if has_meta {
            section.append(&meta_row);
        }

        let label = gtk4::Label::new(Some(&field.label));
        label.add_css_class("chat-user-input-label");
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(pango::WrapMode::WordChar);
        section.append(&label);

        if let Some(desc) = nonblank(field.description.as_deref()) {
            let desc_label = gtk4::Label::new(Some(desc));
            desc_label.add_css_class("chat-user-input-desc");
            desc_label.set_xalign(0.0);
            desc_label.set_wrap(true);
            desc_label.set_wrap_mode(pango::WrapMode::WordChar);
            section.append(&desc_label);
        }

        let mut interactive_widgets = Vec::new();
        let mut text_control = None;
        let mut other_control = None;
        let mut single_option_buttons = Vec::new();
        let mut other_button = None;
        let mut multi_option_buttons = Vec::new();
        let mut bool_buttons = None;

        match field.kind {
            UserInputFieldKind::SingleSelect => {
                let list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                list.add_css_class("chat-user-input-options");
                for (opt_idx, option) in field.options.iter().enumerate() {
                    let (btn, indicator) = build_option_row(
                        &option.label,
                        nonblank(option.description.as_deref()),
                        false,
                    );
                    let fid = field.id.clone();
                    btn.connect_clicked(glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move |_| {
                            if this.is_locked() {
                                return;
                            }
                            if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid) {
                                d.using_other = false;
                                d.selected_single_index = Some(opt_idx);
                            }
                            this.clear_field_error(&fid);
                            this.sync_controls_from_draft();
                        }
                    ));
                    list.append(&btn);
                    interactive_widgets.push(btn.clone().upcast());
                    single_option_buttons.push((btn, indicator));
                }

                if field.allow_other {
                    let (btn, indicator) =
                        build_option_row(text(Key::ChatUserInputOtherLabel), None, false);
                    let fid_btn = field.id.clone();
                    btn.connect_clicked(glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move |_| {
                            if this.is_locked() {
                                return;
                            }
                            if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid_btn) {
                                d.using_other = true;
                                d.selected_single_index = None;
                            }
                            this.clear_field_error(&fid_btn);
                            this.sync_controls_from_draft();
                            this.focus_other_entry(&fid_btn);
                        }
                    ));
                    list.append(&btn);
                    interactive_widgets.push(btn.clone().upcast());

                    let initial_other = self
                        .draft
                        .borrow()
                        .fields
                        .get(&field.id)
                        .map(|d| d.other_text.clone())
                        .unwrap_or_default();
                    let entry = build_text_control(
                        field.is_secret,
                        text(Key::ChatUserInputOtherPlaceholder),
                        gtk4::InputPurpose::FreeForm,
                        &initial_other,
                    );
                    let entry_widget = entry.widget();
                    entry_widget.add_css_class("chat-user-input-other-entry");
                    entry_widget.set_margin_start(24);
                    let fid_entry = field.id.clone();
                    connect_text_control(&entry, self, move |this, next| {
                        if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid_entry) {
                            d.other_text = next;
                        }
                        this.clear_field_error(&fid_entry);
                    });
                    list.append(&entry_widget);
                    interactive_widgets.push(entry_widget);
                    other_button = Some((btn, indicator));
                    other_control = Some(entry);
                }
                section.append(&list);
            }
            UserInputFieldKind::MultiSelect => {
                let list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                list.add_css_class("chat-user-input-options");
                for (opt_idx, option) in field.options.iter().enumerate() {
                    let (btn, indicator) = build_option_row(
                        &option.label,
                        nonblank(option.description.as_deref()),
                        true,
                    );
                    let fid = field.id.clone();
                    btn.connect_clicked(glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move |_| {
                            if this.is_locked() {
                                return;
                            }
                            if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid)
                                && !d.selected_multi_indices.remove(&opt_idx)
                            {
                                d.selected_multi_indices.insert(opt_idx);
                            }
                            this.clear_field_error(&fid);
                            this.sync_controls_from_draft();
                        }
                    ));
                    list.append(&btn);
                    interactive_widgets.push(btn.clone().upcast());
                    multi_option_buttons.push((btn, indicator));
                }
                section.append(&list);
            }
            UserInputFieldKind::Boolean => {
                let group = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                group.add_css_class("linked");
                group.add_css_class("chat-user-input-bool-group");
                group.set_halign(gtk4::Align::Start);

                let yes_btn = gtk4::ToggleButton::with_label(text(Key::ChatUserInputYesBtn));
                yes_btn.add_css_class("compact-btn");
                yes_btn.add_css_class("chat-user-input-bool-btn");

                let no_btn = gtk4::ToggleButton::with_label(text(Key::ChatUserInputNoBtn));
                no_btn.add_css_class("compact-btn");
                no_btn.add_css_class("chat-user-input-bool-btn");

                let required = field.required;
                let fid_yes = field.id.clone();
                yes_btn.connect_toggled(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |btn| {
                        if this.syncing_controls.get() || this.is_locked() || !btn.is_sensitive() {
                            return;
                        }
                        if btn.is_active() {
                            if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid_yes) {
                                d.bool_value = Some(true);
                            }
                            this.clear_field_error(&fid_yes);
                        } else {
                            let was_true = this
                                .draft
                                .borrow()
                                .fields
                                .get(&fid_yes)
                                .and_then(|d| d.bool_value)
                                == Some(true);
                            if was_true {
                                if required {
                                    // Keep selection active when field is required and user clicks the active button.
                                    this.syncing_controls.set(true);
                                    btn.set_active(true);
                                    this.syncing_controls.set(false);
                                    return;
                                }
                                if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid_yes) {
                                    d.bool_value = None;
                                }
                            }
                        }
                        this.sync_controls_from_draft();
                    }
                ));

                let fid_no = field.id.clone();
                no_btn.connect_toggled(glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |btn| {
                        if this.syncing_controls.get() || this.is_locked() || !btn.is_sensitive() {
                            return;
                        }
                        if btn.is_active() {
                            if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid_no) {
                                d.bool_value = Some(false);
                            }
                            this.clear_field_error(&fid_no);
                        } else {
                            let was_false = this
                                .draft
                                .borrow()
                                .fields
                                .get(&fid_no)
                                .and_then(|d| d.bool_value)
                                == Some(false);
                            if was_false {
                                if required {
                                    this.syncing_controls.set(true);
                                    btn.set_active(true);
                                    this.syncing_controls.set(false);
                                    return;
                                }
                                if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid_no) {
                                    d.bool_value = None;
                                }
                            }
                        }
                        this.sync_controls_from_draft();
                    }
                ));

                group.append(&yes_btn);
                group.append(&no_btn);
                interactive_widgets.push(yes_btn.clone().upcast());
                interactive_widgets.push(no_btn.clone().upcast());
                bool_buttons = Some((yes_btn, no_btn));
                section.append(&group);
            }
            UserInputFieldKind::Text | UserInputFieldKind::Integer | UserInputFieldKind::Number => {
                let (placeholder, purpose) = match field.kind {
                    UserInputFieldKind::Text if field.is_secret => (
                        text(Key::ChatUserInputSecretPlaceholder),
                        gtk4::InputPurpose::Password,
                    ),
                    UserInputFieldKind::Text => (
                        text(Key::ChatUserInputTextPlaceholder),
                        gtk4::InputPurpose::FreeForm,
                    ),
                    UserInputFieldKind::Integer => (
                        text(Key::ChatUserInputIntegerPlaceholder),
                        gtk4::InputPurpose::Digits,
                    ),
                    UserInputFieldKind::Number => (
                        text(Key::ChatUserInputNumberPlaceholder),
                        gtk4::InputPurpose::Number,
                    ),
                    _ => unreachable!(),
                };
                let initial_text = if field.is_secret {
                    String::new()
                } else {
                    self.draft
                        .borrow()
                        .fields
                        .get(&field.id)
                        .map(|d| d.text_value.clone())
                        .unwrap_or_default()
                };
                let control =
                    build_text_control(field.is_secret, placeholder, purpose, &initial_text);
                let control_widget = control.widget();
                let fid = field.id.clone();
                connect_text_control(&control, self, move |this, next| {
                    if let Some(d) = this.draft.borrow_mut().fields.get_mut(&fid) {
                        d.text_value = next;
                    }
                    this.clear_field_error(&fid);
                });
                section.append(&control_widget);
                interactive_widgets.push(control_widget);
                text_control = Some(control);
            }
        }

        let error_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        error_box.add_css_class("chat-user-input-error");
        let error_icon = gtk4::Image::from_icon_name("dialog-error-symbolic");
        error_icon.set_pixel_size(12);
        error_icon.set_valign(gtk4::Align::Start);
        error_icon.set_margin_top(2);
        let error_label = gtk4::Label::new(None);
        error_label.set_xalign(0.0);
        error_label.set_hexpand(true);
        error_label.set_wrap(true);
        error_label.set_wrap_mode(pango::WrapMode::WordChar);
        error_box.append(&error_icon);
        error_box.append(&error_label);
        error_box.set_visible(false);
        section.append(&error_box);

        container.append(&section);

        FieldWidgets {
            field: field.clone(),
            error_box,
            error_label,
            constraint_label,
            interactive_widgets,
            text_control,
            other_control,
            single_option_buttons,
            other_button,
            multi_option_buttons,
            bool_buttons,
        }
    }

    fn is_locked(&self) -> bool {
        self.submitting.get() || self.disposition.get().is_some()
    }

    fn sync_controls_from_draft(&self) {
        let draft_snapshot = self.draft.borrow().clone();
        let mut single_updates: Vec<(gtk4::Button, gtk4::Box, bool)> = Vec::new();
        let mut visibility_updates: Vec<(gtk4::Widget, bool)> = Vec::new();
        let mut constraint_updates: Vec<(gtk4::Label, String)> = Vec::new();
        let mut bool_updates: Vec<(gtk4::ToggleButton, bool)> = Vec::new();

        {
            let fields = self.fields.borrow();
            for fw in fields.iter() {
                let Some(fd) = draft_snapshot.fields.get(&fw.field.id) else {
                    continue;
                };
                match fw.field.kind {
                    UserInputFieldKind::SingleSelect => {
                        for (idx, (btn, indicator)) in fw.single_option_buttons.iter().enumerate() {
                            let active = !fd.using_other && fd.selected_single_index == Some(idx);
                            single_updates.push((btn.clone(), indicator.clone(), active));
                        }
                        if let Some((btn, indicator)) = &fw.other_button {
                            single_updates.push((btn.clone(), indicator.clone(), fd.using_other));
                        }
                        if let Some(other) = &fw.other_control {
                            visibility_updates.push((other.widget(), fd.using_other));
                        }
                    }
                    UserInputFieldKind::MultiSelect => {
                        for (idx, (btn, indicator)) in fw.multi_option_buttons.iter().enumerate() {
                            let active = fd.selected_multi_indices.contains(&idx);
                            single_updates.push((btn.clone(), indicator.clone(), active));
                        }
                        if let Some(constraint) = &fw.constraint_label {
                            constraint_updates.push((
                                constraint.clone(),
                                multi_select_constraint_text(
                                    &fw.field,
                                    fd.selected_multi_indices.len(),
                                ),
                            ));
                        }
                    }
                    UserInputFieldKind::Boolean => {
                        if let Some((yes_btn, no_btn)) = &fw.bool_buttons {
                            let want_yes = fd.bool_value == Some(true);
                            let want_no = fd.bool_value == Some(false);
                            bool_updates.push((yes_btn.clone(), want_yes));
                            bool_updates.push((no_btn.clone(), want_no));
                        }
                    }
                    UserInputFieldKind::Text
                    | UserInputFieldKind::Integer
                    | UserInputFieldKind::Number => {}
                }
            }
        }

        let prev_syncing = self.syncing_controls.replace(true);
        for (btn, indicator, active) in single_updates {
            set_option_selected(&btn, &indicator, active);
        }
        for (widget, visible) in visibility_updates {
            widget.set_visible(visible);
        }
        for (label, value) in constraint_updates {
            label.set_text(&value);
        }
        for (btn, want_active) in bool_updates {
            if btn.is_active() != want_active {
                btn.set_active(want_active);
            }
        }
        self.syncing_controls.set(prev_syncing);
    }

    fn focus_other_entry(&self, field_id: &str) {
        let target = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| fw.other_control.as_ref().map(TextControl::widget));
        if let Some(widget) = target {
            widget.grab_focus();
        }
    }

    fn clear_field_error(&self, field_id: &str) {
        let target = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .map(|fw| (fw.error_label.clone(), fw.error_box.clone()));
        if let Some((error_label, error_box)) = target {
            error_label.set_text("");
            error_box.set_visible(false);
        }
        if self.form_error_box.is_visible() {
            self.form_error_label.set_text("");
            self.form_error_box.set_visible(false);
        }
    }

    fn apply_validation_error(&self, error: &UserInputValidationError) {
        let updates: Vec<(gtk4::Label, gtk4::Box, Option<String>)> = self
            .fields
            .borrow()
            .iter()
            .map(|fw| {
                (
                    fw.error_label.clone(),
                    fw.error_box.clone(),
                    error.field_errors.get(&fw.field.id).cloned(),
                )
            })
            .collect();
        for (error_label, error_box, msg) in updates {
            if let Some(msg) = msg {
                error_label.set_text(&msg);
                error_box.set_visible(true);
            } else {
                error_label.set_text("");
                error_box.set_visible(false);
            }
        }
        if let Some(form_err) = nonblank(error.form_error.as_deref()) {
            self.form_error_label.set_text(form_err);
            self.form_error_box.set_visible(true);
        } else {
            self.form_error_label.set_text("");
            self.form_error_box.set_visible(false);
        }
    }

    fn handle_submit_clicked(self: &Rc<Self>) {
        if self.is_locked() {
            return;
        }
        let answers = {
            let draft = self.draft.borrow();
            match validate_form(&self.request, &draft) {
                Ok(answers) => answers,
                Err(err) => {
                    self.apply_validation_error(&err);
                    return;
                }
            }
        };
        let summary = redacted_summary(&self.request, &answers);
        self.apply_validation_error(&UserInputValidationError::default());
        self.set_submitting(true);
        (self.on_submit)(self.request_id, answers, summary);
    }

    fn handle_skip_clicked(self: &Rc<Self>) {
        if self.is_locked() {
            return;
        }
        self.apply_validation_error(&UserInputValidationError::default());
        self.set_submitting(true);
        (self.on_decline)(self.request_id);
    }

    pub fn request_id(&self) -> UserInputId {
        self.request_id
    }

    pub fn is_resolved(&self) -> bool {
        self.disposition.get().is_some()
    }

    pub fn has_focused_entry(&self) -> bool {
        if self.is_resolved() {
            return false;
        }
        for fw in self.fields.borrow().iter() {
            if fw
                .text_control
                .as_ref()
                .is_some_and(TextControl::is_focused)
                || fw
                    .other_control
                    .as_ref()
                    .is_some_and(TextControl::is_focused)
            {
                return true;
            }
        }
        false
    }

    pub fn set_submitting(&self, submitting: bool) {
        if self.disposition.get().is_some() {
            return;
        }
        self.submitting.set(submitting);
        let enabled = !submitting;
        self.skip_btn.set_sensitive(enabled);
        self.submit_btn.set_sensitive(enabled);
        self.submit_btn.set_label(text(if submitting {
            Key::ChatUserInputSubmittingLabel
        } else {
            Key::ChatUserInputSubmitBtn
        }));
        let widgets: Vec<gtk4::Widget> = self
            .fields
            .borrow()
            .iter()
            .flat_map(|fw| fw.interactive_widgets.iter().cloned())
            .collect();
        for widget in widgets {
            widget.set_sensitive(enabled);
        }
    }

    pub fn set_error(&self, message: &str) {
        if self.disposition.get().is_some() {
            return;
        }
        self.set_submitting(false);
        let trimmed = message.trim();
        self.form_error_label.set_text(trimmed);
        self.form_error_box.set_visible(!trimmed.is_empty());
    }

    pub fn resolve(&self, disposition: UserInputDisposition, summary: Option<&str>) {
        if self.disposition.get().is_some() {
            return;
        }
        self.disposition.set(Some(disposition));
        self.submitting.set(false);
        self.clear_draft_and_secrets();

        let status_key = match disposition {
            UserInputDisposition::Submitted => Key::ChatUserInputSubmittedLabel,
            UserInputDisposition::Declined => Key::ChatUserInputDeclinedLabel,
            UserInputDisposition::Cancelled => Key::ChatUserInputCancelledLabel,
        };
        self.resolved_title.set_text(&self.display_title);
        self.resolved_status.set_text(text(status_key));
        if disposition == UserInputDisposition::Submitted
            && let Some(sum) = nonblank(summary)
        {
            self.resolved_summary_label.set_text(sum);
            self.resolved_sep.set_visible(true);
            self.resolved_summary_label.set_visible(true);
        } else {
            self.resolved_summary_label.set_text("");
            self.resolved_sep.set_visible(false);
            self.resolved_summary_label.set_visible(false);
        }

        self.pending_box.set_visible(false);
        self.resolved_box.set_visible(true);
        self.widget.add_css_class("resolved");
    }

    /// Immediately wipes all in-memory draft values and clears every `Entry`/`PasswordEntry`.
    pub fn clear_draft_and_secrets(&self) {
        self.draft.borrow_mut().clear();
        let (controls, interactive_widgets) = {
            let fields = self.fields.borrow();
            let mut controls = Vec::new();
            let mut interactive_widgets = Vec::new();
            for fw in fields.iter() {
                if let Some(control) = &fw.text_control {
                    controls.push(control.clone());
                }
                if let Some(control) = &fw.other_control {
                    controls.push(control.clone());
                }
                interactive_widgets.extend(fw.interactive_widgets.iter().cloned());
            }
            (controls, interactive_widgets)
        };
        let prev_syncing = self.syncing_controls.replace(true);
        for control in controls {
            control.clear_text();
            control.set_sensitive(false);
        }
        for widget in interactive_widgets {
            widget.set_sensitive(false);
        }
        self.syncing_controls.set(prev_syncing);
    }

    #[cfg(test)]
    pub fn is_submitting(&self) -> bool {
        self.submitting.get()
    }

    #[cfg(test)]
    pub fn disposition(&self) -> Option<UserInputDisposition> {
        self.disposition.get()
    }

    #[cfg(test)]
    pub fn form_error_text(&self) -> String {
        if self.form_error_box.is_visible() {
            self.form_error_label.text().to_string()
        } else {
            String::new()
        }
    }

    #[cfg(test)]
    pub fn field_error_text(&self, field_id: &str) -> String {
        self.fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id && fw.error_box.is_visible())
            .map(|fw| fw.error_label.text().to_string())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub fn resolved_summary_text(&self) -> String {
        if self.resolved_summary_label.is_visible() {
            self.resolved_summary_label.text().to_string()
        } else {
            String::new()
        }
    }

    #[cfg(test)]
    pub fn resolved_status_text(&self) -> String {
        if self.resolved_box.is_visible() {
            self.resolved_status.text().to_string()
        } else {
            String::new()
        }
    }

    #[cfg(test)]
    pub fn submit_button(&self) -> &gtk4::Button {
        &self.submit_btn
    }

    #[cfg(test)]
    pub fn skip_button(&self) -> &gtk4::Button {
        &self.skip_btn
    }

    #[cfg(test)]
    pub fn field_entry_text(&self, field_id: &str) -> Option<String> {
        self.fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| fw.text_control.as_ref().map(TextControl::text))
    }

    #[cfg(test)]
    pub fn field_entry_is_secret(&self, field_id: &str) -> Option<bool> {
        self.fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| fw.text_control.as_ref().map(TextControl::is_secret))
    }

    #[cfg(test)]
    pub fn set_field_entry_text(&self, field_id: &str, value: &str) -> bool {
        let control = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| fw.text_control.clone());
        let Some(control) = control else {
            return false;
        };
        control.set_text(value);
        true
    }

    #[cfg(test)]
    pub fn set_other_entry_text(&self, field_id: &str, value: &str) -> bool {
        let control = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| fw.other_control.clone());
        let Some(control) = control else {
            return false;
        };
        control.set_text(value);
        true
    }

    #[cfg(test)]
    pub fn click_single_option(&self, field_id: &str, index: usize) -> bool {
        let btn = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| fw.single_option_buttons.get(index).map(|(b, _)| b.clone()));
        let Some(btn) = btn else {
            return false;
        };
        btn.emit_clicked();
        true
    }

    #[cfg(test)]
    pub fn click_other_option(&self, field_id: &str) -> bool {
        let btn = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| fw.other_button.as_ref().map(|(b, _)| b.clone()));
        let Some(btn) = btn else {
            return false;
        };
        btn.emit_clicked();
        true
    }

    #[cfg(test)]
    pub fn click_multi_option(&self, field_id: &str, index: usize) -> bool {
        let btn = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| fw.multi_option_buttons.get(index).map(|(b, _)| b.clone()));
        let Some(btn) = btn else {
            return false;
        };
        btn.emit_clicked();
        true
    }

    #[cfg(test)]
    pub fn click_bool(&self, field_id: &str, value: bool) -> bool {
        let btn = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| {
                fw.bool_buttons
                    .as_ref()
                    .map(|(yes, no)| if value { yes.clone() } else { no.clone() })
            });
        let Some(btn) = btn else {
            return false;
        };
        btn.set_active(true);
        true
    }

    #[cfg(test)]
    pub fn bool_button_states(&self, field_id: &str) -> Option<(bool, bool)> {
        self.fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| {
                fw.bool_buttons
                    .as_ref()
                    .map(|(yes, no)| (yes.is_active(), no.is_active()))
            })
    }

    #[cfg(test)]
    pub fn toggle_bool_button(&self, field_id: &str, yes_button: bool, active: bool) -> bool {
        let btn = self
            .fields
            .borrow()
            .iter()
            .find(|fw| fw.field.id == field_id)
            .and_then(|fw| {
                fw.bool_buttons
                    .as_ref()
                    .map(|(yes, no)| if yes_button { yes.clone() } else { no.clone() })
            });
        let Some(btn) = btn else {
            return false;
        };
        btn.set_active(active);
        true
    }

    #[cfg(test)]
    pub fn draft_is_empty(&self) -> bool {
        self.draft.borrow().fields.is_empty()
    }
}

fn build_option_row(
    label: &str,
    description: Option<&str>,
    multi: bool,
) -> (gtk4::Button, gtk4::Box) {
    let btn = gtk4::Button::new();
    btn.add_css_class("flat");
    btn.add_css_class("chat-user-input-option");
    btn.set_hexpand(true);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_hexpand(true);

    let indicator = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    indicator.add_css_class("chat-user-input-indicator");
    indicator.add_css_class(if multi { "multi" } else { "single" });
    indicator.set_size_request(14, 14);
    indicator.set_hexpand(false);
    indicator.set_vexpand(false);
    indicator.set_halign(gtk4::Align::Center);
    indicator.set_valign(gtk4::Align::Start);
    indicator.set_margin_top(2);

    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class("chat-user-input-indicator-mark");
    dot.set_hexpand(true);
    dot.set_vexpand(true);
    dot.set_halign(gtk4::Align::Center);
    dot.set_valign(gtk4::Align::Center);
    indicator.append(&dot);
    row.append(&indicator);

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    text_col.set_hexpand(true);

    let title = gtk4::Label::new(Some(label));
    title.add_css_class("chat-user-input-option-label");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_wrap_mode(pango::WrapMode::WordChar);
    text_col.append(&title);

    if let Some(desc) = description {
        let desc_label = gtk4::Label::new(Some(desc));
        desc_label.add_css_class("chat-user-input-option-desc");
        desc_label.set_xalign(0.0);
        desc_label.set_wrap(true);
        desc_label.set_wrap_mode(pango::WrapMode::WordChar);
        text_col.append(&desc_label);
    }

    row.append(&text_col);
    btn.set_child(Some(&row));
    (btn, indicator)
}

fn set_option_selected(btn: &gtk4::Button, indicator: &gtk4::Box, selected: bool) {
    if selected {
        btn.add_css_class("selected");
        indicator.add_css_class("selected");
    } else {
        btn.remove_css_class("selected");
        indicator.remove_css_class("selected");
    }
}

fn build_text_control(
    is_secret: bool,
    placeholder: &str,
    purpose: gtk4::InputPurpose,
    initial: &str,
) -> TextControl {
    if is_secret {
        let entry = gtk4::PasswordEntry::new();
        entry.set_placeholder_text(Some(placeholder));
        entry.set_hexpand(true);
        entry.add_css_class("chat-user-input-entry");
        TextControl::Secret(entry)
    } else {
        let entry = gtk4::Entry::new();
        entry.set_placeholder_text(Some(placeholder));
        entry.set_input_purpose(purpose);
        entry.set_hexpand(true);
        entry.add_css_class("chat-user-input-entry");
        if !initial.is_empty() {
            entry.set_text(initial);
        }
        TextControl::Plain(entry)
    }
}

fn connect_text_control<F>(control: &TextControl, card: &Rc<UserInputCard>, on_change: F)
where
    F: Fn(&Rc<UserInputCard>, String) + 'static,
{
    match control {
        TextControl::Plain(entry) => {
            entry.connect_changed(glib::clone!(
                #[weak]
                card,
                move |e| {
                    if card.syncing_controls.get() || card.is_resolved() {
                        return;
                    }
                    on_change(&card, e.text().to_string());
                }
            ));
        }
        TextControl::Secret(entry) => {
            entry.connect_changed(glib::clone!(
                #[weak]
                card,
                move |e| {
                    if card.syncing_controls.get() || card.is_resolved() {
                        return;
                    }
                    on_change(&card, e.text().to_string());
                }
            ));
        }
    }
}
