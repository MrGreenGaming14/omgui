use super::super::chrome::playwright_browsers;
use omgui_exec::program::is_executable;
use std::path::{Path, PathBuf};

#[cfg(not(windows))]
const FIXED_PATHS: [&str; 4] =
    ["/opt/google/chrome/chrome", "/usr/lib/chromium/chromium", "/usr/lib/chromium-browser/chromium-browser", "/snap/bin/chromium"];

#[cfg(windows)]
const WINDOWS_INSTALLS: [(&str, &str); 6] = [
    ("ProgramFiles", r"Google\Chrome\Application\chrome.exe"),
    ("ProgramFiles(x86)", r"Google\Chrome\Application\chrome.exe"),
    ("LOCALAPPDATA", r"Google\Chrome\Application\chrome.exe"),
    ("ProgramFiles(x86)", r"Microsoft\Edge\Application\msedge.exe"),
    ("ProgramFiles", r"Microsoft\Edge\Application\msedge.exe"),
    ("LOCALAPPDATA", r"Microsoft\Edge\Application\msedge.exe"),
];

#[cfg(not(windows))]
pub(in crate::browser) const PLAYWRIGHT: [&[&str]; 2] = [&["chrome-linux64/chrome"], &["chrome-headless-shell-linux64/chrome-headless-shell"]];
#[cfg(windows)]
pub(in crate::browser) const PLAYWRIGHT: [&[&str]; 2] = [
    &["chrome-win64/chrome.exe", "chrome-win/chrome.exe"],
    &["chrome-headless-shell-win64/chrome-headless-shell.exe", "chrome-headless-shell-win/chrome-headless-shell.exe"],
];

pub(in crate::browser) fn installed_browsers(found: &mut Vec<PathBuf>, home: Option<&Path>, headed: bool) {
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
}

pub(crate) fn user_namespaces() -> bool {
    let flag = |path: &str| std::fs::read_to_string(path).ok().map(|s| s.trim() == "1");
    let restricted = flag("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") == Some(true);
    let disabled = flag("/proc/sys/kernel/unprivileged_userns_clone") == Some(false);
    !(restricted || disabled)
}
