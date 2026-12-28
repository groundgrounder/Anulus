use crate::*;
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::BTreeSet;

pub(super) const MAX_FIELDS: usize = 32;
pub(super) const MAX_OPTIONS: usize = 64;
const MAX_TEXT: usize = 4096;
const MAX_FORM_BYTES: usize = 128 * 1024;

pub(crate) fn within_budget(params: &Value) -> bool {
    fn consume(value: &Value, budget: &mut usize) -> Option<()> {
        *budget = budget.checked_sub(1)?;
        match value {
            Value::String(value) => *budget = budget.checked_sub(value.len())?,
            Value::Array(items) => {
                for item in items {
                    consume(item, budget)?;
                }
            }
            Value::Object(fields) => {
                for (key, field) in fields {
                    *budget = budget.checked_sub(key.len())?;
                    consume(field, budget)?;
                }
            }
            _ => {}
        }
        Some(())
    }
    let mut budget = MAX_FORM_BYTES;
    consume(params, &mut budget).is_some()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum UserInputRoute {
    Form,
    CodexTool,
    AcpPermissionChoice { reject_option_id: Option<String> },
}

pub(crate) struct InputForm {
    pub title: Option<String>,
    pub item: Option<String>,
    pub fields: Vec<UserInputField>,
}

impl UserInputRequest {
    pub fn validate_answers(&self, answers: &[UserInputAnswer]) -> RuntimeResult<()> {
        checked_answers(&self.fields, answers).map(|_| ())
    }
}

impl UserInputRoute {
    pub fn result(&self, disposition: UserInputDisposition) -> Value {
        match self {
            Self::CodexTool => json!({"answers":{}}),
            Self::Form if disposition == UserInputDisposition::Cancelled => {
                json!({"action":"cancel"})
            }
            Self::Form => json!({"action":"decline"}),
            Self::AcpPermissionChoice { reject_option_id } => {
                if disposition == UserInputDisposition::Cancelled {
                    json!({"outcome":{"outcome":"cancelled"}})
                } else if let Some(reject_id) = reject_option_id {
                    json!({"outcome":{"outcome":"selected","optionId":reject_id}})
                } else {
                    json!({"outcome":{"outcome":"cancelled"}})
                }
            }
        }
    }

    pub fn submit(
        &self,
        fields: &[UserInputField],
        answers: &[UserInputAnswer],
    ) -> RuntimeResult<Value> {
        let content = checked_answers(fields, answers)?;
        Ok(match self {
            Self::CodexTool => {
                json!({"answers":content.into_iter().map(|(key, value)| (key, json!({"answers":[value]}))).collect::<Map<_, _>>()})
            }
            Self::Form => json!({"action":"accept","content":content}),
            Self::AcpPermissionChoice { .. } => {
                let chosen = fields
                    .first()
                    .and_then(|field| content.get(&field.id))
                    .and_then(Value::as_str)
                    .ok_or_else(invalid)?;
                json!({"outcome":{"outcome":"selected","optionId":chosen}})
            }
        })
    }
}

fn checked_answers(
    fields: &[UserInputField],
    answers: &[UserInputAnswer],
) -> RuntimeResult<Map<String, Value>> {
    if answers.len() > fields.len() {
        return Err(invalid());
    }
    let mut content = Map::new();
    let mut budget = MAX_FORM_BYTES;
    for answer in answers {
        let field = fields
            .iter()
            .find(|field| field.id == answer.field_id)
            .ok_or_else(invalid)?;
        if content.contains_key(&field.id)
            || answer.values.len() > MAX_OPTIONS
            || answer.values.iter().any(|value| value.len() > MAX_TEXT)
        {
            return Err(invalid());
        }
        for value in &answer.values {
            budget = budget.checked_sub(value.len()).ok_or_else(invalid)?;
        }
        let value = encode(field, answer).ok_or_else(invalid)?;
        content.insert(field.id.clone(), value);
    }
    if fields
        .iter()
        .any(|field| field.required && !content.contains_key(&field.id))
    {
        return Err(invalid());
    }
    Ok(content)
}

fn invalid() -> RuntimeError {
    RuntimeError::new(ErrorCode::InvalidInput, "user_input")
}

fn encode(field: &UserInputField, answer: &UserInputAnswer) -> Option<Value> {
    use UserInputFieldKind::*;
    let values = answer.values.as_slice();
    let offered = |value: &str| field.options.iter().any(|option| option.value == value);
    match (field.kind, values, answer.bool_value) {
        (Boolean, [], Some(value)) => Some(json!(value)),
        (SingleSelect, [value], None)
            if offered(value)
                || (field.allow_other
                    && !(field.required && !field.is_secret && value.trim().is_empty())) =>
        {
            Some(json!(value))
        }
        (MultiSelect, values, None)
            if values.len() >= field.min_items.unwrap_or(0)
                && values.len() <= field.max_items.unwrap_or(MAX_OPTIONS)
                && values.iter().all(|value| offered(value))
                && values.iter().collect::<BTreeSet<_>>().len() == values.len() =>
        {
            Some(json!(values))
        }
        (Text, [value], None) => Some(json!(value)),
        (Integer, [value], None) => value.trim().parse::<i64>().ok().map(Value::from),
        (Number, [value], None) => {
            serde_json::Number::from_f64(value.trim().parse().ok()?).map(Value::Number)
        }
        _ => None,
    }
}

pub(super) fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| text.len() <= MAX_TEXT)
        .map(str::to_owned)
}

pub(super) fn form(params: &Value) -> Option<InputForm> {
    let schema = &params["requestedSchema"];
    let properties = schema["properties"].as_object()?;
    if properties.len() > MAX_FIELDS {
        return None;
    }
    let required = match schema.get("required") {
        Some(required) => required.as_array()?.as_slice(),
        None => &[],
    };
    if required.len() > MAX_FIELDS {
        return None;
    }
    let mut fields: Vec<_> = properties
        .iter()
        .filter_map(|(key, property)| {
            schema_field(key, property, required.iter().any(|value| value == key))
        })
        .collect();
    fields.sort_by(|a, b| natural_cmp(&a.id, &b.id));
    if fields.is_empty()
        || required
            .iter()
            .any(|key| !fields.iter().any(|field| key == &field.id))
    {
        return None;
    }
    Some(InputForm {
        title: text(&params["message"]),
        item: None,
        fields,
    })
}

fn schema_field(key: &str, property: &Value, required: bool) -> Option<UserInputField> {
    use UserInputFieldKind::*;
    if key.is_empty() || key.len() > MAX_TEXT {
        return None;
    }
    let (kind, options, allow_other, min_items, max_items) = match property.get("type") {
        Some(Value::String(kind)) => match kind.as_str() {
            "string"
                if ["enum", "anyOf", "oneOf"]
                    .iter()
                    .any(|key| property.get(*key).is_some()) =>
            {
                let (options, allow_other) = single_select_options(property)?;
                (SingleSelect, options, allow_other, None, None)
            }
            "array" => {
                let options = schema_options(&property["items"])?;
                let min_items = item_limit(property, "minItems")?;
                let max_items = item_limit(property, "maxItems")?;
                if min_items.unwrap_or(0) > max_items.unwrap_or(MAX_OPTIONS).min(options.len()) {
                    return None;
                }
                (MultiSelect, options, false, min_items, max_items)
            }
            "string" => (Text, Vec::new(), false, None, None),
            "boolean" => (Boolean, Vec::new(), false, None, None),
            "integer" => (Integer, Vec::new(), false, None, None),
            "number" => (Number, Vec::new(), false, None, None),
            _ => return None,
        },
        None if property.get("oneOf").is_some_and(Value::is_array)
            || property.get("anyOf").is_some_and(Value::is_array) =>
        {
            let (options, allow_other) = single_select_options(property)?;
            (SingleSelect, options, allow_other, None, None)
        }
        _ => return None,
    };
    let default = &property["default"];
    let is_secret = property["format"] == "password" && kind == Text;
    let mut field = UserInputField {
        id: key.into(),
        header: None,
        label: text(&property["title"]).unwrap_or_else(|| key.into()),
        description: text(&property["description"]),
        kind,
        required,
        allow_other,
        is_secret,
        options,
        default_values: Vec::new(),
        default_bool: None,
        min_items,
        max_items,
    };
    if !is_secret {
        let values = match (kind, default) {
            (MultiSelect, Value::Array(items)) if items.len() <= MAX_OPTIONS => {
                items.iter().map(text).collect()
            }
            (Integer | Number, Value::Number(number)) => Some(vec![number.to_string()]),
            (_, Value::String(_)) => text(default).map(|value| vec![value]),
            _ => Some(Vec::new()),
        };
        if let Some(values) = values {
            let answer = UserInputAnswer {
                field_id: key.into(),
                values,
                bool_value: default.as_bool(),
            };
            if encode(&field, &answer).is_some() {
                field.default_values = answer.values;
                field.default_bool = answer.bool_value;
            }
        }
    }
    Some(field)
}

fn item_limit(property: &Value, name: &str) -> Option<Option<usize>> {
    property.get(name).map_or(Some(None), |limit| {
        Some(Some(limit.as_u64()?.try_into().ok()?))
    })
}

fn single_select_options(schema: &Value) -> Option<(Vec<UserInputOption>, bool)> {
    if schema.get("enum").is_some() {
        return schema_options(schema).map(|options| (options, false));
    }
    let entries = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))?
        .as_array()?;
    if entries.is_empty() || entries.len() > MAX_OPTIONS + 1 {
        return None;
    }
    let mut options = Vec::new();
    let mut allow_other = false;
    for entry in entries {
        if entry.get("const").is_some() {
            let value = text(&entry["const"])?;
            let label = text(&entry["title"]).unwrap_or_else(|| value.clone());
            let description = text(&entry["description"]);
            options.push(UserInputOption {
                value,
                label,
                description,
            });
        } else if entry["type"] == "string"
            && ["enum", "oneOf", "anyOf"]
                .iter()
                .all(|nested| entry.get(*nested).is_none())
        {
            allow_other = true;
        } else {
            return None;
        }
    }
    if options.is_empty() || options.len() > MAX_OPTIONS {
        return None;
    }
    (options
        .iter()
        .map(|option| &option.value)
        .collect::<BTreeSet<_>>()
        .len()
        == options.len())
    .then_some((options, allow_other))
}

fn schema_options(schema: &Value) -> Option<Vec<UserInputOption>> {
    let (entries, constants) = if let Some(entries) = schema.get("enum") {
        (entries.as_array()?, false)
    } else {
        (
            schema
                .get("oneOf")
                .or_else(|| schema.get("anyOf"))?
                .as_array()?,
            true,
        )
    };
    if entries.is_empty() || entries.len() > MAX_OPTIONS {
        return None;
    }
    let options: Vec<_> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let (value, label, description) = if constants {
                (
                    text(&entry["const"])?,
                    text(&entry["title"]),
                    text(&entry["description"]),
                )
            } else {
                let label = schema["enumNames"]
                    .as_array()
                    .and_then(|names| names.get(index))
                    .and_then(text);
                (text(entry)?, label, None)
            };
            Some(UserInputOption {
                label: label.unwrap_or_else(|| value.clone()),
                value,
                description,
            })
        })
        .collect::<Option<_>>()?;
    (options
        .iter()
        .map(|option| &option.value)
        .collect::<BTreeSet<_>>()
        .len()
        == options.len())
    .then_some(options)
}

fn natural_cmp(mut a: &str, mut b: &str) -> Ordering {
    while let (Some(left), Some(right)) = (a.chars().next(), b.chars().next()) {
        if left.is_ascii_digit() && right.is_ascii_digit() {
            let a_end = a.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(a.len());
            let b_end = b.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(b.len());
            let a_digits = a[..a_end].trim_start_matches('0');
            let b_digits = b[..b_end].trim_start_matches('0');
            let order = a_digits
                .len()
                .cmp(&b_digits.len())
                .then_with(|| a_digits.cmp(b_digits))
                .then_with(|| a_end.cmp(&b_end));
            if order != Ordering::Equal {
                return order;
            }
            a = &a[a_end..];
            b = &b[b_end..];
        } else {
            let order = left.cmp(&right);
            if order != Ordering::Equal {
                return order;
            }
            a = &a[left.len_utf8()..];
            b = &b[right.len_utf8()..];
        }
    }
    a.len().cmp(&b.len())
}
