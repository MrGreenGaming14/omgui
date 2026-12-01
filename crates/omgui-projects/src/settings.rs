use crate::model::{Ideas, ProjectSettings};
use omgui_util::error::{Context, Errc, Error, Result};
use omgui_util::fs::Snapshot;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct FileSettingsStore {
    dir: PathBuf,
}

const SETTINGS: &str = ".json";
const IDEAS: &str = ".ideas.md";

fn at(path: &Path, code: Errc, e: impl std::fmt::Display) -> Error {
    Error::new(code, format!("{}: {e}", path.display()))
}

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

    fn file(&self, project: &str, suffix: &str) -> PathBuf {
        let keep = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
        let name: String = project.bytes().map(|b| if keep(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
        self.dir.join(name + suffix)
    }

    pub(crate) fn load(&self, project: &str) -> Result<ProjectSettings> {
        Ok(omgui_util::fs::read_json(&self.file(project, SETTINGS))?.unwrap_or_default())
    }

    pub(crate) fn save(&self, project: &str, settings: &ProjectSettings) -> Result<()> {
        omgui_util::fs::write_json_atomic(&self.file(project, SETTINGS), settings)
    }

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
            if self.file(&name, SETTINGS).file_name() == Some(file.as_os_str()) && entry.file_type()?.is_file() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    pub(crate) fn remove(&self, project: &str) -> Result<()> {
        remove_file(&self.file(project, IDEAS))?;
        remove_file(&self.file(project, SETTINGS))
    }

    pub(crate) fn load_ideas(&self, project: &str) -> Result<Ideas> {
        let path = self.file(project, IDEAS);
        let file = Snapshot::load(&path).with_context(|| path.display())?;
        let text = file.text()?.to_owned();
        Ok(Ideas { text, file })
    }

    pub(crate) fn save_ideas(&self, project: &str, mut seen: Snapshot, text: &str) -> Result<Snapshot> {
        let path = self.file(project, IDEAS);
        if seen.path() != path {
            return Err(at(seen.path(), Errc::InvalidArgument, format_args!("not the ideas notes file of {project}")));
        }
        seen.save_checked(text.as_bytes())?;
        Ok(seen)
    }
}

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
