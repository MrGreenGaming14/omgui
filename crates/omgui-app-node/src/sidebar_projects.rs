use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_projects::{FileSettingsStore, LiveSessions, ProjectService};
use omgui_trust::{GrantStore, Resource};

use crate::notes::valid_project;
use crate::operation_error;
use crate::preferences::edit_sidebar_project;
use crate::runtime::Lease;

fn validate_source(project: &str) -> Result<()> {
    if !valid_project(project) || project.trim().is_empty() {
        return Err(Error::new(Status::InvalidArg, "Invalid project name"));
    }
    Ok(())
}

fn check_grants(data_dir: &Path, from: &str, to: Option<&str>) -> Result<()> {
    let path = data_dir.join("grants.db");
    match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(operation_error("Inspect peer grant store", error)),
        Ok(metadata) if !metadata.is_file() => return Err(Error::from_reason("Invalid peer grant store")),
        Ok(_) => {}
    }
    let grants = GrantStore::open_read_only(&path).and_then(|store| store.issued())
        .map_err(|error| operation_error("Read peer grants", error))?;
    let now = omgui_util::time::now_ms();
    // A grant can still be renewed after an individual token expires.
    if grants.into_iter().any(|grant| grant.revoked_ms.is_none() && grant.until_ms.is_none_or(|until| now < until)
        && grant.scopes.is_some_and(|scopes| scopes.iter().any(|scope| matches!(&scope.resource,
            Resource::Project { id } if id == from || Some(id.as_str()) == to))))
    {
        return Err(Error::from_reason(if to.is_some() {
            "Revoke peer grants for both project names before renaming"
        } else {
            "Revoke peer grants for this project before deleting it"
        }));
    }
    Ok(())
}

async fn edit_project(data_dir: String, project: String, destination: Option<String>) -> Result<()> {
    Lease::acquire(data_dir).await?.projects(move |lease| {
        let to = destination.as_deref();
        if to != Some(project.as_str()) {
            check_grants(lease.data_dir(), &project, to)?;
        }
        let library = match lease.app() {
            Some(app) => Arc::clone(app.library()),
            None => Arc::clone(lease.open_history()?.library()),
        };
        let service = ProjectService::local(LiveSessions::new(library), FileSettingsStore::in_data_dir(lease.data_dir()));
        edit_sidebar_project(lease.data_dir(), &project, to, || match to {
            Some(to) => service.rename(&project, to).map_err(|error| operation_error("Rename project", error)),
            None => service.delete(&project).map(drop).map_err(|error| operation_error("Delete project", error)),
        })
    }).await
}

#[napi]
async fn rename_project(data_dir: String, from: String, to: String) -> Result<()> {
    validate_source(&from)?;
    let to = to.trim();
    validate_source(to)?;
    if to.chars().any(char::is_control) {
        return Err(Error::new(Status::InvalidArg, "Invalid project name"));
    }
    edit_project(data_dir, from, Some(to.to_owned())).await
}

#[napi]
async fn delete_project(data_dir: String, project: String) -> Result<()> {
    validate_source(&project)?;
    edit_project(data_dir, project, None).await
}
