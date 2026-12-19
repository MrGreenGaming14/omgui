use std::path::Path;
use tokio::process::Command;

pub(crate) fn shell_command(script: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut raw = std::process::Command::new("cmd");
        raw.args(["/D", "/S", "/C"]).raw_arg(format!("\"{script}\""));
        Command::from(raw)
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }
}


pub(crate) fn is_unc(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let text = path.as_os_str().to_string_lossy();
        if text.starts_with('/') || text.starts_with('\\') {
            return true;
        }
        path.components().any(|component| match component {
            Component::Prefix(prefix) => matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)),
            _ => false,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}
