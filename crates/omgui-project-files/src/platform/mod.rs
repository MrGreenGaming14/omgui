#[cfg(not(target_os = "macos"))]
use crate::{UNAVAILABLE, valid_path, valid_search_query};
#[cfg(not(target_os = "macos"))]
use std::path::Path;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod native;
#[cfg(any(target_os = "linux", windows))]
pub use native::Root;
#[cfg(target_os = "macos")]
use native::Root;

#[cfg(target_os = "macos")]
pub mod diff;
#[cfg(target_os = "macos")]
pub mod helper;
#[cfg(target_os = "macos")]
pub mod sandbox;
#[cfg(target_os = "macos")]
pub use helper::{inspect, search};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[path = "../operations.rs"]
mod operations;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use operations::{inspect_root, search_root};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use operations::MAX_SEARCH_RESULTS;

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
