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
    if name.trim().is_empty() || !valid_name(name) {
        return Err("Enter a valid jam config name without a path.".into());
    }
    let entry = format!("{name}.{JAM_EXT}");
    let standalone = format!("{name}.toml");
    let Some(source) = graph.folder() else {
        let dest = into.join(name);
        fs::create_dir_all(into).map_err(|e| at(into, e))?;
        if fs::symlink_metadata(dest.join(entry)).is_ok() {
            return Err(format!("{}: a jam folder with this name exists", dest.display()));
        }
        let standalone = into.join(standalone);
        let mut file = fs::File::create_new(&standalone).map_err(|e| at(&standalone, e))?;
        return file.write_all(graph::to_toml(graph).as_bytes()).map_err(|e| at(&standalone, e));
    };

    let source = omgui_util::fs::canonicalize(source).map_err(|e| at(source, e))?;
    // Resolve the existing parent before creating anything, so a destination alias cannot lead
    // back to the source (or redirect cleanup if the alias is later changed).
    let path = std::path::absolute(into).map_err(|e| at(into, e))?;
    let mut parent = path.as_path();
    let into = loop {
        match omgui_util::fs::canonicalize(parent) {
            Ok(real) if real.starts_with(&source) => return Err(format!(
                "{}: cannot save a jam folder inside its source folder", into.display())),
            Ok(real) => break real.join(path.strip_prefix(parent).expect("destination ancestor")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => parent = parent.parent().ok_or_else(|| at(parent, e))?,
            Err(e) => return Err(at(parent, e)),
        }
    };
    let standalone = into.join(standalone);
    let dest = into.join(name);
    let entry = dest.join(entry);
    fs::create_dir_all(&into).map_err(|e| at(&into, e))?;
    match fs::symlink_metadata(&standalone) {
        Ok(_) => return Err(format!("{}: a jam config with this name exists", standalone.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(at(&standalone, e)),
    }
    fs::create_dir(&dest).map_err(|e| at(&dest, e))?;
    let result = (|| {
        // Reserve the entry name without making a loadable config. This catches collisions using
        // the destination filesystem's own name rules, including case-insensitive aliases.
        fs::create_dir(&entry).map_err(|e| at(&entry, e))?;
        copy_assets(&source, &dest, graph.path.file_name())?;
        let mut file = tempfile::NamedTempFile::new_in(&dest).map_err(|e| at(&dest, e))?;
        file.write_all(graph::to_toml(graph).as_bytes()).map_err(|e| at(&entry, e))?;
        fs::remove_dir(&entry).map_err(|e| at(&entry, e))?;
        file.persist_noclobber(&entry).map_err(|e| at(&entry, e.error))?;
        Ok(())
    })();
    match result {
        Err(error) => match fs::remove_dir_all(&dest) {
            Ok(()) => Err(error),
            Err(e) => Err(format!("{error}; could not remove {}: {e}", dest.display())),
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
#[test]
fn zip_import_preserves_existing_staging_named_jam_and_cleans_up() {
    const JAM: &str = "[[node]]\nid = 'a'\nrun = ['check.sh']\noutcomes = ['ok']\n";
    let dir = tempfile::tempdir().unwrap();
    let jams = dir.path().join("jams");
    let sentinel = jams.join(".ci.importing/.ci.importing.jam");
    std::fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    std::fs::write(&sentinel, JAM).unwrap();
    std::fs::write(sentinel.with_file_name("check.sh"), "exit 0\n").unwrap();

    let archive = dir.path().join("ci.zip");
    let write_zip = |fail_extraction| {
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("ci/ci.jam", options).unwrap();
        writer.write_all(JAM.as_bytes()).unwrap();
        writer.start_file("ci/check.sh", options).unwrap();
        writer.write_all(b"exit 0\n").unwrap();
        if fail_extraction {
            writer.start_file("ci/check.sh/nested", options).unwrap();
        }
        writer.finish().unwrap();
    };

    write_zip(true);
    let error = import_zip(&archive, &jams).unwrap_err();
    assert!(error.contains("nested"), "{error}");
    assert!(!jams.join("ci").exists());
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), JAM);
    assert_eq!(std::fs::read_dir(&jams).unwrap().count(), 1);

    write_zip(false);
    assert_eq!(import_zip(&archive, &jams).unwrap(), "ci");
    assert_eq!(std::fs::read_to_string(jams.join("ci/ci.jam")).unwrap(), JAM);
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), JAM);
    assert_eq!(std::fs::read_dir(&jams).unwrap().count(), 2);
}
