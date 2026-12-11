use super::{Action, NodeState, Run, RunStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Exec {
    pub path: String,
    pub label: String,
    pub argv: Option<Vec<String>>,
    pub shell: Option<String>,
    pub env: Vec<(String, String)>,
    pub timeout_ms: u64,
    pub main: String,
    pub channel: Option<String>,
}

impl Exec {
    pub fn resolve(&self, cwd: &Path) -> ResolvedInvocation {
        let jam_dir = self.env.iter().rev().find(|(key, _)| key == JAM_DIR).map(|(_, dir)| Path::new(dir));
        ResolvedInvocation::resolve(self.argv.as_deref(), self.shell.as_deref(), cwd, &self.env, jam_dir)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingExec {
    pub command: String,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub timeout_ms: u64,
    pub exit: BTreeMap<String, String>,
    #[serde(default)]
    approval_key: Option<String>,
}

impl PendingExec {
    pub fn reviewed_key(&self) -> Option<&str> { self.approval_key.as_deref() }
}

/// The concrete argv and directory used for both approval and launch.
pub struct ResolvedInvocation {
    executable: PathBuf,
    found: bool,
    args: Vec<OsString>,
    raw_arg: Option<String>,
    cwd: PathBuf,
    approval_key: String,
}

impl ResolvedInvocation {
    pub fn resolve(argv: Option<&[String]>, shell: Option<&str>, cwd: &Path, env: &[(String, String)], jam_dir: Option<&Path>) -> Self {
        let cwd = absolute(cwd);
        let jam_dir = jam_dir.map(absolute);
        let mut bundled_script = None;
        let (name, args, raw_arg) = if let Some(argv) = argv {
            let (name, args) = argv.split_first().expect("program argv is nonempty");
            let name = Path::new(name);
            let script = jam_dir.as_deref().filter(|_| name.is_relative()).map(|dir| dir.join(name)).filter(|script| script.is_file());
            let (name, args) = if let Some(script) = script {
                if let [program, flags @ ..] = interpreter(&script) {
                    let args = flags.iter().map(OsString::from).chain([script.as_os_str().to_owned()])
                        .chain(args.iter().map(OsString::from)).collect();
                    bundled_script = script.canonicalize().ok();
                    (PathBuf::from(program), args)
                } else {
                    (script, args.iter().map(OsString::from).collect())
                }
            } else {
                (name.to_owned(), args.iter().map(OsString::from).collect())
            };
            (name, args, None)
        } else {
            let script = shell.expect("program specifies argv or shell");
            #[cfg(windows)]
            let command = ("cmd", vec!["/D".into(), "/S".into(), "/C".into()], Some(format!("\"{script}\"")));
            #[cfg(not(windows))]
            let command = ("sh", vec!["-c".into(), script.into()], None);
            (PathBuf::from(command.0), command.1, command.2)
        };
        let executable = resolve_executable(&name, &cwd, env);
        let found = executable.is_some();
        let executable = executable.unwrap_or(name);
        // Keep the launch spelling (e.g. a symlink's basename can affect argv[0]), but
        // make retargeting a symlink invalidate the approval too.
        let target = found.then(|| executable.canonicalize().ok()).flatten();
        let cwd_target = cwd.canonicalize().ok();
        let approval_key = serde_json::to_string(&("jam-exec-v2", native_path(&executable), found,
            target.as_deref().map(native_path), Args(&args), &raw_arg, native_path(&cwd), cwd_target.as_deref().map(native_path),
            jam_dir.as_deref().map(native_path), bundled_script.as_deref().map(native_path), Env(env)))
            .expect("approval key contains only JSON-serializable values");
        Self { executable, found, args, raw_arg, cwd, approval_key }
    }

    pub fn approval_key(&self) -> &str { &self.approval_key }
    pub fn cwd(&self) -> &Path { &self.cwd }
    pub fn executable(&self) -> Option<&Path> { self.found.then_some(self.executable.as_path()) }
    pub fn args(&self) -> &[OsString] { &self.args }
    pub fn raw_arg(&self) -> Option<&str> { self.raw_arg.as_deref() }

    pub fn display_command(&self) -> String {
        let mut command = format!("{:?}", self.executable.as_os_str());
        for arg in &self.args { let _ = write!(command, " {arg:?}"); }
        if let Some(raw) = &self.raw_arg { let _ = write!(command, " {raw:?}"); }
        command
    }
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() { path.to_owned() } else { std::path::absolute(path).unwrap_or_else(|_| path.to_owned()) }
}

fn resolve_executable(program: &Path, cwd: &Path, env: &[(String, String)]) -> Option<PathBuf> {
    use omgui_util::exec::{is_path_var, which_in};

    if program.as_os_str().is_empty() { return None; }
    let pathext = std::env::var_os("PATHEXT");
    let find = |path: &Path| which_in(path, None, pathext.as_deref());
    if program.is_absolute() || program.components().count() > 1 {
        let path = cwd.join(program);
        return Some(find(&path).unwrap_or(path));
    }
    let path = env.iter().rev().find(|(key, _)| is_path_var(key)).map(|(_, value)| OsString::from(value))
        .or_else(|| std::env::var_os("PATH"));
    #[cfg(unix)]
    let path = path.or_else(|| Some(OsString::from("/bin:/usr/bin")));
    let found = path.as_ref().and_then(|path| std::env::split_paths(path).find_map(|dir| find(&cwd.join(dir).join(program))));
    #[cfg(windows)]
    let found = found.or_else(|| find(&PathBuf::from(std::env::var_os("SystemRoot")?).join("System32").join(program)));
    found
}

/// Executable folder scripts run directly; known non-executable scripts use their interpreter.
fn interpreter(script: &Path) -> &'static [&'static str] {
    #[cfg(unix)]
    if omgui_util::exec::is_executable(script) { return &[]; }
    let extension = script.extension().and_then(OsStr::to_str);
    match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("py") if cfg!(windows) => &["python"],
        Some("py") => &["python3"],
        Some("sh") => &["sh"],
        Some("ps1") => &["pwsh", "-NoProfile", "-File"],
        Some("js" | "mjs") => &["node"],
        _ => &[],
    }
}

struct Env<'a>(&'a [(String, String)]);
impl Serialize for Env<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Keep the order of supplied variables (later duplicates take precedence).
        serializer.collect_seq(self.0.iter().filter(|(key, _)| !key.starts_with("JAM_")))
    }
}

fn native_path(path: &Path) -> Native<'_> { Native(path.as_os_str()) }

struct Native<'a>(&'a OsStr);
impl Serialize for Native<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(text) = self.0.to_str() { serializer.serialize_str(text) }
        else { serializer.serialize_bytes(self.0.as_encoded_bytes()) }
    }
}

struct Args<'a>(&'a [OsString]);
impl Serialize for Args<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|arg| Native(arg)))
    }
}

/// The environment variable holding a folder jam's directory; programs' relative files resolve there first.
pub const JAM_DIR: &str = "JAM_DIR";

/// A running program's progress, reported by a stdout line such as `{"status": "test", "step": 2, "steps": 5}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    /// `(step, steps)` with `step <= steps` and `steps > 0`.
    pub progress: Option<(u32, u32)>,
}

const STATUS_CHARS: usize = 200;

impl Status {
    /// `None` unless `line` is a JSON object with a string `status` and no `outcome` (the final report).
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        if !line.starts_with('{') { return None; }
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        if value.get("outcome").is_some() { return None; }
        let text = value.get("status")?.as_str()?;
        let count = |key| value.get(key).and_then(serde_json::Value::as_u64).and_then(|n| u32::try_from(n).ok());
        let progress = count("step").zip(count("steps")).filter(|&(_, steps)| steps > 0).map(|(step, steps)| (step.min(steps), steps));
        let text = text.trim().chars().map(|ch| if ch.is_control() { ' ' } else { ch }).take(STATUS_CHARS).collect();
        Some(Self { text, progress })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct LiveProgram {
    pub group: usize,
    pub exec: Exec,
    pub exit: BTreeMap<String, String>,
    pub restart: bool,
    #[serde(default)]
    pub faulted: bool,
}

impl LiveProgram {
    fn invocation(&self, resolved: &ResolvedInvocation) -> PendingExec {
        PendingExec { command: resolved.display_command(), cwd: resolved.cwd().to_string_lossy().into_owned(),
            env: self.exec.env.clone(), timeout_ms: self.exec.timeout_ms, exit: self.exit.clone(),
            approval_key: Some(resolved.approval_key().to_owned()) }
    }
}

impl Run {
    pub fn exited(&mut self, path: &str, code: Option<i32>, output: &str) -> Vec<Action> {
        self.exited_with_stderr(path, code, output, "")
    }

    pub fn exited_with_stderr(&mut self, path: &str, code: Option<i32>, stdout: &str, stderr: &str) -> Vec<Action> {
        let Some(row) = self.program_row(path) else { return Vec::new() };
        if self.nodes[row].state != NodeState::Running || self.programs[&row].restart { return Vec::new() }
        let program = self.programs.remove(&row).unwrap();
        let group = &self.groups[program.group];
        let scope = group.scope;
        let allowed = group.outcomes.as_deref().unwrap_or_else(|| &self.graph(scope).nodes[group.node.unwrap()].outcomes);
        let report = code.and_then(|_| stdout.lines().rev().find(|line| !line.trim().is_empty()))
            .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value.get("outcome").and_then(serde_json::Value::as_str).is_some_and(|outcome| allowed.iter().any(|name| name == outcome)));
        let outcome = report.as_ref().and_then(|value| value["outcome"].as_str())
            .or_else(|| code.and_then(|code| exit_outcome(&program.exit, allowed, code))).unwrap_or("failed");
        let state = if code.is_none() || (outcome == "failed" && !allowed.iter().any(|name| name == "failed")) {
            NodeState::Failed
        } else { NodeState::Done };
        let outcome = outcome.to_owned();
        let output = tail(stdout, stderr);
        let (summary, items) = if let Some(mut report) = report {
            let summary = match report["summary"].take() {
                serde_json::Value::String(summary) => summary,
                _ => output.clone(),
            };
            let items = serde_json::from_value(report["items"].take()).unwrap_or_default();
            (summary, items)
        } else { (output.clone(), Vec::new()) };
        let node = &mut self.nodes[row];
        node.outcome = Some(outcome);
        node.summary = Some(summary);
        node.items = items;
        let visit = node.current_visit();
        visit.exit = code;
        visit.output = Some(output);
        self.count_live(scope, false);
        self.complete(row, program.group, state);
        self.pump()
    }

    pub fn denied(&mut self, path: &str) -> Vec<Action> {
        let Some(row) = self.program_row(path) else { return Vec::new() };
        if self.nodes[row].state != NodeState::Held { return Vec::new() }
        let group = self.programs.remove(&row).unwrap().group;
        self.nodes[row].outcome = Some("denied".into());
        self.nodes[row].summary = Some("Denied by the user".into());
        self.count_live(self.groups[group].scope, false);
        self.complete(row, group, NodeState::Failed);
        self.pump()
    }

    pub fn hold(&mut self, path: &str, invocation: &ResolvedInvocation) {
        let Some(row) = self.program_row(path) else { return };
        let node = &mut self.nodes[row];
        if node.state == NodeState::Held && node.pending.as_ref().and_then(PendingExec::reviewed_key) == Some(invocation.approval_key()) { return }
        node.pending = Some(self.programs[&row].invocation(invocation));
        node.approval = None;
        node.approval_at = None;
        node.state = NodeState::Held;
        node.waiting = None;
        self.log(Some(row), format!("{path} held for approval"));
    }

    pub fn held_exec(&self, path: &str) -> Option<&Exec> {
        let row = self.program_row(path)?;
        (self.nodes[row].state == NodeState::Held).then_some(&self.programs[&row].exec)
    }

    pub fn program_approved(&mut self, path: &str, by: &str) {
        let Some(row) = self.program_row(path) else { return };
        if self.nodes[row].approval.is_some() { return }
        self.nodes[row].approval = Some(format!("Approved by {by}"));
        self.nodes[row].approval_at = Some(self.clock);
        self.log(Some(row), format!("{path} approved by {by}"));
    }

    pub fn program_dispatched(&mut self, path: &str, invocation: &ResolvedInvocation) {
        let Some(row) = self.program_row(path) else { return };
        let node = &mut self.nodes[row];
        node.waiting = None;
        let previous = node.pending.take().or(node.invocation.take());
        if previous.as_ref().is_some_and(|pending| pending.reviewed_key() != Some(invocation.approval_key())) {
            node.approval = None;
            node.approval_at = None;
        }
        node.invocation = Some(previous.filter(|pending| pending.reviewed_key() == Some(invocation.approval_key()))
            .unwrap_or_else(|| self.programs[&row].invocation(invocation)));
    }

    pub fn release(&mut self, path: &str) -> Vec<Action> {
        let Some(row) = self.program_row(path) else { return Vec::new() };
        if self.nodes[row].state != NodeState::Held { return Vec::new() }
        self.nodes[row].state = NodeState::Running;
        let program = self.programs.get_mut(&row).unwrap();
        if self.status == RunStatus::Paused {
            program.restart = true;
            Vec::new()
        } else {
            self.nodes[row].current_visit().started = self.clock;
            vec![Action::Exec(program.exec.clone())]
        }
    }

    pub(super) fn program_row(&self, path: &str) -> Option<usize> {
        self.programs.iter().find_map(|(&row, program)| (!program.faulted && program.exec.path == path).then_some(row))
    }

    pub(super) fn program_env(&self, scope: usize, path: &str, item: Option<&str>) -> Vec<(String, String)> {
        let context = &self.scopes[scope];
        let mut env = vec![
            ("JAM_RUN".into(), self.id.clone()), ("JAM_NODE".into(), path.into()), ("JAM_ITEM".into(), item.unwrap_or_default().into()),
        ];
        env.extend(self.graph(scope).folder().map(|dir| (JAM_DIR.into(), dir.to_string_lossy().into_owned())));
        env.extend(context.args.iter().map(|(name, value)| (format!("JAM_ARG_{}", upper_snake(name)), value.clone())));
        for (node, progress) in self.graph(scope).nodes.iter().zip(&context.progress) {
            let Some(group) = progress.latest.map(|id| &self.groups[id]).filter(|g| g.remaining == 0) else { continue };
            let name = upper_snake(&node.id);
            env.push((format!("JAM_OUT_{name}_SUMMARY"), group.summary.clone()));
            env.push((format!("JAM_OUT_{name}_ITEMS"), group.items.join("\n")));
        }
        env
    }
}

fn exit_outcome<'a>(map: &'a BTreeMap<String, String>, outcomes: &'a [String], code: i32) -> Option<&'a str> {
    if map.is_empty() { return outcomes.get(usize::from(code != 0)).map(String::as_str) }
    map.get(&code.to_string()).or_else(|| map.iter().find_map(|(key, value)| (key.parse::<i32>() == Ok(code)).then_some(value)))
        .or_else(|| map.get("*")).or_else(|| outcomes.get(usize::from(code != 0))).map(String::as_str)
}

fn upper_snake(name: &str) -> String {
    name.chars().map(|ch| if ch.is_ascii_alphanumeric() { ch.to_ascii_uppercase() } else { '_' }).collect()
}

fn tail(stdout: &str, stderr: &str) -> String {
    let mut lines = [""; 20];
    let mut count = 0;
    let mut remaining: usize = 4096;
    for line in stderr.lines().rev().chain(stdout.lines().rev()).take(lines.len()) {
        let start = line.ceil_char_boundary(line.len().saturating_sub(remaining));
        lines[count] = &line[start..];
        count += 1;
        let bytes = line.len() - start;
        if start > 0 || bytes >= remaining { break }
        remaining -= bytes + 1;
    }
    lines[..count].reverse();
    lines[..count].join("\n")
}
