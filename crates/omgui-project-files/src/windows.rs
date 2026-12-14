use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, Prefix};
use std::ptr::{null, null_mut};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
};
use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE, UNICODE_STRING};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    FILE_TYPE_DISK, FileIdBothDirectoryInfo, GetDriveTypeW, GetFileInformationByHandleEx, GetFileType,
    OPEN_EXISTING, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};

use super::{EntryKind, Listing, valid_path};

// ntdef.h OBJECT_ATTRIBUTES flags. OBJ_DONT_REPARSE is enforced during the open.
const OBJ_CASE_INSENSITIVE: u32 = 0x0040;
const OBJ_DONT_REPARSE: u32 = 0x1000;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const NOT_ORDINARY: u32 = FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE;
// ntstatus.h: an absent name is absence, not a redirect, so the diff viewer can tell them apart.
const NAME_NOT_FOUND: i32 = 0xC000_0034u32 as i32;
const PATH_NOT_FOUND: i32 = 0xC000_003Au32 as i32;

pub struct Root(Vec<File>);

impl Root {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else { return invalid() };
        let (Prefix::Disk(disk) | Prefix::VerbatimDisk(disk)) = prefix.kind() else { return invalid() };
        if components.next() != Some(Component::RootDir) {
            return invalid();
        }
        // Only a local DOS volume can supply the first capability; do not open UNC or device namespaces.
        let drive = [u16::from(disk), b':' as u16, b'\\' as u16, 0];
        // SAFETY: the volume name is a valid NUL-terminated UTF-16 string; all optional pointers are null.
        let handle = unsafe {
            if !matches!(GetDriveTypeW(drive.as_ptr()), DRIVE_FIXED | DRIVE_REMOVABLE) {
                return invalid();
            }
            CreateFileW(drive.as_ptr(), FILE_TRAVERSE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
                SHARE, null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, null_mut())
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateFileW gave us ownership of a valid handle.
        let volume = unsafe { File::from_raw_handle(handle) };
        check_kind(&volume, true)?;
        let mut parents = vec![volume];
        let mut components = components.peekable();
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else { return invalid() };
            parents.push(open_child(parents.last().unwrap(), name, true, components.peek().is_none())?);
        }
        Ok(Self(parents))
    }

    fn target(&self, segments: &[String], directory: bool) -> io::Result<File> {
        let Some((last, ancestors)) = segments.split_last() else {
            return self.0.last().unwrap().try_clone();
        };
        // Hold all directory handles without FILE_SHARE_DELETE until the target is open.
        // Windows then forbids renaming any of these directories out of the confined tree mid-walk.
        let mut parents = Vec::with_capacity(ancestors.len());
        let root = self.0.last().unwrap();
        for segment in ancestors {
            parents.push(open_child(parents.last().unwrap_or(root), OsStr::new(segment), true, false)?);
        }
        open_child(parents.last().unwrap_or(root), OsStr::new(last), directory, directory)
    }

    pub(super) fn file(&self, segments: &[String]) -> io::Result<File> {
        self.target(segments, false)
    }

    /// Opens a descendant for the addon's Git diff snapshot, which cannot reopen a handle by name.
    /// Links are refused at every component, as for browsing, and the whole path is validated first.
    pub fn open_relative(&self, segments: &[String], directory: bool) -> io::Result<File> {
        if !valid_path(segments, !directory) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.target(segments, directory)
    }

    pub(super) fn list(&self, segments: &[String], remaining: &mut usize) -> io::Result<Listing> {
        let mut listing = Listing::default();
        enumerate(self.target(segments, true)?, |name, directory, redirect| {
            if !listing.visit(remaining) {
                return Ok(false);
            }
            if let Some(name) = name.filter(|_| !redirect) {
                listing.add(&name, if directory { EntryKind::Directory } else { EntryKind::File });
            }
            Ok(true)
        })?;
        Ok(listing)
    }

    /// Diff needs to distinguish redirected entries from ordinary directories and files.
    pub fn diff_entries(&self, segments: &[String], limit: usize) -> io::Result<Vec<(String, bool, bool)>> {
        let mut entries = Vec::new();
        enumerate(self.open_relative(segments, true)?, |name, directory, redirect| {
            let name = name.ok_or(io::ErrorKind::InvalidData)?;
            if name == "." || name == ".." {
                return Ok(true);
            }
            if entries.len() >= limit {
                return Err(io::Error::other("This project exceeds the diff viewer’s traversal limit."));
            }
            if !super::valid_segment(&name) || name.ends_with([' ', '.']) {
                return invalid();
            }
            entries.push((name, directory, redirect));
            Ok(true)
        })?;
        Ok(entries)
    }
}

fn invalid<T>() -> io::Result<T> {
    Err(io::ErrorKind::InvalidInput.into())
}

fn check_kind(file: &File, directory: bool) -> io::Result<()> {
    // SAFETY: this borrowed handle stays valid throughout GetFileType.
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
        return invalid();
    }
    let flags = file.metadata()?.file_attributes();
    if flags & NOT_ORDINARY != 0 || (flags & FILE_ATTRIBUTE_DIRECTORY != 0) != directory {
        return invalid();
    }
    Ok(())
}

fn open_child(parent: &File, name: &OsStr, directory: bool, list: bool) -> io::Result<File> {
    let mut name: Vec<_> = name.encode_wide().collect();
    let length = u16::try_from(name.len() * 2).map_err(|_| io::ErrorKind::InvalidInput)?;
    let name = UNICODE_STRING { Length: length, MaximumLength: length, Buffer: name.as_mut_ptr() };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_DONT_REPARSE | OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let access = FILE_READ_ATTRIBUTES | SYNCHRONIZE | if directory {
        FILE_TRAVERSE | if list { FILE_LIST_DIRECTORY } else { 0 }
    } else {
        FILE_READ_DATA
    };
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT
        | if directory { FILE_DIRECTORY_FILE } else { FILE_NON_DIRECTORY_FILE };
    let mut handle = null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the parent handle, strings and status buffers are live and correctly sized;
    // this is a synchronous lookup of an existing, single-component name, not a device path.
    let result = unsafe { NtCreateFile(&mut handle, access, &attrs, &mut status, null(), 0, SHARE,
        FILE_OPEN, options, null(), 0) };
    if result < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return if matches!(result, NAME_NOT_FOUND | PATH_NOT_FOUND) {
            Err(io::ErrorKind::NotFound.into())
        } else {
            invalid()
        };
    }
    // SAFETY: NtCreateFile succeeded and transferred ownership of its handle.
    let file = unsafe { File::from_raw_handle(handle) };
    check_kind(&file, directory)?;
    Ok(file)
}

fn enumerate(file: File, mut visit: impl FnMut(Option<String>, bool, bool) -> io::Result<bool>) -> io::Result<()> {
    const NAME: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    const NAME_LEN: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength);
    const ATTRS: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileAttributes);
    // FILE_ID_BOTH_DIR_INFO requires 8-byte aligned storage.
    let mut buffer = [0u64; 2048];
    let size = size_of_val(&buffer);
    loop {
        // SAFETY: the buffer is aligned, fully initialized and owned by this function.
        if unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FileIdBothDirectoryInfo,
            buffer.as_mut_ptr().cast(), size as u32) } == 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) { Ok(()) } else { Err(error) };
        }
        // SAFETY: the buffer is initialized and may be read as bytes until the next system call.
        let mut entry = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size) };
        loop {
            if entry.len() < NAME {
                return invalid();
            }
            let field = |offset| u32::from_ne_bytes(entry[offset..offset + 4].try_into().unwrap());
            let next = field(0) as usize;
            let length = field(NAME_LEN) as usize;
            let attrs = field(ATTRS);
            let limit = if next == 0 { entry.len() } else { next.min(entry.len()) };
            if length % 2 != 0 || NAME.checked_add(length).is_none_or(|end| end > limit) {
                return invalid();
            }
            let units = entry[NAME..NAME + length].chunks_exact(2).map(|pair| u16::from_ne_bytes([pair[0], pair[1]]));
            let name = char::decode_utf16(units).collect::<Result<String, _>>().ok();
            if !visit(name, attrs & FILE_ATTRIBUTE_DIRECTORY != 0, attrs & NOT_ORDINARY != 0)? {
                return Ok(());
            }
            if next == 0 {
                break;
            }
            entry = &entry[next..];
        }
    }
}
