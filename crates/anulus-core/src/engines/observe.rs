use super::{EngineAdapter, EngineLaunchPlan};
use crate::{Usage, config::HomeMode};
use chrono::DateTime;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const TAIL_LIMIT: u64 = 2 * 1024 * 1024;
const TIME_SKEW_GRACE: Duration = Duration::from_secs(2);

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
    let mut stream_has_agy_usage = false;
    let mut stream_has_omp_messages = false;

    for value in rows(source.stream) {
        match adapter {
            EngineAdapter::Agy => match value["type"].as_str() {
                Some("init" | "result") => {
                    update_string(
                        &mut observation.engine_session_id,
                        &value["conversation_id"],
                    );
                    if merge_usage(&mut usage, &value["usage"], AGY, false) {
                        stream_has_agy_usage = true;
                    }
                }
                _ => match value["event"].as_str() {
                    Some("init") => {
                        update_string(
                            &mut observation.engine_session_id,
                            &value["init"]["conversation_id"],
                        );
                    }
                    Some("step_update") => {
                        update_string(
                            &mut observation.engine_session_id,
                            &value["step_update"]["conversation_id"],
                        );
                    }
                    Some("result") => {
                        let result = &value["result"];
                        update_string(
                            &mut observation.engine_session_id,
                            &result["conversation_id"],
                        );
                        if merge_usage(&mut usage, &result["usage"], AGY, false) {
                            stream_has_agy_usage = true;
                        }
                    }
                    _ => {}
                },
            },
            EngineAdapter::Codex => match value["type"].as_str().unwrap_or_default() {
                "thread.started" => {
                    update_string(&mut observation.engine_session_id, &value["thread_id"]);
                }
                "turn.completed" => {
                    merge_usage(&mut usage, &value["usage"], CODEX, true);
                }
                _ => {}
            },
            EngineAdapter::Omp => match value["type"].as_str().unwrap_or_default() {
                "session" => {
                    update_string(&mut observation.engine_session_id, &value["id"]);
                }
                "message_end" if value["message"]["role"] == "assistant" => {
                    stream_has_omp_messages = true;
                    omp_message(&mut observation, &mut usage, &value["message"]);
                }
                _ => {}
            },
            EngineAdapter::Configured => {
                if value["type"].as_str() == Some("anulus_observability") {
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
            }
        }
    }

    for value in rows(source.session_records) {
        match (adapter, value["type"].as_str().unwrap_or_default()) {
            (EngineAdapter::Agy, "PLANNER_RESPONSE") => {
                update_string(&mut observation.model, &value["model"]);
                if !stream_has_agy_usage {
                    let source = if value["usage"].is_object() {
                        &value["usage"]
                    } else {
                        &value
                    };
                    merge_usage(&mut usage, source, AGY, true);
                }
            }
            (EngineAdapter::Codex, "turn_context") => {
                update_string(&mut observation.model, &value["payload"]["model"]);
            }
            (EngineAdapter::Codex, "session_meta") => {
                update_string(&mut observation.engine_session_id, &value["payload"]["id"]);
            }
            (EngineAdapter::Omp, "session") if observation.engine_session_id.is_none() => {
                update_string(&mut observation.engine_session_id, &value["id"]);
            }
            (EngineAdapter::Omp, "message")
                if !stream_has_omp_messages && value["message"]["role"] == "assistant" =>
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

fn rows(source: &str) -> impl Iterator<Item = Value> + '_ {
    source
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
}

fn update_string(target: &mut Option<String>, value: &Value) {
    if let Some(value) = value.as_str().filter(|text| !text.trim().is_empty()) {
        *target = Some(value.to_owned());
    }
}

fn merge_usage(usage: &mut Usage, object: &Value, keys: [&str; 4], sum: bool) -> bool {
    let mut updated = false;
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
            updated = true;
            *target = Some(if sum {
                target.unwrap_or(0).saturating_add(value)
            } else {
                value
            });
        }
    }
    updated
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
    pub fn observe(&self, stream: &str) -> Observability {
        self.observe_excluding(stream, &BTreeSet::new())
    }

    pub fn observe_excluding(&self, stream: &str, claimed_ids: &BTreeSet<String>) -> Observability {
        let stream_observation = extract_observability(
            self.adapter,
            ObservationInput {
                stream,
                session_records: "",
            },
        );
        let cutoff = self
            .started_at
            .checked_sub(TIME_SKEW_GRACE)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let chosen = match self.adapter {
            EngineAdapter::Agy => self.find_agy_record(
                stream_observation.engine_session_id.as_deref(),
                cutoff,
                claimed_ids,
            ),
            EngineAdapter::Codex => self.find_codex_record(
                stream_observation.engine_session_id.as_deref(),
                cutoff,
                claimed_ids,
            ),
            EngineAdapter::Omp => self.find_omp_record(
                stream_observation.engine_session_id.as_deref(),
                cutoff,
                claimed_ids,
            ),
            EngineAdapter::Configured => return stream_observation,
        };
        let Some((path, inferred_id)) = chosen else {
            return stream_observation;
        };
        let session_records = read_tail(&path);
        let mut observed = extract_observability(
            self.adapter,
            ObservationInput {
                stream,
                session_records: &session_records,
            },
        );
        if observed.engine_session_id.is_none() {
            observed.engine_session_id = inferred_id;
        }
        observed
    }

    fn find_agy_record(
        &self,
        stream_id: Option<&str>,
        cutoff: SystemTime,
        claimed_ids: &BTreeSet<String>,
    ) -> Option<(PathBuf, Option<String>)> {
        let root = self.observe_home.join(".gemini/antigravity-cli/brain");
        if let Some(id) = stream_id {
            let direct = root
                .join(id)
                .join(".system_generated/logs/transcript_full.jsonl");
            if direct.is_file() {
                return Some((direct, Some(id.to_owned())));
            }
        }
        let entries = fs::read_dir(&root).ok()?;
        let cwd_text = self.execution_cwd.to_string_lossy();
        let mut best: Option<(u8, SystemTime, PathBuf, Option<String>)> = None;
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            let conv_id = entry.file_name().to_string_lossy().into_owned();
            if claimed_ids.contains(&conv_id) {
                continue;
            }
            if self.home_mode == HomeMode::Native
                && entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|dir_modified| dir_modified < cutoff)
            {
                continue;
            }
            let transcript = entry
                .path()
                .join(".system_generated/logs/transcript_full.jsonl");
            let Ok(meta) = fs::metadata(&transcript) else {
                continue;
            };
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if self.home_mode == HomeMode::Native && modified < cutoff {
                continue;
            }
            if self.home_mode == HomeMode::Native {
                let first = read_first_line(&transcript);
                let created_ok = serde_json::from_str::<Value>(&first)
                    .ok()
                    .and_then(|value| value["created_at"].as_str().map(str::to_owned))
                    .and_then(|ts| parse_system_time(&ts))
                    .is_some_and(|created| created >= cutoff);
                if !created_ok {
                    continue;
                }
            }
            let mut score = 1u8;
            if !self.session_markers.is_empty() || !cwd_text.is_empty() {
                let content = read_tail(&transcript);
                if self
                    .session_markers
                    .iter()
                    .any(|marker| content.contains(marker))
                {
                    score = score.saturating_add(100);
                }
                if content.contains(cwd_text.as_ref()) {
                    score = score.saturating_add(25);
                }
            }
            if best.as_ref().is_none_or(|(best_score, best_time, _, _)| {
                (score, modified) > (*best_score, *best_time)
            }) {
                best = Some((score, modified, transcript, Some(conv_id)));
            }
        }
        if let Some((_, _, path, id)) = best {
            return Some((path, id));
        }
        if self.home_mode == HomeMode::Isolated {
            let mut records = Vec::new();
            find_records(&root, "transcript_full", ".jsonl", 0, None, &mut records);
            return records
                .into_iter()
                .max_by_key(|path| {
                    (
                        fs::metadata(path).and_then(|info| info.modified()).ok(),
                        path.clone(),
                    )
                })
                .map(|path| (path, None));
        }
        None
    }

    fn find_codex_record(
        &self,
        stream_id: Option<&str>,
        cutoff: SystemTime,
        claimed_ids: &BTreeSet<String>,
    ) -> Option<(PathBuf, Option<String>)> {
        let root = self
            .codex_home
            .as_deref()
            .map(|dir| dir.join("sessions"))
            .unwrap_or_else(|| self.observe_home.join(".codex/sessions"));
        let min_time = (self.home_mode == HomeMode::Native).then_some(cutoff);
        let mut records = Vec::new();
        find_records(&root, "rollout-", ".jsonl", 0, min_time, &mut records);
        if let Some(id) = stream_id {
            records.retain(|path| path.to_string_lossy().contains(id));
            return records
                .into_iter()
                .max_by_key(|path| {
                    (
                        fs::metadata(path).and_then(|info| info.modified()).ok(),
                        path.clone(),
                    )
                })
                .map(|path| (path, Some(id.to_owned())));
        }
        let target_cwd =
            fs::canonicalize(&self.execution_cwd).unwrap_or_else(|_| self.execution_cwd.clone());
        let mut best: Option<(u8, SystemTime, PathBuf, Option<String>)> = None;
        for path in records {
            let modified = fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let first = read_first_line(&path);
            let meta = serde_json::from_str::<Value>(&first).ok();
            let session_id = meta
                .as_ref()
                .filter(|value| value["type"] == "session_meta")
                .and_then(|value| value["payload"]["id"].as_str())
                .map(str::to_owned);
            if session_id
                .as_deref()
                .is_some_and(|id| claimed_ids.contains(id))
            {
                continue;
            }
            let mut score = 1u8;
            if self.home_mode == HomeMode::Native {
                let Some(meta) = meta
                    .as_ref()
                    .filter(|value| value["type"] == "session_meta")
                else {
                    continue;
                };
                if let Some(ts) = meta["payload"]["timestamp"]
                    .as_str()
                    .and_then(parse_system_time)
                    && ts < cutoff
                {
                    continue;
                }
                let Some(cwd_str) = meta["payload"]["cwd"].as_str() else {
                    continue;
                };
                let candidate_cwd =
                    fs::canonicalize(cwd_str).unwrap_or_else(|_| PathBuf::from(cwd_str));
                if candidate_cwd != target_cwd {
                    continue;
                }
                score = score.saturating_add(25);
            }
            if !self.session_markers.is_empty() {
                let content = read_tail(&path);
                if self
                    .session_markers
                    .iter()
                    .any(|marker| content.contains(marker))
                {
                    score = score.saturating_add(100);
                }
            }
            if best.as_ref().is_none_or(|(best_score, best_time, _, _)| {
                (score, modified) > (*best_score, *best_time)
            }) {
                best = Some((score, modified, path, session_id));
            }
        }
        best.map(|(_, _, path, id)| (path, id))
    }

    fn find_omp_record(
        &self,
        stream_id: Option<&str>,
        cutoff: SystemTime,
        claimed_ids: &BTreeSet<String>,
    ) -> Option<(PathBuf, Option<String>)> {
        let root = if self.home_mode == HomeMode::Native {
            self.omp_agent_dir
                .as_deref()
                .map(|dir| dir.join("sessions"))
                .unwrap_or_else(|| self.observe_home.join(".omp/agent/sessions"))
        } else {
            self.observe_home.clone()
        };
        let target_id = stream_id.or(self.expected_engine_session_id.as_deref());
        let min_time = (self.home_mode == HomeMode::Native).then_some(cutoff);
        let mut records = Vec::new();
        find_records(&root, "", ".jsonl", 0, min_time, &mut records);
        if let Some(id) = target_id {
            let direct: Vec<_> = records
                .iter()
                .filter(|path| {
                    path.file_name()
                        .and_then(std::ffi::OsStr::to_str)
                        .is_some_and(|name| name.contains(id))
                })
                .cloned()
                .collect();
            let candidates = if !direct.is_empty() {
                direct
            } else {
                records
                    .into_iter()
                    .filter(|path| read_tail(path).lines().any(|line| line.contains(id)))
                    .collect()
            };
            return candidates
                .into_iter()
                .max_by_key(|path| {
                    (
                        fs::metadata(path).and_then(|info| info.modified()).ok(),
                        path.clone(),
                    )
                })
                .map(|path| (path, Some(id.to_owned())));
        }
        let target_cwd =
            fs::canonicalize(&self.execution_cwd).unwrap_or_else(|_| self.execution_cwd.clone());
        let mut best: Option<(SystemTime, PathBuf, Option<String>)> = None;
        for path in records {
            let modified = fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let content = read_tail(&path);
            let session_row = rows(&content).find(|value| value["type"] == "session");
            let session_id = session_row
                .as_ref()
                .and_then(|value| value["id"].as_str())
                .map(str::to_owned);
            if session_id
                .as_deref()
                .is_some_and(|id| claimed_ids.contains(id))
            {
                continue;
            }
            if self.home_mode == HomeMode::Native {
                let Some(row) = session_row.as_ref() else {
                    continue;
                };
                if let Some(ts) = row["timestamp"].as_str().and_then(parse_system_time)
                    && ts < cutoff
                {
                    continue;
                }
                let Some(cwd_str) = row["cwd"].as_str() else {
                    continue;
                };
                let candidate_cwd =
                    fs::canonicalize(cwd_str).unwrap_or_else(|_| PathBuf::from(cwd_str));
                if candidate_cwd != target_cwd {
                    continue;
                }
            }
            if best
                .as_ref()
                .is_none_or(|(best_time, _, _)| modified > *best_time)
            {
                best = Some((modified, path, session_id));
            }
        }
        best.map(|(_, path, id)| (path, id))
    }
}

fn find_records(
    root: &Path,
    prefix: &str,
    suffix: &str,
    depth: usize,
    min_modified: Option<SystemTime>,
    output: &mut Vec<PathBuf>,
) {
    if depth >= 10 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            find_records(&path, prefix, suffix, depth + 1, min_modified, output);
        } else if kind.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(prefix) && name.ends_with(suffix))
        {
            if let Some(cutoff) = min_modified {
                let ok = fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|modified| modified >= cutoff);
                if !ok {
                    continue;
                }
            }
            output.push(path);
        }
    }
}

fn parse_system_time(value: &str) -> Option<SystemTime> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(SystemTime::from)
}

fn read_first_line(path: &Path) -> String {
    let Ok(file) = fs::File::open(path) else {
        return String::new();
    };
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let _ = reader.read_line(&mut line);
    line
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
