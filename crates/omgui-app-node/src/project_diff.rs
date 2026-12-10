//! Desktop-only file capabilities for the Git diff snapshot; never exposed over renderer IPC.

use napi::{Error, Result};
use napi_derive::napi;

#[cfg(target_os = "linux")]
use {
    crate::project_files::Root,
    rustix::fs::{AtFlags, CWD, OFlags, linkat},
    std::io,
    std::os::fd::IntoRawFd,
    std::path::Path,
};

#[napi]
pub struct DiffProjectRoot {
    #[cfg(target_os = "linux")]
    root: Option<Root>,
}

#[napi]
impl DiffProjectRoot {
    #[napi]
    pub fn open(&self, segments: Vec<String>, directory: bool) -> Result<Option<i32>> {
        #[cfg(target_os = "linux")]
        {
            let root = self.root.as_ref().ok_or_else(|| Error::from_reason("The project directory is closed."))?;
            let result = if directory {
                root.open_relative(&segments, OFlags::RDONLY | OFlags::DIRECTORY)
                    .map(IntoRawFd::into_raw_fd)
            } else {
                root.file(&segments).map(IntoRawFd::into_raw_fd)
            };
            match result {
                Ok(fd) => Ok(Some(fd)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(Error::from_reason(format!(
                    "Git metadata and files must be stored inside the project without redirects: {error}"
                ))),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (segments, directory);
            Err(Error::from_reason("Project diff is only supported on Linux."))
        }
    }

    #[napi]
    pub fn close(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.root = None;
        }
    }
}

#[napi]
pub fn open_diff_project_root(root: String) -> Result<DiffProjectRoot> {
    #[cfg(target_os = "linux")]
    {
        let root = Root::open(Path::new(&root))
            .map_err(|error| Error::from_reason(format!("Could not open the project without redirects: {error}")))?;
        Ok(DiffProjectRoot { root: Some(root) })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root;
        Err(Error::from_reason("Project diff is only supported on Linux."))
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
