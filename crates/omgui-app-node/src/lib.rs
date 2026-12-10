mod decisions;
mod runtime;
mod transcript;
mod user_tile_store;
mod user_tiles;
mod session_controls;
mod voice;
mod preferences;
mod usage;
mod updates;
mod notes;

use std::fmt::Display;
use std::path::PathBuf;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_contracts_harness::{Prompt, SessionConfig};
use omgui_harness::registry::{HARNESSES, HarnessEnv, find};
use omgui_projects::FileSettingsStore;
use omgui_settings::app::ConfigStore;
use serde_json::Value;

use runtime::{Lease, blocking};

pub(crate) fn operation_error(operation: &str, error: impl Display) -> Error {
    Error::from_reason(format!("{operation}: {error}"))
}

fn validate_session_id(id: &str) -> Result<()> {
    // Match the journal's id alphabet; never pass a path from the renderer.
    if (1..=128).contains(&id.len())
        && !id.starts_with('.')
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !(cfg!(windows) && id.ends_with('.'))
    {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, "Invalid local session id"))
    }
}

fn not_running(id: &str) -> Error {
    Error::from_reason(format!("Session {id} isn't running"))
}

#[napi]
async fn list_sessions(data_dir: String) -> Result<String> {
    Lease::acquire(data_dir).await?.history(|app| {
        let Some(app) = app else { return Ok("[]".into()); };
        let rows = app.list().map_err(|error| operation_error("List sessions", error))?;
        serde_json::to_string(&rows).map_err(|error| operation_error("Serialize sessions", error))
    }).await
}

#[napi]
async fn transcript(data_dir: String, id: String) -> Result<String> {
    validate_session_id(&id)?;
    Lease::acquire(data_dir).await?.history(move |app| {
        let app = app.ok_or_else(|| Error::from_reason(format!("Session {id} doesn't exist")))?;
        let dom = app.snapshot(&id).map_err(|error| operation_error("Read transcript", error))?;
        let mut projected = transcript::project(&dom);
        if app.binding(&id).is_none() {
            // Abandoned or externally owned turns are history, not controls for this runtime.
            projected["working"] = Value::Bool(false);
            projected["decisions"] = Value::Array(Vec::new());
        }
        Ok(projected.to_string())
    }).await
}

#[napi]
async fn harnesses(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let adapters = blocking(move || {
        let settings = ConfigStore::in_dir(lease.data_dir()).load()
            .map_err(|error| operation_error("Load harness settings", error))?;
        let mut adapters: Vec<_> = HARNESSES.iter().map(|entry| {
            lease.app().and_then(|app| app.adapter(entry.id)).unwrap_or_else(|| {
                (entry.build)(&HarnessEnv::default(), settings.harness.executables.get(entry.id).cloned())
            })
        }).collect();
        if let Some(index) = adapters.iter().position(|adapter| adapter.harness() == settings.harness.default) {
            adapters[..=index].rotate_right(1);
        }
        Ok(adapters)
    }).await?;
    let choices = futures::future::join_all(adapters.into_iter().map(|adapter| async move {
        let availability = adapter.availability().await;
        let reason = if availability.is_ready() { None } else {
            Some(availability.detail.unwrap_or_else(|| "Unavailable".into()))
        };
        serde_json::json!({ "id": adapter.harness(), "unavailableReason": reason })
    })).await;
    serde_json::to_string(&choices).map_err(|error| operation_error("Serialize harnesses", error))
}

#[napi]
async fn start_session(data_dir: String, harness: String, cwd: String, choices: Option<String>) -> Result<String> {
    if find(&harness).is_none() {
        return Err(Error::new(Status::InvalidArg, format!("Unknown harness {harness:?}")));
    }
    let lease = Lease::acquire(data_dir).await?;
    let cwd = PathBuf::from(cwd);
    let projects = FileSettingsStore::in_data_dir(lease.data_dir());
    let (cwd, project) = blocking(move || {
        if !cwd.is_absolute() {
            return Err(Error::new(Status::InvalidArg, "Choose an absolute workspace folder"));
        }
        let metadata = cwd.metadata().map_err(|error| operation_error("Open workspace folder", error))?;
        if !metadata.is_dir() {
            return Err(Error::new(Status::InvalidArg, "The workspace folder must be a directory"));
        }
        // An unreadable registration cannot authorize sharing, but it must
        // not prevent starting an ordinary session in the chosen folder.
        let project = projects.project_for_folder(&cwd).unwrap_or_else(|error| {
            eprintln!("Starting without project context: {error}");
            None
        });
        Ok((cwd, project))
    }).await?;
    let id = omgui_util::text::unique("omgui");
    let app = lease.load().await?;
    let config = session_controls::launch_config(app, &harness, choices, SessionConfig {
        session_id: id.clone(),
        cwd,
        project,
        ..SessionConfig::default()
    })?;
    updates::start(&lease, &harness, config).await?;
    Ok(id)
}

#[napi]
async fn send(data_dir: String, id: String, text: String) -> Result<()> {
    validate_session_id(&id)?;
    if text.trim().is_empty() {
        return Err(Error::new(Status::InvalidArg, "Enter a message to send"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?;
    if app.binding(&id).is_none() {
        updates::resume(&lease, &id, SessionConfig::default()).await?;
    }
    app.send(&id, Prompt { text, ..Prompt::default() }).await
        .map_err(|error| operation_error("Send message", error))
}

#[napi]
async fn interrupt(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    app.interrupt(&id).await.map_err(|error| operation_error("Interrupt session", error))
}

#[napi]
async fn answer(data_dir: String, id: String, decision: String, values: Vec<String>, reason: Option<String>) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    decisions::answer(app, &id, &decision, values, reason.unwrap_or_default()).await
}

#[napi]
async fn user_tiles(data_dir: String) -> Result<String> {
    user_tiles::list(data_dir).await
}

#[napi]
async fn save_user_tile(data_dir: String, input: String) -> Result<()> {
    user_tiles::save(data_dir, input).await
}

// Native host only: bind the confirmation dialog to the exact reviewed profile and source.
#[napi]
async fn review_user_tile(data_dir: String, id: String) -> Result<String> {
    user_tiles::review(data_dir, id).await
}

#[napi]
async fn grant_user_tile(data_dir: String, id: String, allow: bool, reviewed: Option<String>) -> Result<()> {
    user_tiles::grant(data_dir, id, allow, reviewed).await
}

#[napi]
async fn run_user_tile(data_dir: String, instance: String, session: Option<String>, event: Option<String>) -> Result<String> {
    user_tiles::run(data_dir, instance, session, event).await
}

// Native host only: quitting must release live harnesses and journal writers.
#[napi]
async fn shutdown(data_dir: String) -> Result<()> {
    runtime::shutdown(data_dir).await
}
