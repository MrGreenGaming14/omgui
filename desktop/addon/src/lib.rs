mod appearance;
mod configuration;
mod diagram;
mod extension_rpc;
mod maintenance;
mod network;
mod platform;
mod profile_actions;
mod runtime;
mod session_actions;
mod tool_actions;
mod viewers;

use omgui_napi::operation_error;
use omgui_node_files as _;
use omgui_settings::app::{ConfigStore, ProfileStore};
use omgui_util_api::error::Errc;
pub use network::peer_host;
pub use viewers::surface_host;

pub fn account_services() -> omgui_node_accounts::Factory {
    omgui_node_accounts::Factory {
        parts: omgui_app::accounts::parts,
        executables: |data| ConfigStore::in_dir(data).load().map(|config| config.harness.executables)
            .map_err(|error| operation_error("Load account settings", error)),
        usage: |data| {
            let config = ConfigStore::in_dir(data).load()
                .map_err(|_| napi::Error::from_reason("Could not read the workspace configuration."))?;
            let show = match ProfileStore::new(data.join("profiles")).load(&config.profile) {
                Ok(profile) => profile.show_usage_summary,
                Err(error) if error.code == Errc::NotFound => true,
                Err(_) => return Err(napi::Error::from_reason("Could not read the active profile.")),
            };
            Ok((config.harness.executables, show))
        },
        quota: |path| Box::pin(omgui_app::accounts::quota(path)),
    }
}

ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn install_services() {
        omgui_node_accounts::install(account_services());
        omgui_node_peers::install(peer_host());
        omgui_node_sessions::install(runtime::history);
        omgui_node_surfaces::install(surface_host());
    }
}

#[cfg(feature = "testing")]
pub use runtime::test_host::offline_peers;

#[cfg(feature = "testing")]
pub fn test_peer_id() -> omgui_p2p::NodeId {
    omgui_trust::NodeIdentity::generate().unwrap().public_key()
}

#[cfg(feature = "testing")]
pub fn local_test_sessions(dir: &str) -> omgui_node_sessions::SessionHandle {
    let key = test_peer_id();
    std::sync::Arc::new(omgui_app::Application::open_local(dir.into(), key.into(), key.to_string()).unwrap())
}

#[cfg(feature = "testing")]
pub fn omp_transcript(root: omgui_core_api::NodeId) -> impl omgui_harness::testing::Transcript {
    omgui_app::omp_transcript(root)
}
