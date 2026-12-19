pub mod cli;
#[cfg(any(test, feature = "claude", feature = "codex"))]
pub mod configdoc;
pub mod process;

use omgui_contracts_account::UrlOpener;
use omgui_util::error::{Context, fail};
use omgui_util_api::error::{Errc, Result};
use std::path::Path;

#[cfg(any(test, feature = "claude", feature = "codex"))]
pub(crate) fn validate_model_name(field: &str, name: &str) -> Result<()> {
    if name.is_empty() {
        return fail(Errc::InvalidArgument, format!("{field}: model name is empty"));
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return fail(Errc::InvalidArgument, format!("{field}: model name contains whitespace or control characters"));
    }
    Ok(())
}

#[cfg(any(feature = "claude", feature = "codex"))]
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

    fn open_path(&self, path: &Path) -> Result<()> {
        std::fs::metadata(path).with_context(|| format!("can't stat {}", path.display()))?;
        let absolute;
        let path = if path.is_absolute() {
            path
        } else {
            absolute = std::env::current_dir().context("can't get the working directory")?.join(path);
            &absolute
        };
        let program = if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer.exe" } else { "xdg-open" };
        spawn_opener(program, &[path])
    }
}

fn spawn_opener(program: &str, args: &[impl AsRef<std::ffi::OsStr>]) -> Result<()> {
    let mut command = std::process::Command::new(program);
    command.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let mut child = command.spawn().context("starting the opener")?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
pub(crate) fn fake_program(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    omgui_util::exec::write_executable(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    omgui_util::exec::resolve(&path)
}

#[cfg(test)]
mod tests;
