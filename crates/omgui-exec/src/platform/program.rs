use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub(crate) fn git_sh() -> Option<PathBuf> {
    let near_git = crate::program::which("git").map(|git| git.ancestors().skip(1).take(3).map(Path::to_path_buf).collect::<Vec<_>>()).unwrap_or_default();
    let installs = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"].into_iter()
        .filter_map(std::env::var_os).map(|dir| PathBuf::from(dir).join("Git"))
        .chain(std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs").join("Git")));
    near_git.into_iter().chain(installs).find_map(|root| sh_in_git_root(&root))
}

#[cfg(windows)]
pub(crate) fn sh_in_git_root(root: &Path) -> Option<PathBuf> {
    [root.join("bin").join("sh.exe"), root.join("usr").join("bin").join("sh.exe")].into_iter().find(|sh| is_executable(sh))
}

#[cfg(not(windows))]
pub(crate) fn git_sh() -> Option<PathBuf> { None }

pub fn is_path_var(name: &str) -> bool { if cfg!(windows) { name.eq_ignore_ascii_case("PATH") } else { name == "PATH" } }

#[cfg(not(windows))]
pub(crate) fn first_executable(base: &Path, _: Option<&OsStr>, _: bool) -> Option<PathBuf> {
    is_executable(base).then(|| base.to_path_buf())
}

#[cfg(windows)]
pub(crate) fn first_executable(base: &Path, pathext: Option<&OsStr>, searched: bool) -> Option<PathBuf> {
    let has_ext = base.extension().is_some();
    if has_ext && is_executable(base) {
        return Some(base.to_path_buf());
    }
    if searched || !has_ext {
        let exts = pathext
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_owned());
        for ext in exts.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let mut name = base.as_os_str().to_owned();
            if !ext.starts_with('.') {
                name.push(".");
            }
            name.push(ext.to_ascii_lowercase());
            let candidate = PathBuf::from(name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn is_executable(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    file.is_file()
}
