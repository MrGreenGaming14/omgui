//! What the root app plugs into the tools feature: registered in the [`App`] state map by the root.

use omgui_contracts::tools::ToolSpec;

use omgui_ui_core::app::App;

pub struct Hooks {
    /// The surface tools the app hosts, listed among the built-in tools.
    pub tool_specs: fn(&App) -> Vec<ToolSpec>,
    /// The models a delegated session on `harness` may pick.
    pub delegation_models: fn(&App, &str) -> Vec<String>,
}

fn hooks(app: &App) -> &Hooks { app.state::<Hooks>() }

pub fn tool_specs(app: &App) -> Vec<ToolSpec> { (hooks(app).tool_specs)(app) }
pub fn delegation_models(app: &App, harness: &str) -> Vec<String> { (hooks(app).delegation_models)(app, harness) }
