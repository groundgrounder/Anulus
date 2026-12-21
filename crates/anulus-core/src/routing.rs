//! Ordered execution and heterogeneous verification routes.

use crate::config::{Config, EngineConfig, nonblank};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const UNKNOWN_FAMILY: &str = "unknown";
pub const VERIFY_PROFILE: &str = "verify";
pub const REQUIRED_PROFILES: [&str; 2] = ["general", VERIFY_PROFILE];
pub const RECOMMENDED_PROFILES: [&str; 6] = [
    "fast",
    "general",
    "code",
    "writing",
    "analysis",
    VERIFY_PROFILE,
];
pub const MAX_PROFILE_DESCRIPTION_CHARS: usize = 280;

pub type Profiles = BTreeMap<String, Vec<StackCandidate>>;
pub type ProfileDescriptions = BTreeMap<String, String>;

pub fn default_profile_description(profile: &str) -> Option<&'static str> {
    match profile {
        "fast" => Some(
            "Small scoped changes: localized edits (1-4 files), copy/config tweaks, and targeted reworks",
        ),
        "general" => Some(
            "Default everyday route: routine development, UI/multimodal tasks, cross-domain work, and fallback",
        ),
        "code" => Some(
            "Complex code implementation: multi-module features, heavy refactoring, hard debugging, and full regressions",
        ),
        "writing" => Some("Long-form drafting, documentation, editing, and prose polish"),
        "analysis" | "deep" => Some(
            "Deep read-only analysis and auditing: complex architecture and hard root-cause diagnosis (not for coding)",
        ),
        VERIFY_PROFILE => Some("Independent heterogeneous read-only verification"),
        _ => None,
    }
}

/// Resolve effective route descriptions for `anulus_status`:
/// configured routes prefer custom overrides and fall back to built-in defaults;
/// custom descriptions attached to the required fallback routes are also surfaced.
pub fn effective_profile_descriptions(
    profiles: &Profiles,
    custom: &ProfileDescriptions,
) -> ProfileDescriptions {
    let mut resolved = ProfileDescriptions::new();
    for id in profiles.keys() {
        if let Some(description) = custom
            .get(id)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
        {
            resolved.insert(id.clone(), description.to_owned());
        } else if let Some(default) = default_profile_description(id) {
            resolved.insert(id.clone(), default.to_owned());
        }
    }
    for (id, value) in custom {
        let trimmed = value.trim();
        if !trimmed.is_empty()
            && REQUIRED_PROFILES.contains(&id.as_str())
            && !resolved.contains_key(id)
        {
            resolved.insert(id.clone(), trimmed.to_owned());
        }
    }
    resolved
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StackCandidate {
    pub engine: String,
    pub model: Option<String>,
    pub model_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_level: Option<String>,
}

/// Rules are tried in declaration order. Put specific prefixes first.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FamilyRule {
    pub prefix: String,
    pub family: String,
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
    pub thought_level: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RoutingError {
    #[error("profile {0} has no configured candidate chain")]
    MissingProfile(String),
    #[error("engine {0} is not configured")]
    UnknownEngine(String),
    #[error("the route has an empty or invalid model, model family, or thought level")]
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
    select_ordered_candidate(config, profile, stack_override, model_override, false)
}

pub(crate) fn select_ordered_candidate(
    config: &Config,
    profile: &str,
    stack_override: Option<&[StackCandidate]>,
    model_override: Option<&str>,
    verify: bool,
) -> Result<SelectedStack, RoutingError> {
    let candidates = chain(config, profile, stack_override, verify)?;
    let mut last_error = None;
    for candidate in candidates {
        match select(config, candidate, model_override) {
            Ok(stack) => return Ok(stack),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| RoutingError::NoExecutionCandidate(profile.into())))
}

/// Prefer a proven different family. Fall back to a different engine when
/// either family is unknown.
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
    let mut stacks = candidates
        .iter()
        .filter_map(|candidate| select(config, candidate, None).ok());
    let known_l3 = family_known(l3_family);
    if known_l3
        && let Some(stack) = stacks.clone().find(|stack| {
            family_known(&stack.model_family) && !stack.model_family.eq_ignore_ascii_case(l3_family)
        })
    {
        return Ok(stack);
    }
    stacks
        .find(|stack| {
            (!known_l3 || !family_known(&stack.model_family))
                && !stack.engine.eq_ignore_ascii_case(l3_engine)
        })
        .ok_or_else(|| RoutingError::NoHeterogeneousCandidate(verify_profile.into()))
}

pub(crate) fn configured_chain<'a>(
    profiles: &'a Profiles,
    profile: &str,
    verify: bool,
) -> Option<&'a Vec<StackCandidate>> {
    let alternatives: &[&str] = match (verify, profile) {
        (true, VERIFY_PROFILE) => &["verify_cross", "verify_standard"],
        (true, "verify_cross") => &[VERIFY_PROFILE],
        (true, "verify_standard" | "verify_strict") => &[VERIFY_PROFILE, "verify_cross"],
        (false, "fast") => &["cheap", "general", "default"],
        (false, "cheap") => &["fast", "general", "default"],
        (false, "code") => &["code_strict", "general", "default"],
        (false, "code_strict") => &["code", "general", "default"],
        (false, "analysis") => &["deep", "hardcore", "general", "default"],
        (false, "deep") => &["analysis", "hardcore", "general", "default"],
        (false, "hardcore") => &["analysis", "deep", "general", "default"],
        (false, "writing") => &["general", "default"],
        (false, "general") => &["default"],
        (false, "default") => &["general"],
        _ => &[],
    };
    profiles
        .get(profile)
        .or_else(|| alternatives.iter().find_map(|alias| profiles.get(*alias)))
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
    configured_chain(&config.profiles, profile, verify)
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
        || candidate
            .thought_level
            .as_deref()
            .is_some_and(|level| !nonblank(level))
    {
        return Err(RoutingError::InvalidCandidate);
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
        thought_level: candidate.thought_level.clone(),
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
            let overrides = if !engine.protocol_read_only_args.is_empty() {
                &engine.protocol_read_only_args
            } else {
                &engine.read_only_args
            };
            if !overrides.is_empty() {
                strip_overridden_flags(&mut args, overrides);
                args.extend(overrides.iter().cloned());
            }
        }
        if let (Some(model), Some(flag)) = (
            &self.model,
            engine
                .protocol_model_arg
                .as_deref()
                .or(engine.model_arg.as_deref()),
        ) {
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
