use std::path::{Path, PathBuf};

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
mod tests {
    use super::*;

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
