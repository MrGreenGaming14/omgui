use super::Root;
use crate::{Entry, EntryKind, Listing, MAX_PATH_BYTES, MAX_SCANNED, ProjectFiles, SearchLimit, SearchResult, read_text, to_json};
use std::collections::{BinaryHeap, VecDeque};

const MAX_SEARCH_SCANNED: usize = 8192;
const MAX_SEARCH_DIRECTORIES: usize = 256;
const MAX_SEARCH_DEPTH: usize = 16;
pub const MAX_SEARCH_RESULTS: usize = 64;

pub(super) fn inspect_root(root: &Root, segments: &[String], read: bool) -> String {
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

pub(super) fn search_root(root: &Root, query: &str) -> String {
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
