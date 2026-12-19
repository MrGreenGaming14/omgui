pub(super) const DOCKER_SUPPORTED: bool = cfg!(target_os = "linux");
pub(super) const SSH_SUPPORTED: bool = !cfg!(windows);

pub(super) fn shell_available() -> bool {
    !cfg!(windows) || omgui_exec::program::posix_sh().is_some()
}

pub(super) fn system_env() -> Vec<(String, String)> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut env: Vec<(String, String)> = ["SystemRoot", "windir", "ComSpec", "PATHEXT"].into_iter().filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?))).collect();
    if let Ok(root) = std::env::var("SystemRoot") {
        let sh = omgui_exec::program::posix_sh().and_then(|sh| sh.parent().map(|dir| format!(";{}", dir.display())));
        env.push(("PATH".to_owned(), format!(r"{root}\System32;{root}{}", sh.unwrap_or_default())));
    }
    env
}

#[cfg(all(feature = "vm", target_os = "linux", target_arch = "x86_64"))]
impl super::Sandbox {
    pub(crate) fn try_wait(&mut self) -> omgui_util_api::error::Result<Option<std::process::ExitStatus>> {
        self.child.as_mut().expect("VM provider owns a child").try_wait().map_err(Into::into)
    }
}
