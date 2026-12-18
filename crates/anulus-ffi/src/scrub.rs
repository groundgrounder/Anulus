use anulus_core::orchestrator::RuntimeOutputFilter;
use serde_json::Value;

pub(crate) fn scrub_json(text: String, filter: &RuntimeOutputFilter) -> String {
    if let Ok(mut value) = serde_json::from_str(&text) {
        scrub_value(&mut value, filter);
        value.to_string()
    } else {
        filter.text(text)
    }
}

fn scrub_value(value: &mut Value, filter: &RuntimeOutputFilter) {
    match value {
        Value::String(text) => *text = filter.text(std::mem::take(text)),
        Value::Array(items) => {
            for item in items {
                scrub_value(item, filter);
            }
        }
        Value::Object(fields) => {
            for (key, mut value) in std::mem::take(fields) {
                scrub_value(&mut value, filter);
                fields.insert(filter.text(key), value);
            }
        }
        _ => {}
    }
}
