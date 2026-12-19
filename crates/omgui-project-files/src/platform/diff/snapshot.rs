use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::path::Path;

use rustix::fs::{Mode, OFlags, Stat, fchmod, fstat, open, openat};

use super::client::DiffError;

const OWNER_EXECUTE: u16 = 0o100;

const COLLISION: &str = "The diff viewer cannot represent names that differ only by case or Unicode form.";
const TOO_LARGE: &str = "This repository exceeds the diff snapshot copy limit.";

pub fn read_limited(file: &File, limit: usize) -> Result<Vec<u8>, DiffError> {
    let mut bytes = Vec::new();
    let read = copy_from_start(file, limit as u64, &mut bytes).map_err(|error| DiffError::Other(error.to_string()))?;
    if read > limit as u64 {
        return Err(DiffError::Other("Git metadata is too large to inspect.".into()));
    }
    Ok(bytes)
}

fn copy_from_start(file: &File, limit: u64, output: &mut impl Write) -> io::Result<u64> {
    let mut buffer = vec![0; limit.saturating_add(1).min(256 * 1024) as usize];
    let mut offset = 0u64;
    while offset <= limit {
        let wanted = (buffer.len() as u64).min((limit - offset).saturating_add(1)) as usize;
        let read = match file.read_at(&mut buffer[..wanted], offset) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        output.write_all(&buffer[..read])?;
        offset = offset.saturating_add(read as u64);
        if offset == u64::MAX {
            break;
        }
    }
    Ok(offset)
}

pub fn snapshot(file: &File, target: &Path, remaining: u64) -> Result<u64, DiffError> {
    let source = fstat(file).map_err(|error| failed(error.into()))?;
    let (parent, leaf) = destination(target)?;
    copy(file, &source, &parent, leaf, remaining).map_err(|error| match error.raw_os_error() {
        Some(libc::EEXIST) => DiffError::Other(COLLISION.into()),
        _ if error.kind() == io::ErrorKind::FileTooLarge => DiffError::Other(TOO_LARGE.into()),
        _ => failed(error),
    })
}

fn failed(error: io::Error) -> DiffError {
    DiffError::Other(format!("Could not create the Git diff snapshot: {error}"))
}

fn destination(target: &Path) -> Result<(OwnedFd, &str), DiffError> {
    let invalid = || DiffError::Other("The diff snapshot target is invalid.".into());
    let parent = target.parent().filter(|parent| target.is_absolute() && !parent.as_os_str().is_empty()).ok_or_else(invalid)?;
    let leaf = target.file_name().and_then(|leaf| leaf.to_str()).filter(|leaf| !leaf.is_empty()).ok_or_else(invalid)?;
    let parent = open(parent, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW_ANY | OFlags::CLOEXEC, Mode::empty())
        .map_err(|error| failed(error.into()))?;
    Ok((parent, leaf))
}

fn copy(file: &File, source: &Stat, parent: &OwnedFd, leaf: &str, remaining: u64) -> io::Result<u64> {
    if source.st_size as u64 > remaining {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut output = File::from(openat(parent, leaf, flags, Mode::from_raw_mode(0o600))?);
    let mode = if source.st_mode & OWNER_EXECUTE != 0 { 0o755 } else { 0o644 };
    fchmod(output.as_fd(), Mode::from_raw_mode(mode))?;
    let copied = copy_from_start(file, remaining, &mut output)?;
    if copied > remaining {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    use super::*;

    fn scratch() -> (tempfile::TempDir, OwnedFd) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let fd = open(&path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).unwrap();
        (dir, fd)
    }

    fn write(dir: &tempfile::TempDir, name: &str, text: &str, mode: u32) -> std::path::PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn take(file: &File, parent: &OwnedFd, leaf: &str, remaining: u64) -> io::Result<u64> {
        copy(file, &fstat(file).unwrap(), parent, leaf, remaining)
    }

    #[test]
    fn a_snapshot_copies_the_opened_file_not_its_replacement() {
        let (dir, parent) = scratch();
        let path = write(&dir, "index", "original", 0o644);
        let file = File::open(&path).unwrap();
        fs::rename(&path, dir.path().join("old")).unwrap();
        fs::write(&path, "replacement").unwrap();
        assert_eq!(take(&file, &parent, "snapshot", 1 << 20).unwrap(), 8);
        assert_eq!(fs::read_to_string(dir.path().join("snapshot")).unwrap(), "original");
    }

    #[test]
    fn copies_take_git_visible_modes_from_the_owner_execute_bit() {
        let mut child = Command::new("/bin/sh");
        child.args(["-c", r#"umask 077 && exec "$0" --exact platform::diff::snapshot::tests::copy_modes_under_umask --ignored --nocapture"#]);
        let output = child.arg(std::env::current_exe().unwrap()).output().unwrap();
        assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }

    #[test]
    #[ignore = "runs under umask 077 from copies_take_git_visible_modes_from_the_owner_execute_bit"]
    fn copy_modes_under_umask() {
        let (dir, parent) = scratch();
        for (name, mode, expected) in [("owner", 0o700, 0o755), ("others", 0o641, 0o644)] {
            let path = write(&dir, name, "text", mode);
            take(&File::open(&path).unwrap(), &parent, &format!("{name}.copy"), 1 << 20).unwrap();
            let copied = fs::metadata(dir.path().join(format!("{name}.copy"))).unwrap().permissions().mode() & 0o777;
            assert_eq!(copied, expected, "{name}");
        }
    }

    #[test]
    fn a_source_the_owner_cannot_read_by_mode_is_copied_readable_through_its_open_descriptor() {
        let (dir, parent) = scratch();
        let path = write(&dir, "group-only", "group", 0o640);
        let file = File::open(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o040)).unwrap();
        assert_eq!(take(&file, &parent, "group-only.copy", 1 << 20).unwrap(), 5);
        assert_eq!(fs::read_to_string(dir.path().join("group-only.copy")).unwrap(), "group");
    }

    #[test]
    fn a_snapshot_never_follows_or_replaces_an_existing_destination() {
        let (dir, parent) = scratch();
        let path = write(&dir, "source", "text", 0o644);
        let referent = dir.path().join("referent");
        symlink(&referent, dir.path().join("dangling")).unwrap();
        let error = take(&File::open(&path).unwrap(), &parent, "dangling", 1 << 20).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EEXIST));
        assert!(!referent.exists());
    }

    #[test]
    fn a_descriptor_positioned_past_the_start_still_copies_and_reads_the_whole_file() {
        use std::io::{Seek, SeekFrom};
        let (dir, parent) = scratch();
        let path = write(&dir, "positioned", "0123456789", 0o644);
        let mut file = File::open(&path).unwrap();
        file.seek(SeekFrom::Start(6)).unwrap();
        take(&file, &parent, "positioned.copy", 1 << 20).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("positioned.copy")).unwrap(), "0123456789");
        assert_eq!(read_limited(&file, 100).unwrap(), b"0123456789");
    }

    #[test]
    fn the_largest_limits_do_not_overflow() {
        let (dir, _parent) = scratch();
        let path = write(&dir, "small", "small", 0o644);
        let file = File::open(&path).unwrap();
        assert_eq!(read_limited(&file, usize::MAX).unwrap(), b"small");
        let mut copied = Vec::new();
        assert_eq!(copy_from_start(&file, u64::MAX, &mut copied).unwrap(), 5);
        assert_eq!(copied, b"small");
    }

    #[test]
    fn copies_are_bounded() {
        let (dir, parent) = scratch();
        let path = write(&dir, "large", "0123456789", 0o644);
        let error = take(&File::open(&path).unwrap(), &parent, "large.copy", 9).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    }
}
