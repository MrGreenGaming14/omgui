//! Call the Rust side of the desktop bindings without a Node runtime.
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::path::Path;

use futures::FutureExt;
use omgui_trust::NodeIdentity;
use serde_json::Value;

use super::{Application, Lease, WORKSPACES};

pub(crate) async fn with_workspace(run: impl AsyncFnOnce(&str)) {
    let temp = tempfile::tempdir().unwrap();
    run_in_workspace(temp.path(), run).await;
    temp.close().unwrap();
}

pub(crate) async fn run_in_workspace(path: &Path, run: impl AsyncFnOnce(&str)) {
    let path = path.canonicalize().unwrap();
    let dir = path.to_str().unwrap();
    let outcome = AssertUnwindSafe(run(dir)).catch_unwind().await;
    let shutdown = crate::shutdown(dir.into()).await;
    // Production retains closed slots to reject late calls. Release this test's handles
    // before removing its directory, including when an assertion failed.
    WORKSPACES.lock().unwrap().remove(&path);
    if let Err(panic) = outcome { resume_unwind(panic); }
    shutdown.unwrap();
}

/// Supply a live application without consulting the OS keychain or discovering adapters.
pub(crate) async fn install_local(dir: &str, identity: &NodeIdentity) -> Application {
    let lease = Lease::acquire(dir.into()).await.unwrap();
    let key = identity.public_key();
    let app = Application::open_local(lease.data_dir().into(), key.into(), key.to_string()).unwrap();
    assert!(lease.state.app.set(app.clone()).is_ok(), "workspace already loaded");
    app
}

pub(crate) fn response(result: napi::Result<String>) -> Value {
    serde_json::from_str(&result.unwrap()).unwrap()
}
