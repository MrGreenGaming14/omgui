use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use omgui_jam::board::{CONTENT_MAX, TITLE_MAX};
use omgui_jam::run::{Action, Exec, FaultKind, NodeState, PendingExec, ResolvedInvocation, Run, Status};
use omgui_jam::USER;
use omgui_util::exec::NoWindow as _;
use omgui_util::workload::{Owner, track_tokio};
use process_wrap::tokio::CommandWrap;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{oneshot, watch};

use super::runner::{self, Key};
use crate::delegation::{Runtime, Effects};
use crate::delegation::admission::{Attempt, Entry, PROGRAM_TASKS};
use omgui_jam::run::RunStatus;

#[derive(Default)]
pub(super) struct Programs {
    running: HashMap<(Key, String), Running>,
    generation: u64,
}

struct Running {
    generation: u64,
    cancel: oneshot::Sender<()>,
    main: String,
    status: Option<Status>,
}

/// The latest status line of a running program, if it printed one.
pub fn status<'a>(app: &'a Runtime<'_>, root: &str, run: &str, path: &str) -> Option<&'a Status> {
    app.state.jam.exec.running.iter()
        .find(|(((r, id), p), _)| r == root && id == run && p == path)
        .and_then(|(_, running)| running.status.as_ref())
}

/// Only the current launch at this address may publish progress or settle the visit.
#[derive(Clone)]
struct Launch {
    address: (Key, String),
    generation: u64,
}

#[derive(Clone, Debug)]
struct ProcessResult { code: Option<i32>, stdout: String, stderr: String, fault: bool }

impl ProcessResult {
    fn fault(reason: String) -> Self { Self { code: None, stdout: reason, stderr: String::new(), fault: true } }
}

impl Launch {
    fn current<'a>(&self, programs: &'a mut Programs) -> Option<&'a mut Running> {
        programs.running.get_mut(&self.address).filter(|entry| entry.generation == self.generation)
    }

    fn complete(self, app: &mut Runtime, result: ProcessResult) -> Effects {
        let programs = &mut app.state.jam.exec;
        if self.current(programs).is_none() { return Effects::none(); }
        let entry = programs.running.remove(&self.address).unwrap();
        let (key, path) = self.address;
        finish(app, &key, &path, entry.main, |run| {
            let ProcessResult { code, stdout, stderr, fault } = result;
            if fault {
                let detail = if stderr.is_empty() { &stdout } else { &stderr };
                let start = detail.ceil_char_boundary(detail.len().saturating_sub(2 * 1024));
                run.fault(&path, FaultKind::ProgramDidNotStart, &detail[start..])
            } else {
                run.exited_with_stderr(&path, code, &stdout, &stderr)
            }
        })
    }

    fn update(&self, app: &mut Runtime, status: Status) {
        let Some(entry) = self.current(&mut app.state.jam.exec) else { return };
        entry.status = Some(status);
        let ((root, run), path) = self.address.clone();
        app.handle.orchestration_event(crate::delegation::OrchestrationEvent::ProgramStatus { root, run, path });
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

pub fn approve(app: &mut Runtime, root: &str, id: &str, path: &str, yes: bool, reviewed: Option<&str>) -> Effects {
    let key = (root.to_owned(), id.to_owned());
    let Some(run) = runner::run(app, &key) else { return Effects::none() };
    let Some(exec) = run.held_exec(path) else { return Effects::none() };
    if !yes {
        let main = exec.main.clone();
        return finish(app, &key, path, main, |run| run.denied(path));
    }
    let pending = run.nodes.iter().find(|node| node.path == path).and_then(|node| node.pending.as_ref());
    let invocation = match working_directory(app, root, pending) {
        Ok(cwd) => exec.resolve(&cwd),
        Err(error) => {
            app.notify(format!("Can't approve jam program: {error}"));
            return Effects::none();
        }
    };
    let pending_key = pending.and_then(PendingExec::reviewed_key);
    if pending_key != Some(invocation.approval_key()) {
        return hold(app, &key, path, &invocation);
    }
    if reviewed != pending_key {
        return Effects::none();
    }
    let result = app.services.boards.approve_command(root, invocation.approval_key());
    if app.report("Can't approve jam program", result).is_none() { return Effects::none(); }
    let mut released = None;
    let task = runner::advance(app, &key, |run| {
        run.program_approved(path, USER);
        released = run.release(path).pop();
        Vec::new()
    });
    let launch = match released {
        Some(Action::Exec(exec)) => admit(app, &key, exec, invocation, USER),
        None => Effects::none(), // A paused run dispatches on resume.
        Some(_) => unreachable!("releasing a program only emits a program launch"),
    };
    Effects::batch([task, launch, runner::drive(app)])
}

pub(super) fn start(app: &mut Runtime, key: &Key, exec: Exec) -> Effects {
    let id = program_id(&key.1, &exec.path);
    let enrolled = (|| {
        let boards = &app.services.boards;
        boards.join(&key.0, &id, &exec.label).map_err(|e| e.to_string())?;
        boards.set_member_node(&key.0, &id, &key.1, &exec.path).map_err(|e| e.to_string())?;
        runner::enroll_channels(app, key, &exec.path, &exec.main, exec.channel.as_deref(), &[id])
    })();
    app.report("Can't enroll jam program", enrolled);
    match authorized(app, key, &exec) {
        Ok((invocation, by)) => admit(app, key, exec, invocation, by),
        Err(Unauthorized::Approval(invocation)) => hold(app, key, &exec.path, &invocation),
        Err(Unauthorized::Directory(error)) => spawn(app, key, exec.path, exec.main, Err(error)),
    }
}

enum Unauthorized { Approval(ResolvedInvocation), Directory(String) }

fn authorized(app: &Runtime, key: &Key, exec: &Exec) -> Result<(ResolvedInvocation, &'static str), Unauthorized> {
    let node = runner::run(app, key).and_then(|run| run.nodes.iter().find(|node| node.path == exec.path));
    let previous = node.and_then(|node| node.pending.as_ref().or(node.invocation.as_ref()));
    let cwd = working_directory(app, &key.0, previous).map_err(Unauthorized::Directory)?;
    let invocation = exec.resolve(&cwd);
    let board = app.services.boards.load(&key.0);
    let full = board.as_ref().is_ok_and(|board| board.permissions.as_deref() == Some("full"));
    let changed = previous.is_some_and(|previous| previous.reviewed_key() != Some(invocation.approval_key()));
    let trusted = full || (!changed && board.is_ok_and(|board| board.approved.iter().any(|key| key == invocation.approval_key())));
    if !trusted { return Err(Unauthorized::Approval(invocation)); }
    Ok((invocation, if full { "jam mode" } else { USER }))
}

fn admit(app: &mut Runtime, key: &Key, exec: Exec, invocation: ResolvedInvocation, by: &str) -> Effects {
    if app.state.admission.should_defer() || !app.state.admission.has_task_room(PROGRAM_TASKS) {
        app.state.admission.push(Entry::Program { key: key.clone(), path: exec.path });
        return Effects::none(); // The run driver wakes the shared queue after applying its actions.
    }
    app.state.admission.launched_direct();
    let program = Program { invocation, label: exec.label, env: exec.env, timeout_ms: exec.timeout_ms };
    dispatch(app, key, exec.path, exec.main, program, by)
}

pub(crate) fn launch_queued(app: &mut Runtime, key: &Key, path: &mut String) -> Attempt {
    let Some(run) = runner::run(app, key) else { return Attempt::Done(Effects::none()); };
    let Some(exec) = run.running_exec(path) else { return Attempt::Done(Effects::none()); };
    if run.status == RunStatus::Paused { return Attempt::Retry(Effects::none()); }
    match authorized(app, key, exec) {
        Ok(_) if !app.state.admission.has_task_room(PROGRAM_TASKS) => {
            runner::wait_for_host_capacity(app, key, path);
            Attempt::Retry(Effects::none())
        }
        Ok((invocation, by)) => {
            let program = Program { invocation, label: exec.label.clone(), env: exec.env.clone(), timeout_ms: exec.timeout_ms };
            let main = exec.main.clone();
            Attempt::Launched(dispatch(app, key, std::mem::take(path), main, program, by))
        }
        Err(Unauthorized::Approval(invocation)) => Attempt::Done(hold(app, key, path, &invocation)),
        Err(Unauthorized::Directory(error)) => {
            let main = exec.main.clone();
            Attempt::Done(spawn(app, key, std::mem::take(path), main, Err(error)))
        }
    }
}

fn working_directory(app: &Runtime, root: &str, previous: Option<&PendingExec>) -> Result<PathBuf, String> {
    runner::root_cwd(app, root).or_else(|error| previous.map(|exec| PathBuf::from(&exec.cwd)).ok_or(error))
}

fn hold(app: &mut Runtime, key: &Key, path: &str, invocation: &ResolvedInvocation) -> Effects {
    let task = runner::advance(app, key, |run| {
        run.hold(path, invocation);
        Vec::new()
    });
    app.notify(format!("Jam program {path} needs approval. Open the Jam tile to review its command."));
    task
}

struct Program {
    invocation: ResolvedInvocation,
    label: String,
    env: Arc<[(String, String)]>,
    timeout_ms: u64,
}

fn dispatch(app: &mut Runtime, key: &Key, path: String, main: String, program: Program, by: &str) -> Effects {
    let status = runner::advance(app, key, |run| {
        run.program_dispatched(&path, &program.invocation);
        run.program_approved(&path, by);
        Vec::new()
    });
    Effects::batch([status, spawn(app, key, path, main, Ok(program))])
}

fn spawn(app: &mut Runtime, key: &Key, path: String, main: String, program: Result<Program, String>) -> Effects {
    let programs = &mut app.state.jam.exec;
    programs.generation += 1;
    let launch = Launch { address: (key.clone(), path), generation: programs.generation };
    let (cancel, stopped) = oneshot::channel();
    programs.running.insert(launch.address.clone(), Running {
        generation: launch.generation, cancel, main, status: None,
    });
    let (status, statuses) = watch::channel(None);
    let progress = launch.clone();
    let updates = Effects::job(move |app| async move {
        use futures::StreamExt;
        let mut updates = std::pin::pin!(status_updates(statuses));
        while let Some(status) = updates.next().await {
            app.with_orchestration(|runtime| progress.update(runtime, status));
        }
    });
    let program = Effects::job(move |app| async move {
        let result = tokio::select! {
            biased;
            _ = stopped => return,
            result = async {
                match program {
                    Ok(Program { invocation, label, env, timeout_ms }) => process(&invocation, &label, &env, timeout_ms, &status).await,
                    Err(err) => ProcessResult::fault(err),
                }
            } => result,
        };
        app.with_orchestration(|runtime| {
            let effects = launch.complete(runtime, result);
            runtime.launch(effects);
        });
    });
    Effects::batch([program, updates])
}

pub(super) fn kill(app: &mut Runtime, key: &Key, path: String) {
    let Some(entry) = app.state.jam.exec.running.remove(&(key.clone(), path.clone())) else { return };
    drop(entry.cancel);
    post(app, key, &path, &entry.main, "cancelled", "Program stopped.");
}

fn finish(app: &mut Runtime, key: &Key, path: &str, main: String, step: impl FnOnce(&mut Run) -> Vec<Action>) -> Effects {
    let mut report = None;
    let task = runner::advance(app, key, |run| {
        let actions = step(run);
        report = run.nodes.iter().find(|node| node.path == path && matches!(node.state, NodeState::Done | NodeState::Failed))
            .map(|node| (node.outcome.clone(), node.summary.clone()));
        actions
    });
    if let Some((outcome, summary)) = report {
        post(app, key, path, &main, outcome.as_deref().unwrap_or("failed"), summary.as_deref().unwrap_or_default());
    }
    Effects::batch([task, runner::drive(app)])
}

fn program_id(run: &str, path: &str) -> String { format!("program:{run}:{path}") }

fn post(app: &mut Runtime, key: &Key, path: &str, main: &str, outcome: &str, summary: &str) {
    let (root, run) = key;
    let id = program_id(run, path);
    let boards = &app.services.boards;
    let mut title = format!("{path}: {outcome}").replace(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'], " ");
    if let Some((end, _)) = title.char_indices().nth(TITLE_MAX) { title.truncate(end); }
    let result = boards.post(root, &id, Some(main), &title, &summary[..summary.floor_char_boundary(CONTENT_MAX.min(summary.len()))]);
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

async fn process(
    invocation: &ResolvedInvocation, label: &str, env: &[(String, String)], timeout_ms: u64, status: &watch::Sender<Option<Status>>,
) -> ProcessResult {
    let Some(executable) = invocation.executable() else {
        return ProcessResult::fault(format!("Could not find executable for {}", invocation.display_command()));
    };
    let mut command = tokio::process::Command::new(executable);
    command.no_window().args(invocation.args()).envs(env.iter().map(|(k, v)| (k, v))).current_dir(invocation.cwd());
    #[cfg(windows)]
    if let Some(raw_arg) = invocation.raw_arg() { command.raw_arg(raw_arg); }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if let Err(error) = track_tokio(&mut command, Owner::Job(format!("Jam: {label}"))) {
        return ProcessResult::fault(format!("Could not start program {}: {error}", invocation.display_command()));
    }
    let mut command = CommandWrap::from(command);
    #[cfg(windows)]
    omgui_util::exec::job_tree(&mut command);
    #[cfg(unix)]
    omgui_util::exec::tree(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => Job(child),
        Err(err) => return ProcessResult::fault(format!("Could not start program {}: {err}", invocation.display_command())),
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
