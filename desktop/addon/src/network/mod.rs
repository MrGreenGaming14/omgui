mod remote_shell;
mod rust_sharing;

use omgui_napi::operation_error;
use omgui_settings::app::{ConfigStore, Relay};
use omgui_updater::model::Standing;
use omgui_updater::peers::{parse_version, standing};

fn relation(local: &str, version: Option<&str>) -> &'static str {
    let Ok(local) = parse_version(local) else { return "version unknown" };
    match standing(&local, version.and_then(|version| parse_version(version).ok()).as_ref()) {
        Standing::Current => "current",
        Standing::Behind { .. } => "behind",
        Standing::Ahead => "ahead",
        Standing::Unknown => "version unknown",
    }
}

pub fn peer_host() -> omgui_node_peers::PeerHost {
    omgui_node_peers::PeerHost {
        load: |lease| Box::pin(crate::runtime::load_peers(lease)),
        netd: crate::runtime::netd,
        configure: |data, node| {
            let config = ConfigStore::in_dir(data).load().unwrap_or_default();
            node.bind.set_port(config.network.port);
            node.mdns = config.network.discovery.mdns;
            node.tailscale = config.network.effective_tailscale();
        },
        sharing: |data| {
            let config = ConfigStore::in_dir(data).load().unwrap_or_default();
            (config.remote_hosts.into_keys().collect(), matches!(config.network.relay, Relay::Url(_)))
        },
        save_tailscale: |data, change| {
            ConfigStore::in_dir(data).edit(|config| {
                let previous = config.network.tailscale.take();
                let mut settings = previous.clone().unwrap_or_else(|| config.network.effective_tailscale());
                change(&mut settings);
                config.network.tailscale = Some(settings.clone());
                if let Err(error) = config.validate() {
                    config.network.tailscale = previous;
                    return Err(error.to_string());
                }
                Ok(settings)
            }).map_err(|error| operation_error("Save Tailscale settings", error))
        },
        relation,
        project: omgui_node_sessions::transcript::project,
        decision: omgui_node_sessions::decisions::validate_in,
    }
}
