mod platform;
pub mod decisions;
pub mod sent_files;
pub mod sent_images;
pub mod transcript;

use napi::{Error, Result};
use napi_derive::napi;
use omgui_node_runtime::{Lease, session_changes};
use omgui_node_workspace::{operation_error, validate_session_id};
use serde_json::Value;

pub fn not_running(id: &str) -> Error {
    Error::from_reason(format!("Session {id} isn't running"))
}

pub const QUEUED_ROW_PREFIX: &str = "queue:";

pub fn queued_row_id(sequence: u64) -> String {
    format!("{QUEUED_ROW_PREFIX}{sequence}")
}

#[napi]
pub async fn transcript(data_dir: String, id: String) -> Result<String> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let changes = lease.state().resource::<session_changes::Changes>();
    lease.history(move |app| {
        let app = app.ok_or_else(|| Error::from_reason(format!("Session {id} doesn't exist")))?;
        let binding = app.binding(&id);
        let (dom, stream) = changes.snapshot(app, &id, binding.is_some())?;
        let mut projected = transcript::project_local_chat(&dom);
        if let Some(model) = dom.root().and_then(|root| root.str_attr(omgui_core_api::attr::MODEL)) {
            projected["model"] = Value::String(model.to_owned());
        }
        if let Some(token) = stream { projected["stream"] = Value::String(token); }
        if let Some(commands) = transcript::project_commands(&dom, binding.as_deref().map(|binding| binding.harness())) {
            projected["commands"] = commands;
        }
        if binding.as_ref().is_some_and(|binding| binding.state() == omgui_contracts_harness::SessionState::Running)
            && let Some(turn) = dom.root().and_then(|root| dom.children_of_kind(root.id, omgui_core_api::ElementKind::Turn).last())
                .filter(|turn| turn.str_attr(omgui_core_api::attr::STATUS) == Some(omgui_core_api::TurnStatus::Running.as_str()))
        {
            projected["activeTurn"] = Value::String(turn.id.0.to_string());
        }
        if binding.is_none() {
            projected["working"] = Value::Bool(false);
            if let Some(decisions) = projected["decisions"].as_array_mut() {
                decisions.retain(|card| card["status"] == "cancelled");
            }
            projected.as_object_mut().expect("a transcript is an object").remove("composerActivity");
            if let Some(reason) = app.session_disconnect(&id) {
                projected["disconnect"] = Value::String(reason);
            }
        } else {
            let rows = projected["messages"].as_array_mut().expect("transcript message list");
            app.visit_queued_prompts(&id, &mut |sequence, prompt| {
                let text = prompt.text.as_str();
                let images = prompt.sent_images.len();
                let files = prompt.context.as_deref().map(sent_files::parse_manifest_files).unwrap_or_default();
                let preview = if text.trim().is_empty() && (images > 0 || !files.is_empty()) {
                    match (images, files.len()) {
                        (i, 0) => format!("{i} image attachment{}", if i == 1 { "" } else { "s" }),
                        (0, f) => format!("{f} file attachment{}", if f == 1 { "" } else { "s" }),
                        (i, f) => format!("{i} image{}, {f} file attachment{}", if i == 1 { "" } else { "s" }, if f == 1 { "" } else { "s" }),
                    }
                } else { text.to_owned() };
                let mut row = serde_json::json!({"id": queued_row_id(sequence), "role": "queued", "text": preview});
                if !files.is_empty() {
                    row["files"] = serde_json::to_value(&files).unwrap_or_else(|_| Value::Array(Vec::new()));
                }
                rows.push(row);
            });
        }
        Ok(projected.to_string())
    }).await
}

#[napi]
pub async fn interrupt(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    app.interrupt(&id).await.map_err(|error| operation_error("Interrupt session", error))
}

#[cfg(test)]
use omgui_app_node as _;
