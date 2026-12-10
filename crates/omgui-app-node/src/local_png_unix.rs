use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use rustix::fd::OwnedFd;
use rustix::fs::{CWD, Mode, OFlags, openat};
use rustix::io::Errno;

const DIR_FLAGS: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::RDONLY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC).union(OFlags::NONBLOCK);

// Do not canonicalize a path and reopen it. Pin each directory and open the
// next component relative to that descriptor, never through a symbolic link.
fn workspace(path: &Path) -> rustix::io::Result<OwnedFd> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) || parts.clone().next().is_none() {
        return Err(Errno::INVAL);
    }
    let mut dir = openat(CWD, "/", DIR_FLAGS, Mode::empty())?;
    for part in parts {
        let Component::Normal(name) = part else { return Err(Errno::INVAL); };
        dir = openat(&dir, name, DIR_FLAGS, Mode::empty())?;
    }
    Ok(dir)
}

fn open_beneath(root: OwnedFd, path: &Path) -> rustix::io::Result<OwnedFd> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{ResolveFlags, openat2};
        // When available, let the kernel enforce ancestry even if directories
        // are renamed during lookup. Also reject crossing into mounted trees.
        let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
        match openat2(&root, path, FILE_FLAGS, Mode::empty(), flags) {
            Err(Errno::NOSYS) => {},
            result => return result,
        }
    }
    let mut dir = root;
    let mut parts = path.components().peekable();
    while let Some(Component::Normal(name)) = parts.next() {
        if parts.peek().is_none() {
            return openat(&dir, name, FILE_FLAGS, Mode::empty());
        }
        dir = openat(&dir, name, DIR_FLAGS, Mode::empty())?;
    }
    Err(Errno::INVAL)
}

pub(super) fn open(root: &Path, relative: &Path) -> io::Result<File> {
    let dir = workspace(root).map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error))?;
    let file = File::from(open_beneath(dir, relative)?);
    if file.metadata()?.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}
