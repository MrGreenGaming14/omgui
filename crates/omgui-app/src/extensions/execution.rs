use super::*;
use crate::platform::{self, Job};
use omgui_ext_api::{Invocation, ProcessResult};
use omgui_workload::{Owner, track_tokio, process::NoWindow as _};
use serde_json::json;
use std::{collections::VecDeque, process::Stdio, time::Duration};
use tokio::{io::{AsyncRead, AsyncReadExt}, sync::{oneshot, watch}};

pub(super) fn start(app: &Runtime, entry: &Installed, session: String, value: Value, request: String) -> RpcResult {
    let invocation = if entry.manifest.trust == Trust::Bundled {
        serde_json::from_value::<Invocation>(value).map_err(|error| error.to_string())?
    } else {
        let command = value["cmd"].as_str().ok_or("expected a command")?;
        let cwd = delegation::session_tools::with_local_dom(app, &session, |dom| {
            dom.root()?.str_attr(omgui_core_api::attr::CWD).map(std::path::PathBuf::from)
        }).flatten().filter(|dir| dir.is_absolute()).ok_or("session working directory unavailable")?;
        #[cfg(unix)] let (executable, args) = ("/bin/sh", vec!["-c".into(), command.into()]);
        #[cfg(windows)] let (executable, args) = ("cmd.exe", vec!["/d".into(), "/s".into(), "/c".into(), command.into()]);
        Invocation { executable: executable.into(), args, raw_arg: None, cwd, env: Vec::new(), timeout_ms: 600_000, label: entry.manifest.title.clone() }
    };
    let (cancel, stopped) = oneshot::channel();
    entry.jobs.locked().insert(request.clone(), cancel);
    let response = json!({"request":request});
    let owner = entry.manifest.id.clone();
    app.launch(Effects::job(move |app| async move {
        let (sender, mut status) = watch::channel(None);
        let process = process(&invocation, &sender);
        tokio::pin!(process, stopped);
        loop {
            let result = tokio::select! {
                biased;
                _ = &mut stopped => return,
                result = &mut process => Some(result),
                Ok(()) = status.changed() => None,
            };
            let done = result.is_some();
            let data = json!({"request":request,"result":result,"line":status.borrow_and_update().as_ref()});
            app.with_orchestration(|runtime| {
                let Ok(entry) = runtime.state.interop.extensions.lookup(&owner) else { return; };
                if !entry.enabled() || !entry.jobs.locked().contains_key(&request) { return; }
                if done { entry.jobs.locked().remove(&request); }
                if let Err(error) = entry.hook(runtime, &session, "process", data) { runtime.notify(error); }
            });
            if done { return; }
        }
    }));
    Ok(response)
}

async fn process(invocation: &Invocation, status: &watch::Sender<Option<String>>) -> ProcessResult {
    let mut command = tokio::process::Command::new(&invocation.executable);
    command.no_window().args(&invocation.args);
    #[cfg(windows)]
    if let Some(raw_arg) = &invocation.raw_arg { command.raw_arg(raw_arg); }
    command.envs(invocation.env.iter().map(|(k, v)| (k, v))).current_dir(&invocation.cwd);
    let label = &invocation.label;
    let timeout_ms = invocation.timeout_ms;
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut command = match track_tokio(command, Owner::Job(format!("Extension: {label}"))) {
        Ok(tracked) => tracked.wrapped(),
        Err(error) => {
        return ProcessResult::fault(format!("Could not start program {}: {error}", invocation.executable.display()));
        }
    };
    platform::job_tree(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => Job(child),
        Err(err) => return ProcessResult::fault(format!("Could not start program {}: {err}", invocation.executable.display())),
    };
    let stdout = child.0.stdout().take().expect("piped stdout");
    let stderr = child.0.stderr().take().expect("piped stderr");
    let (mut out, mut err) = (Tail::default(), Tail::default());
    let mut lines = StatusLines { line: Vec::new(), overflow: false, sender: status };
    let result = tokio::time::timeout(Duration::from_millis(timeout_ms), async {
        tokio::try_join!(child.0.wait(), out.drain(stdout, Some(&mut lines)), err.drain(stderr, None))
    }).await;
    let stdout = out.into_text();
    let mut stderr = err.into_text();
    let fault = matches!(&result, Ok(Err(_)));
    let detail = match result {
        Ok(Ok((status, (), ()))) => match status.code() {
            Some(code) => return ProcessResult { code: Some(code), stdout, stderr, fault: false },
            None => format!("Program stopped: {status}"),
        },
        Ok(Err(error)) => format!("Could not complete program: {error}"),
        Err(_) => format!("Program timed out after {timeout_ms} ms"),
    };
    if !stderr.is_empty() { stderr.push('\n'); }
    stderr.push_str(&detail);
    ProcessResult { code: None, stdout, stderr, fault }
}

const TAIL_BYTES: usize = 16 * 1024;

#[derive(Default)]
struct Tail {
    bytes: VecDeque<u8>,
    blanks: VecDeque<u8>,
    cropped: bool,
}

impl Tail {
    async fn drain(&mut self, mut pipe: impl AsyncRead + Unpin, mut lines: Option<&mut StatusLines<'_>>) -> std::io::Result<()> {
        let mut buf = [0; 4096];
        loop {
            let n = pipe.read(&mut buf).await?;
            if n == 0 { return Ok(()); }
            let bytes = &buf[..n];
            if let Some(lines) = lines.as_deref_mut() { lines.feed(bytes); }
            if let Some(end) = bytes.iter().rposition(|b| !b.is_ascii_whitespace()) {
                let (first, second) = self.blanks.as_slices();
                append_tail(&mut self.bytes, first, &mut self.cropped);
                append_tail(&mut self.bytes, second, &mut self.cropped);
                append_tail(&mut self.bytes, &bytes[..=end], &mut self.cropped);
                self.blanks.clear();
                self.blanks.extend(&bytes[end + 1..]);
            } else {
                append_tail(&mut self.blanks, bytes, &mut false);
            }
        }
    }

    fn into_text(mut self) -> String {
        let bytes = self.bytes.make_contiguous();
        if !self.cropped { return String::from_utf8_lossy(bytes).into_owned(); }
        format!("…{}", String::from_utf8_lossy(bytes))
    }
}

fn append_tail(tail: &mut VecDeque<u8>, bytes: &[u8], cropped: &mut bool) {
    let dropped = (tail.len() + bytes.len()).saturating_sub(TAIL_BYTES);
    if dropped != 0 {
        *cropped = tail[dropped - 1] != b'\n';
        tail.drain(..dropped);
    }
    tail.extend(bytes);
}

const STATUS_LINE_MAX: usize = 4096;

struct StatusLines<'a> {
    line: Vec<u8>,
    overflow: bool,
    sender: &'a watch::Sender<Option<String>>,
}

impl StatusLines<'_> {
    fn feed(&mut self, bytes: &[u8]) {
        for chunk in bytes.split_inclusive(|&byte| byte == b'\n') {
            if !self.overflow {
                if self.line.len() + chunk.len() > STATUS_LINE_MAX {
                    self.overflow = true;
                    self.line.clear();
                } else { self.line.extend_from_slice(chunk); }
            }
            if chunk.ends_with(b"\n") {
                if !self.overflow && self.line.starts_with(b"{") && let Ok(line) = std::str::from_utf8(&self.line) {
                    self.sender.send_replace(Some(line.to_owned()));
                }
                self.line.clear();
                self.overflow = false;
            }
        }
    }
}
