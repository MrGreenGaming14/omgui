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

    #[tokio::test]
    async fn theme_edits_are_bounded_in_bytes_before_decoding() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("unopened");
        let error = theme_edit(data.to_str().unwrap().into(), "é".repeat(EDIT_BYTES / 2 + 1)).await.unwrap_err();
        assert!(error.reason.contains("too large"));
        assert!(!data.exists());
    }
}
