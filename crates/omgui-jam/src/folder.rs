//! Jam folders: `<name>/<name>.jam` next to the scripts, agents and child graphs it uses, shared as a zip.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use crate::graph::{self, Graph, JAM_EXT, valid_name};

const MAX_ENTRIES: usize = 4096;
const MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Save a run's graph as a new config, copying its assets if it belongs to a jam folder.
pub fn save_as(graph: &Graph, into: &Path, name: &str) -> Result<(), String> {
    save_source_as(&graph::to_toml(graph), &graph.path, into, name, |_| Ok(()))
}

/// Save edited TOML verbatim, copying the originating bundle's assets when applicable.
/// The caller can check the new entry against its copied assets before it becomes loadable.
pub fn save_source_as(
    text: &str, origin: &Path, into: &Path, name: &str, validate: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if name.trim().is_empty() || !valid_name(name) {
        return Err("Enter a valid jam config name without a path.".into());
    }
    let source = origin.parent().filter(|_| origin.extension().is_some_and(|ext| ext == JAM_EXT))
        .map(|dir| omgui_util::fs::canonicalize(dir).map_err(|e| at(dir, e))).transpose()?;
    let into = if let Some(source) = &source {
        // Resolve the existing parent before creating anything, so an alias cannot copy a
        // bundle into itself or redirect cleanup if the alias is later changed.
        let path = std::path::absolute(into).map_err(|e| at(into, e))?;
        let mut parent = path.as_path();
        loop {
            match omgui_util::fs::canonicalize(parent) {
                Ok(real) if real.starts_with(source) => return Err(format!(
                    "{}: cannot save a jam folder inside its source folder", into.display())),
                Ok(real) => break real.join(path.strip_prefix(parent).expect("destination ancestor")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => parent = parent.parent().ok_or_else(|| at(parent, e))?,
                Err(e) => return Err(at(parent, e)),
            }
        }
    } else { into.to_owned() };
    let entry = format!("{name}.{JAM_EXT}");
    let standalone = format!("{name}.toml");
    let standalone = into.join(standalone);
    let dest = into.join(name);
    fs::create_dir_all(&into).map_err(|e| at(&into, e))?;
    fs::create_dir(&dest).map_err(|e| at(&dest, e))?;
    // Both formats reserve the same name before checking or publishing a standalone entry.
    let mut cleanup = true;
    let result = (|| {
        match fs::symlink_metadata(&standalone) {
            Ok(_) => return Err(format!("{}: a jam config with this name exists", standalone.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(at(&standalone, e)),
        }
        let entry = if let Some(source) = &source {
            let entry = dest.join(entry);
            // Reserve the entry under the filesystem's name rules without making it loadable,
            // including when the bundle contains an asset with the same name but different case.
            fs::create_dir(&entry).map_err(|e| at(&entry, e))?;
            copy_assets(source, &dest, origin.file_name())?;
            entry
        } else { standalone };
        validate(&entry)?;
        let parent = if source.is_some() { &dest } else { &into };
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| at(parent, e))?;
        file.write_all(text.as_bytes()).map_err(|e| at(&entry, e))?;
        if source.is_some() {
            if let Err(error) = fs::remove_dir(&entry) {
                // A competing writer may have replaced or populated the reservation.
                cleanup = false;
                return Err(at(&entry, error));
            }
        }
        if let Err(error) = file.persist_noclobber(&entry) {
            if source.is_some() && error.error.kind() == io::ErrorKind::AlreadyExists { cleanup = false; }
            return Err(at(&entry, error.error));
        }
        Ok(())
    })();
    match result {
        Ok(()) if source.is_none() => fs::remove_dir(&dest).map_err(|e| at(&dest, e)),
        Err(error) if cleanup => {
            let removed = if source.is_some() { fs::remove_dir_all(&dest) } else { fs::remove_dir(&dest) };
            match removed {
                Ok(()) => Err(error),
                Err(e) => Err(format!("{error}; could not remove {}: {e}", dest.display())),
            }
        },
        ok => ok,
    }
}

fn at(path: &Path, error: io::Error) -> String { format!("{}: {error}", path.display()) }

fn copy_assets(source: &Path, dest: &Path, skip: Option<&OsStr>) -> Result<(), String> {
    for child in fs::read_dir(source).map_err(|e| at(source, e))? {
        let child = child.map_err(|e| at(source, e))?;
        let name = child.file_name();
        if skip == Some(name.as_os_str()) { continue; }
        let src = child.path();
        let target = dest.join(name);
        let kind = child.file_type().map_err(|e| at(&src, e))?;
        if kind.is_dir() {
            fs::create_dir(&target).map_err(|e| at(&target, e))?;
            copy_assets(&src, &target, None)?;
        } else if kind.is_file() {
            let mut input = fs::File::open(&src).map_err(|e| at(&src, e))?;
            let mut output = fs::File::create_new(&target).map_err(|e| at(&target, e))?;
            io::copy(&mut input, &mut output).map_err(|e| at(&target, e))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = input.metadata().map_err(|e| at(&src, e))?.permissions().mode();
                output.set_permissions(fs::Permissions::from_mode(mode & 0o777)).map_err(|e| at(&target, e))?;
            }
        } else {
            return Err(format!("{}: jam folder assets must be regular files or directories", src.display()));
        }
    }
    Ok(())
}

/// Unpack a zipped jam into `into/<name>/` and return its name.
///
/// The archive holds either one top-level `<name>/` folder containing `<name>/<name>.jam`, or the folder's
/// contents with `<zip file stem>.jam` at the top. An existing jam of that name, unsafe paths, symlinks and
/// archives over the size limits are refused; nothing is left behind on failure.
pub fn import_zip(zip: &Path, into: &Path) -> Result<String, String> {
    let at = |error: &dyn std::fmt::Display| format!("{}: {error}", zip.display());
    let file = std::fs::File::open(zip).map_err(|e| at(&e))?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| at(&e))?;
    if archive.len() > MAX_ENTRIES { return Err(at(&format!("more than {MAX_ENTRIES} entries"))); }
    let mut paths = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|e| at(&e))?;
        let name = entry.name().map_err(|e| at(&e))?.into_owned();
        if entry.is_symlink() { return Err(at(&format!("{name} is a symlink"))); }
        paths.push(entry.enclosed_name().ok_or_else(|| at(&format!("{name} is not a safe path")))?);
    }
    let stem = zip.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    let (name, prefix) = layout(&paths, stem).ok_or_else(|| at(&format!(
        "expected <name>/<name>.{JAM_EXT}, or {stem}.{JAM_EXT} at the top of the archive")))?;
    let dest = into.join(&name);
    if dest.exists() || into.join(format!("{name}.toml")).exists() {
        return Err(format!("A jam named {name:?} already exists in {}.", into.display()));
    }
    std::fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    let staging = tempfile::tempdir_in(into).map_err(|e| format!("{}: {e}", into.display()))?;
    let payload = staging.path().join("payload");
    std::fs::create_dir(&payload).map_err(|e| format!("{}: {e}", payload.display()))?;
    let mut total = 0u64;
    for (index, path) in paths.iter().enumerate() {
        let Ok(relative) = path.strip_prefix(&prefix) else { continue };
        if relative.as_os_str().is_empty() { continue; }
        let target = payload.join(relative);
        let mut entry = archive.by_index(index).map_err(|e| at(&e))?;
        let fail = |error: std::io::Error| format!("{}: {error}", target.display());
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(fail)?;
            continue;
        }
        if let Some(parent) = target.parent() { std::fs::create_dir_all(parent).map_err(fail)?; }
        let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(fail)?;
        let copied = std::io::copy(&mut (&mut entry).take(MAX_BYTES - total + 1), &mut out).map_err(fail)?;
        total += copied;
        if total > MAX_BYTES { return Err(at(&format!("unpacks to more than {} MiB", MAX_BYTES / (1024 * 1024)))); }
        out.flush().map_err(fail)?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode().filter(|mode| mode & 0o111 != 0) {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o755)).map_err(fail)?;
        }
    }
    std::fs::rename(&payload, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(name)
}

/// `(name, prefix)`: the jam's name and the archive folder holding it.
fn layout(paths: &[PathBuf], stem: &str) -> Option<(String, PathBuf)> {
    let mut tops = paths.iter().filter_map(|path| path.components().next());
    let first = tops.next()?.as_os_str();
    if tops.all(|top| top.as_os_str() == first) && let Some(name) = first.to_str().filter(|name| valid_name(name)) {
        let main = Path::new(name).join(format!("{name}.{JAM_EXT}"));
        if paths.contains(&main) { return Some((name.to_owned(), PathBuf::from(name))); }
    }
    (valid_name(stem) && paths.contains(&PathBuf::from(format!("{stem}.{JAM_EXT}")))).then(|| (stem.to_owned(), PathBuf::new()))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
include!("folder/import_zip_tests.rs");
