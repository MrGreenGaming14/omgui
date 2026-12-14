//! Electron transport for the shared theme service.
use napi::{Error, Result};
use napi_derive::napi;
use omgui_theme::api::{ThemeCommand, ThemeService};

use crate::{operation_error, preferences, runtime::{Lease, blocking}};

const EDIT_BYTES: usize = 8192;

#[napi]
pub(crate) async fn theme_read(data_dir: String, dark: bool, revision: Option<String>) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    lease.observe_theme_system(dark);
    blocking(move || {
        let snapshot = ThemeService::new(lease.data_dir()).read(dark, revision.as_deref());
        serde_json::to_string(&snapshot).map_err(|e| operation_error("Serialize theme", e))
    }).await
}

#[napi]
pub(crate) async fn theme_edit(data_dir: String, json: String) -> Result<()> {
    if json.len() > EDIT_BYTES { return Err(Error::from_reason("Theme edit request is too large")); }
    let command: ThemeCommand = serde_json::from_str(&json).map_err(|e| operation_error("Read theme edit", e))?;
    let lease = Lease::acquire(data_dir).await?;
    // Share the profile transaction with user-tile writes and the config lock with preferences.
    lease.user_tiles(move |lease, _| preferences::with_config_edit(|| {
        ThemeService::new(lease.data_dir()).edit(lease.theme_system_dark(), command)
            .map_err(|e| Error::from_reason(e.to_string()))
    })).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{response, with_workspace};

    #[tokio::test]
    async fn saving_and_deleting_a_theme_invalidates_the_renderers_revision() {
        with_workspace(async |dir| {
            let before = response(theme_read(dir.into(), false, None).await);
            let revision = before["revision"].as_str().unwrap();
            assert!(response(theme_read(dir.into(), false, Some(revision.into())).await).is_null());
            let save = r#"{"kind":"save","id":"test-paper","name":"Paper","includeSizing":true,"extend":false}"#;
            theme_edit(dir.into(), save.into()).await.unwrap();
            let saved = response(theme_read(dir.into(), false, Some(revision.into())).await);
            assert_eq!(saved["active"], "test-paper");
            assert!(saved["choices"].as_array().unwrap().iter().any(|c| c["id"] == "test-paper" && c["name"] == "Paper"));
            let revision = saved["revision"].as_str().unwrap();
            let error = theme_edit(dir.into(), r#"{"kind":"delete","id":"../test-paper"}"#.into()).await.unwrap_err();
            assert!(error.reason.contains("Invalid user theme ID"));
            let error = theme_edit(dir.into(), "é".repeat(EDIT_BYTES / 2 + 1)).await.unwrap_err();
            assert!(error.reason.contains("too large"));
            assert!(response(theme_read(dir.into(), false, Some(revision.into())).await).is_null());

            theme_edit(dir.into(), r#"{"kind":"delete","id":"test-paper"}"#.into()).await.unwrap();
            let deleted = response(theme_read(dir.into(), false, Some(revision.into())).await);
            assert_eq!(deleted["active"], before["active"]);
            assert!(!deleted["choices"].as_array().unwrap().iter().any(|c| c["id"] == "test-paper"));
        }).await;
    }
}
