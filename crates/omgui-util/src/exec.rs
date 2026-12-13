use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;

use crate::LockExt;
use crate::error::{Error, Errc, Result};

pub fn retry_busy<T>(mut spawn: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut delay = Duration::from_millis(2);
    for _ in 1..12 {
        match spawn() {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(50));
            }
            other => return other,
        }
    }
    spawn()
}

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

pub fn which(program: impl AsRef<Path>) -> Option<PathBuf> {
    which_in(program.as_ref(), std::env::var_os("PATH").as_deref(), std::env::var_os("PATHEXT").as_deref())
}

/// A POSIX `sh`: PATH first, then Git for Windows next to `git` or in its standard install folders.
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
fn sh_in_git_root(root: &Path) -> Option<PathBuf> {
    [root.join("bin").join("sh.exe"), root.join("usr").join("bin").join("sh.exe")].into_iter().find(|sh| is_executable(sh))
}

#[cfg(not(windows))]
fn git_sh() -> Option<PathBuf> { None }

pub fn resolve(program: &Path) -> PathBuf { resolve_in(program, None) }

pub fn resolve_in(program: &Path, path_var: Option<&OsStr>) -> PathBuf {
    let process_path = std::env::var_os("PATH");
    which_in(program, path_var.or(process_path.as_deref()), std::env::var_os("PATHEXT").as_deref()).unwrap_or_else(|| program.to_path_buf())
}

pub fn command(program: &Path, args: &[String], env: &[(String, String)], current_dir: Option<&Path>) -> Command {
    let mut command = Command::new(resolve(program));
    command.no_window().args(args).envs(env.iter().map(|(k, v)| (k, v)));
    if let Some(dir) = current_dir {
        command.current_dir(dir);
    }
    command
}

pub fn command_with_env<K: AsRef<str> + AsRef<OsStr>, V: AsRef<OsStr>>(program: &Path, env: impl IntoIterator<Item = (K, V)> + Clone) -> Command {
    let path_var = env.clone().into_iter().filter(|(key, _)| is_path_var(AsRef::<str>::as_ref(key))).last().map(|(_, value)| value.as_ref().to_owned());
    let mut command = Command::new(resolve_in(program, path_var.as_deref()));
    command.envs(env);
    command
}

pub fn is_path_var(name: &str) -> bool { if cfg!(windows) { name.eq_ignore_ascii_case("PATH") } else { name == "PATH" } }

pub fn which_in(program: &Path, path_var: Option<&OsStr>, pathext: Option<&OsStr>) -> Option<PathBuf> {
    if program.as_os_str().is_empty() {
        return None;
    }
    if program.components().count() > 1 || program.has_root() {
        return first_executable(program, pathext, false);
    }
    std::env::split_paths(path_var?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| first_executable(&dir.join(program), pathext, true))
}

#[cfg_attr(not(windows), allow(unused_variables))]
fn first_executable(base: &Path, pathext: Option<&OsStr>, searched: bool) -> Option<PathBuf> {
    #[cfg(windows)]
    {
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
    #[cfg(not(windows))]
    {
        is_executable(base).then(|| base.to_path_buf())
    }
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

/// Own job object on Windows / own process group on Unix so `start_kill` ends the whole tree.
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

pub fn parse_version(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let word_start = |i: usize| i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
    (0..bytes.len())
        .filter(|&i| bytes[i].is_ascii_digit() && (word_start(i) || (bytes[i - 1] == b'v' && word_start(i - 1))))
        .find_map(|start| {
            let rest = &text[start..];
            let core = rest.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
            let numbers = rest[..core].trim_end_matches('.');
            if !numbers.contains('.') {
                return None;
            }
            let tail = &rest[core..];
            if numbers.len() == core && tail.starts_with(['-', '+']) {
                let suffix = tail.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.')).count();
                return Some(rest[..core + suffix].trim_end_matches('.').to_owned());
            }
            Some(numbers.to_owned())
        })
}

pub async fn probe_cli(exe: &Path, args: &[&str], timeout: Duration) -> io::Result<String> {
    let shown = exe.display();
    let mut command = Command::new(exe);
    command.args(args);
    let name = exe.file_name().unwrap_or(exe.as_os_str()).to_string_lossy();
    let mut command = crate::workload::track_tokio(command, crate::workload::Owner::Job(format!("{name} version probe")))?;
    match tokio::time::timeout(timeout, output(&mut command)).await {
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, format!("`{shown}` didn't answer {}", args.join(" ")))),
        Ok(Err(err)) => Err(io::Error::new(err.kind(), format!("`{shown}` didn't run: {err}"))),
        Ok(Ok(out)) if !out.status.success() => {
            Err(io::Error::other(format!("`{shown} {}` failed ({}): {}", args.join(" "), out.status, first_stderr(&out.stderr))))
        }
        Ok(Ok(out)) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
    }
}

pub async fn run_checked(cmd: impl Into<crate::workload::Tracked>) -> Result<String> {
    let out = output(&mut cmd.into()).await?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    out.status.success().then_some(stdout).ok_or_else(|| Error::new(Errc::Io, format!("{}: {}", out.status, first_stderr(&out.stderr))))
}

pub async fn output(cmd: &mut crate::workload::Tracked) -> io::Result<std::process::Output> {
    cmd.command_mut().no_window().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    retry_busy(|| cmd.spawn())?.wait_with_output().await
}

fn first_stderr(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("no output").to_owned()
}

#[derive(Clone, Debug)]
pub struct StderrTail(Arc<Mutex<VecDeque<String>>>, tokio::sync::watch::Receiver<bool>);

impl StderrTail {
    pub fn spawn(r: impl AsyncRead + Unpin + Send + 'static, lines: usize) -> Self {
        Self::spawn_filtered(r, lines, |_| true)
    }

    /// Inspect complete lines before they enter the diagnostic ring. A filter
    /// can consume sensitive protocol notices without retaining their payloads.
    pub fn spawn_filtered(
        r: impl AsyncRead + Unpin + Send + 'static, lines: usize, mut keep: impl FnMut(&[u8]) -> bool + Send + 'static,
    ) -> Self {
        let (done, closed) = tokio::sync::watch::channel(false);
        let tail = Self(Arc::default(), closed);
        let ring = tail.0.clone();
        tokio::spawn(async move {
            let (mut reader, mut line) = (BufReader::new(r), Vec::new());
            while reader.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
                if keep(&line) { push(&ring, &line, lines); }
                line.clear();
            }
            done.send_replace(true);
        });
        tail
    }

    /// Like `spawn`, but reads on a dedicated thread so a still-open pipe never blocks tokio runtime shutdown.
    pub fn spawn_reader(r: impl std::io::Read + Send + 'static, lines: usize) -> Self {
        let (done, closed) = tokio::sync::watch::channel(false);
        let tail = Self(Arc::default(), closed);
        let ring = tail.0.clone();
        // The watch sender lives in the closure; if spawning fails it drops here and `closed()` resolves via the watch error.
        let _ = std::thread::Builder::new().name("stderr-tail".into()).spawn(move || {
            let (mut reader, mut line) = (std::io::BufReader::new(r), Vec::new());
            while std::io::BufRead::read_until(&mut reader, b'\n', &mut line).is_ok_and(|n| n > 0) {
                push(&ring, &line, lines);
                line.clear();
            }
            done.send_replace(true);
        });
        tail
    }

    pub fn joined(&self) -> String { self.0.locked().iter().map(String::as_str).collect::<Vec<_>>().join("\n") }

    pub async fn closed(&self) { let _ = self.1.clone().wait_for(|done| *done).await; }
}

fn push(ring: &Mutex<VecDeque<String>>, line: &[u8], lines: usize) {
    let mut ring = ring.locked();
    if ring.len() >= lines.max(1) {
        ring.pop_front();
    }
    ring.push_back(String::from_utf8_lossy(line).trim_end().to_owned());
}

pub fn shell_quote(s: &str) -> String { format!("'{}'", s.replace('\'', r"'\''")) }

#[cfg(test)]
mod tests;
