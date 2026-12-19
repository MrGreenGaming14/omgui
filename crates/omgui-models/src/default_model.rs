use omgui_account_api::{ModelSettings, ports::OmpModelConfig};
use omgui_model_config::config::OmpConfig;
use omgui_settings_api::selector::Selector;
use omgui_util_api::error::Result;
use std::path::Path;

pub struct DefaultModel;

impl OmpModelConfig for DefaultModel {
    fn read(&self, path: &Path) -> Result<ModelSettings> {
        let Some(selector) = OmpConfig::load(path)?.model_role("default")?.and_then(|role| role.candidates.into_iter().next()) else {
            return Ok(ModelSettings::default());
        };
        let effort = selector.thinking().map(str::to_owned);
        let model = match selector {
            Selector::Model { model, .. } => model,
            Selector::Role { role, .. } => format!("@{role}"),
        };
        Ok(ModelSettings { model: Some(model), effort })
    }

    fn write(&self, path: &Path, settings: &ModelSettings) -> Result<()> {
        let mut config = OmpConfig::load(path)?;
        if let Some(model) = &settings.model {
            let mut selector = Selector::parse(model)?;
            match &mut selector {
                Selector::Model { thinking, .. } | Selector::Role { thinking, .. } => *thinking = settings.effort.clone(),
            }
            let mut candidates = config.model_role("default")?.map(|role| role.candidates).unwrap_or_default();
            match candidates.first_mut() {
                Some(first) => *first = selector,
                None => candidates.push(selector),
            }
            config.set_model_role("default", &candidates)?;
        } else {
            config.clear_model_role("default")?;
        }
        config.save()
    }
}
