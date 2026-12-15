use omgui_contracts_harness::SessionConfig;
use std::io;
use std::path::{Path, PathBuf};

pub(super) const LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Cursor {
    device: u64,
    inode: u64,
    offset: u64,
    length: u64,
    modified: Option<std::time::SystemTime>,
    anchor: Vec<u8>,
}

#[derive(Debug)]
pub(super) struct Chunk {
    pub cursor: Cursor,
    pub append: bool,
    pub text: String,
}

pub(super) fn suffix(text: &str, limit: usize) -> &str {
    let mut start = text.len().saturating_sub(limit);
    while !text.is_char_boundary(start) { start += 1; }
    &text[start..]
}

pub(super) fn safe_component(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) struct Root {
    directory: PathBuf,
    project: String,
}

impl Root {
    #[cfg(unix)]
    pub fn discover(config: &SessionConfig) -> Option<Self> {
        let env = |key| config.env.get(key).map(std::ffi::OsString::from).or_else(|| std::env::var_os(key));
        let configured = env("CLAUDE_CODE_TMPDIR").and_then(|value| {
            let text = value.to_string_lossy();
            (!text.trim().is_empty()).then(|| PathBuf::from(text.trim()))
        });
        let base = if config.delegated_access.is_some() { config.private_dir.clone()? } else { configured.or_else(|| {
            (!cfg!(target_os = "macos")).then(|| {
                ["TMPDIR", "TMP", "TEMP"].into_iter().filter_map(env).find(|value| !value.is_empty()).map(PathBuf::from)
            }).flatten()
        }).unwrap_or_else(|| PathBuf::from("/tmp")) };
        // The CLI uses its real UID, independent of who owns the project directory.
        let uid = unsafe { libc::getuid() };
        let directory = config.cwd.join(base).join(format!("claude-{uid}"));
        let project = config.cwd.to_string_lossy().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect();
        Some(Self { directory, project })
    }

    #[cfg(not(unix))]
    pub fn discover(_config: &SessionConfig) -> Option<Self> { None }

    pub fn read(&self, session: &str, task: &str, final_read: bool, previous: Option<&Cursor>) -> io::Result<Chunk> {
        if !safe_component(session) || !safe_component(task) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let base = self.directory.parent().ok_or(io::ErrorKind::NotFound)?.canonicalize()?;
        let root = base.join(self.directory.file_name().ok_or(io::ErrorKind::NotFound)?);
        if root.canonicalize()? != root || !owned_directory(&root)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let suffix = Path::new(session).join("tasks").join(format!("{task}.output"));
        let primary = root.join(&self.project).join(&suffix);
        match read_contained(&primary, final_read, previous) {
            result @ Ok(_) => return result,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        // Claude can choose a different project slug for canonical or long paths.
        let mut found = None;
        for project in std::fs::read_dir(&root)? {
            let project = project?;
            if project.file_name() == self.project.as_str() || !project.file_type()?.is_dir() { continue }
            let path = project.path().join(&suffix);
            match path.canonicalize() {
                Ok(actual) if actual == path && std::fs::symlink_metadata(&path)?.is_file() => {
                    if found.is_some() { return Err(io::ErrorKind::InvalidData.into()) }
                    found = Some(path);
                }
                Ok(_) => {}
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {}
                Err(error) => return Err(error),
            }
        }
        read_contained(&found.ok_or(io::ErrorKind::NotFound)?, final_read, previous)
    }
}

#[cfg(unix)]
fn owned_directory(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path)?;
    Ok(metadata.is_dir() && metadata.uid() == unsafe { libc::getuid() })
}

#[cfg(not(unix))]
fn owned_directory(_path: &Path) -> io::Result<bool> { Ok(false) }

#[cfg(unix)]
fn read_contained(path: &Path, final_read: bool, previous: Option<&Cursor>) -> io::Result<Chunk> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if path.canonicalize()? != path {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() { return Err(io::ErrorKind::InvalidInput.into()) }
    let mut start = meta.len().saturating_sub(LIMIT as u64);
    let modified = meta.modified().ok();
    let mut append = false;
    let mut anchor = Vec::new();
    if !final_read && let Some(prev) = previous
        && (prev.device, prev.inode) == (meta.dev(), meta.ino())
        && meta.len() >= prev.length && prev.offset >= start
        && (prev.length != meta.len() || prev.modified == modified)
    {
        // Check the preceding bytes in case the producer truncated and regrew the file.
        file.seek(SeekFrom::Start(prev.offset - prev.anchor.len() as u64))?;
        anchor.resize(prev.anchor.len(), 0);
        file.read_exact(&mut anchor)?;
        if anchor == prev.anchor {
            append = true;
            start = prev.offset;
        } else {
            anchor.clear();
        }
    }
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (meta.len() - start) as usize];
    file.read_exact(&mut bytes)?;
    let first = if start == 0 || append { 0 } else { bytes.iter().position(|byte| byte & 0xc0 != 0x80).unwrap_or(bytes.len()) };
    let end = if final_read { bytes.len() } else { first + complete_end(&bytes[first..]) };
    const ANCHOR: usize = 32;
    anchor.extend_from_slice(&bytes[end.saturating_sub(ANCHOR)..end]);
    anchor.drain(..anchor.len().saturating_sub(ANCHOR));
    let cursor = Cursor { device: meta.dev(), inode: meta.ino(), offset: start + end as u64, length: meta.len(), modified, anchor };
    let text = String::from_utf8_lossy(&bytes[first..end]);
    Ok(Chunk { cursor, append, text: suffix(&text, LIMIT).to_owned() })
}

#[cfg(not(unix))]
fn read_contained(_path: &Path, _final_read: bool, _previous: Option<&Cursor>) -> io::Result<Chunk> { Err(io::ErrorKind::Unsupported.into()) }

#[cfg(unix)]
fn complete_end(bytes: &[u8]) -> usize {
    let tail = bytes.len().saturating_sub(4);
    match bytes[tail..].iter().rposition(|byte| byte & 0xc0 != 0x80).map(|i| tail + i) {
        Some(last) if std::str::from_utf8(&bytes[last..]).is_err_and(|error| error.error_len().is_none()) => last,
        _ => bytes.len(),
    }
}

#[cfg(all(test, unix))]
#[path = "task_output_tests.rs"]
mod tests;
