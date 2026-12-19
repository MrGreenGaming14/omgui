use std::{fs, io, path::{Path, PathBuf}};

#[cfg(unix)]
pub(crate) fn permissions(mode: Option<u32>) -> Option<fs::Permissions> {
    mode.map(<fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode)
}

#[cfg(not(unix))]
pub(crate) fn permissions(_: Option<u32>) -> Option<fs::Permissions> { None }

pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return dunce::canonicalize(path);
    #[cfg(not(windows))]
    path.as_ref().canonicalize()
}

#[cfg(windows)]
pub use dunce::simplified as simplify;
