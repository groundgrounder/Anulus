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

#[derive(Clone, Copy, PartialEq, Eq)]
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
        self.read_inner(value, None);
    }

    pub(crate) fn read_for_control(
        &mut self,
        value: &Value,
        control: Control,
        config_id: &str,
    ) -> bool {
        self.read_inner(value, Some((control, config_id)))
    }

    fn read_inner(&mut self, value: &Value, hint: Option<(Control, &str)>) -> bool {
        let mut updated_hint_current = false;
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
        let has_legacy_current = if let Some(model) =
            string(&value["models"]["currentModelId"]).or_else(|| string(&value["currentModelId"]))
        {
            self.legacy_current_model = Some(model);
            if matches!(hint, Some((Control::Model, _)))
                && self
                    .model
                    .as_ref()
                    .and_then(|entry| entry.current.as_ref())
                    .is_none()
            {
                updated_hint_current = true;
            }
            true
        } else {
            false
        };
        if let Some(config) = value["configOptions"].as_array() {
            let mut full_model = false;
            let mut has_thought_level = false;
            let mut updated_model_current = false;
            for option in config {
                let id = option["id"].as_str();
                let known = |entry: &Option<AcpOption>| {
                    id.is_some() && entry.as_ref().and_then(|entry| entry.id.as_deref()) == id
                };
                let matches_hint = |control: Control| {
                    matches!(
                        hint,
                        Some((target_control, hint_id))
                            if target_control == control && id == Some(hint_id)
                    )
                };
                let full = option["options"].is_array();
                let matched_control = match option["category"].as_str() {
                    Some("model") => Control::Model,
                    Some("thought_level") => Control::ThoughtLevel,
                    None if known(&self.model) || matches_hint(Control::Model) => Control::Model,
                    None if known(&self.thought_level) || matches_hint(Control::ThoughtLevel) => {
                        Control::ThoughtLevel
                    }
                    _ => continue,
                };
                let target = match matched_control {
                    Control::Model => {
                        full_model |= full;
                        &mut self.model
                    }
                    Control::ThoughtLevel => {
                        has_thought_level = true;
                        &mut self.thought_level
                    }
                };
                let mut patch = acp_option(option);
                let has_patch_current = patch.current.is_some();
                if !has_patch_current && known(target) {
                    patch.current = target.as_ref().and_then(|entry| entry.current.clone());
                }
                if full || target.is_none() {
                    *target = Some(patch);
                } else if let Some(current) = target {
                    current.id = patch.id.or(current.id.take());
                    current.current = patch.current.or(current.current.take());
                }
                if has_patch_current {
                    if matched_control == Control::Model {
                        updated_model_current = true;
                    }
                    if matches!(hint, Some((target_control, _)) if target_control == matched_control)
                    {
                        updated_hint_current = true;
                    }
                }
            }
            if updated_model_current
                && !has_legacy_current
                && matches!(hint, Some((Control::Model, _)))
            {
                self.legacy_current_model = None;
            }
            if full_model && !has_thought_level {
                self.thought_level = None;
            }
        }
        updated_hint_current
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

    pub(crate) fn notification_for_control(
        &mut self,
        params: &Value,
        control: Control,
        config_id: Option<&str>,
    ) -> Option<bool> {
        if !Self::is_notification(params) {
            return None;
        }
        let updated = match config_id {
            Some(config_id) => self.read_for_control(&params["update"], control, config_id),
            None => {
                self.read(&params["update"]);
                false
            }
        };
        Some(updated)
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
    let unsupported = !controls
        .thought_levels
        .iter()
        .any(|level| Some(&level.id) == controls.current_thought_level_id.as_ref());
    if controls.current_thought_level_id.is_none()
        || (unsupported && (model_changed || !controls.thought_levels.is_empty()))
    {
        controls.current_thought_level_id = model
            .and_then(|model| model.default_thought_level_id.as_ref())
            .filter(|id| controls.thought_levels.iter().any(|level| &level.id == *id))
            .cloned();
    }
}
