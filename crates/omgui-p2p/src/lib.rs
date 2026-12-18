mod auth;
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
pub use omgui_settings::app::DEFAULT_PORT;
pub use omgui_trust::KeySource;
pub use node::{BuiltinTailscaleState, Endpoint, Node, NodeConfig, NodeEvent, NodeStatus, data_dir, local_protocols, resource_label};
pub use peers_db::{DiscoverySource, PeerInfo};
pub use protocols::ResourceLimits;
pub use protocols::extra::{AddedProtocol, NodeSlot, PeerHandler, ProtocolHandler};
pub use protocols::folder::{FolderEntry, SharedFolder};
pub use protocols::session::{DriveOutcome, RemoteSession, RemoteView};
pub use sessions::{LocalSession, LocalTurn};
pub use transport::{Stream, TransportKind};

pub use omgui_net::NetdSlot;
pub type NodeId = omgui_trust::PublicKey;

use omgui_util::error::{Errc, Error};

pub(crate) fn protocol(msg: impl Into<String>) -> Error { Error::new(Errc::Protocol, msg) }

pub(crate) fn refused(msg: impl Into<String>) -> Error { Error::new(Errc::Rejected, msg) }
