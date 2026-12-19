mod auth;
pub mod binding;
mod discovery;
mod node;
mod peers_db;
mod projection;
mod protocols;
mod sessions;
mod transport;
mod wire;

#[cfg(test)]
#[path = "../tests/support/peers.rs"]
mod test_peers;

pub use auth::{GrantDirection, GrantInfo};
pub use discovery::{Availability, NearbyPeer, NearbySource};
pub use omgui_bus_api::trust::KeySource;
pub use node::{BuiltinTailscaleState, Endpoint, Node, NodeConfig, NodeEvent, NodeStatus, data_dir, local_protocols, resource_label};
pub use peers_db::{DiscoverySource, PeerInfo};
pub use protocols::ResourceLimits;
pub use protocols::extra::{AddedProtocol, NodeSlot, PeerHandler};
pub use protocols::folder::{FolderEntry, SharedFolder};
pub use protocols::session::{DriveOutcome, RemoteSession, RemoteView};
pub use sessions::{LocalSession, LocalTurn};
pub use transport::{Stream, TransportKind};

pub use omgui_net::NetdSlot;
pub type NodeId = omgui_id::PublicKey;

#[cfg(feature = "testing")]
pub fn project_test_fork(source: omgui_core_api::Dom, store: &omgui_bus::Store) -> omgui_util_api::error::Result<omgui_core_api::Dom> {
    use omgui_bus_api::trust::Action;
    use omgui_id::PublicKey;
    let (_, seed) = projection::Projection::seeded(source, &|_, _, _| true, true, &[Action::Fork])?;
    seed.fork(store, "fork", PublicKey([1; 32]), PublicKey([2; 32]))?.load()
}

use omgui_util_api::error::{Errc, Error};

pub(crate) fn protocol(msg: impl Into<String>) -> Error { omgui_util_api::error::err(Errc::Protocol, msg) }

pub(crate) fn refused(msg: impl Into<String>) -> Error { omgui_util_api::error::err(Errc::Rejected, msg) }
