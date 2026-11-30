//! Browser configuration and discovery of Chrome and Xvfb executables.

use loa_util::exec::{is_executable, which, which_in};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Size of new tabs in surface pixels, and the screencast JPEG quality (0 to 100).
pub(crate) const TAB_SIZE: (u32, u32) = (1280, 720);
pub(crate) const JPEG_QUALITY: u8 = 80;

/// How the browser server launches Chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserConfig {
    /// Chrome, Chromium or chrome-headless-shell.
    pub executable: PathBuf,
    /// Parent of the throwaway profile directories, else the system temp directory.
    pub profile_root: Option<PathBuf>,
    /// Chrome's sandbox. Turn off only where it cannot run (tests, containers).
    pub sandbox: bool,
    /// Xvfb: each tab runs a headed Chrome on its own virtual display captured raw; `None` screencasts headless.
    pub xvfb: Option<PathBuf>,
}

impl BrowserConfig {
    /// A headless browser on `$PATH`, in the usual install locations or in the Playwright cache, sandbox on.
    pub fn discover() -> Option<Self> {
        let path = std::env::var_os("PATH");
        let executable = find_chrome(path.as_deref(), loa_util::fs::home().as_deref(), false)?;
        Some(Self { executable, profile_root: None, sandbox: true, xvfb: None })
    }
}

/// Executable names looked up on the search path, best first; Windows adds `.exe` itself.
const PATH_NAMES: [&str; 7] =
    ["google-chrome-stable", "google-chrome", "chromium", "chromium-browser", "chrome", "msedge", "chrome-headless-shell"];

/// Install locations that are often not on the search path.
#[cfg(not(windows))]
const FIXED_PATHS: [&str; 4] =
    ["/opt/google/chrome/chrome", "/usr/lib/chromium/chromium", "/usr/lib/chromium-browser/chromium-browser", "/snap/bin/chromium"];

/// Install locations under environment variables, as `(variable, relative path)`.
#[cfg(windows)]
const WINDOWS_INSTALLS: [(&str, &str); 6] = [
    ("ProgramFiles", r"Google\Chrome\Application\chrome.exe"),
    ("ProgramFiles(x86)", r"Google\Chrome\Application\chrome.exe"),
    ("LOCALAPPDATA", r"Google\Chrome\Application\chrome.exe"),
    ("ProgramFiles(x86)", r"Microsoft\Edge\Application\msedge.exe"),
    ("ProgramFiles", r"Microsoft\Edge\Application\msedge.exe"),
    ("LOCALAPPDATA", r"Microsoft\Edge\Application\msedge.exe"),
];

/// Playwright's full Chromium inside `chromium-<rev>`, and its headless shell inside `chromium_headless_shell-<rev>`.
#[cfg(not(windows))]
const PLAYWRIGHT: [&[&str]; 2] = [&["chrome-linux64/chrome"], &["chrome-headless-shell-linux64/chrome-headless-shell"]];
#[cfg(windows)]
const PLAYWRIGHT: [&[&str]; 2] = [
    &["chrome-win64/chrome.exe", "chrome-win/chrome.exe"],
    &["chrome-headless-shell-win64/chrome-headless-shell.exe", "chrome-headless-shell-win/chrome-headless-shell.exe"],
];

/// Every Chrome-like executable that exists, best first: the search path `path_var`, fixed install locations, then
/// Playwright's cache under `home` (and `%LOCALAPPDATA%` on Windows), newest first. `headed` skips the headless shell.
pub fn chrome_candidates(path_var: Option<&OsStr>, home: Option<&Path>, headed: bool) -> Vec<PathBuf> {
    let dirs: Vec<PathBuf> = path_var.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    let pathext = std::env::var_os("PATHEXT");
    let mut found = Vec::new();
    for name in PATH_NAMES.into_iter().filter(|n| !headed || *n != "chrome-headless-shell") {
        // A bare-name search per directory: on Windows only `PATHEXT` names run.
        found.extend(dirs.iter().filter_map(|dir| which_in(Path::new(name), Some(dir.as_os_str()), pathext.as_deref())));
    }
    #[cfg(not(windows))]
    found.extend(FIXED_PATHS.iter().map(PathBuf::from).filter(|p| is_executable(p)));
    #[cfg(windows)]
    found.extend(WINDOWS_INSTALLS.iter().filter_map(|(var, rel)| {
        std::env::var_os(var).filter(|v| !v.is_empty()).map(|root| PathBuf::from(root).join(rel)).filter(|p| is_executable(p))
    }));
    if let Some(home) = home {
        found.extend(playwright_browsers(&home.join(".cache/ms-playwright"), headed));
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        found.extend(playwright_browsers(&PathBuf::from(local).join("ms-playwright"), headed));
    }
    let mut seen = std::collections::HashSet::new();
    found.retain(|path| seen.insert(path.clone()));
    found
}

/// The best browser [`chrome_candidates`] finds.
pub fn find_chrome(path_var: Option<&OsStr>, home: Option<&Path>, headed: bool) -> Option<PathBuf> {
    chrome_candidates(path_var, home, headed).into_iter().next()
}

/// Why the virtual display capture is not offered off Linux.
pub const VIRTUAL_DISPLAY_UNAVAILABLE: &str = "needs Linux (Xvfb)";

/// Xvfb on the search path in `path_var`. Always `None` off Linux.
pub fn find_xvfb(path_var: Option<&OsStr>) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::env::split_paths(path_var?).find_map(|dir| which(dir.join("Xvfb")))
}

/// Playwright's browsers under `cache`: full Chromium before the headless shell, higher revisions first.
fn playwright_browsers(cache: &Path, headed: bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(cache) else { return Vec::new() };
    let mut found: Vec<(u8, u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some((kind, revision)) = name.to_str().and_then(|n| n.rsplit_once('-')) else { continue };
        let Ok(revision) = revision.parse::<u64>() else { continue };
        let rank = match kind {
            "chromium" => 0,
            "chromium_headless_shell" if !headed => 1,
            _ => continue,
        };
        if let Some(exe) = PLAYWRIGHT[rank].iter().map(|relative| entry.path().join(relative)).find(|exe| is_executable(exe)) {
            found.push((rank as u8, revision, exe));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    found.into_iter().map(|(_, _, exe)| exe).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes an executable at `path`; on Windows an empty file whose extension makes it run.
    fn touch_exe(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if cfg!(windows) {
            std::fs::write(path, "").unwrap();
        } else {
            loa_util::exec::write_executable(path, "#!/bin/sh\n").unwrap();
        }
    }

    #[test]
    fn discovery_ranks_path_over_playwright_and_newest_first() {
        let tmp = tempfile::tempdir().unwrap();
        let (bin, home) = (tmp.path().join("bin"), tmp.path().join("home"));
        let cache = home.join(".cache/ms-playwright");
        let shell = cache.join("chromium_headless_shell-1300").join(PLAYWRIGHT[1][0]);
        let revisions = ["chromium-1200", "chromium-900"].map(|dir| cache.join(dir).join(PLAYWRIGHT[0][0]));
        revisions.iter().chain([&shell]).for_each(|exe| touch_exe(exe));
        std::fs::create_dir_all(&bin).unwrap();
        // Unix: no execute bit. Windows: no executable extension.
        std::fs::write(bin.join("chrome"), "not executable").unwrap();
        let ours = |headed| {
            let found = chrome_candidates(Some(bin.as_os_str()), Some(&home), headed);
            found.into_iter().filter(|p| p.starts_with(tmp.path())).collect::<Vec<_>>()
        };
        assert_eq!(ours(false), [&revisions[..], std::slice::from_ref(&shell)].concat());
        assert!(!ours(true).contains(&shell), "headed discovery skips the headless shell");
        let on_path = bin.join(if cfg!(windows) { "chromium.exe" } else { "chromium" });
        touch_exe(&on_path);
        assert_eq!(find_chrome(Some(bin.as_os_str()), Some(&home), false), Some(on_path));
        #[cfg(target_os = "linux")]
        {
            assert_eq!(find_xvfb(Some(bin.as_os_str())), None);
            touch_exe(&bin.join("Xvfb"));
            assert_eq!(find_xvfb(Some(bin.as_os_str())), Some(bin.join("Xvfb")));
        }
    }
}
