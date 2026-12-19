use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::platform::program::{first_executable, git_sh};
pub use crate::platform::program::{is_executable, is_path_var};

pub fn which(program: impl AsRef<Path>) -> Option<PathBuf> {
    which_in(program.as_ref(), std::env::var_os("PATH").as_deref(), std::env::var_os("PATHEXT").as_deref())
}


pub fn resolve(program: &Path) -> PathBuf { resolve_in(program, None) }

pub fn resolve_in(program: &Path, path_var: Option<&OsStr>) -> PathBuf {
    let process_path = std::env::var_os("PATH");
    which_in(program, path_var.or(process_path.as_deref()), std::env::var_os("PATHEXT").as_deref()).unwrap_or_else(|| program.to_path_buf())
}

pub fn which_in(program: &Path, path_var: Option<&OsStr>, pathext: Option<&OsStr>) -> Option<PathBuf> {
    if program.as_os_str().is_empty() {
        return None;
    }
    if program.components().count() > 1 || program.has_root() {
        return first_executable(program, pathext, false);
    }
    std::env::split_paths(path_var?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| first_executable(&dir.join(program), pathext, true))
}


pub fn posix_sh() -> Option<PathBuf> { which("sh").or_else(git_sh) }

#[cfg(test)]
mod tests;
