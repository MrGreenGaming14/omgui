use super::{FsError, next_temp_name, valid_segment};
use crate::wire::WireEntry;
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, PROC_SUPER_MAGIC, RenameFlags, ResolveFlags, fstat,
    fstatfs, mkdirat, open, openat, openat2, renameat, renameat_with, statat, unlinkat,
};
use rustix::io::Errno;
use std::fs::{File, Permissions};
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};

fn open_proc_descriptors() -> Result<OwnedFd, FsError> {
    let proc = open("/proc/self/fd", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
        .map_err(map_errno)?;
    if fstatfs(&proc).map_err(map_errno)?.f_type != PROC_SUPER_MAGIC {
        return Err(FsError::Io(io::ErrorKind::Unsupported.into()));
    }
    Ok(proc)
}

#[cfg(test)]
#[test]
fn proc_descriptor_directory_uses_a_path_only_noninheritable_handle() {
    use rustix::io::{FdFlags, fcntl_getfd};
    use rustix::fs::fcntl_getfl;

    let proc = open_proc_descriptors().unwrap();
    assert_eq!(FileType::from_raw_mode(fstat(&proc).unwrap().st_mode), FileType::Directory);
    assert!(fcntl_getfl(&proc).unwrap().contains(OFlags::PATH));
    assert!(fcntl_getfd(&proc).unwrap().contains(FdFlags::CLOEXEC));
}

pub(in crate::protocols::folder::fs) struct Root {
    fd: OwnedFd,
}

struct DirCleanupGuard {
    created: Vec<(OwnedFd, String)>,
}

impl DirCleanupGuard {
    fn new() -> Self {
        Self { created: Vec::new() }
    }

    fn push(&mut self, parent: OwnedFd, name: String) {
        self.created.push((parent, name));
    }

    fn disarm(&mut self) {
        self.created.clear();
    }
}

impl Drop for DirCleanupGuard {
    fn drop(&mut self) {
        for (parent, name) in self.created.drain(..).rev() {
            let _ = unlinkat(&parent, &name, AtFlags::REMOVEDIR);
        }
    }
}

struct TempCleanupGuard<'a> {
    dir: BorrowedFd<'a>,
    name: Option<String>,
}

impl<'a> TempCleanupGuard<'a> {
    fn new(dir: BorrowedFd<'a>, name: String) -> Self {
        Self { dir, name: Some(name) }
    }

    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }

    fn disarm(&mut self) {
        self.name = None;
    }
}

impl Drop for TempCleanupGuard<'_> {
    fn drop(&mut self) {
        if let Some(name) = self.name.take() {
            let _ = unlinkat(self.dir, &name, AtFlags::empty());
        }
    }
}

fn map_errno(err: Errno) -> FsError {
    match err {
        Errno::LOOP => FsError::Link,
        Errno::XDEV => FsError::Outside,
        _ => FsError::Io(err.into()),
    }
}

fn join_segments(segments: &[String]) -> String {
    match segments {
        [] => ".".to_owned(),
        [one] => one.clone(),
        many => many.join("/"),
    }
}

const CONFINED: ResolveFlags = ResolveFlags::BENEATH.union(ResolveFlags::NO_SYMLINKS).union(ResolveFlags::NO_XDEV);

fn open_dir_one(parent: &OwnedFd, name: &str) -> Result<OwnedFd, FsError> {
    openat2(parent, name, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), CONFINED)
        .map_err(map_errno)
}

fn sync_dir_fd(dir: &OwnedFd) -> io::Result<()> {
    let readable = openat2(dir, ".", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), CONFINED)?;
    File::from(readable).sync_all()
}

fn same_inode(a: &OwnedFd, b: &OwnedFd) -> Result<bool, FsError> {
    let a = fstat(a).map_err(map_errno)?;
    let b = fstat(b).map_err(map_errno)?;
    Ok((a.st_dev, a.st_ino) == (b.st_dev, b.st_ino))
}

fn inspect_write_target(parent: &OwnedFd, file_name: &str) -> Result<(bool, Option<u32>), FsError> {
    match openat2(parent, file_name, OFlags::PATH | OFlags::CLOEXEC, Mode::empty(), CONFINED).and_then(|fd| fstat(&fd)) {
        Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink => Err(FsError::Link),
            FileType::Directory => Err(FsError::IsDir),
            FileType::RegularFile => Ok((true, Some(stat.st_mode & 0o777))),
            _ => Err(FsError::NotFile),
        },
        Err(Errno::NOENT) => Ok((false, None)),
        Err(err) => Err(map_errno(err)),
    }
}

impl Root {
    pub(in crate::protocols::folder::fs) fn open(path: &Path) -> Result<(Self, String), FsError> {
        let mut components = path.components();
        if components.next() != Some(Component::RootDir) {
            return Err(FsError::Outside);
        }
        let mut parts = Vec::new();
        for part in components {
            match part {
                Component::Normal(seg) => {
                    let seg = seg.to_str().ok_or(FsError::Outside)?;
                    if !valid_segment(seg) {
                        return Err(FsError::Outside);
                    }
                    parts.push(seg);
                }
                Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(FsError::Outside);
                }
            }
        }
        let canonical = if parts.is_empty() { "/".to_owned() } else { format!("/{}", parts.join("/")) };
        let fd = openat2(CWD, path, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS)
            .map_err(map_errno)?;
        if fstatfs(&fd).map_err(map_errno)?.f_type == PROC_SUPER_MAGIC {
            return Err(FsError::Io(io::ErrorKind::Unsupported.into()));
        }
        Ok((Self { fd }, canonical))
    }

    fn open_dir_at(&self, segments: &[String], flags: OFlags) -> Result<OwnedFd, FsError> {
        openat2(&self.fd, join_segments(segments), flags | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), CONFINED)
            .map_err(map_errno)
    }

    fn open_path_at(&self, segments: &[String]) -> Result<OwnedFd, FsError> {
        openat2(&self.fd, join_segments(segments), OFlags::PATH | OFlags::CLOEXEC, Mode::empty(), CONFINED)
            .map_err(map_errno)
    }

    fn verify_parent(&self, segments: &[String], retained: &OwnedFd) -> Result<(), FsError> {
        if same_inode(&self.open_dir_at(segments, OFlags::PATH)?, retained)? { Ok(()) } else { Err(FsError::Outside) }
    }

    pub(in crate::protocols::folder::fs) fn check_list(&self, segments: &[String]) -> Result<(), FsError> {
        self.open_dir_at(segments, OFlags::PATH).map(drop)
    }

    pub(in crate::protocols::folder::fs) fn check_read(&self, segments: &[String]) -> Result<(), FsError> {
        let fd = self.open_path_at(segments)?;
        let stat = fstat(&fd).map_err(map_errno)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink => Err(FsError::Link),
            FileType::RegularFile => Ok(()),
            _ => Err(FsError::NotFile),
        }
    }

    pub(in crate::protocols::folder::fs) fn check_write(&self, segments: &[String]) -> Result<(), FsError> {
        let (file_name, parent_segments) = segments.split_last().ok_or(FsError::NameRequired)?;
        let mut cur = self.fd.try_clone()?;
        for seg in parent_segments {
            match open_dir_one(&cur, seg) {
                Ok(next) => cur = next,
                Err(FsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err),
            }
        }
        inspect_write_target(&cur, file_name).map(drop)
    }

    pub(in crate::protocols::folder::fs) fn visit(&self, segments: &[String], mut visit: impl FnMut(Option<WireEntry>) -> Result<(), FsError>) -> Result<(), FsError> {
        let dir_fd = self.open_dir_at(segments, OFlags::RDONLY)?;
        let mut dir = Dir::new(dir_fd).map_err(map_errno)?;
        while let Some(entry) = dir.read() {
            visit(None)?;
            let entry = entry.map_err(map_errno)?;
            let name = entry.file_name();
            let Ok(name_str) = name.to_str() else { continue };
            if name_str == "." || name_str == ".." || !valid_segment(name_str) {
                continue;
            }
            let stat = match openat2(dir.fd().map_err(map_errno)?, name, OFlags::PATH | OFlags::CLOEXEC, Mode::empty(), CONFINED)
                .and_then(|fd| fstat(&fd)) {
                Ok(stat) => stat,
                Err(Errno::NOENT | Errno::LOOP | Errno::XDEV) => continue,
                Err(err) => return Err(map_errno(err)),
            };
            let (dir, size) = match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory => (true, 0),
                FileType::RegularFile if stat.st_nlink == 1 => (false, u64::try_from(stat.st_size).unwrap_or(0)),
                _ => continue,
            };
            visit(Some(WireEntry { name: name_str.to_owned(), dir, size }))?;
        }
        Ok(())
    }

    pub(in crate::protocols::folder::fs) fn open_read(&self, segments: &[String]) -> Result<File, FsError> {
        let path_fd = self.open_path_at(segments)?;
        let stat = fstat(&path_fd).map_err(map_errno)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink => return Err(FsError::Link),
            FileType::RegularFile if stat.st_nlink == 1 => {}
            FileType::RegularFile => return Err(FsError::Outside),
            _ => return Err(FsError::NotFile),
        }
        let proc = open_proc_descriptors()?;
        let readable = openat(
            &proc,
            path_fd.as_raw_fd().to_string(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(map_errno)?;
        let reopened = fstat(&readable).map_err(map_errno)?;
        if (reopened.st_dev, reopened.st_ino) != (stat.st_dev, stat.st_ino) || reopened.st_nlink != 1 {
            return Err(FsError::Io(io::ErrorKind::InvalidData.into()));
        }
        Ok(File::from(readable))
    }

    pub(in crate::protocols::folder::fs) fn write_atomic_checked(
        &self,
        segments: &[String],
        bytes: &[u8],
        before_commit: impl Fn() -> io::Result<()>,
    ) -> Result<(), FsError> {
        let (file_name, parent_segments) = segments.split_last().ok_or(FsError::NameRequired)?;
        let mut cur = self.fd.try_clone()?;
        let mut missing_dirs: &[String] = &[];
        for (index, seg) in parent_segments.iter().enumerate() {
            match open_dir_one(&cur, seg) {
                Ok(next) => cur = next,
                Err(FsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
                    missing_dirs = &parent_segments[index..];
                    break;
                }
                Err(err) => return Err(err),
            }
        }
        let staging_dir = cur;
        let existing_segments = &parent_segments[..parent_segments.len() - missing_dirs.len()];
        self.verify_parent(existing_segments, &staging_dir)?;
        let (target_existed, existing_mode) = if missing_dirs.is_empty() {
            inspect_write_target(&staging_dir, file_name)?
        } else {
            (false, None)
        };

        let mut dir_guard = DirCleanupGuard::new();
        let (tmp_fd, tmp_name) = loop {
            let candidate = next_temp_name();
            match openat(
                &staging_dir,
                &candidate,
                OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o600),
            ) {
                Ok(fd) => break (fd, candidate),
                Err(Errno::EXIST) => continue,
                Err(err) => return Err(map_errno(err)),
            }
        };
        let mut tmp_guard = TempCleanupGuard::new(staging_dir.as_fd(), tmp_name);

        let mut tmp_file = File::from(tmp_fd);
        tmp_file.write_all(bytes)?;
        if let Some(mode) = existing_mode {
            tmp_file.set_permissions(Permissions::from_mode(mode))?;
        }
        tmp_file.sync_all()?;
        self.verify_parent(existing_segments, &staging_dir)?;
        before_commit().map_err(FsError::Io)?;

        let target_parent_dir = if missing_dirs.is_empty() {
            inspect_write_target(&staging_dir, file_name)?;
            staging_dir.try_clone()?
        } else {
            let mut parent = staging_dir.try_clone()?;
            for (index, seg) in missing_dirs.iter().enumerate() {
                self.verify_parent(&parent_segments[..existing_segments.len() + index], &parent)?;
                match mkdirat(&parent, seg, Mode::from_bits_truncate(0o755)) {
                    Ok(()) => {
                        let next = open_dir_one(&parent, seg)?;
                        dir_guard.push(parent, seg.clone());
                        parent = next;
                    }
                    Err(Errno::EXIST) => {
                        parent = open_dir_one(&parent, seg)?;
                    }
                    Err(err) => return Err(map_errno(err)),
                }
            }
            inspect_write_target(&parent, file_name)?;
            before_commit().map_err(FsError::Io)?;
            parent
        };

        before_commit().map_err(FsError::Io)?;
        let tmp_name = tmp_guard.name();
        let stat = statat(&staging_dir, tmp_name, AtFlags::SYMLINK_NOFOLLOW).map_err(map_errno)?;
        let staged = fstat(&tmp_file).map_err(map_errno)?;
        if (stat.st_dev, stat.st_ino) != (staged.st_dev, staged.st_ino) {
            tmp_guard.disarm();
            return Err(FsError::Outside);
        }
        self.verify_parent(existing_segments, &staging_dir)?;
        self.verify_parent(parent_segments, &target_parent_dir)?;
        if !target_existed {
            renameat_with(&staging_dir, tmp_name, &target_parent_dir, file_name, RenameFlags::NOREPLACE).map_err(map_errno)?;
        } else {
            renameat(&staging_dir, tmp_name, &target_parent_dir, file_name).map_err(map_errno)?;
        }

        tmp_guard.disarm();
        dir_guard.disarm();

        sync_dir_fd(&target_parent_dir)?;
        if !missing_dirs.is_empty() {
            sync_dir_fd(&staging_dir)?;
        }
        Ok(())
    }
}
