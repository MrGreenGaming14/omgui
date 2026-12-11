use crate::model::{Notes, ProjectSettings};
use omgui_util::error::{Context, Errc, Error, Result};
use omgui_util::fs::Snapshot;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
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

    /// Include legacy notes that have no settings file (for example, from projects
    /// that existed only in session history).
    pub fn note_projects(&self) -> Result<BTreeSet<String>> {
        let mut names: BTreeSet<_> = self.names()?.into_iter().collect();
        for entry in self.entries()? {
            let entry = entry?;
            let file = entry.file_name();
            let Some(name) = file.to_str().and_then(|f| f.strip_suffix(NOTES)).and_then(decode_name) else { continue };
            if self.file(&name, NOTES).file_name() == Some(file.as_os_str()) {
                let kind = entry.file_type()?;
                if kind.is_file() || kind.is_symlink() { names.insert(name); }
            }
        }
        Ok(names)
    }

    pub fn has_project(&self, name: &str) -> Result<bool> {
        Ok(exists(&self.file(name, SETTINGS))? || exists(&self.file(name, NOTES))?)
    }

    fn matching_folders(&self, folder: &Path) -> Result<Vec<String>> {
        let mut matches = Vec::new();
        for name in self.names()? {
            if let Some(existing) = self.load(&name)?.folder
                && (existing == folder || omgui_util::fs::canonicalize(&existing).is_ok_and(|path| path == folder))
            {
                matches.push(name);
            }
        }
        Ok(matches)
    }

    /// Match a folder only when exactly one registered project owns it.
    pub fn project_for_folder(&self, folder: &Path) -> Result<Option<String>> {
        let folder = omgui_util::fs::canonicalize(folder)?;
        let mut matches = self.matching_folders(&folder)?;
        Ok(if matches.len() == 1 { matches.pop() } else { None })
    }

    pub fn register_folder(&self, folder: &Path, session_projects: &BTreeSet<String>) -> Result<String> {
        if !folder.is_absolute() {
            return Err(at(folder, Errc::InvalidArgument, "choose an absolute project folder"));
        }
        let folder = omgui_util::fs::canonicalize(folder).with_context(|| folder.display())?;
        if !fs::metadata(&folder)?.is_dir() {
            return Err(at(&folder, Errc::InvalidArgument, "the project folder must be a directory"));
        }
        let mut matches = self.matching_folders(&folder)?;
        match matches.len() {
            0 => {}
            1 => return Ok(matches.pop().unwrap()),
            _ => return Err(at(&folder, Errc::AlreadyExists, "this folder belongs to more than one project; choose a project by name")),
        }

        let base = folder.file_name().and_then(|name| name.to_str()).map(str::trim)
            .filter(|name| !name.is_empty() && self.file(name, NOTES).file_name().unwrap().len() <= 230)
            .unwrap_or("Project").to_owned();
        let settings = ProjectSettings { folder: Some(folder), ..ProjectSettings::default() };
        fs::create_dir_all(&self.dir)?;
        for n in 1.. {
            let name = if n == 1 { base.clone() } else { format!("{base} {n}") };
            if session_projects.contains(&name) || self.has_project(&name)? { continue; }
            let target = self.file(&name, SETTINGS);
            let mut pending = tempfile::NamedTempFile::new_in(&self.dir)?;
            pending.write_all(&serde_json::to_vec_pretty(&settings)?)?;
            pending.as_file().sync_all()?;
            match pending.persist_noclobber(&target) {
                Ok(_) => {
                    omgui_util::fs::sync_dir(&self.dir)?;
                    return Ok(name);
                }
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.error).with_context(|| target.display()),
            }
        }
        unreachable!()
    }

    /// Use exact directory entries, not path lookup alone: on a case-insensitive
    /// filesystem a differently cased session-only project can coexist logically.
    pub(crate) fn project_files(&self, project: &str) -> Result<[Option<PathBuf>; 2]> {
        let paths = [self.file(project, SETTINGS), self.file(project, NOTES)];
        let mut files = [None, None];
        for entry in self.entries()? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(i) = paths.iter().position(|p| p.file_name() == Some(name.as_os_str())) {
                let kind = entry.file_type()?;
                let path = entry.path();
                if !kind.is_file() && !kind.is_symlink() {
                    return Err(at(&path, Errc::InvalidArgument, "not a project file"));
                }
                files[i] = Some(path);
            }
        }
        Ok(files)
    }

    pub(crate) fn plan_rename(&self, from: &str, to: &str, has_sessions: bool) -> Result<SettingsRename> {
        let [settings, notes] = self.project_files(from)?;
        if !has_sessions && settings.is_none() && notes.is_none() {
            return Err(Error::new(Errc::NotFound, format!("project {from} not found")));
        }
        if from == to {
            return Ok(SettingsRename([None, None]));
        }
        let targets = [self.file(to, SETTINGS), self.file(to, NOTES)];
        for path in &targets {
            if path.file_name().unwrap().len() > 255 {
                return Err(Error::new(Errc::InvalidArgument, "Invalid project name: it is too long"));
            }
            if exists(path)? {
                return Err(at(path, Errc::AlreadyExists, format_args!("a project named {to} already exists")));
            }
        }
        let [settings_target, notes_target] = targets;
        Ok(SettingsRename([settings.map(|from| (from, settings_target)), notes.map(|from| (from, notes_target))]))
    }

    pub(crate) fn remove(&self, [settings, notes]: [Option<PathBuf>; 2]) -> Result<()> {
        for path in [notes, settings].into_iter().flatten() {
            remove_file(&path)?;
        }
        Ok(())
    }

    pub(crate) fn load_notes(&self, project: &str) -> Result<Notes> {
        let file = self.note_snapshot(project)?;
        let text = file.text()?.to_owned();
        Ok(Notes { text, file })
    }

    fn note_snapshot(&self, project: &str) -> Result<Snapshot> {
        let path = self.file(project, NOTES);
        Snapshot::load(&path).with_context(|| path.display())
    }

    pub fn load_note_snapshot(&self, project: &str) -> Result<(bool, Snapshot)> {
        Ok((self.load(project)?.notes_in_context, self.note_snapshot(project)?))
    }

    pub fn save_note_checked(&self, project: &str, (was_shared, seen): (bool, Snapshot), text: &str, shared: bool) -> Result<Snapshot> {
        if was_shared == shared && seen.text()? != text {
            return self.save_notes(project, seen, text);
        }

        let path = self.file(project, NOTES);
        if seen.path() != path {
            return Err(at(seen.path(), Errc::InvalidArgument, format_args!("not the notes file of {project}")));
        }
        seen.ensure_current()?;
        if was_shared == shared { return Ok(seen); }
        let path = self.file(project, SETTINGS);
        let mut settings_file = Snapshot::load(&path).with_context(|| path.display())?;
        let mut json: Value = settings_file.contents().map(serde_json::from_slice)
            .transpose().with_context(|| path.display())?.unwrap_or_else(|| Value::Object(Default::default()));
        let settings = ProjectSettings::deserialize(&json).with_context(|| path.display())?;
        settings.jam.validate().with_context(|| path.display())?;
        if settings.notes_in_context != was_shared {
            return Err(at(&path, Errc::Conflict, "note sharing changed since it was loaded"));
        }
        let fields = json.as_object_mut().ok_or_else(|| at(&path, Errc::Parse, "expected project settings object"))?;
        if shared { fields.insert("ideas_in_context".to_owned(), Value::Bool(true)); }
        else { fields.remove("ideas_in_context"); }
        let bytes = serde_json::to_vec_pretty(&json).with_context(|| path.display())?;
        // Never publish an old note during opt-in or new private text during opt-out.
        if !shared { settings_file.save_checked(&bytes)?; }
        let file = if seen.text()? == text { seen } else { self.save_notes(project, seen, text)? };
        if shared {
            file.ensure_current()?;
            settings_file.save_checked(&bytes)?;
        }
        Ok(file)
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
mod tests;
