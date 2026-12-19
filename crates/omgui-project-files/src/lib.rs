mod platform;

pub use platform::*;

use std::fs::File;
use std::io::{self, Read};

use serde::{Deserialize, Serialize};

pub const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_ENTRIES: usize = 1024;
const MAX_SCANNED: usize = 4096;
const MAX_PATH_BYTES: usize = 4096;
const MAX_SEARCH_QUERY_BYTES: usize = 1024;

pub const UNAVAILABLE: &str = r#"{"status":"unavailable"}"#;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum ProjectFiles {
    Unavailable,
    Inaccessible,
    Directory { entries: Vec<Entry>, truncated: bool },
    Text { text: String },
    Binary,
    TooLarge,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum SearchResult {
    Unavailable,
    Complete { paths: Vec<String> },
    Partial { paths: Vec<String>, limit: SearchLimit },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SearchLimit { Traversal, Results }

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    name: String,
    kind: EntryKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
    fn visit(&mut self, remaining: &mut usize) -> bool {
        if *remaining == 0 || self.scanned == MAX_SCANNED || self.entries.len() == MAX_ENTRIES {
            self.truncated = true;
            return false;
        }
        *remaining -= 1;
        self.scanned += 1;
        true
    }

    fn add(&mut self, name: &str, kind: EntryKind) {
        if valid_segment(name) {
            self.entries.push(Entry { name: name.to_owned(), kind });
        }
    }

    fn sort(&mut self) {
        self.entries.sort_unstable_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
    }

    fn finish(mut self) -> ProjectFiles {
        self.sort();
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
        && segments.iter().map(|name| name.len() + 1).sum::<usize>() <= MAX_PATH_BYTES
}

fn valid_search_query(query: &str) -> bool {
    query.len() <= MAX_SEARCH_QUERY_BYTES
        && !query.starts_with('/')
        && !query.chars().any(|ch| matches!(ch, '\\' | ':') || ch.is_control())
        && !query.split('/').any(|part| matches!(part, "." | ".."))
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("project file results always serialize")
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
