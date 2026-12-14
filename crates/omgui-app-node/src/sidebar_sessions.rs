use std::path::PathBuf;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_core::{Draft, PatchSink, attr};
use omgui_harness::native::{OPENCODE, harness_of};
use omgui_harness::registry::find;
use omgui_projects::FileSettingsStore;
use omgui_util::error::{Errc, fail};

use crate::runtime::{Lease, blocking};
use crate::sidebar_projects::{configured_folder, registered_folder_available};
use crate::{operation_error, validate_session_id};

#[napi]
async fn rename_session(data_dir: String, id: String, title: String) -> Result<()> {
    validate_session_id(&id)?;
    let title = title.trim().to_owned();
    if title.is_empty() || title.len() > 4096 || title.chars().any(char::is_control) {
        return Err(Error::new(Status::InvalidArg, "Invalid session title"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let binding = lease.app().and_then(|app| app.binding(&id));
    if let Some(native) = binding.as_ref().filter(|binding| binding.publishes_rename()) {
        return native.rename(title).await.map_err(|error| operation_error("Rename session", error));
    }
    let title = lease.history(move |app| {
        let app = app.ok_or_else(|| Error::from_reason("Session not found"))?;
        app.library().edit(&id, |writer| {
            let root = writer.with_dom(|dom| dom.root().map(|root| root.id));
            let Some(root) = root else { return fail(Errc::NotFound, "Session not found"); };
            writer.commit(Draft::set(root, attr::TITLE, title.as_str())).map(drop)
        }).map_err(|error| operation_error("Rename session", error))?;
        Ok(title)
    }).await?;
    if let Some(binding) = binding
        && let Err(error) = binding.rename(title).await
        && error.code != Errc::Unsupported
    {
        return Err(operation_error("Rename in harness", error));
    }
    Ok(())
}

#[napi]
async fn move_session(data_dir: String, id: String, project: Option<String>) -> Result<()> {
    validate_session_id(&id)?;
    Lease::acquire(data_dir).await?.projects(move |lease| {
        if let Some(project) = project.as_deref() {
            crate::notes::require_project(lease, &FileSettingsStore::in_data_dir(lease.data_dir()), project)?;
        }
        lease.with_history(|app| {
            let app = app.ok_or_else(|| Error::from_reason("Session not found"))?;
            app.library().edit(&id, |writer| {
                let change = writer.with_dom(|dom| {
                    let Some(root) = dom.root() else { return fail(Errc::NotFound, "Session not found"); };
                    Ok(if root.str_attr(attr::PROJECT) == project.as_deref() { None } else { Some(match project.as_deref() {
                        Some(name) => Draft::set(root.id, attr::PROJECT, name),
                        None => Draft::clear(root.id, attr::PROJECT),
                    }) })
                })?;
                if let Some(change) = change { writer.commit(change)?; }
                Ok(())
            }).map_err(|error| operation_error("Move session", error))
        })
    }).await
}

#[napi(object)]
struct ProjectSessionFolder {
    pub folder: Option<String>,
    pub available: bool,
}

#[napi]
async fn project_session_folder(data_dir: String, project: String) -> Result<ProjectSessionFolder> {
    Lease::acquire(data_dir).await?.projects(move |lease| {
        let store = FileSettingsStore::in_data_dir(lease.data_dir());
        let folder = configured_folder(lease, &store, &project)?;
        let available = folder.as_deref().is_some_and(registered_folder_available);
        Ok(ProjectSessionFolder { folder: folder.map(|path| path.to_string_lossy().into_owned()), available })
    }).await
}

pub(crate) fn resolve_project_session_folder(lease: &Lease, project: &str) -> Result<Option<PathBuf>> {
    let store = FileSettingsStore::in_data_dir(lease.data_dir());
    Ok(configured_folder(lease, &store, project)?
        .filter(|folder| folder.to_str().is_some() && registered_folder_available(folder)))
}

#[napi]
async fn delete_session(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir.clone()).await?;
    let _projects = lease.lock_projects().await;
    // Use the same coordinator for both stored and live sessions, including when a
    // launch is initializing the workspace concurrently with this request.
    let app = lease.load().await?;
    let closing = blocking({
        let app = app.clone();
        let id = id.clone();
        move || app.request_close(&id).map_err(|error| operation_error("Close session", error))
    }).await?;
    // The closing slot no longer admits tool calls. Retire its bearer before waiting for teardown.
    lease.tools().forget_session(&id);
    if let Err(error) = closing.finish(true, false).await {
        let app = app.clone();
        let session = id.clone();
        let deleted = blocking(move || Ok(app.snapshot(&session).is_err_and(|error| error.code == Errc::NotFound))).await?;
        if !deleted {
            return Err(operation_error("Delete session", error));
        }
        eprintln!("Session was deleted but teardown reported: {error}");
    }
    // A deleted session leaves nothing open: its browser tabs and desktops close with it.
    crate::surfaces::close_owned(lease.data_dir(), &id).await;
    drop(lease);
    // Deletion is already committed; failure to clean up a stale preference cannot undo it.
    if let Err(error) = crate::preferences::set_session_pinned(data_dir, id, false).await {
        eprintln!("Could not remove deleted session from pins: {error}");
    }
    Ok(())
}

pub(crate) fn export_extension(harness: &str, xml: bool) -> &'static str {
    if xml {
        "xml"
    } else if harness == OPENCODE {
        "json"
    } else {
        "jsonl"
    }
}

fn harness_label(harness: &str) -> &str {
    find(harness).map_or(harness, |entry| entry.label)
}

fn parse_transfer_path(raw: &str, message: &str) -> Result<PathBuf> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(Error::new(Status::InvalidArg, message));
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(Error::new(Status::InvalidArg, message));
    }
    Ok(path)
}

#[napi]
async fn session_export_extension(data_dir: String, id: String, xml: bool) -> Result<String> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    if xml {
        return lease.history(move |app| {
            let app = app.ok_or_else(|| Error::from_reason("Session not found"))?;
            app.snapshot(&id).map_err(|error| operation_error("Read session", error))?;
            Ok(export_extension("", true).to_owned())
        }).await;
    }
    let app = lease.load().await?.clone();
    blocking(move || {
        let dom = app.snapshot(&id).map_err(|error| operation_error("Read session", error))?;
        let harness = dom.root().and_then(|root| root.str_attr(attr::HARNESS)).unwrap_or_default();
        if harness.is_empty() {
            return Err(Error::from_reason("Can't export a session without a harness"));
        }
        let label = harness_label(harness);
        if app.adapter(harness).filter(|adapter| adapter.capabilities().export).is_none() {
            return Err(Error::from_reason(format!("{label} sessions can't be exported")));
        }
        Ok(export_extension(harness, false).to_owned())
    }).await
}

#[napi]
async fn export_session(data_dir: String, id: String, out_path: String, xml: bool) -> Result<()> {
    validate_session_id(&id)?;
    let out = parse_transfer_path(&out_path, "Choose an absolute export file path")?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    blocking(move || {
        if let Some(parent) = out.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|error| operation_error("Prepare export folder", error))?;
        }
        if xml {
            return app.library().export_xml(&id, &out).map_err(|error| operation_error("Export session XML", error));
        }
        let dom = app.snapshot(&id).map_err(|error| operation_error("Read session", error))?;
        let harness = dom.root().and_then(|root| root.str_attr(attr::HARNESS)).unwrap_or_default();
        if harness.is_empty() {
            return Err(Error::from_reason("Can't export a session without a harness"));
        }
        let label = harness_label(harness);
        let adapter = app.adapter(harness).filter(|adapter| adapter.capabilities().export)
            .ok_or_else(|| Error::from_reason(format!("{label} sessions can't be exported")))?;
        app.library().export(adapter.as_ref(), &id, &out).map_err(|error| operation_error("Export session", error))
    }).await
}

#[napi]
async fn import_session(data_dir: String, native_path: String) -> Result<String> {
    let path = parse_transfer_path(&native_path, "Choose an absolute session file path")?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    blocking(move || {
        if !path.is_file() {
            return Err(Error::from_reason(format!("{} isn't a readable session file", path.display())));
        }
        let harness = harness_of(&path)
            .ok_or_else(|| Error::from_reason(format!("{} isn't a session file of a known harness", path.display())))?;
        let adapter = app.adapter(harness).filter(|adapter| adapter.capabilities().import)
            .ok_or_else(|| Error::from_reason(format!("This app can't import {} sessions", harness_label(harness))))?;
        let id = omgui_util::text::unique("omgui");
        app.library().import(adapter.as_ref(), &path, &id, app.node())
            .map_err(|error| operation_error("Import session", error))?;
        if let Err(error) = app.library().close(&id) {
            eprintln!("Could not close imported session {id}: {error}");
        }
        Ok(id)
    }).await
}

#[cfg(test)]
pub(crate) use tests::seed_project_history;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{install_local, response, with_workspace};
    use serde_json::json;
    use std::path::Path;

    fn seed_history(dir: &str) -> PathBuf {
        let session = Path::new(dir).join("sessions/s");
        std::fs::create_dir_all(&session).unwrap();
        let journal = session.join("journal.loaj");
        std::fs::write(&journal, include_bytes!("../../omgui-bus/tests/fixtures/journal/s/journal.loaj")).unwrap();
        journal
    }

    pub(crate) async fn seed_project_history(dir: &str, project: &str) {
        seed_history(dir);
        let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
        let root = app.snapshot("s").unwrap().root().unwrap().id;
        app.library().commit("s", Draft::set(root, attr::PROJECT, project)).unwrap();
    }

    #[tokio::test]
    async fn moving_history_only_grants_access_to_a_matching_local_folder() {
        use crate::session_project_root;

        with_workspace(async |dir| {
            seed_history(dir);
            let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let store = FileSettingsStore::in_data_dir(Path::new(dir));
            let checkout = tempfile::tempdir().unwrap();
            let project = store.register_folder(checkout.path(), &Default::default()).unwrap();
            let folder = project_session_folder(dir.into(), project.clone()).await.unwrap();
            assert!(folder.available);
            let path = folder.folder.unwrap();
            assert_eq!(Path::new(&path), omgui_util::fs::canonicalize(checkout.path()).unwrap());

            let error = move_session(dir.into(), "s".into(), Some("missing".into())).await.unwrap_err();
            assert_eq!(error.reason, "Project not found");
            move_session(dir.into(), "s".into(), Some(project.clone())).await.unwrap();
            assert_eq!(response(crate::list_sessions(dir.into()).await)[0]["project"], project);

            let root = app.snapshot("s").unwrap().root().unwrap().id;
            app.library().commit("s", Draft::set(root, attr::CWD, path.as_str())).unwrap();
            // A matching cwd in history from another node is not local authorization.
            let access = || session_project_root(dir.into(), "s".into(), Some(true), None);
            assert!(access().await.unwrap_err().reason.contains("unavailable"));
            app.library().commit("s", Draft::set(root, attr::NODE, app.node())).unwrap();
            assert_eq!(access().await.unwrap(), path);
            // A caller that presents this checkout is accepted; any other project is refused
            // before the registry is consulted.
            assert_eq!(
                session_project_root(dir.into(), "s".into(), None, Some(project.clone())).await.unwrap(),
                path,
            );
            let selected = session_project_root(dir.into(), "s".into(), None, Some("elsewhere".into()))
                .await.unwrap_err();
            assert_eq!(selected.reason, "This chat no longer belongs to the selected project");
            assert_eq!(session_project_root(dir.into(), "s".into(), None, None).await.unwrap(), path);

            let nested = tempfile::tempdir_in(dir).unwrap();
            let other = store.register_folder(nested.path(), &Default::default()).unwrap();
            move_session(dir.into(), "s".into(), Some(other.clone())).await.unwrap();
            assert!(access().await.unwrap_err().reason.contains("no longer matches"));
            // The panel still showing the old checkout is refused, while a caller that
            // names the new project reaches the cwd guard.
            assert_eq!(
                session_project_root(dir.into(), "s".into(), None, Some(project.clone())).await.unwrap_err().reason,
                "This chat no longer belongs to the selected project",
            );
            assert!(
                session_project_root(dir.into(), "s".into(), None, Some(other.clone()))
                    .await.unwrap_err().reason.contains("no longer matches"),
            );
            let nested = omgui_util::fs::canonicalize(nested.path()).unwrap();
            app.library().commit("s", Draft::set(root, attr::CWD, nested.to_str().unwrap())).unwrap();
            assert_eq!(session_project_root(dir.into(), "s".into(), None, None).await.unwrap(), nested.to_str().unwrap());
            assert_eq!(
                session_project_root(dir.into(), "s".into(), None, Some(other)).await.unwrap(),
                nested.to_str().unwrap(),
            );
            assert!(access().await.unwrap_err().reason.contains("unavailable"));

            move_session(dir.into(), "s".into(), None).await.unwrap();
            assert!(response(crate::list_sessions(dir.into()).await)[0]["project"].is_null());
            assert!(session_project_root(dir.into(), "s".into(), None, None).await.unwrap_err().reason.contains("unavailable"));
            checkout.close().unwrap();
            let missing = project_session_folder(dir.into(), project).await.unwrap();
            assert_eq!(missing.folder, Some(path));
            assert!(!missing.available);
        }).await;
    }

    #[tokio::test]
    async fn imported_history_exports_native_ids_and_local_xml_without_launching_a_session() {
        use omgui_harness::omp::{OmpAdapter, OmpAdapterConfig};
        use std::sync::Arc;

        with_workspace(async |dir| {
            let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let input = Path::new(dir).join("chat.jsonl");
            std::fs::write(&input, concat!(
                "{\"type\":\"session\",\"version\":3,\"id\":\"original\"}\n",
                "{\"type\":\"message\",\"id\":\"first\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"A & B\"}}\n",
            )).unwrap();
            let input = input.to_str().unwrap();
            assert!(import_session(dir.into(), input.into()).await.unwrap_err().reason.contains("can't import"));
            let config = OmpAdapterConfig::new(app.node(), app.data_dir().join("omp"));
            app.register_adapter(Arc::new(OmpAdapter::new(config)), &[]);
            let id = import_session(dir.into(), input.into()).await.unwrap();
            let rows = response(crate::list_sessions(dir.into()).await);
            assert_ne!(id, "original");
            assert_eq!(rows[0]["id"], id);
            assert_eq!(rows[0]["bound"], false);
            assert_eq!(response(crate::transcript(dir.into(), id.clone()).await)["messages"][0]["text"], "A & B");

            let folder = Path::new(dir).join("exports");
            let native = folder.join("chat.jsonl");
            assert_eq!(session_export_extension(dir.into(), id.clone(), false).await.unwrap(), "jsonl");
            export_session(dir.into(), id.clone(), native.to_str().unwrap().into(), false).await.unwrap();
            let text = std::fs::read_to_string(native).unwrap();
            let mut entries = text.lines().map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap());
            assert_eq!(entries.next().unwrap()["id"], "original");
            assert_eq!(entries.next().unwrap()["message"]["content"], "A & B");

            let xml = folder.join("chat.xml");
            assert_eq!(session_export_extension(dir.into(), id.clone(), true).await.unwrap(), "xml");
            export_session(dir.into(), id.clone(), xml.to_str().unwrap().into(), true).await.unwrap();
            let text = std::fs::read_to_string(xml).unwrap();
            let doc = roxmltree::Document::parse(&text).unwrap();
            assert_eq!(doc.root_element().attribute("id"), Some(id.as_str()));
            assert!(doc.descendants().any(|node| node.has_tag_name("message") && node.text() == Some("A & B")));
        }).await;
    }

    #[tokio::test]
    async fn history_discovered_after_empty_read_is_not_a_running_session() {
        with_workspace(async |dir| {
            assert_eq!(response(crate::list_sessions(dir.into()).await), json!([]));
            assert!(crate::transcript(dir.into(), "s".into()).await.unwrap_err().reason.contains("doesn't exist"));
            assert!(std::fs::read_dir(dir).unwrap().next().is_none());

            seed_history(dir);
            let rows = response(crate::list_sessions(dir.into()).await);
            assert_eq!(rows[0]["id"], "s");
            assert_eq!(rows[0]["bound"], false);
            let chat = response(crate::transcript(dir.into(), "s".into()).await);
            assert!(chat["messages"].as_array().unwrap().iter().any(|message| {
                message["role"] == "assistant" && message["text"] == "tok0-0 tok0-1 tok0-2 tok0-3 tok0-4 "
            }));
            assert_eq!(chat["working"], false);
            assert!(crate::interrupt(dir.into(), "s".into()).await.unwrap_err().reason.contains("isn't running"));
        }).await;
    }

    #[tokio::test]
    async fn corrupt_journal_is_skipped_without_hiding_valid_history_or_serving_stale_rows() {
        with_workspace(async |dir| {
            let journal = seed_history(dir);
            let broken = Path::new(dir).join("sessions/broken");
            std::fs::create_dir(&broken).unwrap();
            std::fs::write(broken.join("journal.loaj"), b"not a journal").unwrap();
            let rows = response(crate::list_sessions(dir.into()).await);
            assert_eq!(rows.as_array().unwrap().len(), 1);
            assert_eq!(rows[0]["id"], "s");

            std::fs::write(journal, b"not a journal").unwrap();
            assert_eq!(response(crate::list_sessions(dir.into()).await), json!([]));
            assert!(crate::transcript(dir.into(), "s".into()).await.unwrap_err().reason.contains("Read transcript"));
            seed_history(dir);
            assert_eq!(response(crate::list_sessions(dir.into()).await)[0]["id"], "s");
        }).await;
    }

    #[tokio::test]
    async fn deleting_renamed_history_removes_its_pin_but_keeps_other_pins() {
        use crate::preferences::{list_session_pins, set_session_pinned};

        with_workspace(async |dir| {
            seed_history(dir);
            install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            rename_session(dir.into(), "s".into(), "  Review  ".into()).await.unwrap();
            assert_eq!(response(crate::list_sessions(dir.into()).await)[0]["title"], "Review");
            for id in ["s", "other"] {
                set_session_pinned(dir.into(), id.into(), true).await.unwrap();
            }
            assert!(list_session_pins(dir.into()).await.unwrap().iter().any(|id| id == "s"));
            delete_session(dir.into(), "s".into()).await.unwrap();
            assert_eq!(response(crate::list_sessions(dir.into()).await), json!([]));
            assert_eq!(list_session_pins(dir.into()).await.unwrap(), ["other"]);
        }).await;
    }

    #[test]
    fn maps_export_extensions_by_format_and_harness() {
        assert_eq!(export_extension("omp", false), "jsonl");
        assert_eq!(export_extension("claude-code", false), "jsonl");
        assert_eq!(export_extension("codex", false), "jsonl");
        assert_eq!(export_extension("opencode", false), "json");
        assert_eq!(export_extension("opencode", true), "xml");
        assert_eq!(export_extension("", true), "xml");
    }

    #[test]
    fn rejects_relative_and_empty_transfer_paths() {
        assert!(parse_transfer_path("", "bad").is_err());
        assert!(parse_transfer_path("   ", "bad").is_err());
        assert!(parse_transfer_path("relative/session.jsonl", "bad").is_err());
        assert!(parse_transfer_path("/tmp/ok\0.jsonl", "bad").is_err());
        let valid = if cfg!(windows) { r"C:\sessions\out.jsonl" } else { "/tmp/out.jsonl" };
        assert_eq!(parse_transfer_path(valid, "bad").unwrap(), Path::new(valid));
        // A dialog path keeps trailing whitespace; trimming could pick a different file.
        let spaced = format!("{valid} ");
        assert_eq!(parse_transfer_path(&spaced, "bad").unwrap(), Path::new(&spaced));
    }
}
