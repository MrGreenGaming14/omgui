//! The app's peer node: authenticated transports (iroh QUIC, TLS+yamux TCP), LAN and tailnet
//! discovery, grants over `omp/control/1`, session and folder sharing, and protocols the app adds.

mod auth;
mod discovery;
mod node;
mod peers_db;
mod projection;
mod protocols;
mod sessions;
mod transport;
mod wire;

pub use auth::{GrantDirection, GrantInfo};
pub use discovery::{Availability, NearbyPeer, NearbySource};
pub use loa_settings::app::DEFAULT_PORT;
pub use loa_trust::KeySource;
pub use node::{Endpoint, Node, NodeConfig, NodeEvent, NodeStatus, SANDBOX_LABEL, data_dir, local_protocols};
pub use peers_db::{DiscoverySource, PeerInfo};
pub use protocols::extra::{AddedProtocol, NodeSlot, PeerHandler};
pub use protocols::folder::{FolderEntry, SharedFolder};
pub use protocols::session::{DriveOutcome, RemoteSession, RemoteView};
pub use sessions::{LocalSession, LocalTurn};
pub use transport::{RelayConfig, Stream, TransportKind};

/// The public ed25519 node key, the network address.
pub type NodeId = iroh::PublicKey;

use loa_util::error::{Errc, Error};

/// A transport or OS library failure as [`Errc::Io`].
pub(crate) fn net(error: impl std::fmt::Display) -> Error { Error::new(Errc::Io, error.to_string()) }

/// A peer that spoke a protocol wrongly.
pub(crate) fn protocol(msg: impl Into<String>) -> Error { Error::new(Errc::Protocol, msg) }

/// A refusal; on the wire it reaches the requester as [`Errc::Rejected`].
pub(crate) fn refused(msg: impl Into<String>) -> Error { Error::new(Errc::Rejected, msg) }
