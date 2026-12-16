use crate::wire::WireEntry;
use rustix::fd::AsFd;
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, fchmod, fstat, fsync, mkdirat, openat, renameat,
    statat, unlinkat,
};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};

const DIR_FLAGS: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY);

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub(super) struct Root {
    root: File,
    dev: u64,
    ino: u64,
}

impl Root {
    pub(super) fn open(path: &Path, _write: bool) -> io::Result<Self> {
        let root = open_root(path)?;
        let stat = fstat(&root).map_err(map_errno)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a directory"));
        }
        Ok(Self { root, dev: stat.st_dev as u64, ino: stat.st_ino as u64 })
    }

    pub(super) fn validate(&self, rel: &[String], write: bool) -> io::Result<Option<u64>> {
        if rel.is_empty() {
            if write {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "name a file to write"));
            }
            return Ok(Some(0));
        }
        let (last, parents) = rel.split_last().unwrap();
        let mut current = self.root.try_clone()?;
        for (index, part) in parents.iter().enumerate() {
            match self.open_child(&current, part, index + 1) {
                Ok(next) => current = next,
                Err(err) if err.kind() == io::ErrorKind::NotFound && write => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        match statat(&current, last.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => {
                let kind = FileType::from_raw_mode(stat.st_mode);
                if kind == FileType::Symlink {
                    return Err(link_error());
                }
                if write {
                    if kind == FileType::Directory {
                        return Err(folder_error());
                    }
                    if kind != FileType::RegularFile {
                        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
                    }
                    Ok(None)
                } else if kind == FileType::RegularFile {
                    Ok(Some(u64::try_from(stat.st_size).unwrap_or(0)))
                } else {
                    Ok(Some(0))
                }
            }
            Err(err) if err == Errno::NOENT && write => Ok(None),
            Err(err) => Err(map_errno(err)),
        }
    }

    pub(super) fn list(&self, rel: &[String], max_entries: usize, max_bytes: usize) -> io::Result<Vec<WireEntry>> {
        let dir_file = self.open_dir_from(rel)?;
        let mut dir = Dir::new(OwnedFd::from(dir_file))?;
        let mut entries = Vec::new();
        let mut bytes = 0usize;
        while let Some(entry) = dir.read() {
            let entry = entry?;
            let name_c = entry.file_name();
            let Ok(name) = name_c.to_str() else { continue };
            if name == "." || name == ".." {
                continue;
            }
            let kind = match entry.file_type() {
                FileType::Unknown => {
                    let Ok(stat) = statat(dir.fd()?, name_c, AtFlags::SYMLINK_NOFOLLOW) else { continue };
                    FileType::from_raw_mode(stat.st_mode)
                }
                kind => kind,
            };
            let (is_dir, size) = match kind {
                FileType::Directory => (true, 0u64),
                FileType::RegularFile => {
                    let Ok(stat) = statat(dir.fd()?, name_c, AtFlags::SYMLINK_NOFOLLOW) else { continue };
                    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
                        continue;
                    }
                    (false, u64::try_from(stat.st_size).unwrap_or(0))
                }
                _ => continue,
            };
            let next_bytes = bytes.checked_add(name.len().saturating_add(32)).ok_or_else(list_too_large)?;
            if entries.len() >= max_entries || next_bytes > max_bytes {
                return Err(list_too_large());
            }
            bytes = next_bytes;
            entries.push(WireEntry { name: name.to_owned(), dir: is_dir, size });
        }
        check_inside(dir.fd()?, self.id(), rel.len())?;
        entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(entries)
    }

    pub(super) fn read(&self, rel: &[String], max: u64) -> io::Result<Vec<u8>> {
        let Some((name, parents)) = rel.split_last() else { return Err(not_file_error()) };
        let parent = self.open_dir_from(parents)?;
        let fd = openat(&parent, name.as_str(), FILE_FLAGS, Mode::empty()).map_err(map_errno)?;
        let stat = fstat(&fd).map_err(map_errno)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(not_file_error());
        }
        let size = u64::try_from(stat.st_size).unwrap_or(0);
        if size > max {
            return Err(too_big_error());
        }
        let mut file = File::from(fd);
        let mut bytes = Vec::with_capacity(size as usize);
        let mut limited = (&mut file).take(max.saturating_add(1));
        limited.read_to_end(&mut bytes).map_err(io::Error::from)?;
        drop(limited);
        if bytes.len() as u64 > max {
            return Err(too_big_error());
        }
        check_inside(&parent, self.id(), parents.len())?;
        Ok(bytes)
    }

    pub(super) fn write_atomic(
        &self,
        rel: &[String],
        bytes: &[u8],
        before_commit: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let Some((name, parents)) = rel.split_last() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "name a file to write"));
        };
        let mut current = self.root.try_clone()?;
        let mut existing = 0usize;
        for (index, part) in parents.iter().enumerate() {
            match self.open_child(&current, part, index + 1) {
                Ok(next) => {
                    current = next;
                    existing = index + 1;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                Err(err) => return Err(err),
            }
        }
        check_inside(&current, self.id(), existing)?;
        before_commit()?;
        let mut created: Vec<(File, String)> = Vec::new();
        let setup_result = {
            let mut setup = || -> io::Result<(File, String)> {
                for (offset, part) in parents[existing..].iter().enumerate() {
                    let depth = existing + offset + 1;
                    let parent_clone = current.try_clone()?;
                    match mkdirat(&current, part.as_str(), Mode::from_raw_mode(0o755)) {
                        Ok(()) => {}
                        Err(Errno::EXIST) => {
                            current = self.open_child(&current, part, depth)?;
                            continue;
                        }
                        Err(err) => return Err(map_errno(err)),
                    }
                    created.push((parent_clone, part.clone()));
                    current = self.open_child(&current, part, depth)?;
                }
                check_inside(&current, self.id(), parents.len())?;
                for _ in 0..64 {
                    let candidate = temp_name();
                    match create_temp(&current, &candidate) {
                        Ok(file) => return Ok((file, candidate)),
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(err) => return Err(err),
                    }
                }
                Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create a staging file"))
            };
            setup()
        };
        let (mut tmp, tmp_name) = match setup_result {
            Ok(value) => value,
            Err(err) => {
                drop(current);
                rollback_created(&mut created);
                return Err(err);
            }
        };
        let mut committed = false;
        let result = (|| -> io::Result<()> {
            tmp.write_all(bytes)?;
            tmp.sync_all()?;
            if let Some(mode) = target_mode(&current, name)? {
                fchmod(&tmp, mode).map_err(map_errno)?;
            }
            before_commit()?;
            check_inside(&current, self.id(), parents.len())?;
            target_mode(&current, name)?;
            renameat(&current, tmp_name.as_str(), &current, name.as_str()).map_err(map_errno)?;
            committed = true;
            fsync(&current).map_err(map_errno)?;
            Ok(())
        })();
        if result.is_err() && !committed {
            let _ = unlinkat(&current, tmp_name.as_str(), AtFlags::empty());
            drop(tmp);
            drop(current);
            rollback_created(&mut created);
        }
        result
    }

    fn id(&self) -> (u64, u64) { (self.dev, self.ino) }

    fn open_child(&self, parent: &File, name: &str, depth: usize) -> io::Result<File> {
        let file = open_child_dir_fd(parent, name)?;
        let stat = fstat(&file).map_err(map_errno)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a directory"));
        }
        if stat.st_dev as u64 != self.dev {
            return Err(outside_error());
        }
        check_inside(&file, self.id(), depth)?;
        Ok(file)
    }

    fn open_dir_from(&self, parts: &[String]) -> io::Result<File> {
        let mut dir = self.root.try_clone()?;
        for (index, part) in parts.iter().enumerate() {
            dir = self.open_child(&dir, part, index + 1)?;
        }
        if parts.is_empty() {
            check_inside(&dir, self.id(), 0)?;
        }
        Ok(dir)
    }
}

fn open_root(path: &Path) -> io::Result<File> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{ResolveFlags, openat2};
        match openat2(CWD, path, DIR_FLAGS, Mode::empty(), ResolveFlags::NO_SYMLINKS) {
            Ok(fd) => return Ok(File::from(fd)),
            Err(Errno::NOSYS) => {}
            Err(err) => return Err(map_errno(err)),
        }
    }
    open_absolute(path)
}

fn open_absolute(path: &Path) -> io::Result<File> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not an absolute path"));
    }
    let mut dir = openat(CWD, "/", DIR_FLAGS, Mode::empty()).map_err(map_errno)?;
    for part in parts {
        match part {
            Component::Normal(name) => {
                dir = openat(&dir, name, DIR_FLAGS, Mode::empty()).map_err(map_errno)?;
            }
            Component::CurDir => {}
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path")),
        }
    }
    Ok(File::from(dir))
}

fn open_child_dir_fd(parent: &File, name: &str) -> io::Result<File> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{ResolveFlags, openat2};
        match openat2(
            parent,
            name,
            DIR_FLAGS,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        ) {
            Ok(fd) => return Ok(File::from(fd)),
            Err(Errno::NOSYS) => {}
            Err(err) => return Err(map_errno(err)),
        }
    }
    openat(parent, name, DIR_FLAGS, Mode::empty()).map(File::from).map_err(map_errno)
}

fn check_inside<Fd: AsFd>(dir: Fd, id: (u64, u64), depth: usize) -> io::Result<()> {
    let up = if depth == 0 { ".".to_owned() } else { vec![".."; depth].join("/") };
    let stat = statat(dir, up.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(map_errno)?;
    if (stat.st_dev as u64, stat.st_ino as u64) == id {
        Ok(())
    } else {
        Err(outside_error())
    }
}

fn target_mode(parent: &File, name: &str) -> io::Result<Option<Mode>> {
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            let kind = FileType::from_raw_mode(stat.st_mode);
            if kind == FileType::Symlink {
                return Err(link_error());
            }
            if kind == FileType::Directory {
                return Err(folder_error());
            }
            if kind != FileType::RegularFile {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
            }
            Ok(Some(Mode::from_raw_mode(stat.st_mode)))
        }
        Err(err) if err == Errno::NOENT => Ok(None),
        Err(err) => Err(map_errno(err)),
    }
}

fn create_temp(dir: &File, name: &str) -> io::Result<File> {
    let flags = OFlags::WRONLY.union(OFlags::CREATE).union(OFlags::EXCL).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
    let fd = openat(dir, name, flags, Mode::from_raw_mode(0o600)).map_err(map_errno)?;
    Ok(File::from(fd))
}

fn temp_name() -> String {
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    format!(".omgui-tmp-{}-{id}", std::process::id())
}

fn rollback_created(created: &mut Vec<(File, String)>) {
    while let Some((parent, name)) = created.pop() {
        let _ = unlinkat(&parent, name.as_str(), AtFlags::REMOVEDIR);
    }
}

fn map_errno(err: Errno) -> io::Error {
    match err {
        Errno::LOOP => link_error(),
        Errno::XDEV => outside_error(),
        _ => err.into(),
    }
}

fn link_error() -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, "link") }
fn outside_error() -> io::Error { io::Error::new(io::ErrorKind::PermissionDenied, "outside") }
fn folder_error() -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, "folder") }
fn not_file_error() -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, "not a file") }
fn too_big_error() -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, "too_big") }
fn list_too_large() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "listing too large") }
