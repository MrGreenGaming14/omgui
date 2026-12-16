use crate::wire::WireEntry;
use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, Prefix};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_DISPOSITION_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT,
    FileDispositionInformation, FileRenameInformation, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE, NTSTATUS, STATUS_ACCESS_DENIED, STATUS_FILE_IS_A_DIRECTORY,
    STATUS_IO_REPARSE_TAG_NOT_HANDLED, STATUS_NOT_A_DIRECTORY, STATUS_OBJECT_NAME_COLLISION,
    STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND,
    STATUS_REPARSE_POINT_ENCOUNTERED, STATUS_SHARING_VIOLATION, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_TYPE_DISK,
    FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FileIdBothDirectoryInfo, GetFileInformationByHandleEx, GetFileType,
    GetFinalPathNameByHandleW, OPEN_EXISTING, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

const OBJ_CASE_INSENSITIVE: u32 = 0x0040;
const OBJ_DONT_REPARSE: u32 = 0x1000;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const NOT_ORDINARY: u32 = FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE;
const DIR_READ: u32 = FILE_TRAVERSE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const DIR_WRITE: u32 = DIR_READ | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_DELETE_CHILD;
const DIR_CREATE: u32 = DIR_WRITE | DELETE;
const FILE_READ_ACCESS: u32 = FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const FILE_WRITE_ACCESS: u32 =
    FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | DELETE | SYNCHRONIZE;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub(super) struct Root {
    handle: File,
    final_path: Vec<u16>,
}

impl Root {
    pub(super) fn open(path: &Path, write: bool) -> io::Result<Self> {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not an absolute path"));
        };
        let (Prefix::Disk(disk) | Prefix::VerbatimDisk(disk)) = prefix.kind() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a local drive path"));
        };
        if components.next() != Some(Component::RootDir) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not an absolute path"));
        }
        let drive = [u16::from(disk), b':' as u16, b'\\' as u16, 0];
        let handle = unsafe {
            CreateFileW(
                drive.as_ptr(),
                DIR_READ,
                SHARE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let volume = unsafe { File::from_raw_handle(handle) };
        check_kind(&volume, true)?;
        let mut parts = Vec::new();
        for component in components {
            match component {
                Component::Normal(name) => {
                    let Some(name) = name.to_str() else {
                        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path"));
                    };
                    parts.push(name.to_owned());
                }
                Component::CurDir => {}
                _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path")),
            }
        }
        let mut root = Self { handle: volume, final_path: Vec::new() };
        for (index, part) in parts.iter().enumerate() {
            let is_last = index + 1 == parts.len();
            let access = if is_last && write { DIR_WRITE } else { DIR_READ };
            let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_DIRECTORY_FILE;
            let next = nt_create(&root.handle, part, access, FILE_OPEN, options, 0)?;
            check_kind(&next, true)?;
            root.handle = next;
        }
        root.final_path = final_path(&root.handle)?;
        root.check_inside(&root.handle)?;
        Ok(root)
    }

    pub(super) fn validate(&self, rel: &[String], write: bool) -> io::Result<Option<u64>> {
        if rel.is_empty() {
            if write {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "name a file to write"));
            }
            return Ok(Some(0));
        }
        let (last, parents) = rel.split_last().unwrap();
        let mut current = self.handle.try_clone()?;
        for part in parents {
            match open_dir_child(&current, part, write, self) {
                Ok(next) => current = next,
                Err(err) if err.kind() == io::ErrorKind::NotFound && write => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        match open_entry_info(&current, last)? {
            Some((attrs, len)) => {
                if write {
                    if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                        return Err(folder_error());
                    }
                    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        return Err(link_error());
                    }
                    Ok(None)
                } else if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    Ok(Some(0))
                } else {
                    Ok(Some(len))
                }
            }
            None if write => Ok(None),
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }

    pub(super) fn list(&self, rel: &[String], max_entries: usize, max_bytes: usize) -> io::Result<Vec<WireEntry>> {
        let dir = self.open_dirs(rel, false)?;
        let mut entries = Vec::new();
        let mut bytes = 0usize;
        enumerate(&dir, |name, directory, redirect, size| {
            if redirect {
                return Ok(true);
            }
            let Some(name) = name else { return Ok(true) };
            if name == "." || name == ".." {
                return Ok(true);
            }
            let next_bytes = bytes.checked_add(name.len().saturating_add(32)).ok_or_else(list_too_large)?;
            if entries.len() >= max_entries || next_bytes > max_bytes {
                return Err(list_too_large());
            }
            bytes = next_bytes;
            entries.push(WireEntry { name, dir: directory, size: if directory { 0 } else { size } });
            Ok(true)
        })?;
        self.check_inside(&dir)?;
        entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(entries)
    }

    pub(super) fn read(&self, rel: &[String], max: u64) -> io::Result<Vec<u8>> {
        let Some((name, parents)) = rel.split_last() else { return Err(not_file_error()) };
        let parent = self.open_dirs(parents, false)?;
        let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE;
        let file = match nt_create(&parent, name, FILE_READ_ACCESS, FILE_OPEN, options, 0) {
            Ok(file) => file,
            Err(err) if is_directory_error(&err) => return Err(not_file_error()),
            Err(err) => return Err(err),
        };
        check_kind(&file, false)?;
        self.check_inside(&file)?;
        let size = file.metadata()?.len();
        if size > max {
            return Err(too_big_error());
        }
        let mut file = file;
        let mut bytes = Vec::with_capacity(size as usize);
        let mut limited = (&mut file).take(max.saturating_add(1));
        limited.read_to_end(&mut bytes).map_err(io::Error::from)?;
        drop(limited);
        if bytes.len() as u64 > max {
            return Err(too_big_error());
        }
        self.check_inside(&parent)?;
        self.check_inside(&file)?;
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
        let mut current = self.handle.try_clone()?;
        let mut existing = 0usize;
        for (index, part) in parents.iter().enumerate() {
            match open_dir_child(&current, part, true, self) {
                Ok(next) => {
                    current = next;
                    existing = index + 1;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                Err(err) => return Err(err),
            }
        }
        self.check_inside(&current)?;
        before_commit()?;
        let mut created: Vec<File> = Vec::new();
        let setup_result = {
            let mut setup = || -> io::Result<(File, String)> {
                for part in &parents[existing..] {
                    match create_dir_child(&current, part, self) {
                        Ok((next, made)) => {
                            if made {
                                match next.try_clone() {
                                    Ok(clone) => created.push(clone),
                                    Err(err) => {
                                        let _ = delete_handle(&next);
                                        return Err(err);
                                    }
                                }
                            }
                            current = next;
                        }
                        Err(err) => return Err(err),
                    }
                }
                self.check_inside(&current)?;
                for _ in 0..64 {
                    let candidate = temp_name();
                    match create_temp_file(&current, &candidate, self) {
                        Ok(file) => return Ok((file, candidate)),
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(err) => return Err(err),
                    }
                }
                Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create a staging file"))
            };
            setup()
        };
        let (mut tmp, _tmp_name) = match setup_result {
            Ok(value) => value,
            Err(err) => {
                drop(current);
                rollback_dirs(&mut created);
                return Err(err);
            }
        };
        let mut committed = false;
        let result = (|| -> io::Result<()> {
            tmp.write_all(bytes)?;
            tmp.sync_all()?;
            if let Some((attrs, _)) = open_entry_info(&current, name)? {
                if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    return Err(folder_error());
                }
            }
            before_commit()?;
            self.check_inside(&current)?;
            self.check_inside(&tmp)?;
            if let Some((attrs, _)) = open_entry_info(&current, name)? {
                if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    return Err(folder_error());
                }
            }
            rename_handle(&tmp, &current, name)?;
            committed = true;
            Ok(())
        })();
        if result.is_err() && !committed {
            let _ = delete_handle(&tmp);
            drop(tmp);
            drop(current);
            rollback_dirs(&mut created);
        }
        result
    }

    fn open_dirs(&self, parts: &[String], write: bool) -> io::Result<File> {
        let mut dir = self.handle.try_clone()?;
        for part in parts {
            dir = open_dir_child(&dir, part, write, self)?;
        }
        self.check_inside(&dir)?;
        Ok(dir)
    }

    fn check_inside(&self, file: &File) -> io::Result<()> {
        let path = final_path(file)?;
        if inside_path(&path, &self.final_path) {
            Ok(())
        } else {
            Err(outside_error())
        }
    }
}

fn open_dir_child(parent: &File, name: &str, write: bool, root: &Root) -> io::Result<File> {
    let access = if write { DIR_WRITE } else { DIR_READ };
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_DIRECTORY_FILE;
    let dir = nt_create(parent, name, access, FILE_OPEN, options, 0)?;
    check_kind(&dir, true)?;
    root.check_inside(&dir)?;
    Ok(dir)
}

fn create_dir_child(parent: &File, name: &str, root: &Root) -> io::Result<(File, bool)> {
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_DIRECTORY_FILE;
    match nt_create(parent, name, DIR_CREATE, FILE_CREATE, options, 0) {
        Ok(dir) => {
            if let Err(err) = check_kind(&dir, true).and_then(|_| root.check_inside(&dir)) {
                let _ = delete_handle(&dir);
                return Err(err);
            }
            Ok((dir, true))
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok((open_dir_child(parent, name, true, root)?, false)),
        Err(err) => Err(err),
    }
}

fn create_temp_file(parent: &File, name: &str, root: &Root) -> io::Result<File> {
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE;
    let file = nt_create(parent, name, FILE_WRITE_ACCESS, FILE_CREATE, options, FILE_ATTRIBUTE_NORMAL)?;
    if let Err(err) = check_kind(&file, false).and_then(|_| root.check_inside(&file)) {
        let _ = delete_handle(&file);
        return Err(err);
    }
    Ok(file)
}

fn open_entry_info(parent: &File, name: &str) -> io::Result<Option<(u32, u64)>> {
    let file_options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE;
    match nt_create(parent, name, FILE_READ_ATTRIBUTES | SYNCHRONIZE, FILE_OPEN, file_options, 0) {
        Ok(file) => {
            let attrs = entry_attrs(&file)?;
            let len = file.metadata()?.len();
            Ok(Some((attrs, len)))
        }
        Err(err) if is_directory_error(&err) => {
            let dir_options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_DIRECTORY_FILE;
            let dir = nt_create(parent, name, FILE_READ_ATTRIBUTES | SYNCHRONIZE, FILE_OPEN, dir_options, 0)?;
            let attrs = entry_attrs(&dir)?;
            Ok(Some((attrs, 0)))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn entry_attrs(file: &File) -> io::Result<u32> {
    let attrs = file.metadata()?.file_attributes();
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(link_error());
    }
    if attrs & FILE_ATTRIBUTE_DEVICE != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a disk file"));
    }
    Ok(attrs)
}

fn check_kind(file: &File, directory: bool) -> io::Result<()> {
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a disk file"));
    }
    let attrs = entry_attrs(file)?;
    let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    if is_dir != directory {
        return Err(if directory {
            io::Error::new(io::ErrorKind::InvalidInput, "not a directory")
        } else {
            not_file_error()
        });
    }
    Ok(())
}

fn nt_create(
    parent: &File,
    name: &str,
    access: u32,
    disposition: u32,
    options: u32,
    file_attributes: u32,
) -> io::Result<File> {
    if name.is_empty() || name.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid name"));
    }
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    let length = u16::try_from(wide.len() * 2).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid name"))?;
    let unicode = UNICODE_STRING { Length: length, MaximumLength: length, Buffer: wide.as_mut_ptr() };
    let attrs = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &unicode,
        Attributes: OBJ_DONT_REPARSE | OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let mut handle = null_mut();
    let mut iosb = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtCreateFile(&mut handle, access, &attrs, &mut iosb, null(), file_attributes, SHARE, disposition, options, null(), 0)
    };
    if status < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(status_error(status));
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn delete_handle(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFORMATION { DeleteFile: true };
    let mut iosb = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut iosb,
            (&info as *const FILE_DISPOSITION_INFORMATION).cast::<c_void>(),
            std::mem::size_of::<FILE_DISPOSITION_INFORMATION>() as u32,
            FileDispositionInformation,
        )
    };
    if status < 0 { Err(status_error(status)) } else { Ok(()) }
}

fn rename_handle(file: &File, parent: &File, name: &str) -> io::Result<()> {
    let wide: Vec<u16> = OsStr::new(name).encode_wide().collect();
    if wide.is_empty() || wide.len() * 2 > u32::MAX as usize {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid name"));
    }
    let header = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
    let length = header + wide.len() * 2;
    let mut buffer = vec![0u64; length.div_ceil(8)];
    let ptr = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    unsafe {
        (*ptr).Anonymous.ReplaceIfExists = true;
        (*ptr).RootDirectory = parent.as_raw_handle();
        (*ptr).FileNameLength = (wide.len() * 2) as u32;
        let name_ptr = (ptr as *mut u8).add(header).cast::<u16>();
        std::ptr::copy_nonoverlapping(wide.as_ptr(), name_ptr, wide.len());
    }
    let mut iosb = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtSetInformationFile(file.as_raw_handle(), &mut iosb, ptr as *const c_void, length as u32, FileRenameInformation)
    };
    if status < 0 { Err(status_error(status)) } else { Ok(()) }
}

fn rollback_dirs(created: &mut Vec<File>) {
    while let Some(dir) = created.pop() {
        let _ = delete_handle(&dir);
        drop(dir);
    }
}

fn final_path(file: &File) -> io::Result<Vec<u16>> {
    let needed = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), null_mut(), 0, 0) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    if needed > 32768 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file path is too long"));
    }
    let mut buffer = vec![0u16; needed as usize + 1];
    let written = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buffer.as_mut_ptr(), buffer.len() as u32, 0) };
    if written == 0 {
        return Err(io::Error::last_os_error());
    }
    if written as usize >= buffer.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file path is too long"));
    }
    buffer.truncate(written as usize);
    Ok(buffer)
}

fn inside_path(path: &[u16], root: &[u16]) -> bool {
    if !path.starts_with(root) {
        return false;
    }
    path.len() == root.len()
        || root.last().copied() == Some(b'\\' as u16)
        || path[root.len()] == b'\\' as u16
}

fn enumerate(file: &File, mut visit: impl FnMut(Option<String>, bool, bool, u64) -> io::Result<bool>) -> io::Result<()> {
    const NAME: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    const NAME_LEN: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength);
    const ATTRS: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileAttributes);
    const EOF: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, EndOfFile);
    let mut buffer = [0u64; 2048];
    let size = std::mem::size_of_val(&buffer);
    loop {
        if unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), FileIdBothDirectoryInfo, buffer.as_mut_ptr().cast(), size as u32)
        } == 0
        {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) { Ok(()) } else { Err(error) };
        }
        let mut entry = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size) };
        loop {
            if entry.len() < NAME {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid directory entry"));
            }
            let field = |offset: usize| u32::from_ne_bytes(entry[offset..offset + 4].try_into().unwrap());
            let next = field(0) as usize;
            let length = field(NAME_LEN) as usize;
            let attrs = field(ATTRS);
            let limit = if next == 0 { entry.len() } else { next.min(entry.len()) };
            if length % 2 != 0 || NAME.checked_add(length).is_none_or(|end| end > limit) || EOF + 8 > entry.len() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid directory entry"));
            }
            let units = entry[NAME..NAME + length].chunks_exact(2).map(|pair| u16::from_ne_bytes([pair[0], pair[1]]));
            let name = char::decode_utf16(units).collect::<Result<String, _>>().ok();
            let eof = i64::from_ne_bytes(entry[EOF..EOF + 8].try_into().unwrap());
            let entry_size = if eof > 0 { eof as u64 } else { 0 };
            let directory = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
            let redirect = attrs & NOT_ORDINARY != 0;
            if !visit(name, directory, redirect, entry_size)? {
                return Ok(());
            }
            if next == 0 {
                break;
            }
            entry = &entry[next..];
        }
    }
}

fn temp_name() -> String {
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    format!(".omgui-tmp-{}-{id}", std::process::id())
}

fn status_error(status: NTSTATUS) -> io::Error {
    match status {
        STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND => io::Error::new(io::ErrorKind::NotFound, "not found"),
        STATUS_OBJECT_NAME_COLLISION => io::Error::new(io::ErrorKind::AlreadyExists, "already exists"),
        STATUS_ACCESS_DENIED | STATUS_SHARING_VIOLATION => {
            io::Error::new(io::ErrorKind::PermissionDenied, format!("windows status 0x{:08X}", status as u32))
        }
        STATUS_REPARSE_POINT_ENCOUNTERED | STATUS_IO_REPARSE_TAG_NOT_HANDLED => link_error(),
        STATUS_FILE_IS_A_DIRECTORY => io::Error::new(io::ErrorKind::InvalidInput, "directory"),
        STATUS_NOT_A_DIRECTORY => io::Error::new(io::ErrorKind::InvalidInput, "not a directory"),
        STATUS_OBJECT_NAME_INVALID => io::Error::new(io::ErrorKind::InvalidInput, "invalid name"),
        _ => io::Error::new(io::ErrorKind::Other, format!("windows status 0x{:08X}", status as u32)),
    }
}

fn is_directory_error(err: &io::Error) -> bool { err.kind() == io::ErrorKind::InvalidInput && err.to_string() == "directory" }
fn link_error() -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, "link") }
fn outside_error() -> io::Error { io::Error::new(io::ErrorKind::PermissionDenied, "outside") }
fn folder_error() -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, "folder") }
fn not_file_error() -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, "not a file") }
fn too_big_error() -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, "too_big") }
fn list_too_large() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "listing too large") }
