use omgui_trust::NodeIdentity;
use super::{SessionHandle, Lease, factory};
pub use omgui_node_workspace::test_host::{response, run_in_workspace, with_workspace};

pub fn seed_history(dir: &str) -> std::path::PathBuf {
    let session = std::path::Path::new(dir).join("sessions/s");
    std::fs::create_dir_all(&session).unwrap();
    let journal = session.join("journal.loaj");
    std::fs::write(&journal, include_bytes!("../../../../../crates/omgui-bus/tests/fixtures/journal/s/journal.loaj")).unwrap();
    journal
}

pub async fn install_local(dir: &str, identity: &NodeIdentity) -> SessionHandle {
    let lease = Lease::acquire(dir.into()).await.unwrap();
    let key = identity.public_key();
    let services = (factory().local)(lease.data_dir().into(), key.into(), key.to_string()).unwrap();
    let app = services.sessions.clone();
    assert!(lease.state.app.set(services).is_ok(), "workspace already loaded");
    app
}
