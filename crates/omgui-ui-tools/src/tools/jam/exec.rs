use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use iced::Task;
use omgui_jam::board::{CONTENT_MAX, TITLE_MAX};
use omgui_jam::run::{Action, Exec, NodeState, PendingExec, ResolvedInvocation, Run, Status};
use omgui_jam::USER;
use omgui_ui_core::app::{App, FeatureMsg, Message};
use omgui_util::exec::NoWindow as _;
use omgui_util::workload::{Owner, track_tokio};
use process_wrap::tokio::CommandWrap;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{oneshot, watch};

use crate::tools::StateAccess as _;
use super::runner::{self, Key};

#[derive(Default)]
pub(super) struct Programs {
    running: HashMap<(Key, String), Running>,
    generation: u64,
}

struct Running {
    generation: u64,
    cancel: oneshot::Sender<()>,
    author: Author,
    status: Option<Status>,
}

/// The latest status line of a running program, if it printed one.
pub fn status<'a>(app: &'a App, root: &str, run: &str, path: &str) -> Option<&'a Status> {
    app.tools().jam.exec.running.iter()
        .find(|(((r, id), p), _)| r == root && id == run && p == path)
        .and_then(|(_, running)| running.status.as_ref())
}

struct Author { main: String }

#[derive(Clone, Debug)]
struct ResultMsg {
    key: Key,
    path: String,
    generation: u64,
    result: ProcessResult,
}

#[derive(Clone, Debug)]
struct ProcessResult { code: Option<i32>, stdout: String, stderr: String }

impl ProcessResult {
    fn failed(reason: String) -> Self { Self { code: None, stdout: reason, stderr: String::new() } }
}

impl FeatureMsg for ResultMsg {
    fn update(self, app: &mut App) -> Task<Message> {
        let address = (self.key, self.path);
        let running = &mut app.tools_mut().jam.exec.running;
        if !running.get(&address).is_some_and(|entry| entry.generation == self.generation) { return Task::none(); }
        let entry = running.remove(&address).expect("the matching launch is tracked");
        finish(app, &address.0, &address.1, entry.author, |run| {
            run.exited_with_stderr(&address.1, self.result.code, &self.result.stdout, &self.result.stderr)
        })
    }
}

#[derive(Clone, Debug)]
struct StatusMsg {
    key: Key,
    path: String,
    generation: u64,
    status: Status,
}

impl FeatureMsg for StatusMsg {
    fn update(self, app: &mut App) -> Task<Message> {
        let running = app.tools_mut().jam.exec.running.get_mut(&(self.key, self.path));
        if let Some(entry) = running.filter(|entry| entry.generation == self.generation) { entry.status = Some(self.status); }
        Task::none()
    }
}

/// At most one status update per interval reaches the app; later lines replace earlier ones.
const STATUS_INTERVAL: Duration = Duration::from_millis(250);

fn status_updates(receiver: watch::Receiver<Option<Status>>) -> impl futures::Stream<Item = Status> {
    futures::stream::unfold(receiver, |mut receiver| async move {
        receiver.changed().await.ok()?;
        tokio::time::sleep(STATUS_INTERVAL).await;
        let status = receiver.borrow_and_update().clone()?;
        Some((status, receiver))
    })
}

pub fn approve(app: &mut App, root: &str, id: &str, path: &str, yes: bool, reviewed: Option<&str>) -> Task<Message> {
    let key = (root.to_owned(), id.to_owned());
    let Some(run) = runner::run(app, &key) else { return Task::none() };
    let Some(exec) = run.held_exec(path) else { return Task::none() };
    if !yes {
        let author = Author { main: exec.main.clone() };
        return finish(app, &key, path, author, |run| run.denied(path));
    }
    let pending = run.nodes.iter().find(|node| node.path == path).and_then(|node| node.pending.as_ref());
    let invocation = match working_directory(app, root, pending) {
        Ok(cwd) => exec.resolve(&cwd),
        Err(error) => {
            app.notify(format!("Can't approve jam program: {error}"));
            return Task::none();
        }
    };
    let pending_key = pending.and_then(PendingExec::reviewed_key);
    if pending_key != Some(invocation.approval_key()) {
        return hold(app, &key, path, &invocation);
    }
    if reviewed != pending_key {
        return Task::none();
    }
    let result = app.services.boards.approve_command(root, invocation.approval_key());
    if app.report("Can't approve jam program", result).is_none() { return Task::none(); }
    let mut released = None;
    let task = runner::advance(app, &key, |run| {
        run.program_approved(path, USER);
        released = run.release(path).pop();
        Vec::new()
    });
    let launch = match released {
        Some(Action::Exec(exec)) => dispatch(app, &key, exec, invocation, USER),
        None => Task::none(), // A paused run dispatches on resume.
        Some(_) => unreachable!("releasing a program only emits a program launch"),
    };
    Task::batch([task, launch, runner::drive(app)])
}

pub(super) fn start(app: &mut App, key: &Key, exec: Exec) -> Task<Message> {
    let id = program_id(&key.1, &exec.path);
    let enrolled = (|| {
        let boards = &app.services.boards;
        boards.join(&key.0, &id, &exec.label).map_err(|e| e.to_string())?;
        boards.set_member_node(&key.0, &id, &key.1, &exec.path).map_err(|e| e.to_string())?;
        runner::enroll_channels(app, key, &exec.path, &exec.main, exec.channel.as_deref(), &[id])
    })();
    app.report("Can't enroll jam program", enrolled);
    let node = runner::run(app, key).and_then(|run| run.nodes.iter().find(|node| node.path == exec.path));
    let previous = node.and_then(|node| node.pending.as_ref().or(node.invocation.as_ref()));
    let cwd = match working_directory(app, &key.0, previous) {
        Ok(cwd) => cwd,
        Err(err) => return spawn(app, key, exec, Err(err)),
    };
    let invocation = exec.resolve(&cwd);
    let board = app.services.boards.load(&key.0);
    let full = board.as_ref().is_ok_and(|board| board.permissions.as_deref() == Some("full"));
    let changed = previous.is_some_and(|previous| previous.reviewed_key() != Some(invocation.approval_key()));
    let trusted = full || (!changed && board.is_ok_and(|board| board.approved.iter().any(|key| key == invocation.approval_key())));
    if !trusted { return hold(app, key, &exec.path, &invocation); }
    dispatch(app, key, exec, invocation, if full { "jam mode" } else { USER })
}

fn working_directory(app: &App, root: &str, previous: Option<&PendingExec>) -> Result<PathBuf, String> {
    runner::root_cwd(app, root).or_else(|error| previous.map(|exec| PathBuf::from(&exec.cwd)).ok_or(error))
}

fn hold(app: &mut App, key: &Key, path: &str, invocation: &ResolvedInvocation) -> Task<Message> {
    let task = runner::advance(app, key, |run| {
        run.hold(path, invocation);
        Vec::new()
    });
    app.notify(format!("Jam program {path} needs approval. Open the Jam tile to review its command."));
    task
}

fn dispatch(app: &mut App, key: &Key, exec: Exec, invocation: ResolvedInvocation, by: &str) -> Task<Message> {
    let _ = runner::advance(app, key, |run| {
        run.program_dispatched(&exec.path, &invocation);
        run.program_approved(&exec.path, by);
        Vec::new()
    });
    spawn(app, key, exec, Ok(invocation))
}

fn spawn(app: &mut App, key: &Key, exec: Exec, invocation: Result<ResolvedInvocation, String>) -> Task<Message> {
    let programs = &mut app.tools_mut().jam.exec;
    programs.generation += 1;
    let generation = programs.generation;
    let key = key.clone();
    let path = exec.path.clone();
    let (cancel, stopped) = oneshot::channel();
    let author = Author { main: exec.main.clone() };
    programs.running.insert((key.clone(), path.clone()), Running { generation, cancel, author, status: None });
    let (status, statuses) = watch::channel(None);
    let (status_key, status_path) = (key.clone(), path.clone());
    let updates = Task::run(status_updates(statuses), move |status| {
        Message::from(StatusMsg { key: status_key.clone(), path: status_path.clone(), generation, status })
    });
    let program = Task::future(async move {
        let result = tokio::select! {
            biased;
            _ = stopped => return None,
            result = async {
                match invocation {
                    Ok(invocation) => process(&invocation, &exec, &status).await,
                    Err(err) => ProcessResult::failed(err),
                }
            } => result,
        };
        Some(Message::from(ResultMsg { key, path, generation, result }))
    }).and_then(Task::done);
    Task::batch([program, updates])
}

pub(super) fn kill(app: &mut App, key: &Key, path: String) {
    let Some(entry) = app.tools_mut().jam.exec.running.remove(&(key.clone(), path.clone())) else { return };
    drop(entry.cancel);
    post(app, key, &path, entry.author, "cancelled", "Program stopped.");
}

fn finish(app: &mut App, key: &Key, path: &str, author: Author, step: impl FnOnce(&mut Run) -> Vec<Action>) -> Task<Message> {
    let mut report = None;
    let task = runner::advance(app, key, |run| {
        let actions = step(run);
        report = run.nodes.iter().find(|node| node.path == path && matches!(node.state, NodeState::Done | NodeState::Failed))
            .map(|node| (node.outcome.clone(), node.summary.clone()));
        actions
    });
    if let Some((outcome, summary)) = report {
        post(app, key, path, author, outcome.as_deref().unwrap_or("failed"), summary.as_deref().unwrap_or_default());
    }
    Task::batch([task, runner::drive(app)])
}

fn program_id(run: &str, path: &str) -> String { format!("program:{run}:{path}") }

fn post(app: &mut App, key: &Key, path: &str, author: Author, outcome: &str, summary: &str) {
    let (root, run) = key;
    let id = program_id(run, path);
    let boards = &app.services.boards;
    let mut title = format!("{path}: {outcome}").replace(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'], " ");
    if let Some((end, _)) = title.char_indices().nth(TITLE_MAX) { title.truncate(end); }
    let result = boards.post(root, &id, Some(&author.main), &title, &summary[..summary.floor_char_boundary(CONTENT_MAX.min(summary.len()))]);
    app.report("Can't post jam program result", result);
}

struct Job(Box<dyn process_wrap::tokio::ChildWrapper>);

impl Drop for Job {
    fn drop(&mut self) {
        // On Unix, process-wrap's KillOnDrop only sets Tokio's single-child flag.
        #[cfg(unix)]
        let _ = self.0.start_kill();
    }
}

async fn process(invocation: &ResolvedInvocation, exec: &Exec, status: &watch::Sender<Option<Status>>) -> ProcessResult {
    let Some(executable) = invocation.executable() else {
        return ProcessResult::failed(format!("Could not find executable for {}", invocation.display_command()));
    };
    let mut command = tokio::process::Command::new(executable);
    command.no_window().args(invocation.args()).envs(exec.env.iter().map(|(k, v)| (k, v))).current_dir(invocation.cwd());
    #[cfg(windows)]
    if let Some(raw_arg) = invocation.raw_arg() { command.raw_arg(raw_arg); }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if let Err(error) = track_tokio(&mut command, Owner::Job(format!("Jam: {}", exec.label))) {
        return ProcessResult::failed(format!("Could not start program: {error}"));
    }
    let mut command = CommandWrap::from(command);
    #[cfg(windows)]
    omgui_util::exec::job_tree(&mut command);
    #[cfg(unix)]
    omgui_util::exec::tree(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => Job(child),
        Err(err) => return ProcessResult::failed(format!("Could not start program: {err}")),
    };
    let stdout = child.0.stdout().take().expect("piped stdout");
    let stderr = child.0.stderr().take().expect("piped stderr");
    let (mut out, mut err) = (Tail::default(), Tail::default());
    let mut lines = StatusLines { line: Vec::new(), overflow: false, sender: status };
    let result = tokio::time::timeout(Duration::from_millis(exec.timeout_ms), async {
        tokio::try_join!(child.0.wait(), out.drain(stdout, Some(&mut lines)), err.drain(stderr, None))
    }).await;
    let stdout = out.into_text();
    let mut stderr = err.into_text();
    let detail = match result {
        Ok(Ok((status, (), ()))) => match status.code() {
            Some(code) => return ProcessResult { code: Some(code), stdout, stderr },
            None => format!("Program stopped: {status}"),
        },
        Ok(Err(error)) => format!("Could not complete program: {error}"),
        Err(_) => format!("Program timed out after {} ms", exec.timeout_ms),
    };
    if !stderr.is_empty() { stderr.push('\n'); }
    stderr.push_str(&detail);
    ProcessResult { code: None, stdout, stderr }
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
            // Keep the last nonempty stdout line even when followed by arbitrary whitespace.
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
        // A truncated first line must never masquerade as a complete JSON record.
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

/// Splits stdout into lines and publishes each status line; longer lines are skipped.
struct StatusLines<'a> {
    line: Vec<u8>,
    overflow: bool,
    sender: &'a watch::Sender<Option<Status>>,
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
                if !self.overflow && let Some(status) = std::str::from_utf8(&self.line).ok().and_then(Status::parse) {
                    self.sender.send_replace(Some(status));
                }
                self.line.clear();
                self.overflow = false;
            }
        }
    }
}
