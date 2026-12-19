mod platform;
mod domain_screens;
pub mod notes;
pub mod preferences;
pub mod sidebar_projects;

use napi::Result;
use napi_derive::napi;
use omgui_node_runtime::Lease;
use omgui_node_workspace::operation_error;

#[napi]
pub async fn list_sessions(data_dir: String) -> Result<String> {
    Lease::acquire(data_dir).await?.history(|app| {
        let Some(app) = app else { return Ok("[]".into()); };
        let rows = app.list().map_err(|error| operation_error("List sessions", error))?;
        serde_json::to_string(&rows).map_err(|error| operation_error("Serialize sessions", error))
    }).await
}

#[cfg(test)]
use omgui_app_node as _;
