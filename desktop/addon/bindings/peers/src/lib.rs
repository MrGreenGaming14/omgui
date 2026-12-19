mod peers;

use std::path::Path;
use std::sync::{Arc, OnceLock};
use futures::future::BoxFuture;
use napi::Result;
use omgui_core_api::{Dom, NodeId};
use omgui_harness_api::Answer;
use omgui_napi::{Lease, State};
use omgui_p2p::{NetdSlot, NodeConfig, binding::Peers};
use omgui_settings_api::TailscaleSettings;

pub type Edit = Box<dyn FnOnce(&mut TailscaleSettings) + Send>;
type Load = for<'a> fn(&'a Lease) -> BoxFuture<'a, Result<Arc<dyn Peers>>>;
type Save = fn(&Path, Edit) -> Result<std::result::Result<TailscaleSettings, String>>;
type Decision = fn(&Dom, &str, Vec<String>, String) -> Result<(NodeId, Answer)>;

pub struct PeerHost {
    pub load: Load,
    pub netd: fn(&State) -> NetdSlot,
    pub configure: fn(&Path, &mut NodeConfig),
    pub sharing: fn(&Path) -> (Vec<String>, bool),
    pub save_tailscale: Save,
    pub relation: fn(&str, Option<&str>) -> &'static str,
    pub project: fn(&Dom) -> serde_json::Value,
    pub decision: Decision,
}

static HOST: OnceLock<PeerHost> = OnceLock::new();

pub fn install(host: PeerHost) {
    assert!(HOST.set(host).is_ok(), "peer host already installed");
}

fn host() -> &'static PeerHost {
    #[cfg(test)]
    return HOST.get_or_init(|| {
        let host = omgui_app_node::peer_host();
        PeerHost {
            load: host.load, netd: host.netd, configure: host.configure, sharing: host.sharing,
            save_tailscale: host.save_tailscale, relation: host.relation, project: host.project, decision: host.decision,
        }
    });
    #[cfg(not(test))]
    HOST.get().expect("addon must install peer host")
}
