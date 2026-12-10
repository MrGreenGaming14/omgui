use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use napi::{Error, Result};
use napi_derive::napi;
use serde::Serialize;

#[cfg(target_os = "linux")]
#[path = "project_files_linux.rs"]
mod platform;
#[cfg(target_os = "linux")]
pub(crate) use platform::Root;
#[cfg(windows)]
#[path = "project_files_windows.rs"]
mod platform;
#[cfg(windows)]
use platform::Root;

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_ENTRIES: usize = 1024;
const MAX_SCANNED: usize = 4096;

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum ProjectFiles {
    Unavailable,
    Inaccessible,
    Directory { entries: Vec<Entry>, truncated: bool },
    Text { text: String },
    Binary,
    TooLarge,
}

#[derive(Debug, Serialize)]
struct Entry {
    name: String,
    kind: EntryKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
enum EntryKind {
    Directory,
    File,
}

#[derive(Default)]
struct Listing {
    entries: Vec<Entry>,
    scanned: usize,
    truncated: bool,
}

impl Listing {
    /// Return false when no further entries should be inspected.
    fn visit(&mut self) -> bool {
        self.scanned += 1;
        self.truncated = self.scanned > MAX_SCANNED || self.entries.len() == MAX_ENTRIES;
        !self.truncated
    }

    fn add(&mut self, name: &str, kind: EntryKind) {
        if valid_segment(name) {
            self.entries.push(Entry { name: name.to_owned(), kind });
        }
    }

    fn finish(mut self) -> ProjectFiles {
        self.entries.sort_unstable_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
        ProjectFiles::Directory { entries: self.entries, truncated: self.truncated }
    }
}

fn valid_segment(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && name != "." && name != ".."
        && !name.chars().any(|ch| matches!(ch, '/' | '\\' | ':') || ch.is_control())
}

fn valid_path(segments: &[String], read: bool) -> bool {
    (!read || !segments.is_empty()) && segments.len() <= 64
        && segments.iter().all(|name| valid_segment(name))
        && segments.iter().map(|name| name.len() + 1).sum::<usize>() <= 4096
}

fn read_text(file: File) -> io::Result<ProjectFiles> {
    let size = file.metadata()?.len();
    if size > MAX_FILE_BYTES as u64 {
        return Ok(ProjectFiles::TooLarge);
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take((MAX_FILE_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Ok(ProjectFiles::TooLarge);
    }
    match String::from_utf8(bytes) {
        Ok(text) if !text.chars().any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r' | '\x0c')) => {
            Ok(ProjectFiles::Text { text })
        }
        _ => Ok(ProjectFiles::Binary),
    }
}

#[cfg(any(target_os = "linux", windows))]
fn inspect(root: &Path, segments: &[String], read: bool) -> ProjectFiles {
    let Ok(root) = Root::open(root) else { return ProjectFiles::Unavailable };
    if read {
        root.file(segments).and_then(read_text).unwrap_or(ProjectFiles::Inaccessible)
    } else {
        root.list(segments).map(Listing::finish).unwrap_or(if segments.is_empty() {
            ProjectFiles::Unavailable
        } else {
            ProjectFiles::Inaccessible
        })
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn inspect(_: &Path, _: &[String], _: bool) -> ProjectFiles {
    ProjectFiles::Unavailable
}

#[napi]
async fn project_files(root: String, segments: Vec<String>, read: bool) -> Result<String> {
    // IPC already checks these. Keep the native capability safe when called directly too.
    if !valid_path(&segments, read) {
        return Err(Error::from_reason("Invalid project file path"));
    }
    let result = tokio::task::spawn_blocking(move || inspect(Path::new(&root), &segments, read)).await
        .map_err(|_| Error::from_reason("Could not inspect project files"))?;
    serde_json::to_string(&result).map_err(|_| Error::from_reason("Could not return project files"))
}
