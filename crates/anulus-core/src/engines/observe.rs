use super::{EngineAdapter, EngineLaunchPlan};
use crate::Usage;
use serde::Serialize;
use serde_json::Value;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const TAIL_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Observability {
    pub model: Option<String>,
    pub engine_session_id: Option<String>,
    pub usage: Option<Usage>,
}

#[derive(Clone, Copy, Default)]
pub struct ObservationInput<'a> {
    pub stream: &'a str,
    pub session_records: &'a str,
}

pub fn extract_observability(
    adapter: EngineAdapter,
    source: ObservationInput<'_>,
) -> Observability {
    let mut observation = Observability::default();
    let mut usage = Usage::default();
    for value in rows(source.stream) {
        match (adapter, value["type"].as_str().unwrap_or_default()) {
            (EngineAdapter::Agy, "init" | "result") => {
                update_string(
                    &mut observation.engine_session_id,
                    &value["conversation_id"],
                );
                merge_usage(&mut usage, &value["usage"], AGY, false);
            }
            (EngineAdapter::Codex, "thread.started") => {
                update_string(&mut observation.engine_session_id, &value["thread_id"]);
            }
            (EngineAdapter::Codex, "turn.completed") => {
                merge_usage(&mut usage, &value["usage"], CODEX, true);
            }
            (EngineAdapter::Omp, "session") => {
                update_string(&mut observation.engine_session_id, &value["id"]);
            }
            (EngineAdapter::Omp, "message_end") if value["message"]["role"] == "assistant" => {
                omp_message(&mut observation, &mut usage, &value["message"]);
            }
            (EngineAdapter::Configured, "anulus_observability") => {
                update_string(
                    &mut observation.engine_session_id,
                    &value["engine_session_id"],
                );
                update_string(&mut observation.model, &value["model"]);
                merge_usage(&mut usage, &value["usage"], GENERIC, false);
                if let Some(cost) = cost(&value["usage"]["cost_usd"]) {
                    usage.cost_usd = Some(cost);
                    usage.cost_estimated =
                        value["usage"]["cost_estimated"].as_bool().unwrap_or(false);
                }
            }
            _ => {}
        }
    }
    for value in rows(source.session_records) {
        match (adapter, value["type"].as_str().unwrap_or_default()) {
            (EngineAdapter::Agy, "PLANNER_RESPONSE") => {
                update_string(&mut observation.model, &value["model"])
            }
            (EngineAdapter::Codex, "turn_context") => {
                update_string(&mut observation.model, &value["payload"]["model"])
            }
            (EngineAdapter::Codex, "session_meta") => {
                update_string(&mut observation.engine_session_id, &value["payload"]["id"]);
            }
            (EngineAdapter::Omp, "session") if observation.engine_session_id.is_none() => {
                update_string(&mut observation.engine_session_id, &value["id"]);
            }
            (EngineAdapter::Omp, "message")
                if source.stream.is_empty() && value["message"]["role"] == "assistant" =>
            {
                omp_message(&mut observation, &mut usage, &value["message"]);
            }
            _ => {}
        }
    }
    if adapter == EngineAdapter::Codex && usage == Usage::default() {
        for value in rows(source.session_records).filter(|value| {
            value["type"] == "event_msg" && value["payload"]["type"] == "token_count"
        }) {
            merge_usage(
                &mut usage,
                &value["payload"]["info"]["total_token_usage"],
                CODEX,
                false,
            );
        }
    }
    observation.usage = (usage != Usage::default()).then_some(usage);
    observation
}

const AGY: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "thinking_tokens",
];
const CODEX: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cached_input_tokens",
    "reasoning_output_tokens",
];
const OMP: [&str; 4] = ["input", "output", "cacheRead", "reasoningTokens"];
const GENERIC: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "reasoning_tokens",
];

fn rows(source: &str) -> impl Iterator<Item = Value> {
    source
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
}

fn update_string(target: &mut Option<String>, value: &Value) {
    if let Some(value) = value.as_str().filter(|text| !text.trim().is_empty()) {
        *target = Some(value.to_owned());
    }
}

fn merge_usage(usage: &mut Usage, object: &Value, keys: [&str; 4], sum: bool) {
    for (target, key) in [
        &mut usage.input_tokens,
        &mut usage.output_tokens,
        &mut usage.cache_read_tokens,
        &mut usage.reasoning_tokens,
    ]
    .into_iter()
    .zip(keys)
    {
        if let Some(value) = object[key].as_u64() {
            *target = Some(if sum {
                target.unwrap_or(0).saturating_add(value)
            } else {
                value
            });
        }
    }
}

fn cost(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
}

fn omp_message(observation: &mut Observability, usage: &mut Usage, message: &Value) {
    update_string(&mut observation.model, &message["model"]);
    merge_usage(usage, &message["usage"], OMP, true);
    if let Some(cost) = cost(&message["usage"]["cost"]["total"]) {
        let total = usage.cost_usd.unwrap_or(0.0) + cost;
        usage.cost_usd = total.is_finite().then_some(total);
        usage.cost_estimated = usage.cost_usd.is_some();
    }
}

impl EngineLaunchPlan {
    pub(crate) fn observe(&self, stream: &str) -> Observability {
        let stream_observation = extract_observability(
            self.adapter,
            ObservationInput {
                stream,
                session_records: "",
            },
        );
        let mut records = Vec::new();
        let home = self.directory().join("home");
        let (root, prefix, suffix) = match self.adapter {
            EngineAdapter::Agy => (
                home.join(".gemini/antigravity-cli/brain"),
                "transcript_full",
                ".jsonl",
            ),
            EngineAdapter::Codex => (home.join(".codex/sessions"), "rollout-", ".jsonl"),
            EngineAdapter::Omp => (home, "", ".jsonl"),
            EngineAdapter::Configured => return stream_observation,
        };
        find_records(&root, prefix, suffix, 0, &mut records);
        if let Some(id) = stream_observation.engine_session_id.as_deref() {
            records.retain(|path| {
                path.to_string_lossy().contains(id)
                    || (self.adapter == EngineAdapter::Omp
                        && read_tail(path).lines().any(|line| line.contains(id)))
            });
        }
        let Some(path) = records.into_iter().max_by_key(|path| {
            (
                fs::metadata(path).and_then(|info| info.modified()).ok(),
                path.clone(),
            )
        }) else {
            return stream_observation;
        };
        let session_records = read_tail(&path);
        extract_observability(
            self.adapter,
            ObservationInput {
                stream,
                session_records: &session_records,
            },
        )
    }
}

fn find_records(
    root: &Path,
    prefix: &str,
    suffix: &str,
    depth: usize,
    output: &mut Vec<std::path::PathBuf>,
) {
    if depth >= 10 || output.len() >= 256 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            find_records(&entry.path(), prefix, suffix, depth + 1, output);
        } else if kind.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(prefix) && name.ends_with(suffix))
        {
            output.push(entry.path());
        }
        if output.len() >= 256 {
            break;
        }
    }
}

fn read_tail(path: &Path) -> String {
    let read = || -> std::io::Result<_> {
        let mut file = fs::File::open(path)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(TAIL_LIMIT)))?;
        let mut bytes = Vec::new();
        file.take(TAIL_LIMIT).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    read().unwrap_or_default()
}
