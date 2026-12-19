use std::hash::{DefaultHasher, Hash};
use std::path::Path;
use std::{fs, io};

pub(crate) fn hash_metadata(meta: &fs::Metadata, hash: &mut DefaultHasher) {
    (meta.is_dir(), meta.is_file(), meta.len(), meta.modified().ok(), meta.created().ok()).hash(hash);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.ino(), meta.ctime(), meta.ctime_nsec()).hash(hash);
    }
}

pub(crate) fn reject_links(meta: fs::Metadata) -> io::Result<fs::Metadata> {
    let linked = meta.is_symlink();
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        linked || meta.file_attributes() & 0x400 != 0
    };
    if linked { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "linked theme paths are not supported")); }
    Ok(meta)
}

pub(crate) fn open_local(path: &Path) -> io::Result<fs::File> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        fs::File::from(open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?)
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
        fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?
    };
    #[cfg(not(any(unix, windows)))]
    let file = fs::File::open(path)?;
    Ok(file)
}
