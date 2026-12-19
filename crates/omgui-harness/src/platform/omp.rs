use omgui_contracts_base::tools::{CallCtx, ToolSpec};
use omgui_contracts_harness::{NativeWorkerConfig, NativeWorkerStatus, unsupported};
use omgui_exec::exec::NoWindow;
use omgui_util_api::error::Result;
use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::oneshot;

#[cfg(unix)]
#[path = "jam_unix.rs"]
mod jam;

pub(crate) const PATH_LIST_SEPARATOR: &str = if cfg!(windows) { ";" } else { ":" };

pub(crate) fn env_key(key: &OsStr, name: &str) -> bool {
    key == name || cfg!(windows) && key.to_str().is_some_and(|key| key.eq_ignore_ascii_case(name))
}

pub(crate) fn session_path(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    if let Some(raw) = path.to_str()
        && (raw.starts_with(r"\\?\") || raw.starts_with("//?/")) && raw.contains('/') {
        return Cow::Owned(PathBuf::from(raw.replace('/', r"\")));
    }
    Cow::Borrowed(path)
}

pub(crate) fn executable(_metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    { std::os::unix::fs::PermissionsExt::mode(&_metadata.permissions()) & 0o111 != 0 }
    #[cfg(not(unix))]
    true
}

pub(crate) fn bridge_path<'a>(command: &'a Path, dir: &Path) -> std::io::Result<Cow<'a, Path>> {
    let alias = dir.join(if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" });
    #[cfg(unix)]
    std::os::unix::fs::symlink(command, &alias)?;
    #[cfg(not(unix))]
    if std::fs::hard_link(command, &alias).is_err() { return Ok(Cow::Borrowed(command)); }
    Ok(Cow::Owned(alias))
}

pub(crate) fn compatible(output: &[u8]) -> bool {
    std::str::from_utf8(output).is_ok_and(|version| version.trim() == "omp/19.4.4")
}

#[derive(Clone)]
pub struct SpawnOptions {
    pub executable: PathBuf,
    pub rpc_ui: bool,
    pub no_ui: bool,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_remove: Vec<OsString>,
    pub ready_timeout: Duration,
    pub negotiate: bool,
    pub host_tools: Vec<ToolSpec>,
    pub ctx: CallCtx,
    #[cfg(unix)]
    pub(crate) jam_extension: Option<PathBuf>,
}

impl SpawnOptions {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        let (args, env, env_remove, host_tools) = Default::default();
        Self {
            executable: executable.into(), rpc_ui: false, no_ui: false, args, cwd: None, env, env_remove,
            ready_timeout: Duration::from_secs(60), negotiate: true, host_tools, ctx: CallCtx::default(),
            #[cfg(unix)]
            jam_extension: None,
        }
    }

    pub(crate) fn jam_extension_mut(&mut self) -> Option<&mut Option<PathBuf>> {
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
        { Some(&mut self.jam_extension) }
        #[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
        None
    }

    pub(crate) fn command(&self) -> (tokio::process::Command, Option<oneshot::Sender<()>>, PendingLauncher) {
        let mut command = tokio::process::Command::new(omgui_exec::exec::resolve(&self.executable));
        command.no_window();
        command.arg("--mode").arg(if self.rpc_ui { "rpc-ui" } else { "rpc" });
        if self.no_ui {
            command.arg("--no-ui");
        }
        for key in &self.env_remove {
            command.env_remove(key);
        }
        command.args(&self.args).envs(self.env.iter().map(|(k, v)| (k, v)));
        command.env_remove("OMGUI_JAM_FD");
        command.env_remove("OMGUI_LAUNCH_ADMISSION");
        #[cfg(target_os = "linux")]
        if (self.jam_extension.is_some() || self.args.iter().any(|arg| arg == "--omgui-shared-lsp"))
            && let Some(marker) = omgui_exec::workload::launch_marker()
        {
            command.env("OMGUI_LAUNCH_ADMISSION", marker);
        }
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        #[cfg(unix)]
        if let Some(path) = &self.jam_extension && let Ok(socket) = jam::inherit(&mut command, path) {
            let (tx, rx) = oneshot::channel();
            return (command, Some(tx), PendingLauncher::Socket(socket, rx));
        }
        (command, None, PendingLauncher::Disabled)
    }
}

pub(crate) enum PendingLauncher {
    Disabled,
    #[cfg(unix)]
    Socket(tokio::net::UnixStream, oneshot::Receiver<()>),
}

impl PendingLauncher {
    pub(crate) async fn connect(self) -> Launcher {
        match self {
            #[cfg(unix)]
            Self::Socket(socket, exited) => jam::Launcher::connect(socket, exited).await.map_or(Launcher::Disabled, Launcher::Connected),
            Self::Disabled => Launcher::Disabled,
        }
    }
}

pub(crate) enum Launcher {
    Disabled,
    #[cfg(unix)]
    Connected(jam::Launcher),
}

impl Launcher {
    pub(crate) fn is_open(&self) -> bool {
        match self {
            #[cfg(unix)]
            Self::Connected(launcher) => launcher.is_open(),
            Self::Disabled => false,
        }
    }

    pub(crate) fn close(&self) {
        #[cfg(unix)]
        if let Self::Connected(launcher) = self { launcher.close(); }
    }

    pub(crate) async fn start(&self, _config: NativeWorkerConfig, _tools: Vec<ToolSpec>) -> Result<NativeWorkerStatus> {
        match self {
            #[cfg(unix)]
            Self::Connected(launcher) if launcher.is_open() => launcher.start(_config, _tools).await,
            _ => Err(unsupported(crate::omp::HARNESS, "native jam workers")),
        }
    }

    pub(crate) async fn status(&self, _attempt_id: &str) -> Result<NativeWorkerStatus> {
        match self {
            #[cfg(unix)]
            Self::Connected(launcher) if launcher.is_open() => launcher.status(_attempt_id).await,
            _ => Err(unsupported(crate::omp::HARNESS, "native jam workers")),
        }
    }

    pub(crate) async fn cancel(&self, _attempt_id: &str) -> Result<NativeWorkerStatus> {
        match self {
            #[cfg(unix)]
            Self::Connected(launcher) if launcher.is_open() => launcher.cancel(_attempt_id).await,
            _ => Err(unsupported(crate::omp::HARNESS, "native jam workers")),
        }
    }
}
