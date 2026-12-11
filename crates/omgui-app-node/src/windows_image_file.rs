//! Open an image on a local volume without resolving junctions or symlinks.
//! `FILE_FLAG_OPEN_REPARSE_POINT` alone would only protect the final component.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, Prefix};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{FILE_NON_DIRECTORY_FILE, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile};
use windows_sys::Win32::Foundation::{OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, UNICODE_STRING};
use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    FILE_TYPE_DISK, GetDriveTypeW, GetFileInformationByHandle, GetFileType, SYNCHRONIZE};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE};

pub(crate) fn open(root: &Path, relative: &Path) -> io::Result<File> {
    open_with_sharing(root, relative, FILE_SHARE_READ)
}

// OMP appends to the live journal and atomically replaces it on rewrite.
pub(crate) fn open_for_history(root: &Path, relative: &Path) -> io::Result<File> {
    open_with_sharing(root, relative, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
}

fn open_with_sharing(root: &Path, relative: &Path, sharing: u32) -> io::Result<File> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let mut parts = root.components();
    let Some(Component::Prefix(prefix)) = parts.next() else { return Err(denied()) };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else { return Err(denied()) };
    if parts.next() != Some(Component::RootDir) || parts.clone().next().is_none() || relative.as_os_str().is_empty() {
        return Err(denied());
    }
    // Build a relative NT name, not a Win32 device name, UNC target, or NTFS stream.
    let mut wide = Vec::new();
    for part in parts.chain(relative.components()) {
        if part == Component::CurDir { continue; }
        let Component::Normal(name) = part else { return Err(denied()) };
        if !wide.is_empty() { wide.push(b'\\' as u16); }
        for unit in name.encode_wide() {
            if unit < 32 || matches!(unit, 47 | 58 | 92) { return Err(denied()); }
            wide.push(unit);
        }
    }
    let length = u16::try_from(wide.len() * 2).map_err(|_| denied())?;
    let drive_name = [u16::from(drive), b':' as u16, b'\\' as u16, 0];
    // SAFETY: drive_name is a NUL-terminated drive root, never user-controlled UNC syntax.
    if !matches!(unsafe { GetDriveTypeW(drive_name.as_ptr()) }, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) {
        return Err(denied());
    }
    let volume = OpenOptions::new().access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(format!("{}:\\", char::from(drive)))?;
    let name = UNICODE_STRING {Length: length, MaximumLength: length, Buffer: wide.as_mut_ptr()};
    let attributes = OBJECT_ATTRIBUTES {Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: volume.as_raw_handle(), ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE, ..Default::default()};
    let mut handle = std::ptr::null_mut();
    // SAFETY: volume, name and its backing buffer stay live through this synchronous open.
    // OBJ_DONT_REPARSE applies to every component, including ancestors of the session root.
    let status = unsafe { NtOpenFile(&mut handle, FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        &attributes, &mut IO_STATUS_BLOCK::default(), sharing, FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT) };
    if status < 0 {
        return Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32));
    }
    // SAFETY: NtOpenFile transferred ownership; inspect only this handle, never reopen by name.
    let file = unsafe { File::from_raw_handle(handle) };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK || unsafe { GetFileInformationByHandle(handle, &mut info) } == 0
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || info.nNumberOfLinks != 1 {
        return Err(denied());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Read};

    #[test]
    fn reads_the_scoped_file_but_not_parent_paths_streams_or_hardlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("session");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("diagram.png"), b"inside").unwrap();
        let mut contents = String::new();
        open(&root, Path::new("diagram.png")).unwrap().read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "inside");
        let outside = temp.path().join("private.png");
        fs::write(&outside, b"outside").unwrap();
        fs::hard_link(&outside, root.join("alias.png")).unwrap();
        for target in [Path::new("../private.png"), &outside, Path::new("alias.png"), Path::new("diagram.png:hidden")] {
            assert!(open(&root, target).is_err());
        }
    }

    #[test]
    fn history_reader_allows_a_rename_but_keeps_reading_the_open_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let journal = root.join("session.jsonl");
        fs::write(&journal, b"original").unwrap();
        let mut file = open_for_history(root, Path::new("session.jsonl")).unwrap();
        fs::rename(&journal, root.join("previous.jsonl")).unwrap();
        fs::write(&journal, b"replacement").unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "original");
    }
}
