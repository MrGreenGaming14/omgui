pub(crate) mod process;

pub fn opener_command(url: &str) -> (&'static str, Vec<&str>) {
    if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("rundll32.exe", vec!["url.dll,FileProtocolHandler", url])
    } else {
        ("xdg-open", vec![url])
    }
}

pub const PATH_OPENER: &str = if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer.exe" } else { "xdg-open" };

pub const HOME_KEY: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

pub const DELEGATION_SUPPORTED: bool = cfg!(target_os = "linux");

pub fn private_dir() -> std::fs::DirBuilder {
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

#[cfg(windows)]
pub type ManagedChild = Box<dyn process_wrap::tokio::ChildWrapper>;
#[cfg(not(windows))]
pub type ManagedChild = tokio::process::Child;

pub fn take_output(child: &mut ManagedChild) -> (Option<tokio::process::ChildStdout>, Option<tokio::process::ChildStderr>) {
    #[cfg(windows)]
    { (child.stdout().take(), child.stderr().take()) }
    #[cfg(not(windows))]
    { (child.stdout.take(), child.stderr.take()) }
}
