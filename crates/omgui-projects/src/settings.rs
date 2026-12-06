use crate::model::{Notes, ProjectSettings};
use omgui_util::error::{Context, Errc, Error, Result};
use omgui_util::fs::Snapshot;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct FileSettingsStore {
    dir: PathBuf,
}

const SETTINGS: &str = ".json";
const NOTES: &str = ".ideas.md";

fn at(path: &Path, code: Errc, e: impl std::fmt::Display) -> Error {
    Error::new(code, format!("{}: {e}", path.display()))
}

fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e).with_context(|| path.display()),
        _ => Ok(()),
    }
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| path.display()),
    }
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    let mut source = tempfile::TempPath::try_from_path(from).with_context(|| from.display())?;
    source.disable_cleanup(true);
    source.persist_noclobber(to).map_err(|e| e.error).with_context(|| format!("{} → {}", from.display(), to.display()))?;
    if exists(from)? {
        return Err(at(from, Errc::Io, format_args!("old path still exists after moving to {}", to.display())));
    }
    Ok(())
}

pub(crate) struct SettingsRename([Option<(PathBuf, PathBuf)>; 2]);

impl SettingsRename {
    pub(crate) fn apply(self) -> Result<()> {
        let [settings, notes] = self.0;
        if let Some((from, to)) = &settings {
            move_file(from, to)?;
        }
        if let Some((from, to)) = notes
            && let Err(mut error) = move_file(&from, &to)
        {
            if let Some((from, to)) = settings
                && let Err(rollback) = move_file(&to, &from)
            {
                error.msg.push_str(&format!("; can't restore settings: {rollback}"));
            }
            return Err(error);
        }
        Ok(())
    }
}

impl FileSettingsStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn in_data_dir(data: &Path) -> Self { Self::new(data.join("projects")) }

    fn file(&self, project: &str, suffix: &str) -> PathBuf {
        let keep = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
        let name: String = project.bytes().map(|b| if keep(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
        self.dir.join(name + suffix)
    }

    pub fn load(&self, project: &str) -> Result<ProjectSettings> {
        let path = self.file(project, SETTINGS);
        let settings: ProjectSettings = omgui_util::fs::read_json(&path)?.unwrap_or_default();
        settings.jam.validate().with_context(|| path.display())?;
        Ok(settings)
    }

    pub(crate) fn save(&self, project: &str, settings: &ProjectSettings) -> Result<()> {
        settings.jam.validate()?;
        omgui_util::fs::write_json_atomic(&self.file(project, SETTINGS), settings)
    }

    fn entries(&self) -> Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
        match fs::read_dir(&self.dir) {
            Ok(entries) => Ok(Some(entries)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| self.dir.display()),
        }
        .map(|entries| entries.into_iter().flatten())
    }

    pub(crate) fn names(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in self.entries()? {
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

    pub(crate) fn plan_rename(&self, from: &str, to: &str, has_sessions: bool) -> Result<SettingsRename> {
        let source = [self.file(from, SETTINGS), self.file(from, NOTES)];
        let mut kinds = [None; 2];
        for entry in self.entries()? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(i) = source.iter().position(|p| p.file_name() == Some(name.as_os_str())) {
                kinds[i] = Some(entry.file_type()?);
            }
        }
        if !has_sessions && !kinds[0].is_some_and(|kind| kind.is_file()) {
            return Err(Error::new(Errc::NotFound, format!("project {from} not found")));
        }
        if from == to {
            return Ok(SettingsRename([None, None]));
        }
        let target = [self.file(to, SETTINGS), self.file(to, NOTES)];
        for path in &target {
            if exists(path)? {
                return Err(at(path, Errc::AlreadyExists, format_args!("a project named {to} already exists")));
            }
        }
        let mut files = [None, None];
        for (i, ((from, to), kind)) in source.into_iter().zip(target).zip(kinds).enumerate() {
            if let Some(kind) = kind {
                if !kind.is_file() && !kind.is_symlink() {
                    return Err(at(&from, Errc::InvalidArgument, "not a project file"));
                }
                files[i] = Some((from, to));
            }
        }
        Ok(SettingsRename(files))
    }

    pub(crate) fn remove(&self, project: &str) -> Result<()> {
        remove_file(&self.file(project, NOTES))?;
        remove_file(&self.file(project, SETTINGS))
    }

    pub(crate) fn load_notes(&self, project: &str) -> Result<Notes> {
        let path = self.file(project, NOTES);
        let file = Snapshot::load(&path).with_context(|| path.display())?;
        let text = file.text()?.to_owned();
        Ok(Notes { text, file })
    }

    pub(crate) fn save_notes(&self, project: &str, mut seen: Snapshot, text: &str) -> Result<Snapshot> {
        let path = self.file(project, NOTES);
        if seen.path() != path {
            return Err(at(seen.path(), Errc::InvalidArgument, format_args!("not the notes file of {project}")));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_jam_overrides_are_not_saved_or_loaded() {
        let temp = tempfile::tempdir().unwrap();
        let store = FileSettingsStore::new(temp.path());
        let path = store.file("app", SETTINGS);
        let mut settings = ProjectSettings::default();
        settings.jam.max_depth = Some(0);
        assert_eq!(store.save("app", &settings).unwrap_err().code, Errc::InvalidArgument);
        assert!(!path.exists());

        fs::write(&path, br#"{"jam":{"project_dir":"../other"}}"#).unwrap();
        let error = store.load("app").unwrap_err();
        assert_eq!(error.code, Errc::InvalidArgument);
        assert!(error.msg.contains("jam.project_dir") && error.msg.contains("app.json"), "{}", error.msg);
    }
}
