//! Browse, preview and search one project folder without leaving it: no links are followed, no
//! other filesystem is entered and only regular files are opened. Results are the JSON the desktop
//! renders. On macOS the work runs in the Seatbelt-confined `omgui-files` helper (see `helper`).

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::collections::{BinaryHeap, VecDeque};
use std::fs::File;
use std::io::{self, Read};
#[cfg(not(target_os = "macos"))]
use std::path::Path;

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
// Linux's Root also confines the Git diff snapshot in the addon. Elsewhere it stays private: on macOS
// only the sandboxed helper reads through it.
#[cfg(target_os = "linux")]
pub use platform::Root;
#[cfg(any(target_os = "macos", windows))]
use platform::Root;

#[cfg(target_os = "macos")]
pub mod helper;
#[cfg(target_os = "macos")]
pub mod sandbox;
#[cfg(target_os = "macos")]
pub use helper::{inspect, search};

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_ENTRIES: usize = 1024;
const MAX_SCANNED: usize = 4096;
const MAX_PATH_BYTES: usize = 4096;
const MAX_SEARCH_QUERY_BYTES: usize = 1024;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const MAX_SEARCH_SCANNED: usize = 8192;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const MAX_SEARCH_DIRECTORIES: usize = 256;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const MAX_SEARCH_DEPTH: usize = 16;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const MAX_SEARCH_RESULTS: usize = 64;

/// The response for a project folder that can't be opened, for both listings and searches.
pub const UNAVAILABLE: &str = r#"{"status":"unavailable"}"#;

// Deserialize lets the macOS client accept only a well-formed reply of the kind it asked for.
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
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Complete { paths: Vec<String> },
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Partial { paths: Vec<String>, limit: SearchLimit },
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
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
    /// Return false when no further entries should be inspected.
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

/// Whether `segments` name a project-relative folder, or a file when `read` is set.
fn valid_path(segments: &[String], read: bool) -> bool {
    (!read || !segments.is_empty()) && segments.len() <= 64
        && segments.iter().all(|name| valid_segment(name))
        && segments.iter().map(|name| name.len() + 1).sum::<usize>() <= MAX_PATH_BYTES
}

/// Whether `query` is a search query rather than an absolute path, traversal or stream name.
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

/// Lists a folder of the project (`read` unset) or previews one of its files, in this process.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn inspect_root(root: &Root, segments: &[String], read: bool) -> String {
    let result = if read {
        root.file(segments).and_then(read_text).unwrap_or(ProjectFiles::Inaccessible)
    } else {
        let mut remaining = MAX_SCANNED;
        root.list(segments, &mut remaining).map(Listing::finish).unwrap_or(if segments.is_empty() {
            ProjectFiles::Unavailable
        } else {
            ProjectFiles::Inaccessible
        })
    };
    to_json(&result)
}

/// Lists a folder of the project at `root` (`read` unset) or previews one of its files.
/// `None` if `segments` aren't a project-relative path.
#[cfg(any(target_os = "linux", windows))]
pub fn inspect(root: &Path, segments: &[String], read: bool) -> Option<String> {
    valid_path(segments, read).then(|| {
        Root::open(root).map_or_else(|_| UNAVAILABLE.to_owned(), |root| inspect_root(&root, segments, read))
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn inspect(_: &Path, segments: &[String], read: bool) -> Option<String> {
    valid_path(segments, read).then(|| UNAVAILABLE.to_owned())
}

/// Ranks the project's files whose relative path matches `query`, in this process.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn search_root(root: &Root, query: &str) -> String {
    let query = query.to_lowercase();
    let scoped_folder = query.rsplit_once('/').map(|(folder, _)| folder);
    let mut pending = VecDeque::<Vec<String>>::from([Vec::new()]);
    let mut directories_left = MAX_SEARCH_DIRECTORIES - 1;
    let mut remaining = MAX_SEARCH_SCANNED;
    let mut matches = BinaryHeap::<(u8, String)>::new();
    let mut traversal_limited = false;
    let mut results_limited = false;

    while let Some(segments) = pending.pop_front() {
        if remaining == 0 {
            traversal_limited = true;
            break;
        }
        let mut listing = match root.list(&segments, &mut remaining) {
            Ok(listing) => listing,
            Err(_) if segments.is_empty() => return to_json(&SearchResult::Unavailable),
            Err(_) => {
                traversal_limited = true;
                continue;
            }
        };
        traversal_limited |= listing.truncated;
        listing.sort();
        let mut path = segments.join("/");
        if !path.is_empty() {
            path.push('/');
        }
        let prefix_len = path.len();

        for Entry { name, kind } in listing.entries {
            if kind == EntryKind::Directory {
                if matches!(name.as_str(), ".git" | ".hg" | ".svn" | "node_modules" | ".venv" | "__pycache__")
                    || (segments.is_empty() && name == "target")
                {
                    continue;
                }
                if let Some(folder) = scoped_folder {
                    path.truncate(prefix_len);
                    path.push_str(&name);
                    let directory = path.to_lowercase();
                    if directory != folder
                        && !folder.strip_prefix(directory.as_str()).is_some_and(|tail| tail.starts_with('/'))
                        && !directory.strip_prefix(folder).is_some_and(|tail| tail.starts_with('/'))
                    {
                        continue;
                    }
                }
                if directories_left == 0 || segments.len() == MAX_SEARCH_DEPTH || prefix_len + name.len() + 1 > MAX_PATH_BYTES {
                    traversal_limited = true;
                } else {
                    directories_left -= 1;
                    let mut child = Vec::with_capacity(segments.len() + 1);
                    child.extend(segments.iter().cloned());
                    child.push(name);
                    pending.push_back(child);
                }
                continue;
            }
            if prefix_len + name.len() + 1 > MAX_PATH_BYTES {
                traversal_limited = true;
                continue;
            }

            path.truncate(prefix_len);
            path.push_str(&name);
            let rank = if query.is_empty() {
                0
            } else {
                let folded = path.to_lowercase();
                let basename = folded.rsplit('/').next().unwrap_or(&folded);
                if basename == query || folded == query {
                    0
                } else if basename.starts_with(&query) || folded.starts_with(&query) {
                    1
                } else if folded.contains(&query) {
                    2
                } else {
                    continue;
                }
            };
            if matches.len() == MAX_SEARCH_RESULTS {
                results_limited = true;
                if matches.peek().is_some_and(|(worst_rank, worst_path)| {
                    (rank, path.as_str()) >= (*worst_rank, worst_path.as_str())
                }) {
                    continue;
                }
                matches.pop();
            }
            matches.push((rank, path.clone()));
        }
    }

    let paths = matches.into_sorted_vec().into_iter().map(|(_, path)| path).collect();
    to_json(&if traversal_limited {
        SearchResult::Partial { paths, limit: SearchLimit::Traversal }
    } else if results_limited {
        SearchResult::Partial { paths, limit: SearchLimit::Results }
    } else {
        SearchResult::Complete { paths }
    })
}

/// Ranks the files of the project at `root` whose relative path matches `query`.
/// `None` if `query` isn't a search query.
#[cfg(any(target_os = "linux", windows))]
pub fn search(root: &Path, query: &str) -> Option<String> {
    valid_search_query(query).then(|| {
        Root::open(root).map_or_else(|_| UNAVAILABLE.to_owned(), |root| search_root(&root, query))
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn search(_: &Path, query: &str) -> Option<String> {
    valid_search_query(query).then(|| UNAVAILABLE.to_owned())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;

    fn parse(json: String) -> Value {
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn browsing_sorts_folders_first_and_limits_file_previews() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let src = path.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(path.join("README"), "Intro").unwrap();
        fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
        let data = File::create(src.join("data")).unwrap();
        data.set_len(MAX_FILE_BYTES as u64).unwrap();
        let root = Root::open(&path).unwrap();
        assert_eq!(parse(inspect_root(&root, &[], false)), json!({
            "status": "directory", "truncated": false,
            "entries": [{"kind":"directory","name":"src"}, {"kind":"file","name":"README"}]
        }));
        let preview = |name: &str| parse(inspect_root(&root, &["src".into(), name.into()], true));
        assert_eq!(preview("main.rs"), json!({"status":"text","text":"fn main() {}\n"}));
        assert_eq!(preview("data"), json!({"status":"binary"}));
        data.set_len(MAX_FILE_BYTES as u64 + 1).unwrap();
        assert_eq!(preview("data"), json!({"status":"tooLarge"}));
        assert_eq!(preview("missing"), json!({"status":"inaccessible"}));
    }

    #[test]
    fn search_ranks_exact_names_above_prefixes_and_skips_dependency_trees() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        for dir in ["src", "node_modules"] {
            fs::create_dir(path.join(dir)).unwrap();
        }
        for file in ["src/Main", "main.rs", "domain.rs", "node_modules/main"] {
            fs::write(path.join(file), "").unwrap();
        }
        // One Root per request, as callers use it: a Windows root handle keeps its listing position.
        let search = |query: &str| parse(search_root(&Root::open(&path).unwrap(), query));
        assert_eq!(search("MAIN"), json!({
            "status":"complete", "paths":["src/Main", "main.rs", "domain.rs"]
        }));
        assert_eq!(search("src/ma")["paths"], json!(["src/Main"]));
        for i in 0..MAX_SEARCH_RESULTS {
            fs::write(path.join(format!("main-{i:02}")), "").unwrap();
        }
        let limited = search("main");
        assert_eq!(limited["status"], "partial");
        assert_eq!(limited["limit"], "results");
        assert_eq!(limited["paths"].as_array().unwrap().len(), MAX_SEARCH_RESULTS);
        assert_eq!(limited["paths"][0], "src/Main");
    }
}
