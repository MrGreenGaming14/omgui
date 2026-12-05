use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use iced::Task;
use omgui_jam::board::{CONTENT_MAX, TITLE_MAX};
use omgui_jam::graph::{Loaded, NodeKind};
use omgui_jam::run::{Exec, NodeState};
use omgui_jam::MAIN;
use omgui_ui_core::app::{App, FeatureMsg, Message};
use process_wrap::tokio::CommandWrap;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::oneshot;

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
}

struct Author { label: String, main: String }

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
        finish(app, &address.0, &address.1, entry.author, self.result)
    }
}

fn command_key(cwd: &Path, argv: Option<&[String]>, shell: Option<&str>) -> String {
    // Delimit arguments, cwd and shell/argv kind without permitting collisions.
    serde_json::to_string(&(cwd, argv, shell)).expect("session cwd and commands are UTF-8")
}

pub(super) fn approve_graph(app: &App, root: &str, loaded: &Loaded) -> Result<(), String> {
    let mut commands = loaded.top().nodes.iter().filter_map(|node| {
        let NodeKind::Program(program) = &node.kind else { return None };
        // Only authorize commands the user can see and whose arguments are already known.
        if program.argv.as_ref().is_some_and(|argv| argv.iter().any(|arg| arg.contains("{{"))) { return None; }
        Some((program.argv.as_deref(), program.shell.as_deref()))
    }).peekable();
    if commands.peek().is_none() { return Ok(()); }
    let cwd = runner::root_cwd(app, root)?;
    for (argv, shell) in commands {
        app.services.boards.approve_command(root, &command_key(&cwd, argv, shell)).map_err(|err| err.to_string())?;
    }
    Ok(())
}

pub(super) fn release_approved(app: &mut App, root: &str, id: &str) -> Task<Message> {
    let key = (root.to_owned(), id.to_owned());
    let (Some(run), Ok(cwd), Ok(board)) = (runner::run(app, &key), runner::root_cwd(app, root), app.services.boards.load(root)) else { return Task::none() };
    let paths: Vec<_> = run.nodes.iter().filter_map(|node| {
        let exec = run.held_exec(&node.path)?;
        board.approved.contains(&command_key(&cwd, exec.argv.as_deref(), exec.shell.as_deref())).then(|| node.path.clone())
    }).collect();
    if paths.is_empty() { return Task::none(); }
    release(app, &key, &paths)
}

pub fn approve(app: &mut App, root: &str, id: &str, path: &str, yes: bool) -> Task<Message> {
    let key = (root.to_owned(), id.to_owned());
    let Some(exec) = runner::run(app, &key).and_then(|run| run.held_exec(path)) else { return Task::none() };
    if !yes {
        let author = Author { label: exec.label.clone(), main: exec.main.clone() };
        return finish(app, &key, path, author, ProcessResult::failed("denied by the user".into()));
    }
    let result = runner::root_cwd(app, root).and_then(|cwd| {
        app.services.boards.approve_command(root, &command_key(&cwd, exec.argv.as_deref(), exec.shell.as_deref())).map_err(|err| err.to_string())
    });
    if app.report("Can't approve jam program", result).is_none() { return Task::none(); }
    release(app, &key, &[path.to_owned()])
}

fn release(app: &mut App, key: &Key, paths: &[String]) -> Task<Message> {
    let task = runner::advance(app, key, |run| paths.iter().flat_map(|path| run.release(path)).collect());
    Task::batch([task, runner::drive(app)])
}

pub(super) fn start(app: &mut App, key: &Key, exec: Exec) -> Task<Message> {
    let cwd = runner::root_cwd(app, &key.0);
    if let Ok(cwd) = &cwd {
        let command = command_key(cwd, exec.argv.as_deref(), exec.shell.as_deref());
        let trusted = app.services.boards.load(&key.0).is_ok_and(|board| board.approved.contains(&command));
        if !trusted {
            runner::run_mut(app, key).expect("dispatch has an active run").hold(&exec.path);
            runner::report_step(app, key);
            app.notify(format!("Jam program {} needs approval. Open the Jam tile to review its command.", exec.path));
            return Task::none();
        }
    }
    let programs = &mut app.tools_mut().jam.exec;
    programs.generation += 1;
    let generation = programs.generation;
    let key = key.clone();
    let path = exec.path.clone();
    let (cancel, stopped) = oneshot::channel();
    let author = Author { label: exec.label.clone(), main: exec.main.clone() };
    programs.running.insert((key.clone(), path.clone()), Running { generation, cancel, author });
    Task::future(async move {
        let result = tokio::select! {
            biased;
            _ = stopped => return None,
            result = async {
                match cwd {
                    Ok(cwd) => process(&cwd, &exec).await,
                    Err(err) => ProcessResult::failed(err),
                }
            } => result,
        };
        Some(Message::from(ResultMsg { key, path, generation, result }))
    }).and_then(Task::done)
}

pub(super) fn kill(app: &mut App, key: &Key, path: String) {
    let Some(entry) = app.tools_mut().jam.exec.running.remove(&(key.clone(), path.clone())) else { return };
    drop(entry.cancel);
    post(app, key, &path, entry.author, "cancelled", "Program stopped.");
}

fn finish(app: &mut App, key: &Key, path: &str, author: Author, result: ProcessResult) -> Task<Message> {
    let mut report = None;
    let task = runner::advance(app, key, |run| {
        let actions = run.exited_with_stderr(path, result.code, &result.stdout, &result.stderr);
        report = run.nodes.iter().find(|node| node.path == path && matches!(node.state, NodeState::Done | NodeState::Failed))
            .map(|node| (node.outcome.clone(), node.summary.clone()));
        actions
    });
    if let Some((outcome, summary)) = report {
        post(app, key, path, author, outcome.as_deref().unwrap_or("failed"), summary.as_deref().unwrap_or_default());
    }
    Task::batch([task, runner::drive(app)])
}

fn post(app: &mut App, key: &Key, path: &str, author: Author, outcome: &str, summary: &str) {
    let (root, run) = key;
    let id = format!("program:{run}:{path}");
    let boards = &app.services.boards;
    let result = (|| {
        boards.join(root, &id, &author.label)?;
        if author.main != MAIN { boards.channel(root, root, &author.main, std::slice::from_ref(&id))?; }
        let mut title = format!("{path}: {outcome}").replace(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'], " ");
        if let Some((end, _)) = title.char_indices().nth(TITLE_MAX) { title.truncate(end); }
        boards.post(root, &id, Some(&author.main), &title, &summary[..summary.floor_char_boundary(CONTENT_MAX.min(summary.len()))])
    })();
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

async fn process(cwd: &Path, exec: &Exec) -> ProcessResult {
    let mut command = if let Some(argv) = &exec.argv {
        let (program, args) = argv.split_first().expect("loaded program argv is nonempty");
        let program = Path::new(program);
        let resolved;
        let program = if program.is_relative() && program.components().count() > 1 {
            resolved = cwd.join(program);
            &resolved
        } else { program };
        omgui_util::exec::command(program, args, &exec.env, Some(cwd))
    } else {
        let script = exec.shell.as_ref().expect("loaded program specifies argv or shell");
        #[cfg(windows)]
        {
            let mut command = omgui_util::exec::command(Path::new("cmd"), &[], &exec.env, Some(cwd));
            command.args(["/D", "/S", "/C"]).raw_arg(format!("\"{script}\""));
            command
        }
        #[cfg(not(windows))]
        omgui_util::exec::command(Path::new("sh"), &["-c".into(), script.clone()], &exec.env, Some(cwd))
    };
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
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
    let result = tokio::time::timeout(Duration::from_millis(exec.timeout_ms), async {
        tokio::try_join!(child.0.wait(), out.drain(stdout), err.drain(stderr))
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
    async fn drain(&mut self, mut pipe: impl AsyncRead + Unpin) -> std::io::Result<()> {
        let mut buf = [0; 4096];
        loop {
            let n = pipe.read(&mut buf).await?;
            if n == 0 { return Ok(()); }
            let bytes = &buf[..n];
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
