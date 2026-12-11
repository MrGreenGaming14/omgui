use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, PROC_SUPER_MAGIC, ResolveFlags, fstat, fstatfs,
    open, openat, openat2, statat,
};

use super::{EntryKind, Listing, valid_path};

pub(crate) struct Root(OwnedFd);

impl Root {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Validate the registered root itself and its ancestors in the kernel, not by a realpath pre-check.
        let root = openat2(CWD, path, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(),
            ResolveFlags::NO_SYMLINKS)?;
        if fstatfs(&root)?.f_type == PROC_SUPER_MAGIC {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Self(root))
    }

    pub(crate) fn open_relative(&self, segments: &[String], access: OFlags) -> io::Result<OwnedFd> {
        let allowed = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::RDONLY;
        if !allowed.contains(access) || !valid_path(segments, false) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let joined;
        let path = match segments {
            [] => ".",
            [name] => name.as_str(),
            _ => {
                joined = segments.join("/");
                &joined
            }
        };
        // Resolve the whole path in one operation. A sequence of openat calls would allow an opened
        // intermediate directory to move outside the root before resolving its children.
        Ok(openat2(&self.0, path, access | OFlags::CLOEXEC, Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV)?)
    }

    pub(crate) fn file(&self, segments: &[String]) -> io::Result<File> {
        let file = self.open_relative(segments, OFlags::PATH)?;
        let stat = fstat(&file)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // O_PATH lets us reject FIFOs and devices before opening them for IO. Reopen the
        // proven regular inode through the kernel's descriptor link, never through its name.
        let proc = open("/proc/self/fd", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
        if fstatfs(&proc)?.f_type != PROC_SUPER_MAGIC {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let readable = openat(&proc, file.as_raw_fd().to_string(), OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty())?;
        let reopened = fstat(&readable)?;
        if (reopened.st_dev, reopened.st_ino) != (stat.st_dev, stat.st_ino) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(File::from(readable))
    }

    pub(super) fn list(&self, segments: &[String], remaining: &mut usize) -> io::Result<Listing> {
        let mut dir = Dir::new(self.open_relative(segments, OFlags::RDONLY | OFlags::DIRECTORY)?)?;
        let mut listing = Listing::default();
        while let Some(entry) = dir.read() {
            if !listing.visit(remaining) {
                break;
            }
            let entry = entry?;
            let name = entry.file_name();
            let Ok(text) = name.to_str() else { continue };
            let file_type = match entry.file_type() {
                FileType::Unknown => {
                    let Ok(stat) = statat(dir.fd()?, name, AtFlags::SYMLINK_NOFOLLOW) else { continue };
                    FileType::from_raw_mode(stat.st_mode)
                }
                file_type => file_type,
            };
            let kind = match file_type {
                FileType::Directory => EntryKind::Directory,
                FileType::RegularFile => EntryKind::File,
                _ => continue,
            };
            listing.add(text, kind);
        }
        Ok(listing)
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Read, os::unix::fs::symlink};

    use super::Root;

    #[test]
    fn opened_root_is_not_retargeted_when_its_name_is_replaced_with_a_link() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let registered = base.join("project");
        let outside = base.join("outside");
        fs::create_dir(&registered).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(registered.join("file.txt"), "Project content").unwrap();
        fs::write(outside.join("file.txt"), "Outside content").unwrap();

        let root = Root::open(&registered).unwrap();
        fs::rename(&registered, base.join("renamed")).unwrap();
        symlink(outside, &registered).unwrap();

        let mut text = String::new();
        root.file(&["file.txt".to_owned()]).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "Project content");
        assert!(Root::open(&registered).is_err());
    }
}
