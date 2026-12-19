pub(crate) mod process;
#[cfg(feature = "acp")]
pub(crate) mod acp;
#[cfg(feature = "claude")]
pub(crate) mod claude;
#[cfg(feature = "omp")]
pub(crate) mod omp;
#[cfg(any(feature = "claude", feature = "codex", feature = "omp"))]
pub(crate) mod plugins;

pub(crate) fn opener_command(url: &str) -> (&'static str, Vec<&str>) {
    if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("rundll32.exe", vec!["url.dll,FileProtocolHandler", url])
    } else {
        ("xdg-open", vec![url])
    }
}

pub(crate) const PATH_OPENER: &str = if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer.exe" } else { "xdg-open" };

#[cfg(any(feature = "claude", feature = "omp"))]
pub(crate) const HOME_KEY: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

#[cfg(any(feature = "claude", feature = "codex"))]
pub(crate) const DELEGATION_SUPPORTED: bool = cfg!(target_os = "linux");

#[cfg(any(feature = "claude", feature = "codex", feature = "omp"))]
pub(crate) fn private_dir() -> std::fs::DirBuilder {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    }
    #[cfg(not(unix))]
    std::fs::DirBuilder::new()
}

#[cfg(any(feature = "acp", feature = "claude", feature = "codex", feature = "omp"))]
#[cfg(windows)]
pub(crate) type ManagedChild = Box<dyn process_wrap::tokio::ChildWrapper>;
#[cfg(any(feature = "acp", feature = "claude", feature = "codex", feature = "omp"))]
#[cfg(not(windows))]
pub(crate) type ManagedChild = tokio::process::Child;

#[cfg(any(feature = "acp", feature = "claude", feature = "codex", feature = "omp"))]
pub(crate) fn take_output(child: &mut ManagedChild) -> (Option<tokio::process::ChildStdout>, Option<tokio::process::ChildStderr>) {
    #[cfg(windows)]
    { (child.stdout().take(), child.stderr().take()) }
    #[cfg(not(windows))]
    { (child.stdout.take(), child.stderr.take()) }
}
