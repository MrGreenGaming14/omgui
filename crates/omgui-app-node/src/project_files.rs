//! Node-API entry points for the Files tile and file search; the work is in `omgui-project-files`.

use std::path::Path;

use napi::{Error, Result};
use napi_derive::napi;
use omgui_project_files::{inspect, search};

#[napi]
async fn project_files(root: String, segments: Vec<String>, read: bool) -> Result<String> {
    // IPC already checks these. The crate checks again so the native capability is safe when called directly.
    tokio::task::spawn_blocking(move || inspect(Path::new(&root), &segments, read)).await
        .map_err(|_| Error::from_reason("Could not inspect project files"))?
        .ok_or_else(|| Error::from_reason("Invalid project file path"))
}

#[napi]
async fn search_project_files(root: String, query: String) -> Result<String> {
    tokio::task::spawn_blocking(move || search(Path::new(&root), &query)).await
        .map_err(|_| Error::from_reason("Could not search project files"))?
        .ok_or_else(|| Error::from_reason("Invalid project file search query"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::response;
    use serde_json::json;

    #[tokio::test]
    async fn invalid_paths_are_rejected_separately_from_a_missing_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("absent");
        let root = root.to_str().unwrap();
        let read = project_files(root.into(), vec!["..".into(), "outside".into()], true);
        assert_eq!(read.await.unwrap_err().reason, "Invalid project file path");
        let search = search_project_files(root.into(), "src/../outside".into());
        assert_eq!(search.await.unwrap_err().reason, "Invalid project file search query");
        assert_eq!(response(project_files(root.into(), vec![], false).await), json!({"status":"unavailable"}));
        assert_eq!(response(search_project_files(root.into(), "src".into()).await), json!({"status":"unavailable"}));
    }
}
