use std::{collections::BTreeSet, fs, io, path::{Component, Path, PathBuf}};

use omgui_jam::{folder, graph::{self, JAM_EXT}};
use serde::{Deserialize, Serialize};

use crate::{Application, delegation};

use super::runner;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    List,
    Open { name: String },
    Save { from: String, name: String, source: String },
    Run { name: String, source: String },
}

#[derive(Serialize)]
struct ResultData {
    names: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

impl Application {
    /// Inspect, copy or explicitly run a saved graph in the session's project.
    pub fn session_jam_library(&self, session: &str, request: &str) -> Result<String, String> {
        let request = serde_json::from_str(request).map_err(|e| e.to_string())?;
        if matches!(request, Request::Run { .. }) { self.start_orchestration(); }
        let result = handle(self, session, request)?;
        serde_json::to_string(&result).map_err(|e| e.to_string())
    }
}

fn handle(application: &Application, session: &str, request: Request) -> Result<ResultData, String> {
    // File reads, graph validation and copying bundle assets must not block the scheduler.
    let (root, effective) = application.try_orchestration(|app| {
        let root = delegation::ancestors(app, session).map_err(str::to_owned)?.pop().ok_or("No session.")?;
        runner::settings_for_root(app, &root).map(|effective| (root, effective))
    })??;
    let cwd = effective.cwd.as_deref().ok_or("The jam's root session has no working directory.")?;
    let dir = project_dir(cwd, &effective.jam.project_dir)?;
    let mut names = list(&dir).map_err(|error| at(&dir, error))?;
    let source = match request {
        Request::List => None,
        Request::Open { name } => Some(read(&find(&dir, &name)?)?),
        Request::Save { from, name, source } => {
            check_name(&name)?;
            let origin = find(&dir, &from)?;
            let mut roots = application.try_orchestration(|app| runner::library_graph_roots(app, &effective))??;
            roots.project = Some(dir.clone());
            folder::save_source_as(&source, &origin, &dir, &name, |entry| {
                graph::check_source_at(&source, entry, &roots).map_err(runner::load_errors)
            })?;
            names.insert(name);
            Some(source)
        }
        Request::Run { name, source } => {
            let entry = find(&dir, &name)?;
            if read(&entry)? != source { return Err(changed()); }
            application.try_orchestration(|app| {
                super::open(app, &root)?;
                let effective = runner::settings_for_root(app, &root)?;
                let effects = runner::start_library_config(app, &root, &name, &entry, &source, effective, |effective| {
                    let cwd = effective.cwd.as_deref().ok_or_else(changed)?;
                    let current = find(&project_dir(cwd, &effective.jam.project_dir)?, &name)?;
                    if current != entry || read(&current)? != source { return Err(changed()); }
                    Ok(())
                })?;
                app.launch(effects);
                Ok::<_, String>(())
            })??;
            None
        }
    };
    Ok(ResultData { names, source })
}

fn changed() -> String { "The saved jam changed on disk. Reopen it before running.".into() }

fn check_name(name: &str) -> Result<(), String> {
    if graph::valid_name(name) && !name.trim().is_empty() { return Ok(()); }
    Err("Enter a valid jam config name without a path.".into())
}

fn project_dir(cwd: &Path, relative: &Path) -> Result<PathBuf, String> {
    let mut dir = omgui_util::fs::canonicalize(cwd).map_err(|error| at(cwd, error))?;
    for part in relative.components() {
        let name = match part {
            Component::Normal(name) => name,
            Component::CurDir => continue,
            _ => return Err("The project jam directory must be project-relative.".into()),
        };
        dir.push(name);
        if metadata(&dir).map_err(|error| at(&dir, error))?.is_some_and(|meta| !meta.is_dir() || is_link(&meta)) {
            return Err(format!("{}: the project jam directory must not use symlinks or non-directories.", dir.display()));
        }
    }
    Ok(dir)
}

fn list(dir: &Path) -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(names),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        let Some(meta) = metadata(&path)? else { continue };
        if is_link(&meta) { continue; }
        let name = if meta.is_dir() { path.file_name() }
        else if meta.is_file() && path.extension().is_some_and(|ext| ext == "toml") { path.file_stem() }
        else { continue };
        let Some(name) = name.and_then(|name| name.to_str()).filter(|name| check_name(name).is_ok()) else { continue };
        if meta.is_file() || regular_file(&path.join(format!("{name}.{JAM_EXT}")))? {
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

fn find(dir: &Path, name: &str) -> Result<PathBuf, String> {
    check_name(name)?;
    let bundle = dir.join(name);
    if metadata(&bundle).map_err(|error| at(&bundle, error))?.is_some_and(|meta| meta.is_dir() && !is_link(&meta)) {
        let entry = bundle.join(format!("{name}.{JAM_EXT}"));
        if regular_file(&entry).map_err(|error| at(&entry, error))? { return Ok(entry); }
    }
    let entry = dir.join(format!("{name}.toml"));
    if regular_file(&entry).map_err(|error| at(&entry, error))? { return Ok(entry); }
    Err(format!("No project jam named {name:?}."))
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| at(path, error))
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn regular_file(path: &Path) -> io::Result<bool> {
    Ok(metadata(path)?.is_some_and(|meta| meta.is_file() && !is_link(&meta)))
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if meta.file_attributes() & 0x400 != 0 { return true; } // FILE_ATTRIBUTE_REPARSE_POINT
    }
    meta.is_symlink()
}

fn at(path: &Path, error: io::Error) -> String { format!("{}: {error}", path.display()) }

#[cfg(test)]
mod tests;
