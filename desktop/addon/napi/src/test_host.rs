use std::panic::{AssertUnwindSafe, resume_unwind};
use std::path::Path;

use futures::FutureExt;
use serde_json::Value;

use super::WORKSPACES;

pub async fn with_workspace(run: impl AsyncFnOnce(&str)) {
    let temp = tempfile::tempdir().unwrap();
    run_in_workspace(temp.path(), run).await;
    temp.close().unwrap();
}

pub async fn run_in_workspace(path: &Path, run: impl AsyncFnOnce(&str)) {
    let path = path.canonicalize().unwrap();
    let dir = path.to_str().unwrap();
    let outcome = AssertUnwindSafe(run(dir)).catch_unwind().await;
    let shutdown = crate::shutdown(dir.into()).await;
    WORKSPACES.lock().unwrap().remove(&path);
    if let Err(panic) = outcome { resume_unwind(panic); }
    shutdown.unwrap();
}

pub fn response(result: napi::Result<String>) -> Value {
    serde_json::from_str(&result.unwrap()).unwrap()
}
