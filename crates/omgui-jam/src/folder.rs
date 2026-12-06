//! Jam folders: `<name>/<name>.jam` next to the scripts, agents and child graphs it uses, shared as a zip.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use crate::graph::{JAM_EXT, valid_name};

const MAX_ENTRIES: usize = 4096;
const MAX_BYTES: u64 = 256 * 1024 * 1024;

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
