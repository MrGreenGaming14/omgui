use crate::folder::at;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::{fs, io};

pub(crate) fn copy_asset(src: &Path, target: &Path) -> Result<(), String> {
    let mut input = fs::File::open(src).map_err(|e| at(src, e))?;
    let mut output = fs::File::create_new(target).map_err(|e| at(target, e))?;
    io::copy(&mut input, &mut output).map_err(|e| at(target, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = input.metadata().map_err(|e| at(src, e))?.permissions().mode();
        output.set_permissions(fs::Permissions::from_mode(mode & 0o777)).map_err(|e| at(target, e))?;
    }
    Ok(())
}

pub(crate) fn restore_executable(_target: &Path, _mode: impl FnOnce() -> Option<u32>) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(mode) = _mode().filter(|mode| mode & 0o111 != 0) {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(_target, fs::Permissions::from_mode(mode & 0o755))?;
    }
    Ok(())
}

pub(crate) fn shell_command(script: &str) -> (PathBuf, Vec<OsString>, Option<String>) {
    #[cfg(windows)]
    let command = ("cmd", vec!["/D".into(), "/S".into(), "/C".into()], Some(format!("\"{script}\"")));
    #[cfg(not(windows))]
    let command = ("sh", vec!["-c".into(), script.into()], None);
    (PathBuf::from(command.0), command.1, command.2)
}

pub(crate) fn resolve_executable(program: &Path, cwd: &Path, env: &[(String, String)]) -> Option<PathBuf> {
    use omgui_exec::program::{is_path_var, which_in};

    if program.as_os_str().is_empty() { return None; }
    let pathext = std::env::var_os("PATHEXT");
    let find = |path: &Path| which_in(path, None, pathext.as_deref());
    if program.is_absolute() || program.components().count() > 1 {
        let path = cwd.join(program);
        return Some(find(&path).unwrap_or(path));
    }
    let path = env.iter().rev().find(|(key, _)| is_path_var(key)).map(|(_, value)| OsString::from(value))
        .or_else(|| std::env::var_os("PATH"));
    #[cfg(unix)]
    let path = path.or_else(|| Some(OsString::from("/bin:/usr/bin")));
    let found = path.as_ref().and_then(|path| std::env::split_paths(path).find_map(|dir| find(&cwd.join(dir).join(program))));
    #[cfg(windows)]
    let found = found.or_else(|| find(&PathBuf::from(std::env::var_os("SystemRoot")?).join("System32").join(program)));
    found
}

pub(crate) fn interpreter(script: &Path) -> &'static [&'static str] {
    #[cfg(unix)]
    if omgui_exec::program::is_executable(script) { return &[]; }
    let extension = script.extension().and_then(OsStr::to_str);
    match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("py") if cfg!(windows) => &["python"],
        Some("py") => &["python3"],
        Some("sh") => &["sh"],
        Some("ps1") => &["pwsh", "-NoProfile", "-File"],
        Some("js" | "mjs") => &["node"],
        _ => &[],
    }
}
