use std::fs;
use std::path::{Path, PathBuf};
use omgui_util_api::error::Result;
#[cfg(unix)]
use omgui_util_api::error::Context;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub const ELECTRON_RELEASE_SUPPORTED: bool = cfg!(all(target_arch = "x86_64", any(target_os = "linux", windows)));

#[cfg(target_os = "linux")]
pub(super) const ELECTRON_HELPERS: &[&str] = &["chrome-sandbox", "chrome_crashpad_handler"];
#[cfg(not(target_os = "linux"))]
pub(super) const ELECTRON_HELPERS: &[&str] = &[];

pub(super) const ANTIGRAVITY_EXECUTABLE: Option<&str> = if cfg!(windows) { None } else { Some("antigravity") };

#[cfg(unix)]
pub(super) fn owner_can_execute(meta: &fs::Metadata) -> bool {
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
pub(super) fn owner_can_execute(_: &fs::Metadata) -> bool { true }

pub(super) fn executable_mode(mode: u32) -> bool {
    cfg!(unix) && mode & 0o111 != 0
}

#[cfg(unix)]
pub(super) fn is_executable(meta: &fs::Metadata) -> bool {
    executable_mode(meta.permissions().mode())
}

#[cfg(not(unix))]
pub(super) fn is_executable(_: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
pub(super) fn set_mode(dest: &Path, mode: u32) -> Result<()> {
    fs::set_permissions(dest, fs::Permissions::from_mode((mode & 0o777) | 0o600)).context(dest.display())
}

#[cfg(not(unix))]
pub(super) fn set_mode(_: &Path, _: u32) -> Result<()> { Ok(()) }

#[cfg(unix)]
pub(super) fn symlink(target: &Path, _: &str, leaf: impl FnOnce() -> Result<PathBuf>) -> Result<()> {
    let dest = leaf()?;
    std::os::unix::fs::symlink(target, &dest).context(dest.display())
}

#[cfg(not(unix))]
pub(super) fn symlink(_: &Path, shown: &str, _: impl FnOnce() -> Result<PathBuf>) -> Result<()> {
    Err(crate::unpack::unsafe_entry(shown, "symlinks are unsupported here"))
}
