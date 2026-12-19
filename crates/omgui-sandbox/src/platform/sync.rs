use super::{Path, Result, check_name, invalid};
use std::collections::HashSet;

pub(super) const GUEST_LINKS_SUPPORTED: bool = !cfg!(windows);

pub(super) fn is_git(name: &str) -> bool {
    if cfg!(windows) { name.eq_ignore_ascii_case(".git") } else { name == ".git" }
}

pub(super) fn windows_name_problem(name: &str) -> Option<&'static str> {
    if name.contains(':') {
        return Some("contains ':' (a drive or stream)");
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
        return Some("contains a character Windows does not allow");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Some("ends with a dot or a space");
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ').to_uppercase();
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|rest| matches!(rest.chars().collect::<Vec<_>>()[..], [c] if matches!(c, '1'..='9' | '¹' | '²' | '³')))
    };
    if DEVICES.contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
        return Some("is a reserved device name");
    }
    if name.eq_ignore_ascii_case("git~1") {
        return Some("is the short name of .git");
    }
    None
}

pub(super) fn check_guest_name(name: &str, top: bool) -> Result<()> {
    check_name(name)?;
    if !cfg!(windows) {
        return Ok(());
    }
    if let Some(problem) = windows_name_problem(name) {
        return Err(invalid(format!("guest entry {name:?} can't be copied to Windows: it {problem}")));
    }
    if name.eq_ignore_ascii_case(".git") && !(top && name == ".git") {
        return Err(invalid(format!("guest entry {name:?} can't be copied to Windows: it would replace .git")));
    }
    Ok(())
}

pub(super) fn check_collisions<'a>(names: impl Iterator<Item = &'a str>, dir: &str) -> Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    let mut seen = HashSet::new();
    for name in names {
        if !seen.insert(name.to_lowercase()) {
            return Err(invalid(format!("guest entries of {dir} differ only in case ({name:?}); Windows can't hold both")));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn check_sendable(dir: &Path, top: bool) -> Result<Vec<String>> {
    let mut git = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if top && name.eq_ignore_ascii_case(".git") {
            git.extend(name.to_str().filter(|name| *name != ".git").map(str::to_owned));
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path())?;
        if crate::isolation::is_link(&meta) {
            return Err(invalid(format!("{} is a link; links can't be copied to a guest from Windows", entry.path().display())));
        }
        if meta.is_dir() {
            check_sendable(&entry.path(), false)?;
        }
    }
    Ok(git)
}

pub(super) fn archive_excludes(workspace: &Path) -> Result<Vec<String>> {
    #[cfg(windows)]
    { Ok(check_sendable(workspace, true)?.into_iter().map(|name| format!("--exclude=./{name}")).collect()) }
    #[cfg(not(windows))]
    {
        let _ = workspace;
        Ok(Vec::new())
    }
}
