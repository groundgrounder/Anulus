//! Ordered execution and heterogeneous verification routes.

use crate::config::{Config, EngineConfig, nonblank};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const UNKNOWN_FAMILY: &str = "unknown";
pub const BUILTIN_PROFILES: [&str; 8] = [
    "cheap",
    "general",
    "code_strict",
    "writing",
    "hardcore",
    "verify_cross",
    "verify_standard",
    "verify_strict",
];

pub type Profiles = BTreeMap<String, Vec<StackCandidate>>;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StackCandidate {
    pub engine: String,
    pub model: Option<String>,
    pub model_family: Option<String>,
}

/// Rules are tried in declaration order. Put specific prefixes first.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FamilyRule {
    pub prefix: String,
    pub family: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LaunchMode {
    #[default]
    Tui,
    Exec,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectedStack {
    pub engine: String,
    pub model: Option<String>,
    pub model_family: String,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RoutingError {
    #[error("profile {0} has no configured candidate chain")]
    MissingProfile(String),
    #[error("engine {0} is not configured")]
    UnknownEngine(String),
    #[error("engine {0} does not accept a configured model argument")]
    MissingModelArgument(String),
    #[error("the route has an empty or invalid model or model family")]
    InvalidCandidate,
    #[error("profile {0} has no usable execution candidate")]
    NoExecutionCandidate(String),
    #[error("profile {0} has no usable heterogeneous verification candidate")]
    NoHeterogeneousCandidate(String),
}

pub fn classify_model_family(
    model_id: Option<&str>,
    explicit_family: Option<&str>,
    engine_default_family: Option<&str>,
    family_rules: &[FamilyRule],
) -> String {
    let known = |family: &str| {
        let family = family.trim().to_ascii_lowercase();
        (!family.is_empty() && family != UNKNOWN_FAMILY).then_some(family)
    };
    if let Some(explicit) = explicit_family.and_then(known) {
        return explicit;
    }
    if let Some(model) = model_id {
        let model = model
            .trim()
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if let Some(family) = family_rules.iter().find_map(|rule| {
            let prefix = rule.prefix.trim().to_ascii_lowercase();
            (!prefix.is_empty() && model.starts_with(&prefix))
                .then(|| known(&rule.family))
                .flatten()
        }) {
            return family;
        }
        for family in [
            "gpt", "o1", "o3", "o4", "claude", "gemini", "deepseek", "qwen", "llama", "mistral",
            "mixtral", "grok", "command", "phi",
        ] {
            if model.strip_prefix(family).is_some_and(|suffix| {
                suffix.is_empty()
                    || suffix.starts_with(['-', '_', '.'])
                    || suffix.starts_with(|ch: char| ch.is_ascii_digit())
            }) {
                // OpenAI's general and reasoning series share a vendor and may
                // have overlapping training and failure modes.
                return match family {
                    "o1" | "o3" | "o4" => "gpt",
                    "mixtral" => "mistral",
                    _ => family,
                }
                .into();
            }
        }
    }
    engine_default_family
        .and_then(known)
        .unwrap_or_else(|| UNKNOWN_FAMILY.into())
}

/// Try the configured candidate chain in order. An explicit chain takes precedence.
pub fn select_l3_candidate(
    config: &Config,
    profile: &str,
    stack_override: Option<&[StackCandidate]>,
    model_override: Option<&str>,
) -> Result<SelectedStack, RoutingError> {
    let candidates = chain(config, profile, stack_override, false)?;
    let mut last_error = None;
    for candidate in candidates {
        match select(config, candidate, model_override) {
            Ok(stack) => return Ok(stack),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| RoutingError::NoExecutionCandidate(profile.into())))
}

/// A known L3 family requires a known, different family in the candidate.
/// When the L3 family is unknown, use a different engine.
pub fn select_verify_candidate(
    config: &Config,
    verify_profile: &str,
    l3_engine: &str,
    l3_family: &str,
    stack_override: Option<&[StackCandidate]>,
) -> Result<SelectedStack, RoutingError> {
    let candidates = chain(config, verify_profile, stack_override, true)?;
    let l3_family = l3_family.trim();
    let l3_engine = l3_engine.trim();
    if l3_engine.is_empty() {
        return Err(RoutingError::NoHeterogeneousCandidate(
            verify_profile.into(),
        ));
    }
    let family_known =
        |family: &str| !family.is_empty() && !family.eq_ignore_ascii_case(UNKNOWN_FAMILY);
    for candidate in candidates {
        if let Ok(stack) = select(config, candidate, None) {
            let different = if family_known(l3_family) {
                family_known(&stack.model_family)
                    && !stack.model_family.eq_ignore_ascii_case(l3_family)
            } else {
                !stack.engine.eq_ignore_ascii_case(l3_engine)
            };
            if different {
                return Ok(stack);
            }
        }
    }
    Err(RoutingError::NoHeterogeneousCandidate(
        verify_profile.into(),
    ))
}

fn chain<'a>(
    config: &'a Config,
    profile: &str,
    stack_override: Option<&'a [StackCandidate]>,
    verify: bool,
) -> Result<&'a [StackCandidate], RoutingError> {
    if let Some(candidates) = stack_override.filter(|candidates| !candidates.is_empty()) {
        return Ok(candidates);
    }
    let candidates = config.profiles.get(profile).or_else(|| {
        let fallback = match (verify, profile) {
            (true, "verify_standard" | "verify_strict") => "verify_cross",
            (false, "cheap" | "code_strict" | "writing" | "hardcore") => "general",
            _ => return None,
        };
        config.profiles.get(fallback)
    });
    candidates
        .map(Vec::as_slice)
        .ok_or_else(|| RoutingError::MissingProfile(profile.into()))
}

fn select(
    config: &Config,
    candidate: &StackCandidate,
    model_override: Option<&str>,
) -> Result<SelectedStack, RoutingError> {
    let engine = get_engine(config, &candidate.engine)?;
    let model = model_override.or(candidate.model.as_deref());
    if model.is_some_and(|model| !nonblank(model))
        || candidate
            .model_family
            .as_deref()
            .is_some_and(|family| !nonblank(family))
    {
        return Err(RoutingError::InvalidCandidate);
    }
    if model.is_some() && !engine.accepts_model() {
        return Err(RoutingError::MissingModelArgument(candidate.engine.clone()));
    }
    // A newly requested model must not inherit the displaced model's explicit family.
    let explicit = candidate
        .model_family
        .as_deref()
        .filter(|_| model_override.is_none() || model_override == candidate.model.as_deref());
    Ok(SelectedStack {
        engine: candidate.engine.clone(),
        model: model.map(str::to_owned),
        model_family: classify_model_family(
            model,
            explicit,
            engine.default_family.as_deref(),
            &config.family_rules,
        ),
    })
}

impl SelectedStack {
    pub fn protocol_launch_spec(
        &self,
        config: &Config,
        read_only: bool,
    ) -> Result<LaunchSpec, RoutingError> {
        let engine = get_engine(config, &self.engine)?;
        let mut args = engine.protocol_args.clone();
        if read_only {
            strip_overridden_flags(&mut args, &engine.protocol_read_only_args);
            args.extend(engine.protocol_read_only_args.iter().cloned());
        }
        if let (Some(model), Some(flag)) = (&self.model, &engine.protocol_model_arg) {
            append_model_argument(&mut args, flag, model);
        }
        Ok(LaunchSpec {
            program: engine.program.clone(),
            args,
        })
    }

    pub fn launch_spec(
        &self,
        config: &Config,
        mode: LaunchMode,
    ) -> Result<LaunchSpec, RoutingError> {
        self.launch_spec_for_access(config, mode, false)
    }

    pub fn launch_spec_for_access(
        &self,
        config: &Config,
        mode: LaunchMode,
        read_only: bool,
    ) -> Result<LaunchSpec, RoutingError> {
        let engine = get_engine(config, &self.engine)?;
        let mut args = match mode {
            LaunchMode::Tui => engine.tui_args.clone(),
            LaunchMode::Exec => engine.exec_args.clone(),
        };
        if read_only && !engine.read_only_args.is_empty() {
            strip_overridden_flags(&mut args, &engine.read_only_args);
            args.extend(engine.read_only_args.iter().cloned());
        }
        if let Some(model) = &self.model {
            let flag = engine
                .model_arg
                .as_ref()
                .ok_or_else(|| RoutingError::MissingModelArgument(self.engine.clone()))?;
            append_model_argument(&mut args, flag, model);
        }
        Ok(LaunchSpec {
            program: engine.program.clone(),
            args,
        })
    }
}

fn append_model_argument(args: &mut Vec<String>, flag: &str, model: &str) {
    if flag.ends_with('=') {
        args.push(format!("{flag}{model}"));
    } else {
        args.extend([flag.to_owned(), model.to_owned()]);
    }
}

fn flag_family(arg: &str) -> Option<(&'static str, bool)> {
    const FAMILIES: [(&str, &[&str]); 5] = [
        ("sandbox", &["-s", "--sandbox"]),
        ("approval", &["-a", "--ask-for-approval"]),
        ("mode", &["--mode"]),
        ("omp-approval", &["--approval-mode"]),
        ("tools", &["--tools"]),
    ];
    for (family, names) in FAMILIES {
        for name in names {
            if arg == *name {
                return Some((family, true));
            }
            if arg
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('='))
            {
                return Some((family, false));
            }
        }
    }
    None
}

fn strip_overridden_flags(args: &mut Vec<String>, overrides: &[String]) {
    let mut families = Vec::new();
    for arg in overrides {
        if let Some((family, _)) = flag_family(arg)
            && !families.contains(&family)
        {
            families.push(family);
        }
    }
    if families.is_empty() {
        return;
    }
    let mut kept = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        if let Some((family, takes_next)) = flag_family(&args[index])
            && families.contains(&family)
        {
            index += if takes_next { 2 } else { 1 };
            continue;
        }
        kept.push(args[index].clone());
        index += 1;
    }
    *args = kept;
}

fn get_engine<'a>(config: &'a Config, id: &str) -> Result<&'a EngineConfig, RoutingError> {
    config
        .engines
        .get(id)
        .ok_or_else(|| RoutingError::UnknownEngine(id.into()))
}
