use super::platform::{PLAYWRIGHT, installed_browsers};
use omgui_exec::program::{is_executable, which_in};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub(crate) const TAB_SIZE: (u32, u32) = (1280, 720);
pub(crate) const JPEG_QUALITY: u8 = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserConfig {
    pub executable: PathBuf,
    pub profile_root: Option<PathBuf>,
    pub sandbox: bool,
    pub xvfb: Option<PathBuf>,
}

impl BrowserConfig {
    pub fn discover() -> Option<Self> {
        let path = std::env::var_os("PATH");
        let executable = find_chrome(path.as_deref(), omgui_exec::paths::home().as_deref(), false)?;
        Some(Self { executable, profile_root: None, sandbox: true, xvfb: None })
    }
}

const PATH_NAMES: [&str; 7] =
    ["google-chrome-stable", "google-chrome", "chromium", "chromium-browser", "chrome", "msedge", "chrome-headless-shell"];

pub fn chrome_candidates(path_var: Option<&OsStr>, home: Option<&Path>, headed: bool) -> Vec<PathBuf> {
    let dirs: Vec<PathBuf> = path_var.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    let pathext = std::env::var_os("PATHEXT");
    let mut found = Vec::new();
    for name in PATH_NAMES.into_iter().filter(|n| !headed || *n != "chrome-headless-shell") {
        found.extend(dirs.iter().filter_map(|dir| which_in(Path::new(name), Some(dir.as_os_str()), pathext.as_deref())));
    }
    installed_browsers(&mut found, home, headed);
    let mut seen = std::collections::HashSet::new();
    found.retain(|path| seen.insert(path.clone()));
    found
}

pub fn find_chrome(path_var: Option<&OsStr>, home: Option<&Path>, headed: bool) -> Option<PathBuf> {
    chrome_candidates(path_var, home, headed).into_iter().next()
}

pub fn find_xvfb(path_var: Option<&OsStr>) -> Option<PathBuf> {
    which_in(Path::new("Xvfb"), path_var, None)
}

const CHROMIUM: usize = 0;
const HEADLESS_SHELL: usize = 1;

fn playwright_kind(kind: &str) -> Option<usize> {
    match kind {
        "chromium" => Some(CHROMIUM),
        "chromium_headless_shell" => Some(HEADLESS_SHELL),
        _ => None,
    }
}

pub fn browser_label(executable: &Path) -> String {
    let mut parent_is_cache = false;
    for component in executable.components() {
        let name = component.as_os_str().to_str().unwrap_or_default();
        let kind = name.rsplit_once('-').and_then(|(kind, _)| playwright_kind(kind));
        match kind {
            Some(HEADLESS_SHELL) => return "Chromium headless shell (Playwright)".to_owned(),
            Some(CHROMIUM) if parent_is_cache => return "Chromium (Playwright)".to_owned(),
            _ => {}
        }
        parent_is_cache = name == "ms-playwright";
    }
    executable.file_name().map_or_else(|| executable.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

pub(super) fn playwright_browsers(cache: &Path, headed: bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(cache) else { return Vec::new() };
    let mut found: Vec<(u8, u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some((kind, revision)) = name.to_str().and_then(|n| n.rsplit_once('-')) else { continue };
        let Ok(revision) = revision.parse::<u64>() else { continue };
        let rank = match playwright_kind(kind) {
            Some(HEADLESS_SHELL) if headed => continue,
            Some(rank) => rank,
            None => continue,
        };
        if let Some(exe) = PLAYWRIGHT[rank].iter().map(|relative| entry.path().join(relative)).find(|exe| is_executable(exe)) {
            found.push((rank as u8, revision, exe));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    found.into_iter().map(|(_, _, exe)| exe).collect()
}

#[cfg(test)]
mod tests;
