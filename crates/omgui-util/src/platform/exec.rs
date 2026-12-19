use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use tokio::process::Command;
use crate::exec::which;

#[cfg(unix)]
pub fn write_executable(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    use std::io::Write;
    let mut writer = std::process::Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()?;
    let mut stdin = writer.stdin.take().expect("stdin is piped");
    let written = stdin.write_all(contents.as_ref());
    drop(stdin);
    let status = writer.wait()?;
    written?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("writing {} failed: {status}", path.display()))) }
}

#[cfg(windows)]
pub fn write_executable(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    let sidecar = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let contents = contents.as_ref();
    let mut script = Vec::with_capacity(contents.len());
    for (i, &byte) in contents.iter().enumerate() {
        if byte != b'\r' || contents.get(i + 1) != Some(&b'\n') {
            script.push(byte);
        }
    }
    std::fs::write(sidecar(".sh"), script)?;
    std::fs::write(sidecar(".cmd"), b"@bash.exe --noprofile --norc \"%~dpn0.sh\" %*\r\n")
}

pub fn posix_sh() -> Option<PathBuf> { which("sh").or_else(git_sh) }

#[cfg(windows)]
fn git_sh() -> Option<PathBuf> {
    let near_git = which("git").map(|git| git.ancestors().skip(1).take(3).map(Path::to_path_buf).collect::<Vec<_>>()).unwrap_or_default();
    let installs = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"].into_iter()
        .filter_map(std::env::var_os).map(|dir| PathBuf::from(dir).join("Git"))
        .chain(std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs").join("Git")));
    near_git.into_iter().chain(installs).find_map(|root| sh_in_git_root(&root))
}

#[cfg(windows)]
pub(crate) fn sh_in_git_root(root: &Path) -> Option<PathBuf> {
    [root.join("bin").join("sh.exe"), root.join("usr").join("bin").join("sh.exe")].into_iter().find(|sh| is_executable(sh))
}

#[cfg(not(windows))]
fn git_sh() -> Option<PathBuf> { None }

pub fn is_path_var(name: &str) -> bool { if cfg!(windows) { name.eq_ignore_ascii_case("PATH") } else { name == "PATH" } }

#[cfg(not(windows))]
pub(crate) fn first_executable(base: &Path, _: Option<&OsStr>, _: bool) -> Option<PathBuf> {
    is_executable(base).then(|| base.to_path_buf())
}

#[cfg(windows)]
pub(crate) fn first_executable(base: &Path, pathext: Option<&OsStr>, searched: bool) -> Option<PathBuf> {
    let has_ext = base.extension().is_some();
    if has_ext && is_executable(base) {
        return Some(base.to_path_buf());
    }
    if searched || !has_ext {
        let exts = pathext
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_owned());
        for ext in exts.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let mut name = base.as_os_str().to_owned();
            if !ext.starts_with('.') {
                name.push(".");
            }
            name.push(ext.to_ascii_lowercase());
            let candidate = PathBuf::from(name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn is_executable(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    file.is_file()
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
pub fn job_tree(cmd: &mut process_wrap::tokio::CommandWrap) { tree(cmd.wrap(process_wrap::tokio::KillOnDrop)) }

pub fn tree(cmd: &mut process_wrap::tokio::CommandWrap) {
    #[cfg(windows)]
    cmd.wrap(process_wrap::tokio::JobObject).wrap(process_wrap::tokio::CreationFlags(windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(CREATE_NO_WINDOW)));
    #[cfg(unix)]
    cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
}

pub trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindow for Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(CREATE_NO_WINDOW);
        self
    }
}

impl NoWindow for std::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(self, CREATE_NO_WINDOW);
        self
    }
}
