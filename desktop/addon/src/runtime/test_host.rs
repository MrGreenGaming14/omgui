use super::*;
use omgui_trust::NodeIdentity;
#[cfg(test)]
pub use omgui_napi::test_host::{response, with_workspace};

#[cfg(test)]
pub fn seed_history(dir: &str) -> std::path::PathBuf {
    let session = std::path::Path::new(dir).join("sessions/s");
    std::fs::create_dir_all(&session).unwrap();
    let journal = session.join("journal.loaj");
    std::fs::write(&journal, include_bytes!("../../../../crates/omgui-bus/tests/fixtures/journal/s/journal.loaj")).unwrap();
    journal
}

#[cfg(test)]
pub fn sessions(library: Arc<omgui_session::library::Library>, data: PathBuf, node: String) -> AppHandle {
    Arc::new(Application::new(library, data, node))
}

pub async fn install_local(dir: &str, identity: &NodeIdentity) -> SessionHandle {
    let lease = Lease::acquire(dir.into()).await.unwrap();
    let key = identity.public_key();
    let app = Arc::new(Application::open_local(lease.data_dir().into(), key.into(), key.to_string()).unwrap());
    crate::install_extensions(&app).unwrap();
    assert!(lease.state.app.set(app.clone()).is_ok(), "workspace already loaded");
    omgui_node_sessions::attach(lease.state(), app.clone());
    app
}

#[cfg(feature = "testing")]
pub async fn offline_peers(dir: &str) -> Arc<dyn Peers> {
    use omgui_bus_api::trust::KeySource;
    use omgui_p2p::{Node, NodeConfig, data_dir};
    let identity = NodeIdentity::generate().unwrap();
    let app = install_local(dir, &identity).await;
    let grants = Arc::new(omgui_trust::GrantStore::open(&app.data_dir().join("grants.db")).unwrap());
    let config = NodeConfig::new(data_dir(app.data_dir()), "local", env!("CARGO_PKG_VERSION"));
    let node = Node::open(config, KeySource::Memory { reason: "test".into() },
        app.library().clone(), grants.authority(&identity)).unwrap();
    let lease = Lease::acquire(dir.into()).await.unwrap();
    let app: Arc<dyn Peers> = lease.application().unwrap().clone();
    app.peer_slot().set(Some(node));
    app
}
