use super::*;

#[derive(Default)]
pub(crate) struct AcpControls {
    legacy_models: Vec<ModelOption>,
    legacy_current_model: Option<String>,
    model: Option<AcpOption>,
    thought_level: Option<AcpOption>,
}

struct AcpOption {
    id: Option<String>,
    current: Option<String>,
    choices: Vec<ThoughtLevelOption>,
}

#[derive(Clone, Copy)]
pub(crate) enum Control {
    Model,
    ThoughtLevel,
}

impl Control {
    pub(crate) fn stage(self) -> &'static str {
        match self {
            Self::Model => "set_model",
            Self::ThoughtLevel => "set_thought_level",
        }
    }
}

fn options(option: &Value) -> impl Iterator<Item = &Value> {
    option["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|choice| match choice["options"].as_array() {
            Some(group) => group.as_slice(),
            None => std::slice::from_ref(choice),
        })
}

fn acp_option(value: &Value) -> AcpOption {
    AcpOption {
        id: string(&value["id"]),
        current: string(&value["currentValue"]),
        choices: options(value)
            .filter_map(|choice| {
                let id = string(&choice["value"])?;
                Some(ThoughtLevelOption {
                    name: string(&choice["name"]).unwrap_or_else(|| id.clone()),
                    description: string(&choice["description"]),
                    id,
                })
            })
            .collect(),
    }
}

impl AcpControls {
    pub(crate) fn read(&mut self, value: &Value) {
        if let Some(models) = value["models"]["availableModels"].as_array() {
            self.legacy_models = models
                .iter()
                .filter_map(|model| {
                    let id = string(&model["modelId"])?;
                    Some(ModelOption {
                        name: string(&model["name"]).unwrap_or_else(|| id.clone()),
                        description: string(&model["description"]),
                        id,
                        thought_levels: vec![],
                        default_thought_level_id: None,
                    })
                })
                .collect();
        }
        if let Some(model) =
            string(&value["models"]["currentModelId"]).or_else(|| string(&value["currentModelId"]))
        {
            self.legacy_current_model = Some(model);
        }
        if let Some(config) = value["configOptions"].as_array() {
            let mut full_model = false;
            let mut has_thought_level = false;
            for option in config {
                let id = option["id"].as_str();
                let known = |entry: &Option<AcpOption>| {
                    id.is_some() && entry.as_ref().and_then(|entry| entry.id.as_deref()) == id
                };
                let full = option["options"].is_array();
                let target = match option["category"].as_str() {
                    Some("model") => {
                        full_model |= full;
                        &mut self.model
                    }
                    Some("thought_level") => {
                        has_thought_level = true;
                        &mut self.thought_level
                    }
                    None if known(&self.model) => {
                        full_model |= full;
                        &mut self.model
                    }
                    None if known(&self.thought_level) => {
                        has_thought_level = true;
                        &mut self.thought_level
                    }
                    _ => continue,
                };
                let mut patch = acp_option(option);
                if patch.current.is_none() && known(target) {
                    patch.current = target.as_ref().and_then(|entry| entry.current.clone());
                }
                if full || target.is_none() {
                    *target = Some(patch);
                } else if let Some(current) = target {
                    current.id = patch.id.or(current.id.take());
                    current.current = patch.current.or(current.current.take());
                }
            }
            if full_model && !has_thought_level {
                self.thought_level = None;
            }
        }
    }

    pub(crate) fn is_notification(params: &Value) -> bool {
        matches!(
            params["update"]["sessionUpdate"].as_str(),
            Some("config_option_update" | "config_options_update")
        )
    }

    pub(crate) fn notification(&mut self, params: &Value) -> bool {
        if !Self::is_notification(params) {
            return false;
        }
        self.read(&params["update"]);
        true
    }

    pub(crate) fn set_current(&mut self, control: Control, config_id: &str, value: String) {
        let target = match control {
            Control::Model => &mut self.model,
            Control::ThoughtLevel => &mut self.thought_level,
        };
        if let Some(option) = target
            && option.id.as_deref() == Some(config_id)
        {
            option.current = Some(value);
        }
    }

    pub(crate) fn set_probed_model(&mut self, config_id: &str, value: String) {
        self.legacy_current_model = None;
        match &mut self.model {
            Some(option) => {
                if option.id.is_none() {
                    option.id = Some(config_id.to_owned());
                }
                option.current = Some(value);
            }
            None => {
                self.model = Some(AcpOption {
                    id: Some(config_id.to_owned()),
                    current: Some(value),
                    choices: Vec::new(),
                });
            }
        }
    }

    pub(crate) fn controls(&self) -> SessionControls {
        let mut controls = SessionControls {
            models: self.legacy_models.clone(),
            current_model_id: self.legacy_current_model.clone(),
            ..SessionControls::default()
        };
        if let Some(model) = &self.model {
            if model.current.is_some() {
                controls.current_model_id.clone_from(&model.current);
            }
            if !model.choices.is_empty() {
                controls.model_config_id.clone_from(&model.id);
                controls.models = model
                    .choices
                    .iter()
                    .map(|choice| ModelOption {
                        id: choice.id.clone(),
                        name: choice.name.clone(),
                        description: choice.description.clone(),
                        thought_levels: vec![],
                        default_thought_level_id: None,
                    })
                    .collect();
            }
        }
        if let Some(level) = &self.thought_level {
            controls.current_thought_level_id.clone_from(&level.current);
            if !level.choices.is_empty() {
                controls.thought_level_config_id.clone_from(&level.id);
                controls.thought_levels.clone_from(&level.choices);
            }
        }
        controls
    }

    pub(crate) fn request(
        &self,
        control: Control,
        session: &EngineSessionId,
        value: &str,
    ) -> RuntimeResult<(&'static str, Value)> {
        let option = match control {
            Control::Model => &self.model,
            Control::ThoughtLevel => &self.thought_level,
        };
        if let Some(option) = option.as_ref().filter(|option| !option.choices.is_empty())
            && let Some(id) = &option.id
        {
            check_choice(
                option.choices.iter().map(|choice| choice.id.as_str()),
                control,
                value,
            )?;
            return Ok((
                "session/set_config_option",
                json!({"sessionId":session.0,"configId":id,"value":value}),
            ));
        }
        if matches!(control, Control::Model) {
            check_choice(
                self.legacy_models.iter().map(|model| model.id.as_str()),
                control,
                value,
            )?;
            return Ok((
                "session/set_model",
                json!({"sessionId":session.0,"modelId":value}),
            ));
        }
        Err(RuntimeError::new(
            ErrorCode::UnsupportedCapability,
            control.stage(),
        ))
    }

    pub(crate) fn model_config_id(&self) -> Option<&str> {
        self.model.as_ref()?.id.as_deref()
    }

    pub(crate) fn prefer_confirmed_model(&mut self, requested: &str) -> bool {
        if self.legacy_current_model.as_deref() == Some(requested)
            && let Some(model) = &mut self.model
            && model.choices.is_empty()
        {
            model.current = None;
        }
        self.controls().current_model_id.as_deref() == Some(requested)
    }

    pub(crate) fn read_legacy_response(&mut self, result: &Value) {
        if result["configOptions"].is_null()
            && (result["currentModelId"].is_string()
                || result["models"]["currentModelId"].is_string())
            && let Some(model) = &mut self.model
        {
            model.current = None;
        }
        self.read(result);
    }
}

pub(crate) fn check_choice<'a>(
    choices: impl Iterator<Item = &'a str>,
    control: Control,
    value: &str,
) -> RuntimeResult<()> {
    let mut choices = choices.peekable();
    if choices.peek().is_none() {
        return Err(RuntimeError::new(
            ErrorCode::UnsupportedCapability,
            control.stage(),
        ));
    }
    if choices.any(|choice| choice == value) {
        Ok(())
    } else {
        Err(RuntimeError::new(ErrorCode::InvalidInput, control.stage()))
    }
}

pub(crate) fn codex_models(result: &Value) -> Option<Vec<ModelOption>> {
    Some(
        result["data"]
            .as_array()?
            .iter()
            .filter_map(|model| {
                let id = string(&model["model"]).or_else(|| string(&model["id"]))?;
                let thought_levels = model["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|level| {
                        let id = string(&level["reasoningEffort"])?;
                        Some(ThoughtLevelOption {
                            name: id.clone(),
                            description: string(&level["description"]),
                            id,
                        })
                    })
                    .collect();
                Some(ModelOption {
                    name: string(&model["displayName"]).unwrap_or_else(|| id.clone()),
                    description: string(&model["description"]),
                    default_thought_level_id: string(&model["defaultReasoningEffort"]),
                    thought_levels,
                    id,
                })
            })
            .collect(),
    )
}

pub(crate) fn codex_thought_levels(controls: &mut SessionControls, model_changed: bool) {
    let model = controls
        .models
        .iter()
        .find(|model| Some(&model.id) == controls.current_model_id.as_ref());
    controls.thought_levels = model.map_or_else(Vec::new, |model| model.thought_levels.clone());
    if controls.current_thought_level_id.is_none()
        || (model_changed
            && !controls
                .thought_levels
                .iter()
                .any(|level| Some(&level.id) == controls.current_thought_level_id.as_ref()))
    {
        controls.current_thought_level_id = model
            .and_then(|model| model.default_thought_level_id.as_ref())
            .filter(|id| controls.thought_levels.iter().any(|level| &level.id == *id))
            .cloned();
    }
}
