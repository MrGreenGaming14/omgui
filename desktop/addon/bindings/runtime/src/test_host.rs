use omgui_trust::NodeIdentity;
use super::{Application, Lease};
pub use omgui_node_workspace::test_host::{response, run_in_workspace, with_workspace};

pub fn seed_history(dir: &str) -> std::path::PathBuf {
    let session = std::path::Path::new(dir).join("sessions/s");
    std::fs::create_dir_all(&session).unwrap();
    let journal = session.join("journal.loaj");
    std::fs::write(&journal, include_bytes!("../../../../../crates/omgui-bus/tests/fixtures/journal/s/journal.loaj")).unwrap();
    journal
}

pub async fn install_local(dir: &str, identity: &NodeIdentity) -> Application {
    let lease = Lease::acquire(dir.into()).await.unwrap();
    let key = identity.public_key();
    let app = Application::open_local(lease.data_dir().into(), key.into(), key.to_string()).unwrap();
    assert!(lease.state.app.set(app.clone()).is_ok(), "workspace already loaded");
    app
}
