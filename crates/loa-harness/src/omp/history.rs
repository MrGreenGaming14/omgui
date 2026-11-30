//! A project's native omp sessions: `<agent_dir>/sessions/<project>/*.jsonl` whose header `cwd` is the project folder.

use loa_util::error::{Context, Errc, Result, fail};
use serde_json::{Map, Value as Json};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};

/// Bytes read per file looking for the header, so large transcripts stay cheap.
const MAX_PREFIX_BYTES: u64 = 64 * 1024;

/// One native omp session of a project folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSession {
    pub id: String,
    pub path: PathBuf,
    pub title: String,
    /// File modification time in Unix milliseconds.
    pub modified: i64,
}

/// The sessions of `folder`, newest first (ties by path, then id), one per native session `id`.
pub fn project_history(agent_dir: &Path, folder: &Path) -> Result<Vec<ProjectSession>> {
    let mut sessions = matching_sessions(agent_dir, folder)?;
    sessions.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.path.cmp(&b.path)).then_with(|| a.id.cmp(&b.id)));
    let mut seen = HashSet::new();
    sessions.retain(|session| seen.insert(session.id.clone()));
    Ok(sessions)
}

/// The session file at `path` (anywhere, e.g. a copy) when its header is valid and its `cwd` is `folder`.
pub fn project_session(path: &Path, folder: &Path) -> Result<Option<ProjectSession>> {
    inspect_session(path, &canonicalize(folder)?)
}

/// Deletes every file of session `id` listed for `folder`, each after its same-stem sidecar directory (a symlink there
/// is left alone). A sidecar that can't be removed stops the delete before its file goes, so it can be retried; an
/// unlisted `id` is `Errc::NotFound`.
pub fn delete_project_session(agent_dir: &Path, folder: &Path, id: &str) -> Result<()> {
    let sessions: Vec<ProjectSession> = matching_sessions(agent_dir, folder)?.into_iter().filter(|session| session.id == id).collect();
    if sessions.is_empty() {
        return fail(Errc::NotFound, format!("no saved OMP session {id} for {}", folder.display()));
    }
    for session in sessions {
        let sidecar = session.path.with_extension("");
        if std::fs::symlink_metadata(&sidecar).is_ok_and(|meta| meta.is_dir()) {
            std::fs::remove_dir_all(&sidecar).with_context(|| format!("can't remove {}", sidecar.display()))?;
        }
        std::fs::remove_file(&session.path).with_context(|| format!("can't remove {}", session.path.display()))?;
    }
    Ok(())
}

fn matching_sessions(agent_dir: &Path, folder: &Path) -> Result<Vec<ProjectSession>> {
    let subdirs = match std::fs::read_dir(agent_dir.join("sessions")) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let folder = canonicalize(folder)?;
    let mut sessions = Vec::new();
    for subdir in subdirs.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())) {
        let files = std::fs::read_dir(subdir.path()).into_iter().flatten().flatten();
        for path in files.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file())).map(|entry| entry.path()) {
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            match inspect_session(&path, &folder) {
                Ok(found) => sessions.extend(found),
                Err(error) => tracing::debug!(path = %path.display(), %error, "skipping an unreadable OMP session"),
            }
        }
    }
    Ok(sessions)
}

fn inspect_session(path: &Path, folder: &Path) -> Result<Option<ProjectSession>> {
    let file = File::open(path)?;
    let Some((title_slot, header)) = read_header(&file)? else { return Ok(None) };
    let text = |map: &Map<String, Json>, key: &str| map.get(key).and_then(Json::as_str).filter(|value| !value.trim().is_empty()).map(str::to_owned);
    let (Some(id), Some(cwd)) = (text(&header, "id"), header.get("cwd").and_then(Json::as_str)) else { return Ok(None) };
    #[cfg(windows)]
    let cwd = &if (cwd.starts_with(r"\\?\") || cwd.starts_with("//?/")) && cwd.contains('/') { cwd.replace('/', r"\") } else { cwd.to_owned() };
    if !Path::new(cwd).is_absolute() {
        return Ok(None);
    }
    match canonicalize(Path::new(cwd)) {
        Ok(cwd) if cwd == folder => {}
        Ok(_) => return Ok(None),
        Err(err) if matches!(err.code, Errc::NotFound | Errc::InvalidArgument) => return Ok(None),
        Err(err) => return Err(err),
    }
    let title = title_slot.as_ref().and_then(|slot| text(slot, "title")).or_else(|| text(&header, "title"));
    let title = title.unwrap_or_else(|| path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default());
    let modified = file.metadata()?.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let modified = modified.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    Ok(Some(ProjectSession { id, path: path.to_path_buf(), title, modified }))
}

/// The optional leading `title` line and the `session` header, skipping blank and non-object lines.
fn read_header(file: &File) -> Result<Option<(Option<Map<String, Json>>, Map<String, Json>)>> {
    let mut reader = BufReader::new(file.take(MAX_PREFIX_BYTES));
    let (mut buf, mut title) = (Vec::new(), None);
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            return Ok(None);
        }
        let Ok(line) = std::str::from_utf8(&buf) else { return Ok(None) };
        let Ok(Json::Object(obj)) = serde_json::from_str::<Json>(line.trim()) else { continue };
        match obj.get("type").and_then(Json::as_str) {
            Some("title") if title.is_none() => title = Some(obj),
            Some("session") => return Ok(Some((title, obj))),
            _ => return Ok(None),
        }
    }
}

fn canonicalize(path: &Path) -> Result<PathBuf> {
    #[cfg(windows)]
    if let Some(raw) = path.to_str()
        && (raw.starts_with(r"\\?\") || raw.starts_with("//?/"))
        && raw.contains('/')
    {
        return Ok(loa_util::fs::canonicalize(raw.replace('/', r"\"))?);
    }
    Ok(loa_util::fs::canonicalize(path)?)
}
