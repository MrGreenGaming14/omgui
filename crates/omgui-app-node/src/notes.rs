use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::Path;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_projects::FileSettingsStore;
use omgui_util::error::Errc;
use omgui_util::fs::Snapshot;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::operation_error;
use crate::runtime::Lease;

pub(crate) fn valid_project(project: &str) -> bool {
    !project.is_empty() && project.len() <= 3072 && project.encode_utf16().count() <= 1024 && !project.contains('\0')
}

fn session_projects(lease: &Lease) -> Result<BTreeSet<String>> {
    lease.with_history(|app| {
        let Some(app) = app else { return Ok(BTreeSet::new()); };
        let rows = app.list().map_err(|e| operation_error("List session projects", e))?;
        Ok(rows.into_iter().filter_map(|row| row.project).collect())
    })
}

pub(crate) fn require_project(lease: &Lease, store: &FileSettingsStore, project: &str) -> Result<()> {
    if !valid_project(project) {
        return Err(Error::new(Status::InvalidArg, "Invalid project name"));
    }
    if !store.has_project(project).map_err(|e| operation_error("Find project", e))?
        && !session_projects(lease)?.contains(project)
    {
        return Err(Error::from_reason("Project not found"));
    }
    Ok(())
}

fn revision(project: &str, shared: bool, file: &Snapshot) -> String {
    // Bind the revision to the project and sharing, and distinguish an empty
    // on-disk note from one that has not been created or was deleted.
    let mut hash = Sha256::new();
    hash.update(project.len().to_le_bytes());
    hash.update(project.as_bytes());
    hash.update([u8::from(shared), u8::from(file.contents().is_some())]);
    if let Some(bytes) = file.contents() { hash.update(bytes); }
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").expect("writing to a string cannot fail");
    }
    hex
}

#[derive(Serialize)]
struct ProjectNote<'a> {
    text: &'a str,
    shared: bool,
    revision: String,
}

fn serialize(project: &str, shared: bool, file: &Snapshot) -> Result<String> {
    let text = file.text().map_err(|e| operation_error("Read project note", e))?;
    serde_json::to_string(&ProjectNote { text, shared, revision: revision(project, shared, file) })
        .map_err(|e| operation_error("Serialize project note", e))
}

fn stale() -> Error {
    Error::from_reason("Project notes changed on disk since they were loaded.")
}

#[napi]
async fn list_note_projects(data_dir: String) -> Result<String> {
    Lease::acquire(data_dir).await?.projects(|lease| {
        let store = FileSettingsStore::in_data_dir(lease.data_dir());
        let mut projects = store.note_projects().map_err(|e| operation_error("List projects", e))?;
        projects.append(&mut session_projects(lease)?);
        projects.retain(|name| valid_project(name));
        serde_json::to_string(&projects).map_err(|e| operation_error("Serialize projects", e))
    }).await
}

#[napi]
async fn register_note_folder(data_dir: String, cwd: String) -> Result<String> {
    Lease::acquire(data_dir).await?.projects(move |lease| {
        let store = FileSettingsStore::in_data_dir(lease.data_dir());
        store.register_folder(Path::new(&cwd), &session_projects(lease)?)
            .map_err(|e| operation_error("Open project folder", e))
    }).await
}

#[napi]
async fn load_project_note(data_dir: String, project: String) -> Result<String> {
    Lease::acquire(data_dir).await?.projects(move |lease| {
        let store = FileSettingsStore::in_data_dir(lease.data_dir());
        require_project(lease, &store, &project)?;
        let (shared, file) = store.load_note_snapshot(&project).map_err(|e| operation_error("Load project note", e))?;
        serialize(&project, shared, &file)
    }).await
}

#[napi]
async fn save_project_note(data_dir: String, project: String, base_revision: String, text: String, shared: bool) -> Result<String> {
    Lease::acquire(data_dir).await?.projects(move |lease| {
        let store = FileSettingsStore::in_data_dir(lease.data_dir());
        require_project(lease, &store, &project)?;
        let base = store.load_note_snapshot(&project).map_err(|e| operation_error("Load project note", e))?;
        if base_revision != revision(&project, base.0, &base.1) { return Err(stale()); }
        let file = store.save_note_checked(&project, base, &text, shared).map_err(|e| {
            if e.code == Errc::Conflict { stale() } else { operation_error("Save project note", e) }
        })?;
        serialize(&project, shared, &file)
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{response, with_workspace};
    use crate::sidebar_sessions::seed_project_history;
    use serde_json::json;

    #[tokio::test]
    async fn registering_a_folder_does_not_claim_a_history_projects_notes() {
        with_workspace(async |dir| {
            seed_project_history(dir, "Orchard").await;
            let folder = Path::new(dir).join("Orchard");
            std::fs::create_dir(&folder).unwrap();
            let register = || register_note_folder(dir.into(), folder.to_str().unwrap().into());
            let project = register().await.unwrap();
            assert_eq!(project, "Orchard 2");
            assert_eq!(register().await.unwrap(), project);
            assert_eq!(response(list_note_projects(dir.into()).await), json!(["Orchard", "Orchard 2"]));

            let history = response(load_project_note(dir.into(), "Orchard".into()).await);
            let wrong = save_project_note(dir.into(), project.clone(), history["revision"].as_str().unwrap().into(), "Private".into(), true);
            assert!(wrong.await.unwrap_err().reason.contains("changed on disk"));
            let load = || load_project_note(dir.into(), project.clone());
            let empty = response(load().await);
            assert_eq!(empty["text"], "");
            assert_eq!(empty["shared"], false);

            let save = |base: &serde_json::Value, text: &str, shared| {
                save_project_note(dir.into(), project.clone(), base["revision"].as_str().unwrap().into(), text.into(), shared)
            };
            let private = response(save(&empty, "Keep the seeds", false).await);
            let shared = response(save(&private, "Keep the seeds", true).await);
            assert_ne!(private["revision"], shared["revision"]);
            assert!(save(&private, "Lost update", false).await.unwrap_err().reason.contains("changed on disk"));
            let current = response(load().await);
            assert_eq!(current["text"], "Keep the seeds");
            assert_eq!(current["shared"], true);
            assert_eq!(response(load_project_note(dir.into(), "Orchard".into()).await), history);
        }).await;
    }
}
