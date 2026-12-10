//! The settings a session runs with: harness installs, models, workflows, the project and peers.

use iced::Task;
use omgui_updater::Updater;

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::picker::Choice;
use super::Chip;

pub struct Configuration {
    pub installation: fn(&App, &str) -> Option<(Updater, String)>,
    pub read_model_catalog: fn(&mut App) -> Task<Message>,
    pub set_model: fn(&mut App, &str, Option<&str>) -> Task<Message>,
    /// The `provider/model[:thinking]` strings the `/model` argument completes from.
    pub model_completions: fn(&App) -> Vec<String>,
    pub model_chip: Chip,
    pub model_choices: fn(&App) -> Option<(String, Vec<Choice>)>,
    pub has_model_choices: fn(&App) -> bool,
    pub effort_chip: Chip,
    pub effort_dropdown: Chip,
    pub workflow_chip: Chip,
    pub workflow_choices: fn(&App) -> (String, Option<Vec<Choice>>),
    pub open_workflows: fn() -> Message,
    pub workflow_rules: Chip,
    pub project_chip: Chip,
    pub fork_remote: fn(&mut App, String, String) -> Task<Message>,
}

pub fn configuration(app: &App) -> &'static Configuration { super::capability(app) }
