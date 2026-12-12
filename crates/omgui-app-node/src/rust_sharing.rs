//! Native Process Manager operations. Only the desktop host picks and reviews paths.
use crate::{operation_error, runtime::{Lease, blocking}};
use napi::Result;
use napi_derive::napi;
use omgui_app::Application;
use std::path::Path;

#[napi]
pub(crate) async fn process_manager_rust_status(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let status = lease.app().map_or_else(|| Application::saved_rust_sharing_status(lease.data_dir()), Application::rust_sharing_status);
        serde_json::to_string(&status).map_err(|error| operation_error("Read Rust sharing status", error))
    }).await
}

#[napi]
pub(crate) async fn process_manager_rust_trust(data_dir: String, workspace: String, executable: String, sha256: String) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    blocking(move || app.trust_rust_analyzer(Path::new(&workspace), Path::new(&executable), &sha256)
        .map_err(|error| operation_error("Trust Rust workspace", error))).await
}

#[napi]
pub(crate) async fn process_manager_rust_revoke(data_dir: String, workspace: String) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    blocking(move || app.revoke_rust_analyzer(Path::new(&workspace))
        .map_err(|error| operation_error("Revoke Rust workspace", error))).await
}
