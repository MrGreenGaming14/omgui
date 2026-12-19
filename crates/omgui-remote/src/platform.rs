use std::path::PathBuf;

pub(crate) fn default_agent_from_env() -> Option<PathBuf> {
    let env = std::env::var_os("SSH_AUTH_SOCK")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    #[cfg(windows)]
    let env = env.or_else(|| Some(PathBuf::from(r"\\.\pipe\openssh-ssh-agent")));
    env
}

pub(crate) fn system_known_hosts() -> PathBuf {
    if cfg!(windows) {
        let data = std::env::var_os("ProgramData").filter(|path| !path.is_empty()).map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from);
        data.join("ssh").join("ssh_known_hosts")
    } else {
        PathBuf::from("/etc/ssh/ssh_known_hosts")
    }
}
