#[cfg(any(target_os = "linux", windows))]
use std::collections::{BinaryHeap, VecDeque};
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
const MAX_PATH_BYTES: usize = 4096;
const MAX_SEARCH_QUERY_BYTES: usize = 1024;
#[cfg(any(target_os = "linux", windows))]
const MAX_SEARCH_SCANNED: usize = 8192;
#[cfg(any(target_os = "linux", windows))]
const MAX_SEARCH_DIRECTORIES: usize = 256;
#[cfg(any(target_os = "linux", windows))]
const MAX_SEARCH_DEPTH: usize = 16;
#[cfg(any(target_os = "linux", windows))]
const MAX_SEARCH_RESULTS: usize = 64;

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
#[serde(tag = "status", rename_all = "camelCase")]
enum SearchResult {
    Unavailable,
    #[cfg(any(target_os = "linux", windows))]
    Complete { paths: Vec<String> },
    #[cfg(any(target_os = "linux", windows))]
    Partial { paths: Vec<String>, limit: SearchLimit },
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
enum SearchLimit { Traversal, Results }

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
        let mut remaining = MAX_SCANNED;
        root.list(segments, &mut remaining).map(Listing::finish).unwrap_or(if segments.is_empty() {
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

fn valid_search_query(query: &str) -> bool {
    query.len() <= MAX_SEARCH_QUERY_BYTES
        && !query.starts_with('/')
        && !query.chars().any(|ch| matches!(ch, '\\' | ':') || ch.is_control())
        && !query.split('/').any(|part| matches!(part, "." | ".."))
}

#[cfg(any(target_os = "linux", windows))]
fn search(root: &Path, query: &str) -> SearchResult {
    let Ok(root) = Root::open(root) else { return SearchResult::Unavailable };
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
            Err(_) if segments.is_empty() => return SearchResult::Unavailable,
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
    if traversal_limited {
        SearchResult::Partial { paths, limit: SearchLimit::Traversal }
    } else if results_limited {
        SearchResult::Partial { paths, limit: SearchLimit::Results }
    } else {
        SearchResult::Complete { paths }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn search(_: &Path, _: &str) -> SearchResult {
    SearchResult::Unavailable
}

#[napi]
async fn search_project_files(root: String, query: String) -> Result<String> {
    if !valid_search_query(&query) {
        return Err(Error::from_reason("Invalid project file search query"));
    }
    let result = tokio::task::spawn_blocking(move || search(Path::new(&root), &query)).await
        .map_err(|_| Error::from_reason("Could not search project files"))?;
    serde_json::to_string(&result).map_err(|_| Error::from_reason("Could not return project file matches"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::response;
    use serde_json::json;
    #[cfg(any(target_os = "linux", windows))]
    use std::fs;

    #[tokio::test]
    async fn invalid_paths_are_rejected_separately_from_a_missing_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("absent");
        let root = root.to_str().unwrap();
        let read = project_files(root.into(), vec!["..".into(), "outside".into()], true);
        assert_eq!(read.await.unwrap_err().reason, "Invalid project file path");
        let search = search_project_files(root.into(), "src/../outside".into());
        assert_eq!(search.await.unwrap_err().reason, "Invalid project file search query");
        assert_eq!(response(project_files(root.into(), vec![], false).await), json!({"status":"unavailable"}));
        assert_eq!(response(search_project_files(root.into(), "src".into()).await), json!({"status":"unavailable"}));
    }

    #[cfg(any(target_os = "linux", windows))]
    #[tokio::test]
    async fn browsing_sorts_folders_first_and_limits_file_previews() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let src = root.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(root.join("README"), "Intro").unwrap();
        fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
        let data = File::create(src.join("data")).unwrap();
        data.set_len(MAX_FILE_BYTES as u64).unwrap();
        let root = root.to_str().unwrap();
        assert_eq!(response(project_files(root.into(), vec![], false).await), json!({
            "status": "directory", "truncated": false,
            "entries": [{"kind":"directory","name":"src"}, {"kind":"file","name":"README"}]
        }));
        let preview = |name: &str| project_files(root.into(), vec!["src".into(), name.into()], true);
        assert_eq!(response(preview("main.rs").await), json!({"status":"text","text":"fn main() {}\n"}));
        assert_eq!(response(preview("data").await), json!({"status":"binary"}));
        data.set_len(MAX_FILE_BYTES as u64 + 1).unwrap();
        assert_eq!(response(preview("data").await), json!({"status":"tooLarge"}));
        assert_eq!(response(preview("missing").await), json!({"status":"inaccessible"}));
    }

    #[cfg(any(target_os = "linux", windows))]
    #[tokio::test]
    async fn search_ranks_exact_names_above_prefixes_and_skips_dependency_trees() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for dir in ["src", "node_modules"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        for path in ["src/Main", "main.rs", "domain.rs", "node_modules/main"] {
            fs::write(root.join(path), "").unwrap();
        }
        let search = |query: &str| search_project_files(root.to_str().unwrap().into(), query.into());
        assert_eq!(response(search("MAIN").await), json!({
            "status":"complete", "paths":["src/Main", "main.rs", "domain.rs"]
        }));
        assert_eq!(response(search("src/ma").await)["paths"], json!(["src/Main"]));
        for i in 0..MAX_SEARCH_RESULTS {
            fs::write(root.join(format!("main-{i:02}")), "").unwrap();
        }
        let limited = response(search("main").await);
        assert_eq!(limited["status"], "partial");
        assert_eq!(limited["limit"], "results");
        assert_eq!(limited["paths"].as_array().unwrap().len(), MAX_SEARCH_RESULTS);
        assert_eq!(limited["paths"][0], "src/Main");
    }
}
