use crate::error::{Context, fail};
use omgui_util_api::error::{Errc, Result};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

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
    #[cfg(unix)]
    let perms = mode.map(<fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode);
    #[cfg(not(unix))]
    let perms = mode.and(None::<fs::Permissions>);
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

pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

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
        std::str::from_utf8(self.original.as_deref().unwrap_or_default()).map_err(|e| crate::error::err(Errc::Parse, format!("{}: {e}", self.path.display())))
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

pub fn confine(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let escape = || io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is outside {}", rel.display(), root.display()));
    let root = canonicalize(root)?;
    if rel.components().any(|part| !matches!(part, Component::Normal(_) | Component::CurDir)) {
        return Err(escape());
    }
    let joined = root.join(rel.components().filter(|part| *part != Component::CurDir).collect::<PathBuf>());
    let (mut existing, mut missing) = (joined.as_path(), Vec::new());
    let real = loop {
        match canonicalize(existing) {
            Ok(real) => break real,
            Err(err) if err.kind() == io::ErrorKind::NotFound && fs::symlink_metadata(existing).is_err() => {
                missing.extend(existing.file_name());
                existing = existing.parent().ok_or_else(escape)?;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(escape()),
            Err(err) => return Err(err),
        }
    };
    if !real.starts_with(&root) {
        return Err(escape());
    }
    Ok(missing.into_iter().rev().fold(real, |path, name| path.join(name)))
}

pub fn home() -> Option<PathBuf> { std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(std::env::home_dir) }

pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return dunce::canonicalize(path);
    #[cfg(not(windows))]
    path.as_ref().canonicalize()
}

#[cfg(windows)]
pub use dunce::simplified as simplify;

pub fn data_dir(app: &str) -> Option<PathBuf> {
    let local = || home().map(|home| home.join(".local").join("share"));
    Some(env_dir("XDG_DATA_HOME").or_else(local).or_else(|| env_dir("APPDATA"))?.join(app))
}

pub fn migrate_data_dir(base: &Path, old: &str, new: &str) -> std::io::Result<bool> {
    let (from, to) = (base.join(old), base.join(new));
    if to.exists() || !from.exists() {
        return Ok(false);
    }
    std::fs::rename(from, to).map(|()| true)
}

fn env_dir(key: &str) -> Option<PathBuf> { std::env::var_os(key).map(PathBuf::from).filter(|path| path.is_absolute()) }

#[cfg(all(test, unix))]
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
