pub(crate) mod workload;
use crate::sent_images::MAX_BYTES;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

pub(crate) fn create_private_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn private_batch(session: &Path, prefix: &str, length: usize) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix).rand_bytes(length);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(session)
}

pub(crate) fn image_metadata(file: &File) -> io::Result<fs::Metadata> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 { return Err(io::ErrorKind::PermissionDenied.into()); }
    }
    Ok(meta)
}

#[cfg(unix)]
pub(crate) fn open_image(data_dir: &Path, session: &str, batch: &str, name: &str) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY;
    use std::path::Component;
    let mut parts = data_dir.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut dir = open("/", flags, Mode::empty())?;
    for part in parts {
        let Component::Normal(name) = part else { return Err(io::ErrorKind::InvalidInput.into()) };
        dir = openat(&dir, name, flags, Mode::empty())?;
    }
    let dir = openat(&dir, "sessions", flags, Mode::empty())?;
    let dir = openat(&dir, session, flags, Mode::empty())?;
    let dir = openat(&dir, batch, flags, Mode::empty())?;
    Ok(openat(&dir, name, OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK, Mode::empty())?.into())
}

#[cfg(windows)]
pub(crate) fn open_image(data_dir: &Path, session: &str, batch: &str, name: &str) -> io::Result<File> {
    omgui_napi::platform::windows_image_file::open(data_dir, &crate::sent_images::session_dir(Path::new(""), session).join(batch).join(name))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn open_image(_data_dir: &Path, _session: &str, _batch: &str, _name: &str) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}
