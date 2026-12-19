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
