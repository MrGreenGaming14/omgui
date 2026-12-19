use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use omgui_ext_api::{HostCall, Invocation, ProcessResult};
use serde_json::{Value, json};
use crate::board::{CONTENT_MAX, TITLE_MAX};
use crate::run::{Action, Exec, FaultKind, NodeState, PendingExec, ResolvedInvocation, Run, Status};
use crate::USER;
use super::runner::{self, Key};
use super::{Runtime, Effects, runtime::Attempt};
use crate::run::RunStatus;

#[derive(Default)]
pub(super) struct Programs {
    running: HashMap<(Key, String), Running>,
}

struct Running {
    request: String,
    main: String,
    status: Option<Status>,
}

pub(super) fn event(app: &mut Runtime, mut data: Value) -> Effects {
    let Some(request) = data["request"].as_str() else { return Effects::none(); };
    let programs = &mut app.state.exec.running;
    let Some((address, running)) = programs.iter_mut().find(|(_, r)| r.request == request) else { return Effects::none(); };
    if data["result"].is_null() {
        if let Some(status) = data["line"].as_str().and_then(Status::parse) {
            running.status = Some(status);
            let _ = app.call(HostCall::Changed { path: "runs".into() });
        }
        return Effects::none();
    }
    let address = address.clone();
    let entry = programs.remove(&address).unwrap();
    let (key, path) = address;
    let result = serde_json::from_value(data["result"].take()).unwrap_or_else(|e| ProcessResult::fault(e.to_string()));
    complete(app, key, path, entry, result)
}

fn complete(app: &mut Runtime, key: Key, path: String, entry: Running, result: ProcessResult) -> Effects {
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
    if app.report("Can't approve jam program", result.map_err(|error| error.message)).is_none() { return Effects::none(); }
    let mut released = None;
    let task = runner::advance(app, &key, |run| {
        run.program_approved(path, USER);
        released = run.release(path).pop();
        Vec::new()
    });
    let launch = match released {
        Some(Action::Exec(exec)) => admit(app, &key, exec, invocation, USER),
        None => Effects::none(),
        Some(_) => unreachable!("releasing a program only emits a program launch"),
    };
    Effects::batch([task, launch, runner::drive(app)])
}

pub(super) fn start(app: &mut Runtime, key: &Key, exec: Exec) -> Effects {
    let id = program_id(&key.1, &exec.path);
    let enrolled = (|| {
        let boards = &app.services.boards;
        boards.join(&key.0, &id, &exec.label).map_err(|e| e.message)?;
        boards.set_member_node(&key.0, &id, &key.1, &exec.path).map_err(|e| e.message)?;
        runner::enroll_channels(app, key, &exec.path, &exec.main, exec.channel.as_deref(), &[id])
    })();
    app.report("Can't enroll jam program", enrolled);
    match authorized(app, key, &exec) {
        Ok(Authorization::Approved(invocation, by)) => admit(app, key, exec, invocation, by),
        Ok(Authorization::Pending(invocation)) => hold(app, key, &exec.path, &invocation),
        Err(error) => spawn(app, key, exec.path, exec.main, Err(error)),
    }
}

enum Authorization { Approved(ResolvedInvocation, &'static str), Pending(ResolvedInvocation) }

fn authorized(app: &Runtime, key: &Key, exec: &Exec) -> Result<Authorization, String> {
    let node = runner::run(app, key).and_then(|run| run.nodes.iter().find(|node| node.path == exec.path));
    let previous = node.and_then(|node| node.pending.as_ref().or(node.invocation.as_ref()));
    let cwd = working_directory(app, &key.0, previous)?;
    let invocation = exec.resolve(&cwd);
    let board = app.services.boards.load(&key.0);
    let full = board.as_ref().is_ok_and(|board| board.permissions.as_deref() == Some("full"));
    let changed = previous.is_some_and(|previous| previous.reviewed_key() != Some(invocation.approval_key()));
    let trusted = full || (!changed && board.is_ok_and(|board| board.approved.iter().any(|key| key == invocation.approval_key())));
    if !trusted { return Ok(Authorization::Pending(invocation)); }
    Ok(Authorization::Approved(invocation, if full { "jam mode" } else { USER }))
}

fn admit(app: &mut Runtime, key: &Key, exec: Exec, _invocation: ResolvedInvocation, _by: &str) -> Effects {
    app.queue(key, exec.path, true);
    Effects::none()
}

pub(super) fn launch_queued(app: &mut Runtime, key: &Key, path: &mut String, room: bool) -> Attempt {
    let Some(run) = runner::run(app, key) else { return Attempt::Done(Effects::none()); };
    let Some(exec) = run.running_exec(path) else { return Attempt::Done(Effects::none()); };
    if run.status == RunStatus::Paused { return Attempt::Retry(Effects::none()); }
    match authorized(app, key, exec) {
        Ok(_) if !room => {
            runner::wait_for_host_capacity(app, key, path);
            Attempt::Retry(Effects::none())
        }
        Ok(Authorization::Approved(invocation, by)) => {
            let program = Program { invocation, label: exec.label.clone(), env: exec.env.clone(), timeout_ms: exec.timeout_ms };
            let main = exec.main.clone();
            Attempt::Launched(dispatch(app, key, std::mem::take(path), main, program, by))
        }
        Ok(Authorization::Pending(invocation)) => Attempt::Done(hold(app, key, path, &invocation)),
        Err(error) => {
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
    let result = program.and_then(|program| {
        let command = &program.invocation;
        let executable = command.executable().ok_or_else(|| format!("Could not find executable for {}", command.display_command()))?;
        let invocation = json!(Invocation {
            executable: executable.into(), args: command.args().to_vec(), raw_arg: command.raw_arg().map(str::to_owned),
            cwd: command.cwd().into(), label: program.label, env: program.env.to_vec(), timeout_ms: program.timeout_ms,
        });
        let approval = app.call(HostCall::Approval { session: key.0.clone(), action: invocation.clone() })?;
        let review = approval["review"].as_str().ok_or("approval required")?.to_owned();
        let result = app.call(HostCall::Exec { session: key.0.clone(), invocation, review })?;
        result["request"].as_str().map(str::to_owned).ok_or_else(|| "missing execution request".into())
    });
    match result {
        Ok(request) => {
            app.state.exec.running.insert((key.clone(), path), Running { request, main, status: None });
            Effects::none()
        }
        Err(error) => complete(app, key.clone(), path, Running { request: String::new(), main, status: None }, ProcessResult::fault(error)),
    }
}

pub(super) fn kill(app: &mut Runtime, key: &Key, path: String) {
    let Some(entry) = app.state.exec.running.remove(&(key.clone(), path.clone())) else { return };
    app.report("Cancel Jam program", app.call(HostCall::Cancel { request: entry.request }));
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
    app.report("Can't post jam program result", result.map_err(|error| error.message));
}

pub(super) fn status(app: &Runtime, session: &str) -> Value {
    let active = app.state.exec.running.iter().filter_map(|(((root, run), path), program)| {
        if root != session { return None; }
        let status = program.status.as_ref()?;
        Some(json!({"run":run,"path":path,"text":status.text,"progress":status.progress}))
    });
    Value::Array(active.collect())
}
