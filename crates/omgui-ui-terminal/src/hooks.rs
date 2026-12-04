//! What the root app plugs into the terminal feature: registered in the [`App`] state map by the root.

use std::sync::Arc;

use omgui_remote::RemoteService;

use omgui_ui_core::app::App;

pub struct Hooks {
    /// The remote service remote shells connect through (owned by the tools feature).
    pub remote_service: fn(&App) -> Arc<RemoteService>,
}

fn hooks(app: &App) -> &Hooks { app.state::<Hooks>() }

pub fn remote_service(app: &App) -> Arc<RemoteService> { (hooks(app).remote_service)(app) }
