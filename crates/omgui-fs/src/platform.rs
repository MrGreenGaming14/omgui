use std::{fs, io, path::Path};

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
