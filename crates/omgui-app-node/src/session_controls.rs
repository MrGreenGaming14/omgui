use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::{Application, session_controls::{LaunchChoices, Selection}};
use omgui_contracts_harness::SessionConfig;
use serde::de::DeserializeOwned;

use crate::{operation_error, runtime::Lease, validate_session_id};

fn parse<T: DeserializeOwned>(input: &str) -> Result<T> {
    if input.len() > 4096 { return Err(Error::new(Status::InvalidArg, "Session selection is too long")); }
    serde_json::from_str(input).map_err(|error| Error::new(Status::InvalidArg, format!("Invalid session selection: {error}")))
}

pub(crate) fn launch_config(app: &Application, harness: &str, choices: Option<String>, mut config: SessionConfig) -> Result<SessionConfig> {
    if let Some(choices) = choices {
        app.configure_session_launch(harness, &mut config, parse::<LaunchChoices>(&choices)?)
            .map_err(|error| operation_error("Choose session settings", error))?;
    }
    Ok(config)
}

#[napi]
pub(crate) async fn session_controls(data_dir: String, session: Option<String>, harness: Option<String>, catalog: bool) -> Result<String> {
    if let Some(id) = &session { validate_session_id(id)?; }
    let lease = Lease::acquire(data_dir).await?;
    let state = lease.load().await?.session_controls(session.as_deref(), harness.as_deref(), catalog).await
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
