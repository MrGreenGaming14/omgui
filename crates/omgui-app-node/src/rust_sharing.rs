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

#[cfg(test)]
#[tokio::test]
async fn native_trust_review_and_revocation_round_trip_without_an_open_session() {
    use crate::runtime::test_host::{install_local, response, with_workspace};
    use sha2::{Digest, Sha256};
    const OVERRIDE: &str = "OMGUI_BROKER_RUST_ANALYZER";
    let overridden = std::env::var_os(OVERRIDE).is_some();
    with_workspace(async |dir| {
        let status = async || response(process_manager_rust_status(dir.into()).await);
        let name = if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" };
        let root = omgui_util::fs::canonicalize(dir).unwrap();
        let workspace = root.to_str().unwrap();
        let exe = root.join(name);
        let bytes = "#!/bin/sh\nexit 1\n";
        std::fs::write(&exe, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let digest = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        let initial = status().await;
        install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
        let result = process_manager_rust_trust(dir.into(), workspace.into(), exe.display().to_string(), digest).await;
        if overridden {
            assert!(result.is_err());
            assert!(initial["reason"].as_str().unwrap().contains("overrides"));
            return;
        }
        assert_eq!(initial["state"], "off");
        result.unwrap();
        assert_eq!(status().await["workspaces"], serde_json::json!([workspace]));
        process_manager_rust_revoke(dir.into(), workspace.into()).await.unwrap();
        assert_eq!(status().await["state"], "off");
    }).await;
    if overridden {
        // An ambient override must not skip the approval and revoke round trip.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env_remove(OVERRIDE).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("workspace approval checked"),
            "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
    } else {
        println!("workspace approval checked");
    }
}
