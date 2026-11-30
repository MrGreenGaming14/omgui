//! What harness accounts share: CLI processes and logins, config file edits, the browser opener.

pub mod cli;
pub mod configdoc;
pub mod process;

use loa_contracts::harness::UrlOpener;
use loa_util::error::{Context, Errc, Result, fail};

/// Checks a model name before it is written to a harness config: not empty, no whitespace or control characters.
pub(crate) fn validate_model_name(field: &str, name: &str) -> Result<()> {
    if name.is_empty() {
        return fail(Errc::InvalidArgument, format!("{field}: model name is empty"));
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return fail(Errc::InvalidArgument, format!("{field}: model name contains whitespace or control characters"));
    }
    Ok(())
}

/// [`UrlOpener`] over the platform opener; returns once it started and reaps it on a background thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemUrlOpener;

/// Program and arguments opening `url`; the URL is always one argument, never seen by a shell.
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
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return fail(Errc::InvalidArgument, format!("refusing to open a non-web URL: {url}"));
        }
        let (program, args) = opener_command(url);
        let mut command = std::process::Command::new(program);
        command.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let mut child = command.spawn().context("starting the browser opener")?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

/// Writes an executable `#!/bin/sh` script `name` into `dir` with `body` after the shebang; returns what to run.
#[cfg(test)]
pub(crate) fn fake_program(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    loa_util::exec::write_executable(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    loa_util::exec::resolve(&path)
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
}
