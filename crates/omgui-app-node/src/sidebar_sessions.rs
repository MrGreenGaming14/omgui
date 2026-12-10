use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_core::{Draft, PatchSink, attr};
use omgui_projects::FileSettingsStore;
use omgui_util::error::{Errc, fail};

use crate::runtime::{Lease, blocking};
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

#[napi]
async fn project_session_folder(data_dir: String, project: String) -> Result<Option<String>> {
    Lease::acquire(data_dir).await?.projects(move |lease| {
        let store = FileSettingsStore::in_data_dir(lease.data_dir());
        crate::notes::require_project(lease, &store, &project)?;
        let folder = store.load(&project).map_err(|error| operation_error("Read project folder", error))?.folder;
        Ok(folder.filter(|folder| folder.is_absolute() && folder.is_dir()).and_then(|folder| folder.into_os_string().into_string().ok()))
    }).await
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
    if let Err(error) = closing.finish(true, false).await {
        let app = app.clone();
        let session = id.clone();
        let deleted = blocking(move || Ok(app.snapshot(&session).is_err_and(|error| error.code == Errc::NotFound))).await?;
        if !deleted {
            return Err(operation_error("Delete session", error));
        }
        eprintln!("Session was deleted but teardown reported: {error}");
    }
    drop(lease);
    // Deletion is already committed; failure to clean up a stale preference cannot undo it.
    if let Err(error) = crate::preferences::set_session_pinned(data_dir, id, false).await {
        eprintln!("Could not remove deleted session from pins: {error}");
    }
    Ok(())
}
