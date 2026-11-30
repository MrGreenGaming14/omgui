//! Project settings and each project's ideas notes.

use loa_settings::projects::{Ideas, ProjectSettings};
use loa_util::error::{Context, Errc, Error, Result};
use loa_util::fs::Snapshot;
use std::io;
use std::path::{Path, PathBuf};

/// One JSON file per project in `dir`, written atomically, named by the project percent encoded. The project's
/// ideas notes are the Markdown file of the same name ending in `.ideas.md`, which the user may also edit outside.
#[derive(Clone, Debug)]
pub struct FileSettingsStore {
    dir: PathBuf,
}

const SETTINGS: &str = ".json";
const IDEAS: &str = ".ideas.md";

fn at(path: &Path, code: Errc, e: impl std::fmt::Display) -> Error {
    Error::new(code, format!("{}: {e}", path.display()))
}

/// Deletes `path`; a missing file is fine.
fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e).with_context(|| path.display()),
        _ => Ok(()),
    }
}

impl FileSettingsStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The project's file in `dir`: its name percent encoded (`.` too, so no name ends like another's file), then `suffix`.
    fn file(&self, project: &str, suffix: &str) -> PathBuf {
        let keep = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
        let name: String = project.bytes().map(|b| if keep(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
        self.dir.join(name + suffix)
    }

    /// Defaults for a project without settings.
    pub(crate) fn load(&self, project: &str) -> Result<ProjectSettings> {
        let path = self.file(project, SETTINGS);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| path.display()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ProjectSettings::default()),
            Err(e) => Err(e).with_context(|| path.display()),
        }
    }

    pub(crate) fn save(&self, project: &str, settings: &ProjectSettings) -> Result<()> {
        let path = self.file(project, SETTINGS);
        loa_util::fs::write_atomic(&path, &serde_json::to_vec_pretty(settings)?, None).with_context(|| path.display())
    }

    /// The projects that have settings, sorted by name.
    pub(crate) fn names(&self) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| self.dir.display()),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry?;
            let file = entry.file_name();
            let Some(name) = file.to_str().and_then(|f| f.strip_suffix(SETTINGS)).and_then(decode_name) else { continue };
            // Only the file `file` writes for a name counts, so strays are skipped.
            if self.file(&name, SETTINGS).file_name() == Some(file.as_os_str()) && entry.file_type()?.is_file() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    /// Forgets the settings and ideas notes. The notes go first: should that fail (open elsewhere on Windows), the
    /// project is left whole.
    pub(crate) fn remove(&self, project: &str) -> Result<()> {
        remove_file(&self.file(project, IDEAS))?;
        remove_file(&self.file(project, SETTINGS))
    }

    /// The ideas notes as the user wrote them, empty when there are none, with the file as seen.
    pub(crate) fn load_ideas(&self, project: &str) -> Result<Ideas> {
        let path = self.file(project, IDEAS);
        let file = Snapshot::load(&path).with_context(|| path.display())?;
        let text = std::str::from_utf8(file.contents().unwrap_or_default()).map_err(|e| at(&path, Errc::Parse, e))?.to_owned();
        Ok(Ideas { text, file })
    }

    /// Replaces the ideas notes with `text`, byte for byte, unless the file changed since `seen` was loaded: then
    /// [`Errc::Conflict`] and nothing is written. Returns the file as written.
    pub(crate) fn save_ideas(&self, project: &str, mut seen: Snapshot, text: &str) -> Result<Snapshot> {
        let path = self.file(project, IDEAS);
        if seen.path() != path {
            return Err(at(seen.path(), Errc::InvalidArgument, format_args!("not the ideas notes file of {project}")));
        }
        match seen.save(text.as_bytes()) {
            Ok(true) => Ok(seen),
            Ok(false) => Err(at(&path, Errc::Conflict, "changed outside Loa since it was loaded")),
            Err(e) => Err(e).with_context(|| path.display()),
        }
    }
}

/// Undoes the percent encoding of [`FileSettingsStore::file`]; `None` for a malformed escape or bytes that aren't UTF-8.
fn decode_name(stem: &str) -> Option<String> {
    let mut out = Vec::with_capacity(stem.len());
    let mut bytes = stem.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}
