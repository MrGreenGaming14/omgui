//! Desktop-only file capabilities for the Git diff snapshot; never exposed over renderer IPC.

use napi::{Error, Result};
use napi_derive::napi;

#[cfg(any(target_os = "linux", windows))]
use omgui_project_files::Root;
#[cfg(any(target_os = "linux", windows))]
use std::path::Path;
#[cfg(target_os = "linux")]
use {
    rustix::fs::{AtFlags, CWD, OFlags, linkat},
    std::os::fd::IntoRawFd,
};

#[napi]
pub struct DiffProjectRoot {
    #[cfg(any(target_os = "linux", windows))]
    root: Option<Root>,
}

#[cfg(any(target_os = "linux", windows))]
impl DiffProjectRoot {
    fn root(&self) -> Result<&Root> {
        self.root.as_ref().ok_or_else(|| Error::from_reason("The project directory is closed."))
    }
}

#[cfg(any(target_os = "linux", windows))]
fn confined<T>(result: std::io::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::from_reason(format!(
            "Git metadata and files must be stored inside the project without redirects: {error}"
        ))),
    }
}

#[cfg(target_os = "linux")]
#[napi]
impl DiffProjectRoot {
    #[napi]
    pub fn open(&self, segments: Vec<String>, directory: bool) -> Result<Option<i32>> {
        let root = self.root()?;
        confined(if directory {
            root.open_relative(&segments, OFlags::RDONLY | OFlags::DIRECTORY).map(IntoRawFd::into_raw_fd)
        } else {
            root.file(&segments).map(IntoRawFd::into_raw_fd)
        })
    }
}

#[napi]
impl DiffProjectRoot {
    #[napi]
    pub fn close(&mut self) {
        #[cfg(any(target_os = "linux", windows))]
        { self.root = None; }
    }
}

#[cfg(windows)]
#[napi(object)]
pub struct DiffProjectEntry {
    pub name: String,
    pub directory: bool,
    pub link: bool,
}

// Windows handles have no /proc path. Open each source relative to the pinned root
// and use that same read-only handle, including when copying to another volume.
#[cfg(windows)]
#[napi]
impl DiffProjectRoot {
    #[napi]
    pub fn directory(&self, segments: Vec<String>) -> Result<bool> {
        Ok(confined(self.root()?.open_relative(&segments, true))?.is_some())
    }

    #[napi]
    pub fn list(&self, segments: Vec<String>, limit: u32) -> Result<Vec<DiffProjectEntry>> {
        let entries = confined(self.root()?.diff_entries(&segments, limit as usize))?.unwrap_or_default();
        Ok(entries.into_iter().map(|(name, directory, link)| DiffProjectEntry { name, directory, link }).collect())
    }

    #[napi]
    pub async fn read(&self, segments: Vec<String>, limit: u32) -> Result<Option<napi::bindgen_prelude::Buffer>> {
        use std::io::Read;
        let Some(file) = confined(self.root()?.open_relative(&segments, false))? else { return Ok(None) };
        crate::runtime::blocking(move || {
            let mut bytes = Vec::new();
            file.take(u64::from(limit) + 1).read_to_end(&mut bytes)?;
            if bytes.len() > limit as usize {
                return Err(Error::from_reason("Git metadata is too large to inspect."));
            }
            Ok(Some(bytes.into()))
        }).await
    }

    #[napi]
    pub async fn snapshot(&self, segments: Vec<String>, target: String, remaining: u32) -> Result<u32> {
        use std::io::{Read, copy};
        let Some(file) = confined(self.root()?.open_relative(&segments, false))? else { return Ok(0) };
        crate::runtime::blocking(move || {
            let limit = u64::from(remaining);
            let too_large = || Error::from_reason("This repository exceeds the diff snapshot copy limit.");
            if file.metadata()?.len() > limit {
                return Err(too_large());
            }
            let mut output = std::fs::File::create_new(target)?;
            let copied = copy(&mut file.take(limit + 1), &mut output)?;
            if copied > limit { return Err(too_large()); }
            Ok(copied as u32)
        }).await
    }
}

#[napi]
pub fn open_diff_project_root(root: String) -> Result<DiffProjectRoot> {
    #[cfg(any(target_os = "linux", windows))]
    {
        let root = Root::open(Path::new(&root))
            .map_err(|error| Error::from_reason(format!("Could not open the project without redirects: {error}")))?;
        Ok(DiffProjectRoot { root: Some(root) })
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = root;
        Err(Error::from_reason("Project diff is only supported on Linux and Windows."))
    }
}

#[napi]
pub fn link_diff_project_file(fd: i32, target: String) -> Result<bool> {
    #[cfg(target_os = "linux")]
    {
        // Link the already-confined open inode, not its now-racy worktree name.
        match linkat(CWD, format!("/proc/self/fd/{fd}"), CWD, target, AtFlags::SYMLINK_FOLLOW) {
            Ok(()) => Ok(true),
            Err(rustix::io::Errno::XDEV | rustix::io::Errno::PERM | rustix::io::Errno::OPNOTSUPP) => Ok(false),
            Err(error) => Err(Error::from_reason(format!("Could not create the Git diff snapshot: {error}"))),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (fd, target);
        Err(Error::from_reason("Project diff is only supported on Linux."))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{fs, os::fd::AsRawFd, os::unix::fs::symlink};

    #[test]
    fn diff_root_distinguishes_missing_paths_from_redirects_and_closed_handles() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let checkout = base.join("checkout");
        fs::create_dir(&checkout).unwrap();
        symlink(&base, checkout.join(".git")).unwrap();
        let mut root = open_diff_project_root(checkout.to_str().unwrap().into()).unwrap();
        assert_eq!(root.open(vec!["missing".into()], false).unwrap(), None);
        assert!(root.open(vec![".git".into()], true).unwrap_err().reason.contains("without redirects"));
        root.close();
        assert!(root.open(vec!["missing".into()], false).unwrap_err().reason.contains("closed"));
    }

    #[test]
    fn snapshot_links_the_open_file_even_after_a_worktree_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("index");
        let snapshot = temp.path().join("snapshot");
        fs::write(&path, "original").unwrap();
        let file = fs::File::open(&path).unwrap();
        fs::rename(&path, temp.path().join("old")).unwrap();
        fs::write(&path, "replacement").unwrap();
        assert!(link_diff_project_file(file.as_raw_fd(), snapshot.to_str().unwrap().into()).unwrap());
        assert_eq!(fs::read_to_string(snapshot).unwrap(), "original");
    }
}
