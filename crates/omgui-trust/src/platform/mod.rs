use std::io;
use std::path::Path;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(crate) fn store_private(path: &Path, secret: &[u8]) -> io::Result<()> {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new().prefix(".node-key-").make_in(dir, windows::create)?;
    io::Write::write_all(file.as_file_mut(), secret)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn store_private(path: &Path, secret: &[u8]) -> io::Result<()> { omgui_util::fs::write_atomic(path, secret, Some(0o600)) }
