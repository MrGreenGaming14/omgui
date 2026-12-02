use omgui_contracts::harness::SessionConfig;
use std::io;
use std::path::{Path, PathBuf};

const LIMIT: usize = 256 * 1024;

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
        let base = configured.or_else(|| {
            (!cfg!(target_os = "macos")).then(|| {
                ["TMPDIR", "TMP", "TEMP"].into_iter().filter_map(env).find(|value| !value.is_empty()).map(PathBuf::from)
            }).flatten()
        }).unwrap_or_else(|| PathBuf::from("/tmp"));
        // The CLI uses its real UID, independent of who owns the project directory.
        let uid = unsafe { libc::getuid() };
        let directory = config.cwd.join(base).join(format!("claude-{uid}"));
        let project = config.cwd.to_string_lossy().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect();
        Some(Self { directory, project })
    }

    #[cfg(not(unix))]
    pub fn discover(_config: &SessionConfig) -> Option<Self> { None }

    pub fn read(&self, session: &str, task: &str, final_read: bool) -> io::Result<String> {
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
        match read_contained(&primary, final_read) {
            result @ Ok(_) => return result,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        // Claude can choose a different project slug for canonical or long paths.
        for project in std::fs::read_dir(&root)?.flatten() {
            if project.file_name() == self.project.as_str() || !project.file_type().is_ok_and(|typ| typ.is_dir()) { continue }
            match read_contained(&project.path().join(&suffix), final_read) {
                Ok(text) => return Ok(text),
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Err(error),
                Err(_) => {},
            }
        }
        Err(io::ErrorKind::NotFound.into())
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
fn read_contained(path: &Path, final_read: bool) -> io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    if path.canonicalize()? != path {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() { return Err(io::ErrorKind::InvalidInput.into()) }
    let start = meta.len().saturating_sub(LIMIT as u64);
    let length = (meta.len() - start) as usize;
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes)?;
    let first = if start == 0 { 0 } else { bytes.iter().position(|byte| byte & 0xc0 != 0x80).unwrap_or(bytes.len()) };
    let bytes = &bytes[first..];
    let end = if final_read { bytes.len() } else { complete_end(bytes) };
    Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

#[cfg(not(unix))]
fn read_contained(_path: &Path, _final_read: bool) -> io::Result<String> { Err(io::ErrorKind::Unsupported.into()) }

#[cfg(unix)]
fn complete_end(bytes: &[u8]) -> usize {
    let tail = bytes.len().saturating_sub(4);
    match bytes[tail..].iter().rposition(|byte| byte & 0xc0 != 0x80).map(|i| tail + i) {
        Some(last) if std::str::from_utf8(&bytes[last..]).is_err_and(|error| error.error_len().is_none()) => last,
        _ => bytes.len(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn shell_tail_bounds_reads_and_handles_utf8_and_rotated_files() {
        let core = tempfile::tempdir().unwrap();
        let core = core.path().canonicalize().unwrap();
        let path = core.join("task.output");
        let mut data = b"old header\n".to_vec();
        data.extend_from_slice("€".as_bytes());
        data.extend(std::iter::repeat_n(b'x', LIMIT - 2));
        std::fs::write(&path, &data).unwrap();
        let tail = read_contained(&path, false).unwrap();
        assert_eq!(tail.len(), LIMIT - 2);
        assert!(tail.chars().all(|ch| ch == 'x'));

        std::fs::write(&path, b"new run \xe2\x82").unwrap();
        assert_eq!(read_contained(&path, false).unwrap(), "new run ");
        assert_eq!(read_contained(&path, true).unwrap(), "new run �");
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"\xac\n").unwrap();
        assert_eq!(read_contained(&path, false).unwrap(), "new run €\n");
        let rotated = core.join("rotated.output");
        std::fs::write(&rotated, b"replacement").unwrap();
        std::fs::rename(&rotated, &path).unwrap();
        assert_eq!(read_contained(&path, false).unwrap(), "replacement");
    }

    #[test]
    fn shell_tail_resolves_relative_overrides_and_project_aliases() {
        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig { cwd: temp.path().to_owned(), env: [("CLAUDE_CODE_TMPDIR".into(), " logs ".into())].into(), ..Default::default() };
        let root = Root::discover(&config).unwrap();
        let tasks = root.directory.join("alternate-project").join("s-1").join("tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("job.output"), "hello\n").unwrap();
        assert_eq!(root.read("s-1", "job", false).unwrap(), "hello\n");
        assert_eq!(root.read("..", "job", false).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
}
