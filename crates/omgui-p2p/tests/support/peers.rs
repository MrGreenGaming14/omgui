use super::{Endpoint, Node, NodeConfig};
use omgui_bus::{JournalOptions, SessionId, Store};
use omgui_core::{Dom, Draft};
use omgui_session::library::Library;
use omgui_trust::{GrantStore, KeySource, NodeIdentity};
use omgui_util::error::Result;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Default)]
struct Late(OnceLock<Arc<dyn omgui_bus::Authorize>>);

impl omgui_bus::Authorize for Late {
    fn authorize(&self, session: &SessionId, requester: &omgui_bus::NodeKey, draft: &Draft, dom: &Dom) -> Result<()> {
        self.0.get().expect("the node is open").authorize(session, requester, draft, dom)
    }
}

pub(crate) struct Peer {
    pub(crate) node: Node,
    pub(crate) library: Arc<Library>,
    pub(crate) grants: Arc<GrantStore>,
    _dir: tempfile::TempDir,
}

pub(crate) async fn peer(name: &str) -> Peer { peer_with(name, |_| {}).await }

pub(crate) async fn peer_with(name: &str, configure: impl FnOnce(&mut NodeConfig)) -> Peer {
    let dir = tempfile::tempdir().unwrap();
    let mut config = NodeConfig::new(dir.path().join("node"), name, "0.4.2");
    config.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    config.mdns = false;
    config.tailscale = None;
    config.presence_interval = Duration::from_secs(3600);
    configure(&mut config);
    let identity = NodeIdentity::generate().unwrap();
    let (store, late) = (Store::new(dir.path().join("sessions"), JournalOptions::default()).unwrap(), Arc::new(Late::default()));
    let library = Arc::new(Library::new(store, omgui_bus::NodeKey(identity.public_key().0), Arc::clone(&late) as _));
    let grants = Arc::new(GrantStore::open(&dir.path().join("grants.db")).unwrap());
    let node = Node::open(config, &identity, KeySource::Keychain, Arc::clone(&library), Arc::clone(&grants)).unwrap();
    assert!(late.0.set(node.authorizer()).is_ok());
    node.start().await.unwrap();
    Peer { node, library, grants, _dir: dir }
}

pub(crate) async fn pair(owner: &str, guest: &str) -> (Peer, Peer) {
    let (owner, guest) = (peer(owner).await, peer(guest).await);
    meet(&owner.node, &guest.node).await;
    (owner, guest)
}

pub(crate) async fn meet(owner: &Node, guest: &Node) {
    guest.add_peer(&owner.key().to_string(), Some(&addresses(owner).0.to_string())).await.unwrap();
    owner.add_peer(&guest.key().to_string(), Some(&addresses(guest).0.to_string())).await.unwrap();
}

pub(crate) fn addresses(node: &Node) -> (SocketAddr, SocketAddr) {
    match node.status().endpoint {
        Endpoint::Listening { udp, tcp } => (udp[0], tcp),
        other => panic!("not listening: {other:?}"),
    }
}
