pub mod cli;
pub mod configdoc;
pub mod process;

use omgui_contracts::harness::UrlOpener;
use omgui_util::error::{Context, Errc, Result, fail};
use std::path::Path;

pub(crate) fn validate_model_name(field: &str, name: &str) -> Result<()> {
    if name.is_empty() {
        return fail(Errc::InvalidArgument, format!("{field}: model name is empty"));
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return fail(Errc::InvalidArgument, format!("{field}: model name contains whitespace or control characters"));
    }
    Ok(())
}

pub(crate) fn validate_effort(field: &str, effort: Option<&str>, allowed: &[&str]) -> Result<()> {
    match effort.filter(|e| !allowed.contains(e)) {
        Some(effort) => fail(Errc::InvalidArgument, format!("{field}: {effort:?} is not one of {}", allowed.join(", "))),
        None => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemUrlOpener;

fn opener_command(url: &str) -> (&'static str, Vec<&str>) {
    if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("rundll32.exe", vec!["url.dll,FileProtocolHandler", url])
    } else {
        ("xdg-open", vec![url])
    }
}

impl UrlOpener for SystemUrlOpener {
    fn open_url(&self, url: &str) -> Result<()> {
        if !omgui_util::text::is_http_url(url) {
            return fail(Errc::InvalidArgument, format!("refusing to open a non-web URL: {url}"));
        }
        let (program, args) = opener_command(url);
        spawn_opener(program, &args)
    }

    fn open_directory(&self, path: &Path) -> Result<()> {
        let meta = std::fs::metadata(path).with_context(|| format!("can't stat {}", path.display()))?;
        if !meta.is_dir() {
            return fail(Errc::InvalidArgument, format!("not a directory: {}", path.display()));
        }
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().context("can't get the working directory")?.join(path)
        };
        let (program, arg) = opener_directory_command(&path);
        spawn_opener(program, &[&arg])
    }
}

fn spawn_opener(program: &str, args: &[&str]) -> Result<()> {
    let mut command = std::process::Command::new(program);
    command.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let mut child = command.spawn().context("starting the opener")?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The file manager command takes the target as one argument; no shell is
/// involved.
fn opener_directory_command(path: &Path) -> (&'static str, String) {
    let arg = path.to_string_lossy().into_owned();
    if cfg!(target_os = "macos") {
        ("open", arg)
    } else if cfg!(windows) {
        ("explorer.exe", arg)
    } else {
        ("xdg-open", arg)
    }
}

#[cfg(test)]
pub(crate) fn fake_program(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    omgui_util::exec::write_executable(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    omgui_util::exec::resolve(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_urls_open_and_the_url_stays_one_argument() {
        for url in ["file:///etc/passwd", "javascript:alert(1)"] {
            assert_eq!(SystemUrlOpener.open_url(url).unwrap_err().code, Errc::InvalidArgument, "{url}");
        }
        let url = "https://example.com/a?x=1&y=2";
        assert_eq!(opener_command(url).1.last(), Some(&url));
        assert_eq!(validate_model_name("model", "a b").unwrap_err().code, Errc::InvalidArgument);
    }

    #[test]
    fn open_directory_requires_an_existing_directory_and_keeps_one_argument() {
        let missing = std::env::temp_dir().join(format!("missing-{}", std::process::id()));
        assert_eq!(SystemUrlOpener.open_directory(&missing).unwrap_err().code, Errc::NotFound, "{}", missing.display());

        let file = std::env::temp_dir().join(format!("not-a-dir-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(SystemUrlOpener.open_directory(&file).unwrap_err().code, Errc::InvalidArgument);
        let _ = std::fs::remove_file(&file);

        let dir = std::env::temp_dir();
        let (program, arg) = opener_directory_command(&dir);
        assert_eq!(arg, dir.to_string_lossy());
        assert!(matches!(program, "open" | "explorer.exe" | "xdg-open"));
    }
}
