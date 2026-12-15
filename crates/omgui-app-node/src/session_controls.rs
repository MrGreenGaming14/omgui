use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::{Application, session_controls::{LaunchChoices, Selection}};
use omgui_contracts_harness::SessionConfig;
use serde::de::DeserializeOwned;

use crate::{operation_error, runtime::{Lease, blocking}, sidebar_sessions::resolve_project_session_folder, validate_session_id};

fn parse<T: DeserializeOwned>(input: &str) -> Result<T> {
    if input.len() > 4096 { return Err(Error::new(Status::InvalidArg, "Session selection is too long")); }
    serde_json::from_str(input).map_err(|error| Error::new(Status::InvalidArg, format!("Invalid session selection: {error}")))
}

pub(crate) async fn launch_config(app: &Application, harness: &str, choices: Option<String>, mut config: SessionConfig) -> Result<SessionConfig> {
    if let Some(choices) = choices {
        app.configure_session_launch(harness, &mut config, parse::<LaunchChoices>(&choices)?).await
            .map_err(|error| operation_error("Choose session settings", error))?;
    }
    Ok(config)
}

#[napi]
pub(crate) async fn session_controls(data_dir: String, session: Option<String>, harness: Option<String>, catalog: bool,
    project: Option<String>) -> Result<String>
{
    if let Some(id) = &session { validate_session_id(id)?; }
    if session.is_some() && project.is_some() {
        return Err(Error::new(Status::InvalidArg, "Only drafts can specify a project"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let (lease, cwd) = if let Some(project) = project {
        let transaction = lease.lock_projects().await;
        blocking(move || {
            let _transaction = transaction;
            let cwd = resolve_project_session_folder(&lease, &project)?;
            Ok((lease, cwd))
        }).await?
    } else {
        (lease, None)
    };
    let draft = session.is_none();
    let resolved_files = if catalog && harness.as_deref() == Some("omp") {
        // An invalid file can make OMP return a partial list as a successful
        // discovery. Reject the refresh instead, preserving the last picker.
        let backend = crate::accounts::models_backend(&lease).await?;
        if draft {
            let files = backend.files().await
                .map_err(|error| operation_error("Refresh model choices", error))?;
            backend.prepare_draft_catalog().await
                .map_err(|error| operation_error("Refresh model choices", error))?;
            Some(files)
        } else {
            backend.prepare_catalog(false).await
                .map_err(|error| operation_error("Refresh model choices", error))?;
            None
        }
    } else {
        None
    };
    let state = lease.load().await?.session_controls(session.as_deref(), harness.as_deref(), catalog, cwd, resolved_files).await
        .map_err(|error| operation_error("Read session controls", error))?;
    serde_json::to_string(&state).map_err(|error| operation_error("Serialize session controls", error))
}

#[napi]
pub(crate) async fn session_controls_set(data_dir: String, session: String, selection: String) -> Result<Option<String>> {
    validate_session_id(&session)?;
    let selection = parse::<Selection>(&selection)?;
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?.set_session_control(&session, selection).await
        .map_err(|error| operation_error("Change session settings", error))
}
