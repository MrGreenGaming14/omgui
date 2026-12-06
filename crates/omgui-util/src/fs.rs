use crate::error::{Context, Errc, Error, Result, fail};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

pub fn private_temp_dir(prefix: &str) -> io::Result<impl AsRef<Path> + use<>> {
    tempfile::Builder::new().prefix(prefix).tempdir()
}

pub fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    let linked = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    let target = if linked { fs::canonicalize(path)? } else { path.to_path_buf() };
    let dir = target.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    #[cfg(unix)]
    let perms = mode.map(<fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode);
    #[cfg(not(unix))]
    let perms = mode.and(None::<fs::Permissions>);
    if let Some(perms) = perms.or_else(|| fs::metadata(&target).ok().map(|meta| meta.permissions())) {
        tmp.as_file().set_permissions(perms)?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(&target).map_err(|e| e.error)?;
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
        std::str::from_utf8(self.original.as_deref().unwrap_or_default()).map_err(|e| Error::new(Errc::Parse, format!("{}: {e}", self.path.display())))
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

/// Renames `base/old` to `base/new` when only the old one exists; `Ok(true)` if it moved.
pub fn migrate_data_dir(base: &Path, old: &str, new: &str) -> std::io::Result<bool> {
    let (from, to) = (base.join(old), base.join(new));
    if to.exists() || !from.exists() {
        return Ok(false);
    }
    std::fs::rename(from, to).map(|()| true)
}

fn env_dir(key: &str) -> Option<PathBuf> { std::env::var_os(key).map(PathBuf::from).filter(|path| path.is_absolute()) }

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn migrates_data_dir_once() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        assert!(!migrate_data_dir(base, "old", "new").unwrap());
        std::fs::create_dir(base.join("old")).unwrap();
        std::fs::write(base.join("old/f"), b"x").unwrap();
        assert!(migrate_data_dir(base, "old", "new").unwrap());
        assert!(base.join("new/f").exists() && !base.join("old").exists());
        std::fs::create_dir(base.join("old")).unwrap();
        assert!(!migrate_data_dir(base, "old", "new").unwrap());
        assert!(base.join("old").exists());
    }

    #[test]
    fn writes_snapshots_and_confinement() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real"), dir.path().join("link"));
        write_atomic(&real, b"a", Some(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut snap = Snapshot::load(&link).unwrap();
        assert!(snap.save(b"b").unwrap());
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        fs::write(&real, b"other").unwrap();
        assert!(!snap.save(b"c").unwrap());
        assert_eq!((read_optional(&real).unwrap(), read_optional(&dir.path().join("none")).unwrap()), (Some(b"other".to_vec()), None));
        std::os::unix::fs::symlink("/", dir.path().join("out")).unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        for (rel, ok) in [("a/b", Some("a/b")), ("./real", Some("real")), ("../x", None), ("/etc", None), ("out/etc", None), ("link", Some("real"))] {
            assert_eq!(confine(dir.path(), Path::new(rel)).ok(), ok.map(|p| root.join(p)), "{rel}");
        }
    }
}
