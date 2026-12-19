use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;

use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result};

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

pub use crate::platform::exec::*;

pub fn which(program: impl AsRef<Path>) -> Option<PathBuf> {
    which_in(program.as_ref(), std::env::var_os("PATH").as_deref(), std::env::var_os("PATHEXT").as_deref())
}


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
    out.status.success().then_some(stdout).ok_or_else(|| omgui_util_api::error::err(Errc::Io, format!("{}: {}", out.status, first_stderr(&out.stderr))))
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

    pub fn spawn_reader(r: impl std::io::Read + Send + 'static, lines: usize) -> Self {
        let (done, closed) = tokio::sync::watch::channel(false);
        let tail = Self(Arc::default(), closed);
        let ring = tail.0.clone();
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
