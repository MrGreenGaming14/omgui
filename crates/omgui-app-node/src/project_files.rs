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
    #[cfg(any(target_os = "linux", windows))]
    use std::fs;
    #[cfg(any(target_os = "linux", windows))]
    use {omgui_project_files::{MAX_FILE_BYTES, MAX_SEARCH_RESULTS}, std::fs::File};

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

    #[cfg(any(target_os = "linux", windows))]
    #[tokio::test]
    async fn browsing_sorts_folders_first_and_limits_file_previews() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let src = root.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(root.join("README"), "Intro").unwrap();
        fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
        let data = File::create(src.join("data")).unwrap();
        data.set_len(MAX_FILE_BYTES as u64).unwrap();
        let root = root.to_str().unwrap();
        assert_eq!(response(project_files(root.into(), vec![], false).await), json!({
            "status": "directory", "truncated": false,
            "entries": [{"kind":"directory","name":"src"}, {"kind":"file","name":"README"}]
        }));
        let preview = |name: &str| project_files(root.into(), vec!["src".into(), name.into()], true);
        assert_eq!(response(preview("main.rs").await), json!({"status":"text","text":"fn main() {}\n"}));
        assert_eq!(response(preview("data").await), json!({"status":"binary"}));
        data.set_len(MAX_FILE_BYTES as u64 + 1).unwrap();
        assert_eq!(response(preview("data").await), json!({"status":"tooLarge"}));
        assert_eq!(response(preview("missing").await), json!({"status":"inaccessible"}));
    }

    #[cfg(any(target_os = "linux", windows))]
    #[tokio::test]
    async fn search_ranks_exact_names_above_prefixes_and_skips_dependency_trees() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for dir in ["src", "node_modules"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        for path in ["src/Main", "main.rs", "domain.rs", "node_modules/main"] {
            fs::write(root.join(path), "").unwrap();
        }
        let search = |query: &str| search_project_files(root.to_str().unwrap().into(), query.into());
        assert_eq!(response(search("MAIN").await), json!({
            "status":"complete", "paths":["src/Main", "main.rs", "domain.rs"]
        }));
        assert_eq!(response(search("src/ma").await)["paths"], json!(["src/Main"]));
        for i in 0..MAX_SEARCH_RESULTS {
            fs::write(root.join(format!("main-{i:02}")), "").unwrap();
        }
        let limited = response(search("main").await);
        assert_eq!(limited["status"], "partial");
        assert_eq!(limited["limit"], "results");
        assert_eq!(limited["paths"].as_array().unwrap().len(), MAX_SEARCH_RESULTS);
        assert_eq!(limited["paths"][0], "src/Main");
    }
}
