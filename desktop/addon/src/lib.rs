mod appearance;
mod configuration;
mod diagram;
mod extension_rpc;
mod extensions;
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

#[derive(Default)]
struct ExtensionServices {
    tiles: std::sync::Mutex<std::collections::HashMap<(String, String), serde_json::Value>>,
}

impl omgui_app::extensions::Services for ExtensionServices {
    fn push_state(&self, owner: &str, tile: &str, state: serde_json::Value) -> omgui_ext_api::RpcResult {
        self.tiles.lock().map_err(|e| e.to_string())?.insert((owner.into(), tile.into()), state);
        Ok(serde_json::Value::Null)
    }

    fn review(&self, owner: &str, session: &str, action: &serde_json::Value) -> Result<String, String> {
        if session.is_empty() { return Err("a session is required for execution".into()); }
        if owner == "jam" {
            // Jam records the approved argv, environment, resolved paths and cwd on its board.
            let invocation: omgui_ext_api::Invocation = serde_json::from_value(action.clone()).map_err(|e| e.to_string())?;
            if !invocation.cwd.is_absolute() || !invocation.executable.is_absolute() || invocation.timeout_ms == 0 {
                return Err("invalid reviewed program".into());
            }
        } else if action["cmd"].as_str().is_none_or(|cmd| cmd.trim().is_empty() || cmd.contains('\0')) {
            return Err("invalid reviewed command".into());
        }
        Ok(omgui_id::unique("extension-review"))
    }
}

fn install_extensions(app: &omgui_app::Application) -> napi::Result<()> {
    use omgui_ext_api::{InProcess, Trust};
    use omgui_jam::extension::{Jam, manifest};
    app.start_orchestration();
    app.set_extension_services(std::sync::Arc::new(ExtensionServices::default()))
        .map_err(|error| operation_error("Install extension services", error))?;
    let transport = InProcess::new(Box::new(Jam::default())).map_err(|error| operation_error("Start Jam", error))?;
    app.install_extension(manifest(), Trust::Bundled, env!("CARGO_PKG_VERSION"), None, Box::new(transport))
        .map_err(|error| operation_error("Install Jam", error))
}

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
