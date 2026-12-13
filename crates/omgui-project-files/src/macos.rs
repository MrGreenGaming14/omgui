use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{AtFlags, Dev, Dir, FileType, Mode, OFlags, fstat, fstatfs, getpath, open, openat, statat};

use super::{EntryKind, Listing, valid_path};

// These checks mirror the Linux backend. The helper's Seatbelt sandbox (see sandbox.rs) also
// enforces containment and file types in the kernel at the moment of each open, because XNU has no
// atomic beneath-lookup and no O_PATH.
//
// Every lookup refuses links in any component, and valid_path refuses "..". O_NOFOLLOW must not be
// added: XNU rejects it with O_NOFOLLOW_ANY.
const NO_LINKS: OFlags = OFlags::NOFOLLOW_ANY.union(OFlags::CLOEXEC);
// XNU refuses any path argument of MAXPATHLEN (1024 bytes, including the NUL) or more, even a relative
// one, while the shared limit allows 4096. Longer paths are looked up in pieces.
const MAX_LOOKUP_BYTES: usize = 1023;

pub(super) struct Root {
    fd: OwnedFd,
    id: (Dev, u64),
}

impl Root {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // As on Linux, a link anywhere in the registered path refuses the root instead of following it.
        // That includes /tmp, /var and /etc, which macOS links into /private. Without O_PATH the root
        // also needs read permission.
        let fd = open(path, OFlags::RDONLY | OFlags::DIRECTORY | NO_LINKS, Mode::empty())?;
        let fs_type = fstatfs(&fd)?.f_fstypename;
        if fs_type.iter().take_while(|&&byte| byte != 0).map(|&byte| byte as u8).eq(*b"devfs") {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let stat = fstat(&fd)?;
        Ok(Self { fd, id: (stat.st_dev, stat.st_ino) })
    }

    /// The root's absolute path as the kernel reports it now, which is what Seatbelt matches.
    /// F_GETPATH fails for paths of MAXPATHLEN or more, leaving such a project unavailable.
    pub(super) fn canonical_path(&self) -> io::Result<CString> {
        Ok(getpath(&self.fd)?)
    }

    /// Without O_PATH or O_SEARCH in rustix for Apple, directories are opened for reading: the target, a
    /// preview's parent and the last directory of each long-path piece need read permission, where
    /// Linux needs only search permission.
    fn directory(&self, segments: &[String]) -> io::Result<OwnedFd> {
        if !valid_path(segments, false) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | NO_LINKS;
        let mut dir: Option<OwnedFd> = None;
        let mut piece = String::new();
        for (index, name) in segments.iter().enumerate() {
            if !piece.is_empty() {
                piece.push('/');
            }
            piece.push_str(name);
            if segments.get(index + 1).is_none_or(|next| piece.len() + 1 + next.len() > MAX_LOOKUP_BYTES) {
                dir = Some(openat(dir.as_ref().unwrap_or(&self.fd), piece.as_str(), flags, Mode::empty())?);
                piece.clear();
            }
        }
        let dir = match dir {
            Some(dir) => dir,
            None => openat(&self.fd, ".", flags, Mode::empty())?,
        };
        // XNU has no RESOLVE_NO_XDEV; a mount inside the project opens normally on another device.
        if fstat(&dir)?.st_dev != self.id.0 {
            return Err(io::ErrorKind::CrossesDevices.into());
        }
        self.check_inside(&dir, segments.len())?;
        Ok(dir)
    }

    /// Climbs `depth` levels from an opened directory in one lookup, which must arrive at the root
    /// itself, so the directory is still inside the project once it is open.
    fn check_inside(&self, dir: &OwnedFd, depth: usize) -> io::Result<()> {
        let up = if depth == 0 { ".".to_owned() } else { vec![".."; depth].join("/") };
        let ancestor = statat(dir, up.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        if (ancestor.st_dev, ancestor.st_ino) == self.id {
            Ok(())
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    pub(super) fn file(&self, segments: &[String]) -> io::Result<File> {
        let Some((name, parents)) = segments.split_last().filter(|_| valid_path(segments, true)) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let parent = self.directory(parents)?;
        // Refuse FIFOs, devices and links from metadata, before an open could reach them.
        let expected = statat(&parent, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(expected.st_mode) != FileType::RegularFile || expected.st_dev != self.id.0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Without O_PATH the open below runs the file's open handler, so the helper's sandbox only
        // allows regular files and directories to be opened at all. O_NONBLOCK, O_NOCTTY and the
        // identity check below are a second layer.
        let file = openat(&parent, name.as_str(), OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | NO_LINKS,
            Mode::empty())?;
        let opened = fstat(&file)?;
        if FileType::from_raw_mode(opened.st_mode) != FileType::RegularFile
            || (opened.st_dev, opened.st_ino) != (expected.st_dev, expected.st_ino)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // The file was looked up by name in the parent's own entries, so checking the parent covers it.
        self.check_inside(&parent, parents.len())?;
        Ok(File::from(file))
    }

    pub(super) fn list(&self, segments: &[String], remaining: &mut usize) -> io::Result<Listing> {
        let mut dir = Dir::new(self.directory(segments)?)?;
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
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::{fs, io::Read, os::unix::fs::symlink};

    use rustix::fs::{Mode, OFlags, mkdirat, open, openat};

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

    #[test]
    fn a_directory_moved_outside_the_root_after_opening_is_refused() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let registered = base.join("project");
        fs::create_dir_all(registered.join("docs/guides")).unwrap();

        let root = Root::open(&registered).unwrap();
        let guides = root.directory(&["docs".to_owned(), "guides".to_owned()]).unwrap();
        fs::rename(registered.join("docs"), base.join("docs")).unwrap();
        assert!(root.check_inside(&guides, 2).is_err());
        fs::rename(base.join("docs"), registered.join("docs")).unwrap();
        assert!(root.check_inside(&guides, 2).is_ok());
        assert!(root.check_inside(&guides, 1).is_err(), "the wrong depth is not the root");
    }

    #[test]
    fn folders_beyond_the_kernel_path_length_limit_can_be_browsed_and_read() {
        let fixture = tempfile::tempdir().unwrap();
        let root_path = fixture.path().canonicalize().unwrap();
        // XNU refuses path arguments of 1024 bytes or more; the shared limit allows 4096 relative bytes.
        let segments: Vec<String> = (0..5).map(|i| format!("{i}{}", "d".repeat(240))).collect();
        let relative = segments.join("/").len();
        assert!(relative >= 1024 && root_path.as_os_str().len() + 1 + relative > 1024);
        // std::fs would hit the same limit building the fixture, so create it relative to each parent.
        let mut dir = open(&root_path, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        for name in &segments {
            mkdirat(&dir, name.as_str(), Mode::from_raw_mode(0o755)).unwrap();
            dir = openat(&dir, name.as_str(), OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        }
        let notes = openat(&dir, "notes.txt", OFlags::WRONLY | OFlags::CREATE, Mode::from_raw_mode(0o644)).unwrap();
        File::from(notes).write_all(b"Deep content").unwrap();

        let root = Root::open(&root_path).unwrap();
        let mut remaining = 16;
        let listing = root.list(&segments, &mut remaining).unwrap();
        assert_eq!(listing.entries.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["notes.txt"]);
        let mut file = segments.clone();
        file.push("notes.txt".to_owned());
        let mut text = String::new();
        root.file(&file).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "Deep content");
    }

    #[test]
    fn device_and_linked_system_roots_are_refused() {
        assert!(Root::open(Path::new("/dev")).is_err());
        // macOS links /tmp to /private/tmp.
        assert!(Root::open(Path::new("/tmp")).is_err());
        assert!(Root::open(Path::new("/private/tmp")).is_ok());
    }
}
