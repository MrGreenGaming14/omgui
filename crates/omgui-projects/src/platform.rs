#[cfg(unix)]
pub(crate) use std::os::unix::fs::symlink as symlink_dir;
#[cfg(windows)]
pub(crate) use std::os::windows::fs::symlink_dir;
