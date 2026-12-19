use omgui_node_runtime::Lease;
use omgui_node_workspace::{blocking, operation_error};
use napi::Result;
use napi_derive::napi;
use std::path::Path;

#[napi]
pub(crate) async fn process_manager_rust_status(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let status = lease.peers().map_or_else(|| (omgui_node_runtime::factory().saved_rust_status)(lease.data_dir()), |peers| peers.rust_sharing_status());
        serde_json::to_string(&status).map_err(|error| operation_error("Read Rust sharing status", error))
    }).await
}

#[napi]
pub(crate) async fn process_manager_rust_trust(data_dir: String, workspace: String, executable: String, sha256: String) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.services().await?.peers.clone();
    blocking(move || app.trust_rust_analyzer(Path::new(&workspace), Path::new(&executable), &sha256)
        .map_err(|error| operation_error("Trust Rust workspace", error.message))).await
}

#[napi]
pub(crate) async fn process_manager_rust_revoke(data_dir: String, workspace: String) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.services().await?.peers.clone();
    blocking(move || app.revoke_rust_analyzer(Path::new(&workspace))
        .map_err(|error| operation_error("Revoke Rust workspace", error.message))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn native_trust_review_and_revocation_round_trip_without_an_open_session() {
        use omgui_node_runtime::test_host::{install_local, response, with_workspace};
        use sha2::{Digest, Sha256};
        with_workspace(async |dir| {
            let status = async || response(process_manager_rust_status(dir.into()).await);
            let name = if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" };
            let root = omgui_exec::paths::canonicalize(dir).unwrap();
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
            if std::env::var_os("OMGUI_BROKER_RUST_ANALYZER").is_some() {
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
    }
}
