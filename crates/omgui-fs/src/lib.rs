mod platform;

use omgui_util_api::error::{Context, Errc, Result, fail};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if meta.file_attributes() & 0x400 != 0 { return true; }
    }
    meta.is_symlink()
}

/// Resolve a relative path beneath a trusted directory. Missing components are
/// permitted for creation; callers doing staged writes must recheck at commit.
pub fn confined(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    use std::path::Component;
    let mut path = root.to_path_buf();
    if fs::symlink_metadata(root).is_ok_and(|meta| is_link(&meta)) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "symlinked root"));
    }
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::CurDir => continue,
            Component::Normal(name) => {
                #[cfg(windows)]
                if name.as_encoded_bytes().contains(&b':') {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "drive or alternate stream in path"));
                }
                path.push(name);
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a relative path without '..'")),
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if is_link(&meta) => return Err(io::Error::new(io::ErrorKind::PermissionDenied, "symlinks are not permitted")),
            Ok(meta) if parts.peek().is_some() && !meta.is_dir() => return Err(io::ErrorKind::NotADirectory.into()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(path)
}

#[test]
fn confined_rejects_traversal_absolute_paths_and_links() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(confined(root, Path::new("a/../secret")).is_err());
    assert!(confined(root, root).is_err());
    assert_eq!(confined(root, Path::new("a/b")).unwrap(), root.join("a/b"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.parent().unwrap(), root.join("escape")).unwrap();
        assert!(confined(root, Path::new("escape/secret")).is_err());
        assert!(confined(root, Path::new("escape")).is_err());
        assert!(confined(&root.join("escape"), Path::new("secret")).is_err());
    }
}

pub fn private_temp_dir(prefix: &str) -> io::Result<impl AsRef<Path> + use<>> {
    tempfile::Builder::new().prefix(prefix).tempdir()
}

pub fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    write_atomic_checked(path, bytes, mode, || Ok(()))
}

pub fn write_atomic_checked(path: &Path, bytes: &[u8], mode: Option<u32>, before_commit: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let linked = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    let target = if linked { fs::canonicalize(path)? } else { path.to_path_buf() };
    let dir = target.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let staging = dir.ancestors()
        .map(|path| if path.as_os_str().is_empty() { Path::new(".") } else { path })
        .find(|path| path.is_dir())
        .ok_or(io::ErrorKind::NotFound)?;
    let mut tmp = tempfile::NamedTempFile::new_in(staging)?;
    tmp.write_all(bytes)?;
    let perms = crate::platform::permissions(mode);
    if let Some(perms) = perms.or_else(|| fs::metadata(&target).ok().map(|meta| meta.permissions())) {
        tmp.as_file().set_permissions(perms)?;
    }
    tmp.as_file().sync_all()?;
    before_commit()?;
    if staging == dir {
        tmp.persist(&target).map_err(|e| e.error)?;
    } else {
        let mut missing: Vec<_> = dir.ancestors()
            .take_while(|path| !path.as_os_str().is_empty() && *path != staging)
            .collect();
        let mut created = Vec::new();
        let committed = (|| {
            while let Some(parent) = missing.pop() {
                match fs::create_dir(parent) {
                    Ok(()) => created.push(parent),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists && parent.is_dir() => {}
                    Err(err) => return Err(err),
                }
            }
            before_commit()?;
            tmp.persist(&target).map_err(|e| e.error)?;
            Ok(())
        })();
        if let Err(err) = committed {
            for parent in created.into_iter().rev() { let _ = fs::remove_dir(parent); }
            return Err(err);
        }
    }
    sync_dir(dir)
}

pub fn write_json_atomic<T: serde::Serialize>(path: &Path, v: &T) -> Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(v).context(path.display())?, None).context(path.display())
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let Some(b) = read_optional(path).context(path.display())? else { return Ok(None) };
    serde_json::from_slice(&b).map(Some).context(path.display())
}

pub fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    fs::read(path).map(Some).or_else(|err| if err.kind() == io::ErrorKind::NotFound { Ok(None) } else { Err(err) })
}

pub use crate::platform::*;

#[derive(Clone, Debug)]
pub struct Snapshot {
    path: PathBuf,
    original: Option<Vec<u8>>,
}

impl Snapshot {
    pub fn load(path: &Path) -> io::Result<Self> { Ok(Self { path: path.to_path_buf(), original: read_optional(path)? }) }
    pub fn path(&self) -> &Path { &self.path }
    pub fn contents(&self) -> Option<&[u8]> { self.original.as_deref() }

    pub fn text(&self) -> Result<&str> {
        std::str::from_utf8(self.original.as_deref().unwrap_or_default()).map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("{}: {e}", self.path.display())))
    }

    pub fn is_current(&self) -> io::Result<bool> { Ok(read_optional(&self.path)? == self.original) }

    pub fn ensure_current(&self) -> Result<()> {
        if self.is_current().with_context(|| self.path.display())? { Ok(()) } else { self.conflict() }
    }

    fn conflict<T>(&self) -> Result<T> { fail(Errc::Conflict, format!("{} changed on disk since it was loaded", self.path.display())) }

    pub fn save(&mut self, bytes: &[u8]) -> io::Result<bool> {
        if !self.is_current()? {
            return Ok(false);
        }
        write_atomic(&self.path, bytes, None)?;
        self.original = Some(bytes.to_vec());
        Ok(true)
    }

    pub fn save_checked(&mut self, bytes: &[u8]) -> Result<()> {
        if self.save(bytes).with_context(|| self.path.display())? { Ok(()) } else { self.conflict() }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[test]
fn rejecting_atomic_commit_preserves_the_target_and_leaves_no_staging_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    fs::write(&target, b"original").unwrap();

    let err = write_atomic_checked(&target, b"replacement", None, || {
        Err(io::ErrorKind::PermissionDenied.into())
    }).unwrap_err();

    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(fs::read(&target).unwrap(), b"original");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    let parent = dir.path().join("new");
    let new_target = parent.join("file");
    let denied = || Err(io::ErrorKind::PermissionDenied.into());
    assert!(write_atomic_checked(&new_target, b"new", None, denied).is_err());
    assert!(!parent.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    let lost_during_commit = || {
        if parent.exists() { Err(io::ErrorKind::PermissionDenied.into()) } else { Ok(()) }
    };
    assert!(write_atomic_checked(&new_target, b"new", None, lost_during_commit).is_err());
    assert!(!parent.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    write_atomic(&new_target, b"new", None).unwrap();
    assert_eq!(fs::read(new_target).unwrap(), b"new");
}
