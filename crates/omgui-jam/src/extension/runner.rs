mod native;
pub(super) use native::{native_root, worker_started, worker_end};

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use omgui_bus::SessionId;
use omgui_harness_api::Prompt;
use omgui_ext_api::{BoardJoin, HostCall, Spawn};
use serde_json::{Value, json};
use crate::{MAIN, USER};
use crate::board::{Board, CONTENT_MAX, RunEntry};
use crate::graph::{self, Execution, Graph, Loaded, LoadError, NodeKind, Roots};
use crate::run::{Action, AgentSettings, Control, Defaults, FaultKind, NodeState, Resolve, ResolvedInvocation, Run, RunStatus, Start};
use crate::settings::{JamSettings, JamOverrides, validate_jam_overrides};
use omgui_util_api::time::now_ms;
use schemars::JsonSchema;
use serde::Deserialize;

use super::{Runtime, Effects, runtime::Attempt};

use super::{incidents, join_as, opening_prompt, pings, runs};

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DoneArgs {
    pub outcome: String,
    pub summary: String,
    #[serde(default)]
    pub items: Option<Vec<String>>,
}

pub(super) type Key = (String, String);
#[derive(Deserialize)]
struct AgentDefinition { body: String, model: Option<String>, effort: Option<String> }

type Definitions = BTreeMap<String, AgentDefinition>;

#[derive(Default, Deserialize)]
struct Agents {
    roles: Vec<String>,
    complete: bool,
    #[serde(default)]
    defaults: Definitions,
    #[serde(skip)]
    folders: BTreeMap<PathBuf, Definitions>,
}

struct Binding { key: Key, path: String, main: String, channel: Option<String>, terminal: bool }
struct Active { run: Run, agents: Agents }
struct Notice { ask: bool, text: String }

#[derive(Default)]
pub struct Runs {
    active: BTreeMap<Key, Active>,
    sessions: HashMap<String, Binding>,
    native: HashMap<String, native::Binding>,
    notices: BTreeMap<String, VecDeque<Notice>>,
}

pub fn main_of(app: &Runtime, session: &str) -> Option<String> {
    let runs = &app.state.runs;
    runs.sessions.get(session).map(|binding| binding.main.clone())
        .or_else(|| runs.native.get(session).map(|binding| binding.main.clone()))
}

pub(super) fn suppress_ping(app: &Runtime, session: &str, channel_add: Option<&str>) -> bool {
    if let Some(binding) = app.state.runs.sessions.get(session) {
        return binding.terminal || channel_add.is_some_and(|channel| channel == binding.main || binding.channel.as_deref() == Some(channel));
    }
    if native::is_member(session) { return true; }
    app.context(session).is_ok_and(|ctx| ctx["runner"] == true)
}

pub fn done(app: &mut Runtime, caller: &str, args: DoneArgs) -> Result<String, String> {
    let native = native_root(app, caller).is_some();
    let location = app.state.runs.sessions.get(caller).filter(|binding| !binding.terminal)
        .map(|binding| (&binding.key, binding.path.as_str()))
        .or_else(|| app.state.runs.native.get(caller).filter(|_| native).map(|binding| (&binding.key, binding.path.as_str())));
    let (key, path) = location.ok_or("jam_done is only available to a running graph node")?;
    let run = &mut app.state.runs.active.get_mut(key).ok_or("This graph node is no longer running")?.run;
    run.set_clock(now_ms());
    run.done(path, &args.outcome, &args.summary, args.items.unwrap_or_default())?;
    save(app, &key.0, &app.state.runs.active[key].run)?;
    Ok("Outcome recorded. End this turn to complete the node.".into())
}

pub fn start_config(app: &mut Runtime, root: &str, name: &str, args: BTreeMap<String, String>, replace: bool) -> Result<Effects, String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let previous = board.live_run();
    if let Some(entry) = previous.filter(|_| !replace) { return Err(live_error(entry)); }
    let effective = effective_settings(app, root, &board)?;
    let (roots, agents) = graph_roots(app, &effective)?;
    let file = graph::find(name, &roots);
    let loaded = graph::load(name, &roots, args).map_err(load_errors)?;
    let run = prepare_run(app, loaded, effective)?;
    install_config(app, root, previous, run, agents, name, file.as_deref())
}

pub(super) fn start_library_config(
    app: &mut Runtime, root: &str, name: &str, path: &Path, reviewed: &str,
    effective: Effective, verify_current: impl FnOnce(&Effective) -> Result<(), String>,
) -> Result<Effects, String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    if let Some(entry) = board.live_run() { return Err(live_error(entry)); }
    let (roots, agents) = graph_roots(app, &effective)?;
    let loaded = graph::load_source_at(reviewed, path, &roots, BTreeMap::new()).map_err(load_errors)?;
    verify_current(&effective)?;
    let run = prepare_run(app, loaded, effective)?;
    install_config(app, root, None, run, agents, name, Some(path))
}

fn install_config(
    app: &mut Runtime, root: &str, previous: Option<&RunEntry>, mut run: Run, agents: Agents, name: &str, file: Option<&Path>,
) -> Result<Effects, String> {
    run.config = Some(name.into());
    let id = run.id.clone();
    let task = install_replacement(app, root, previous, run, agents, false)?;
    if let Some(layout) = file.and_then(|file| std::fs::read_to_string(graph::layout_path(file)).ok()) {
        app.report("Can't copy the jam layout", app.services.run_store.save_layout(root, &id, &layout));
    }
    Ok(task)
}

pub(super) fn settings_for_root(app: &Runtime, root: &str) -> Result<Effective, String> {
    if !app.services.boards.exists(root) { return effective(app, root, &Default::default()); }
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    effective_settings(app, root, &board)
}

pub(super) fn preview(app: &Runtime, root: &str, name: &str) -> Result<(Loaded, PathBuf), String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let effective = effective_settings(app, root, &board)?;
    let (roots, _) = graph_roots(app, &effective)?;
    let file = graph::find(name, &roots).ok_or_else(|| format!("No saved jam named {name:?}."))?;
    let source = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let args = graph::parse(&file, &source).map(|graph| graph.args.into_keys().map(|arg| (arg, String::new())).collect()).unwrap_or_default();
    Ok((graph::load(name, &roots, args).map_err(load_errors)?, file))
}

pub(super) fn start_source(app: &mut Runtime, root: &str, source: &str, source_path: Option<&Path>, args: BTreeMap<String, String>, paused: bool, replace: bool) -> Result<Effects, String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let previous = board.live_run();
    if let Some(entry) = previous.filter(|_| !replace) { return Err(live_error(entry)); }
    let effective = effective_settings(app, root, &board)?;
    let (roots, agents) = graph_roots(app, &effective)?;
    let loaded = match source_path {
        Some(path) => graph::load_source_at(source, path, &roots, args),
        None => graph::load_source(source, &roots, args),
    }.map_err(load_errors)?;
    let run = prepare_run(app, loaded, effective)?;
    install_replacement(app, root, previous, run, agents, paused)
}

pub(super) fn save_config(app: &Runtime, root: &str, name: &str, graph: &Graph, global: bool) -> Result<(), String> {
    let dir = if global { app.services.global.clone() } else {
        settings_for_root(app, root)?.project_graph_dir()?.ok_or("The jam's root session has no working directory.")?
    };
    crate::folder::save_as(graph, &dir, name)
}

pub(super) fn import_config(app: &Runtime, root: &str, zip: &Path) -> Result<String, String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let dir = effective_settings(app, root, &board)?.project_graph_dir()?.ok_or("The jam's root session has no working directory.")?;
    crate::folder::import_zip(zip, &dir)
}

pub(super) fn validate_graph(app: &Runtime, root: &str, run: &Run, source: &str) -> Vec<LoadError> {
    let roots = app.services.boards.load(root).map_err(|e| e.to_string())
        .and_then(|board| effective_settings(app, root, &board))
        .and_then(|effective| graph_roots(app, &effective).map(|(roots, _)| roots));
    let roots = match roots {
        Ok(roots) => roots,
        Err(message) => return vec![LoadError { file: PathBuf::from("session graph"), line: 0, message, node: None, edge: None }],
    };
    graph::load_source_at(source, &run.loaded.top().path, &roots, run.loaded.args.clone()).err().unwrap_or_default()
}

pub(super) fn catalog(app: &Runtime, root: &str) -> Result<Value, String> {
    let effective = settings_for_root(app, root)?;
    let roots = effective.config_roots(app)?;
    // Scan the confined root, but report project files using the session's spelling of its cwd.
    let project = effective.cwd.zip(roots.project.as_deref()).and_then(|(mut cwd, dir)| {
        cwd.push(effective.jam.project_dir);
        (cwd.as_os_str() != dir.as_os_str()).then_some((cwd, dir))
    });
    let entries: Vec<_> = graph::list_configs(&roots).into_iter().map(|mut item| {
        if !item.global && let Some((cwd, dir)) = &project {
            item.path = cwd.join(item.path.strip_prefix(dir).unwrap());
        }
        json!({"name":item.name,"description":item.description,"path":item.path,"global":item.global})
    }).collect();
    Ok(json!({"configs":entries,"roles":Agents::load(app, root)?.roles}))
}

fn live_error(entry: &RunEntry) -> String {
    format!("Jam run {} ({}) is already live. Finish or cancel it before starting another run.", entry.graph, entry.id)
}

fn install_replacement(app: &mut Runtime, root: &str, previous: Option<&RunEntry>, mut run: Run, agents: Agents, paused: bool) -> Result<Effects, String> {
    let mut stop = Effects::none();
    if let Some(entry) = previous {
        let key = (root.to_owned(), entry.id.clone());
        let old = match self::run(app, &key) {
            Some(run) => Cow::Borrowed(run),
            None => Cow::Owned(app.services.run_store.load(root, &entry.id).map_err(|e| e.to_string())?),
        };
        let mut old = old.into_owned();
        old.set_clock(now_ms());
        let actions = old.control(Control::Cancel, USER);
        save(app, root, &old)?;
        if let Some(active) = app.state.runs.active.get_mut(&key) {
            active.run = old;
        } else {
            app.state.runs.active.insert(key.clone(), Active { run: old, agents: Agents::default() });
        }
        incidents::close_cards(app, &key);
        stop = apply(app, &key, actions);
    }
    let agents = agents.resolve(app, &mut run);
    let actions = start_prepared(&mut run, paused, USER);
    if let Err(error) = save(app, root, &run) {
        if previous.is_none() { return Err(error); }
        app.notify(format!("Can't save replacement jam run: {error}"));
        return Ok(stop);
    }
    let key = (root.to_owned(), run.id.clone());
    Ok(Effects::batch([stop, install_run(app, key, run, agents, actions)]))
}

pub fn apply_graph(app: &mut Runtime, root: &str, run: Option<&str>, source: &str, paused: bool, reviewed: Option<&[String]>) -> Result<(String, Effects), String> {
    apply_graph_inner(app, root, run, source, paused, USER, reviewed).map(|(id, _, task)| (id, task))
}

pub(super) fn write_graph(app: &mut Runtime, root: &str, run: Option<&str>, source: &str, paused: bool) -> Result<(String, Effects), String> {
    apply_graph_inner(app, root, run, source, paused, root, None).map(|(_, text, task)| (text, task))
}

fn apply_graph_inner(app: &mut Runtime, root: &str, id: Option<&str>, source: &str, paused: bool, author: &str, reviewed: Option<&[String]>) -> Result<(String, String, Effects), String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let by = board.label(author);
    let live_entry = board.live_run();
    if id.is_none() && let Some(entry) = live_entry { return Err(live_error(entry)); }
    let runs = &app.state.runs.active;
    let mut key = (root.to_owned(), String::new());
    let entry = match id {
        Some(id) => Some(board.runs.iter().find(|entry| entry.id == id).ok_or_else(|| format!("No jam run with ID {id:?}."))?),
        None => None,
    };
    let effective = effective_settings(app, root, &board)?;
    let current = entry.map(|entry| -> Result<_, String> {
        key.1.clone_from(&entry.id);
        Ok(match runs.get(&key) {
            Some(active) => Cow::Borrowed(&active.run),
            None => Cow::Owned(app.services.run_store.load(root, &entry.id).map_err(|e| e.to_string())?),
        })
    }).transpose()?;
    let (roots, agents) = graph_roots(app, &effective)?;
    let (mut run, actions, mut changes, approvals) = if let Some(current) = current {
        let loaded = graph::load_source_at(source, &current.loaded.top().path, &roots, current.loaded.args.clone())
            .map_err(load_errors)?;
        let changes = node_changes(Some(current.loaded.top()), loaded.top());
        let approvals = graph_approval_keys(app, root, author, Some(current.loaded.top()), loaded.top(), reviewed)?;
        let mut run = current.into_owned();
        run.set_clock(now_ms());
        let actions = run.reconfigure_by(loaded, by)?;
        if live(&run) && let Some(entry) = live_entry.filter(|entry| entry.id != run.id) {
            return Err(live_error(entry));
        }
        (run, actions, changes, approvals)
    } else {
        let loaded = graph::load_source(source, &roots, BTreeMap::new()).map_err(load_errors)?;
        let approvals = graph_approval_keys(app, root, author, None, loaded.top(), reviewed)?;
        let mut run = prepare_run(app, loaded, effective)?;
        let actions = start_prepared(&mut run, paused, by);
        let changes = node_changes(None, run.loaded.top());
        key.1.clone_from(&run.id);
        (run, actions, changes, approvals)
    };
    let agents = agents.resolve(app, &mut run);
    for command in approvals {
        app.services.boards.approve_command(root, &command).map_err(|e| e.to_string())?;
    }
    append_action_changes(&mut changes, &actions);
    let id = run.id.clone();
    let text = format!("Graph {id} changed by @{by}: {changes}");
    save(app, root, &run)?;
    let result = app.services.boards.post(root, author, Some(MAIN), "Jam graph changed", &text[..text.floor_char_boundary(CONTENT_MAX.min(text.len()))]);
    app.report("Can't post jam graph change", result);
    let task = install_run(app, key, run, agents, actions);
    Ok((id, text, task))
}

fn graph_approval_keys(app: &Runtime, root: &str, author: &str, old: Option<&Graph>, new: &Graph, reviewed: Option<&[String]>) -> Result<Vec<String>, String> {
    if author != USER || reviewed.is_some_and(<[String]>::is_empty) { return Ok(Vec::new()); }
    let mut commands = graph::changed_literal_programs(old, new).peekable();
    if commands.peek().is_none() { return Ok(Vec::new()); }
    let cwd = root_cwd(app, root)?;
    Ok(commands.filter_map(|program| {
        let invocation = ResolvedInvocation::resolve(program.argv.as_deref(), program.shell.as_deref(), &cwd, &[], new.folder());
        let key = invocation.approval_key();
        reviewed.is_none_or(|keys| keys.iter().any(|reviewed| reviewed == key)).then(|| key.to_owned())
    }).collect())
}

pub(super) struct Effective {
    pub jam: JamSettings,
    pub(super) cwd: Option<PathBuf>,
    session: String,
    enabled: bool,
    limit: usize,
}

pub(super) fn effective_settings(app: &Runtime, root: &str, board: &Board) -> Result<Effective, String> {
    effective(app, root, &board.settings)
}

fn effective(app: &Runtime, root: &str, overrides: &JamOverrides) -> Result<Effective, String> {
    let mut context = app.context(root)?;
    let project: JamOverrides = serde_json::from_value(context["overrides"].take()).map_err(|e| e.to_string())?;
    validate_jam_overrides(&project).map_err(|e| e.to_string())?;
    let jam = app.services.settings.with(&project).with(overrides);
    let cwd = context["cwd"].as_str().map(PathBuf::from);
    Ok(Effective { jam, cwd, session: root.into(), enabled: context["enabled"] == true,
        limit: context["limit"].as_u64().unwrap_or(0) as usize })
}

impl Effective {
    fn project_graph_dir(&self) -> Result<Option<PathBuf>, String> {
        self.cwd.as_ref().map(|cwd| {
            let root = omgui_exec::paths::canonicalize(cwd)?;
            omgui_fs::confined(&root, &self.jam.project_dir)
        }).transpose().map_err(|e| e.to_string())
    }

    fn config_roots(&self, app: &Runtime) -> Result<Roots, String> {
        let extra = self.jam.graph_dirs.iter().map(|dir| {
            if let Ok(relative) = dir.strip_prefix("~") {
                if !app.services.home.is_absolute() {
                    return Err("Can't resolve `~` in jam.graph_dirs: no absolute home directory.".to_owned());
                }
                Ok(app.services.home.join(relative))
            } else {
                Ok(dir.clone())
            }
        }).collect::<Result<_, _>>()?;
        Ok(Roots {
            project: self.project_graph_dir()?,
            extra, global: app.services.global.clone(),
            bundled_agent: Some(|folder, name| bundled_source(folder, name).is_some()),
            max_depth: self.jam.max_depth, ..Roots::default()
        })
    }
}

fn graph_roots(app: &Runtime, effective: &Effective) -> Result<(Roots, Agents), String> {
    effective.cwd.as_deref().ok_or("The jam's root session has no working directory.")?;
    let mut agents = Agents::load(app, &effective.session)?;
    let mut roots = effective.config_roots(app)?;
    roots.agents = agents.defaults.keys().cloned().collect();
    roots.roles = agents.complete.then(|| std::mem::take(&mut agents.roles));
    Ok((roots, agents))
}

pub(super) fn library_graph_roots(app: &Runtime, effective: &Effective) -> Result<Roots, String> {
    graph_roots(app, effective).map(|(roots, _)| roots)
}

fn bundled_source(folder: &Path, name: &str) -> Option<String> {
    if !graph::valid_name(name) { return None; }
    let file = omgui_fs::confined(folder, &Path::new("agents").join(format!("{name}.md"))).ok()?;
    let text = std::fs::read_to_string(file).ok()?;
    omgui_settings_api::front_matter::split_front_matter(&text).ok()?;
    Some(text)
}

pub(super) fn load_errors(errors: Vec<LoadError>) -> String {
    errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
}

fn prepare_run(app: &Runtime, loaded: Loaded, effective: Effective) -> Result<Run, String> {
    let Effective { jam, enabled, limit, .. } = effective;
    if !enabled { return Err("Jam runs require omp interop and delegation to be enabled.".into()); }
    if limit == 0 { return Err("Jam runs require at least one live delegation slot.".into()); }
    let limit = jam.max_live.unwrap_or(limit).min(limit);
    let mut run = Run::new(app.unique()?, loaded, live_count(limit));
    run.defaults = Defaults {
        model: jam.model, effort: jam.effort, concurrency: jam.concurrency.map(live_count),
        program_timeout_ms: jam.program_timeout_secs * 1000,
    };
    Ok(run)
}

fn live_count(limit: usize) -> u32 { limit.try_into().unwrap_or(u32::MAX) }

fn start_prepared(run: &mut Run, paused: bool, by: &str) -> Vec<Action> {
    run.set_clock(now_ms());
    run.set_initial_author(by);
    if paused { run.control(Control::Pause, by); }
    run.set_clock(now_ms());
    run.start()
}

fn live(run: &Run) -> bool { matches!(run.status, RunStatus::Running | RunStatus::Paused) }

fn install_run(app: &mut Runtime, key: Key, run: Run, agents: Agents, actions: Vec<Action>) -> Effects {
    if actions.is_empty() && !live(&run) { return Effects::none(); }
    app.state.runs.active.insert(key.clone(), Active { run, agents });
    incidents::close_cards(app, &key);
    let effects = apply(app, &key, actions);
    Effects::batch([effects, drive(app)])
}

fn node_changes(old: Option<&Graph>, new: &Graph) -> String {
    let old: BTreeSet<_> = old.into_iter().flat_map(|graph| &graph.nodes).map(|node| node.id.as_str()).collect();
    let new: BTreeSet<_> = new.nodes.iter().map(|node| node.id.as_str()).collect();
    let mut summary = String::new();
    for (prefix, ids) in [('+', new.difference(&old)), ('−', old.difference(&new))] {
        for id in ids {
            if !summary.is_empty() { summary.push(' '); }
            let _ = write!(summary, "{prefix}{id}");
        }
    }
    summary
}

fn append_action_changes(summary: &mut String, actions: &[Action]) {
    enum Kind { Start, Schedule, Stop }
    for (label, kind) in [("started", Kind::Start), ("scheduled programs", Kind::Schedule), ("stopped", Kind::Stop)] {
        let mut paths = actions.iter().filter_map(|action| match (&kind, action) {
            (Kind::Start, Action::Start(start)) => Some(start.path.as_str()),
            (Kind::Schedule, Action::Exec(exec)) => Some(exec.path.as_str()),
            (Kind::Stop, Action::Stop { path, .. } | Action::StopNative { path, .. } | Action::Kill { path }) => Some(path.as_str()),
            _ => None,
        });
        if let Some(path) = paths.next() {
            if !summary.is_empty() { summary.push_str("; "); }
            let _ = write!(summary, "{label} {path}");
            for path in paths { let _ = write!(summary, ", {path}"); }
        }
    }
    if summary.is_empty() { summary.push_str("no nodes added, removed, started, or stopped"); }
}

pub(super) fn user_control(app: &mut Runtime, root: &str, id: &str, control: Control) -> Result<Effects, String> {
    user_control_by(app, root, id, control, USER, |_| {})
}

pub(super) fn user_control_by(
    app: &mut Runtime, root: &str, id: &str, control: Control, by: &str, after_save: impl FnOnce(&Runtime),
) -> Result<Effects, String> {
    let board = app.services.boards.load(root).map_err(|error| error.to_string())?;
    run_entry(&board, id)?;
    let key = (root.into(), id.into());
    let current = run(app, &key).ok_or_else(|| format!("Jam run {id:?} is no longer live."))?;
    let allowed = match control {
        Control::Pause => current.status == RunStatus::Running,
        Control::Resume => current.status == RunStatus::Paused,
        Control::Cancel => live(current),
    };
    if !allowed {
        return Err(format!("Cannot {} jam run {id:?}: it is {}.",
            match control { Control::Pause => "pause", Control::Resume => "resume", Control::Cancel => "cancel" },
            if current.status == RunStatus::Paused { "paused" } else { "not paused" }));
    }

    let mut next = current.clone();
    next.set_clock(now_ms());
    let actions = next.control(control, by);
    save(app, root, &next)?;
    app.state.runs.active.get_mut(&key).unwrap().run = next;
    policy(app, root)?;
    after_save(app);
    if control == Control::Cancel { incidents::close_cards(app, &key); }
    let effects = apply(app, &key, actions);
    Ok(Effects::batch([effects, drive(app)]))
}

pub(super) fn resolve_incident(app: &mut Runtime, root: &str, run: &str, id: u32, action: Resolve, by: &str) -> Result<Effects, String> {
    resolve_incident_with(app, root, run, id, action, by, |_| {})
}

pub(super) fn resolve_incident_with(
    app: &mut Runtime, root: &str, run_id: &str, id: u32, action: Resolve, by: &str, after_save: impl FnOnce(&Runtime),
) -> Result<Effects, String> {
    let key = (root.into(), run_id.into());
    let current = run(app, &key).ok_or_else(|| format!("Jam run {run_id:?} is no longer live."))?;
    let mut next = current.clone();
    next.set_clock(now_ms());
    let actions = next.resolve(id, action, by)?;
    save(app, root, &next)?;
    app.state.runs.active.get_mut(&key).unwrap().run = next;
    after_save(app);
    incidents::close_cards(app, &key);
    let effects = apply(app, &key, actions);
    Ok(Effects::batch([effects, drive(app)]))
}

pub(super) fn user_rerun(app: &mut Runtime, root: &str, id: &str) -> Result<Effects, String> {
    let board = app.services.boards.load(root).map_err(|error| error.to_string())?;
    let entry = run_entry(&board, id)?;
    let run = app.services.run_store.load(root, &entry.id).map_err(|error| error.to_string())?;
    if live(&run) || self::run(app, &(root.into(), id.into())).is_some_and(live) {
        return Err(format!("Jam run {id:?} is still live."));
    }
    let graph = run.loaded.graphs.get(&run.loaded.root).ok_or("The saved run has no root graph.")?;
    start_source(app, root, &graph::to_toml(graph), Some(&graph.path), run.loaded.args, false, false)
}

fn run_entry<'a>(board: &'a Board, id: &str) -> Result<&'a RunEntry, String> {
    board.runs.iter().find(|entry| entry.id == id).ok_or_else(|| format!("No jam run with ID {id:?} on this board."))
}

pub(super) fn ended(app: &mut Runtime, id: &str, closed: bool) -> Effects {
    let awaiting_ask = has_queued_ask(app, id);
    let native = if closed { native::owner_closed(app, id) } else { Effects::none() };
    let effect = node_event(app, id, closed, |run, path| {
        let reported = run.nodes.iter().any(|node| node.path == path && node.session.as_deref() == Some(id) && node.outcome.is_some());
        if !reported {
            if closed { return run.fault(path, FaultKind::Exited, "Worker session closed before reporting an outcome"); }
            if awaiting_ask { return Vec::new(); }
        }
        run.ended(path)
    });
    Effects::batch([effect, native, drive(app)])
}

pub(super) fn launch_settled(app: &mut Runtime, id: &SessionId, started: bool) -> Effects {
    if started { drive(app) } else { send_failed(app, id.as_str()) }
}

pub fn send_failed(app: &mut Runtime, id: &str) -> Effects {
    let effect = if has_queued_ask(app, id) {
        Effects::none()
    } else {
        node_event(app, id, false, |run, path| run.fault(path, FaultKind::LaunchFailed, "Could not launch the worker session or send its prompt"))
    };
    Effects::batch([effect, drive(app)])
}

pub(super) fn release_held(app: &mut Runtime, root: &str) -> Effects {
    let keys: Vec<_> = app.state.runs.active.iter()
        .filter(|(key, active)| key.0 == root && active.run.nodes.iter().any(|node| node.state == NodeState::Held))
        .map(|(key, _)| key.clone()).collect();
    let mut effects: Vec<_> = keys.iter().map(|key| advance(app, key, release_held_programs)).collect();
    effects.push(drive(app));
    Effects::batch(effects)
}

fn release_held_programs(run: &mut Run) -> Vec<Action> {
    let paths: Vec<_> = run.nodes.iter().filter(|node| node.state == NodeState::Held).map(|node| node.path.clone()).collect();
    paths.iter().flat_map(|path| run.release(path)).collect()
}

pub fn boot(app: &mut Runtime) -> Effects {
    let boards = app.services.boards.clone();
    let roots = boards.roots();
    let Some(roots) = app.report("Can't list saved jam runs", roots) else { return Effects::none() };
    let mut tasks = Vec::new();
    for root in roots {
        runs::migrate(app, &root);
        let Some(board) = app.report("Can't read saved jam runs", boards.load(&root)) else { continue };
        let mut restored = Vec::new();
        for entry in board.runs.iter().filter(|entry| matches!(entry.status.as_str(), "running" | "paused")) {
            let run = app.services.run_store.load(&root, &entry.id);
            let Some(mut run) = app.report("Can't restore jam run", run) else { continue };
            if !matches!(run.status, RunStatus::Running | RunStatus::Paused) { continue; }
            let agents = Agents::load(app, &root).unwrap_or_default().resolve(app, &mut run);
            let key = (root.clone(), run.id.clone());
            app.state.runs.active.insert(key.clone(), Active { run, agents });
            restored.push(key);
        }
        incidents::raise_cards(app, &root);
        tasks.push(incidents::wake_open(app, &root));
        for key in restored {
            tasks.push(advance(app, &key, |run| {
                let mut actions = run.restarted();
                if board.permissions.as_deref() == Some("full") { actions.extend(release_held_programs(run)); }
                actions
            }));
        }
    }
    tasks.push(drive(app));
    Effects::batch(tasks)
}

pub(super) fn run<'a>(app: &'a Runtime<'_>, key: &Key) -> Option<&'a Run> {
    Some(&app.state.runs.active.get(key)?.run)
}

pub(super) fn run_mut<'a>(app: &'a mut Runtime<'_>, key: &Key) -> Option<&'a mut Run> {
    Some(&mut app.state.runs.active.get_mut(key)?.run)
}

pub(super) fn keys(app: &Runtime, root: &str) -> Vec<Key> {
    app.state.runs.active.keys().filter(|key| key.0 == root).cloned().collect()
}

pub(super) fn root_cwd(app: &Runtime, root: &str) -> Result<PathBuf, String> {
    app.context(root)?["cwd"].as_str().filter(|cwd| !cwd.is_empty()).map(PathBuf::from).ok_or_else(|| "The jam's root session has no working directory.".to_owned())
}

impl Agents {
    fn load(app: &Runtime, root: &str) -> Result<Self, String> {
        serde_json::from_value(app.call(HostCall::Agents { session: root.into(), source: None })?).map_err(|e| e.to_string())
    }

    fn resolve(mut self, app: &Runtime, run: &mut Run) -> Self {
        let mut names_by_folder = BTreeMap::<&Path, BTreeSet<&str>>::new();
        for graph in run.loaded.graphs.values() {
            let Some(folder) = graph.folder() else { continue };
            let names = names_by_folder.entry(folder).or_default();
            names.extend(graph.nodes.iter().filter_map(|node| match &node.kind {
                NodeKind::Agent(agent) => agent.agent.as_deref(),
                _ => None,
            }));
        }
        for (folder, name) in run.live_bundled_agents() {
            names_by_folder.entry(folder).or_default().insert(name);
        }
        self.folders = names_by_folder.into_iter().filter_map(|(folder, names)| {
            let definitions = names.into_iter().filter_map(|name| {
                let source = bundled_source(folder, name)?;
                let value = app.call(HostCall::Agents { session: String::new(), source: Some(source) }).ok()?;
                Some((name.to_owned(), serde_json::from_value(value).ok()?))
            }).collect::<Definitions>();
            (!definitions.is_empty()).then(|| (folder.to_owned(), definitions))
        }).collect();
        run.agent_models.clear();
        run.agent_efforts.clear();
        for (name, definition) in &self.defaults {
            let AgentSettings { model, effort } = definition_settings(definition);
            if let Some(model) = model { run.agent_models.insert(name.clone(), model); }
            if let Some(effort) = effort { run.agent_efforts.insert(name.clone(), effort); }
        }
        run.folder_agent_settings = self.folders.iter().map(|(folder, definitions)| {
            let settings = definitions.iter().map(|(name, definition)| (name.clone(), definition_settings(definition))).collect();
            (folder.clone(), settings)
        }).collect();
        self
    }

    fn get(&self, folder: Option<&Path>, name: &str) -> Option<&AgentDefinition> {
        folder.and_then(|folder| self.folders.get(folder)?.get(name))
            .or_else(|| self.defaults.get(name))
    }
}

fn definition_settings(definition: &AgentDefinition) -> AgentSettings {
    AgentSettings { model: definition.model.clone(), effort: definition.effort.clone() }
}

fn save(app: &Runtime, root: &str, run: &Run) -> Result<(), String> {
    app.services.run_store.save(root, run).map_err(|e| e.to_string())?;
    app.services.boards.index_run(root, &run.id, &run.loaded.top().name, run.status.as_str()).map_err(|e| e.to_string())
}

pub(super) fn report_step(app: &mut Runtime, key: &Key) {
    let result = save(app, &key.0, &app.state.runs.active[key].run);
    app.report("Can't save jam run", result);
}

pub(super) fn wait_for_host_capacity(app: &mut Runtime, key: &Key, path: &str) {
    if app.state.runs.active.get_mut(key).unwrap().run.set_waiting(path, Some("host capacity")) {
        report_step(app, key);
    }
}

pub(super) fn advance(app: &mut Runtime, key: &Key, step: impl FnOnce(&mut Run) -> Vec<Action>) -> Effects {
    let Some(active) = app.state.runs.active.get_mut(key) else { return Effects::none() };
    let waiting_cards = |run: &Run| run.incidents.iter().filter(|incident| incident.card.is_some() && incident.resolution.is_none()).count();
    let before = waiting_cards(&active.run);
    active.run.set_clock(now_ms());
    let actions = step(&mut active.run);
    let cards_closed = before != 0 && waiting_cards(&active.run) < before;
    report_step(app, key);
    if cards_closed { incidents::close_cards(app, key); }
    apply(app, key, actions)
}

fn node_event(app: &mut Runtime, session: &str, closed: bool, step: impl FnOnce(&mut Run, &str) -> Vec<Action>) -> Effects {
    let runs = &app.state.runs;
    let Some(binding) = runs.sessions.get(session).filter(|binding| !binding.terminal) else { return Effects::none() };
    if runs.active.get(&binding.key).and_then(|active| active.run.outcomes(&binding.path)).is_none() { return Effects::none(); }
    let (key, path) = (binding.key.clone(), binding.path.clone());
    let effect = advance(app, &key, |run| step(run, &path));
    if !app.state.runs.active.get(&key).is_some_and(|active| active.run.outcomes(&path).is_some()) {
        retire_binding(app, session);
    }
    if !closed && app.state.runs.sessions.get(session).is_some_and(|binding| binding.terminal) {
        return Effects::batch([Effects::close(session), effect]);
    }
    effect
}

fn retire_binding(app: &mut Runtime, session: &str) {
    if let Some(binding) = app.state.runs.sessions.get_mut(session) { binding.terminal = true; }
    remove_ask(app, session);
    pings::discard(app, session);
}

fn remove_ask(app: &mut Runtime, session: &str) {
    app.report("Release capacity", app.call(HostCall::Awaiting { session: session.into(), waiting: false }));
    let notices = &mut app.state.runs.notices;
    if let Some(queue) = notices.get_mut(session) {
        queue.retain(|notice| !notice.ask);
        if queue.is_empty() { notices.remove(session); }
    }
}

fn apply(app: &mut Runtime, key: &Key, actions: Vec<Action>) -> Effects {
    let mut tasks = Vec::new();
    for action in actions {
        match action {
            Action::Start(start) => app.queue(key, start.path, false),
            Action::Ask { path, session } => {
                let run = &app.state.runs.active[key].run;
                if let Some(outcomes) = run.outcomes(&path) {
                    let text = format!("This node ended its turn without reporting an outcome. Call jam_done with outcome one of [{}] and a summary, then end this turn.", outcomes.join(", "));
                    enqueue_notice(app, &session, Notice { ask: true, text });
                    tasks.extend(release(app, &SessionId::from(session.as_str())));
                }
            }
            Action::Stop { session, .. } => {
                retire_binding(app, &session);
                tasks.push(Effects::close(&session));
            }
            Action::RecoverNative { path, owner_session, attempt_id, worker_id, main, .. } => {
                tasks.push(native::recover(app, key, path, owner_session, attempt_id, worker_id, main));
            }
            Action::StopNative { owner_session, attempt_id, .. } => {
                tasks.push(native::stop(app, key, owner_session, attempt_id));
            }
            Action::Exec(exec) => tasks.push(super::exec::start(app, key, exec)),
            Action::Kill { path } => {
                app.withdraw(key, Some(&path));
                super::exec::kill(app, key, path);
            }
            Action::Incident { id } => tasks.push(incidents::raise(app, key, id)),
            Action::Finished(status) => {
                let runs = &mut app.state.runs;
                let run = runs.active.remove(key).unwrap().run;
                app.withdraw(key, None);
                let (text, summary) = summary(&run, status);
                let result = app.services.boards.post(&key.0, &key.0, Some(MAIN), "Jam run result", &summary);
                app.report("Can't post jam run result", result);
                enqueue_notice(app, &key.0, Notice { ask: false, text });
                tasks.extend(release(app, &SessionId::from(key.0.as_str())));
            }
        }
    }
    Effects::batch(tasks)
}

fn enqueue_notice(app: &mut Runtime, session: &str, notice: Notice) {
    if notice.ask { app.report("Reserve capacity", app.call(HostCall::Awaiting { session: session.into(), waiting: true })); }
    app.state.runs.notices.entry(session.to_owned()).or_default().push_back(notice);
}

pub(super) fn has_queued_ask(app: &Runtime, id: &str) -> bool {
    app.state.runs.notices.get(id).is_some_and(|queue| queue.iter().any(|notice| notice.ask))
}

pub fn release(app: &mut Runtime, id: &SessionId) -> Option<Effects> {
    let queue = app.state.runs.notices.get(id.as_str())?;
    let notice = queue.front()?;
    let mut prompt = Prompt { text: notice.text.clone(), by: "jam".into(), ..Default::default() };
    pings::attach_context(app, id.as_str(), &mut prompt);
    if !app.notice(id.as_str(), prompt, None, false) { return None; }
    app.report("Release capacity", app.call(HostCall::Awaiting { session: id.to_string(), waiting: false }));
    let queues = &mut app.state.runs.notices;
    let queue = queues.get_mut(id.as_str()).unwrap();
    queue.pop_front();
    if queue.is_empty() { queues.remove(id.as_str()); }
    Some(Effects::none())
}

pub(super) fn drive(app: &mut Runtime) -> Effects {
    let mut tasks = Vec::new();
    let waiting: Vec<_> = app.state.runs.notices.iter().filter(|(_, queue)| queue.front().is_some_and(|notice| notice.ask))
        .map(|(session, _)| SessionId::from(session.as_str())).collect();
    tasks.extend(waiting.iter().filter_map(|id| release(app, id)));
    Effects::batch(tasks)
}

pub(super) fn launch_queued(app: &mut Runtime, key: &Key, path: &str, room: bool) -> Attempt {
    let Some(run) = run(app, key) else { return Attempt::Done(Effects::none()); };
    let Some((start, execution)) = run.pending_agent(path) else { return Attempt::Done(Effects::none()); };
    if run.status == RunStatus::Paused {
        return Attempt::Retry(Effects::none());
    }
    if let Err(error) = policy(app, &key.0) { return refuse(app, key, path, &error); }
    let args = match start_args(app, key, start) {
        Ok(args) => args,
        Err(reason) => return refuse(app, key, path, reason),
    };
    if execution != Execution::Session {
        match native::route(app, key, start, &args) {
            Ok(native::Route::Start) => return native::launch(app, key, path, args),
            Ok(native::Route::Session(reason)) if execution == Execution::Auto => {
                let run = run_mut(app, key).unwrap();
                run.set_clock(now_ms());
                if !run.session_fallback(path, reason) { return Attempt::Done(Effects::none()); }
                if let Err(error) = save(app, &key.0, &app.state.runs.active[key].run) {
                    app.notify(format!("Can't save jam node fallback: {error}"));
                    return refuse(app, key, path, "run_record_unavailable");
                }
            }
            Err("too_many_children") => return Attempt::Retry(Effects::none()),
            Ok(native::Route::Session(reason)) | Err(reason) => return refuse(app, key, path, reason),
        }
    }
    if !room {
        wait_for_host_capacity(app, key, path);
        return Attempt::Retry(Effects::none());
    }
    let mut args = args;
    let (start, _) = self::run(app, key).unwrap().pending_agent(path).unwrap();
    append_prompt(&mut args, opening_prompt(app, &key.0, "", Some(start)));
    let spawn = Spawn { session: key.0.clone(), by: "jam".into(), native: false,
        board_join: Some(BoardJoin { root: key.0.clone(), label: args["title"].as_str().unwrap_or("agent").into() }), args: args.clone() };
    match app.call(HostCall::Spawn(spawn)) {
        Ok(result) => {
            let Some(session) = result["session"].as_str().map(str::to_owned) else { return refuse(app, key, path, "missing session"); };
            if let Err(reason) = enroll(app, key, path, &session, &args) {
                return Attempt::Done(Effects::batch([Effects::close(&session), advance(app, key, |run| run.launch_refused(path, reason))]));
            }
            let runs = &mut app.state.runs;
            let run = &mut runs.active.get_mut(key).unwrap().run;
            let (start, _) = run.pending_agent(path).unwrap();
            runs.sessions.insert(session.clone(), Binding {
                key: key.clone(), path: path.into(), main: start.main.clone(), channel: start.channel.clone(), terminal: false,
            });
            run.set_clock(now_ms());
            run.started(path, &session, args["model"].as_str().map(str::to_owned), args["effort"].as_str().map(str::to_owned));
            report_step(app, key);
            Attempt::Launched(Effects::none())
        }
        Err(error) if matches!(error.as_str(), "session_starting" | "too_many_children" | "host_capacity") => Attempt::Retry(Effects::none()),
        Err(error) => refuse(app, key, path, &error),
    }
}

fn refuse(app: &mut Runtime, key: &Key, path: &str, reason: &str) -> Attempt {
    Attempt::Done(advance(app, key, |run| run.launch_refused(path, reason)))
}

pub(super) fn policy(app: &Runtime, root: &str) -> Result<(), String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let access = match board.permissions.as_deref() {
        None | Some("ask") => "ask", Some("tools") => "edits", Some("full") => "full",
        _ => return Err("unknown_board_permissions".into()),
    };
    let paused = app.state.runs.sessions.iter().filter(|(_, binding)| binding.key.0 == root
        && run(app, &binding.key).is_some_and(|run| run.status == RunStatus::Paused)).map(|(id,_)| id.clone()).collect();
    app.call(HostCall::Policy { session: root.into(), access: access.into(), paused }).map(drop)
}

fn append_prompt(args: &mut Value, context: Option<String>) {
    if let Some(text) = context { args["task"] = json!(format!("{}\n\n{text}", args["task"].as_str().unwrap_or_default())); }
}

fn start_args(app: &Runtime, key: &Key, start: &Start) -> Result<Value, &'static str> {
    let active = &app.state.runs.active[key];
    let folder = active.run.agent_role_folder(&start.path);
    let definition = start.agent.as_deref().map(|name| active.agents.get(folder, name).ok_or("agent_definition_unavailable")).transpose()?;
    let outcomes = active.run.outcomes(&start.path).unwrap();
    let task = opening(start, definition, outcomes);
    let (model, effort) = active.run.start_settings(folder, start);
    if !matches!(start.isolation.as_str(), "shared" | "worktree") { return Err("unknown_isolation"); }
    Ok(json!({"task":task, "model":model, "isolation":start.isolation, "harness":start.harness,
        "access":start.access,"title":start.label,"role":start.agent,"effort":effort,"cwd":start.cwd}))
}

fn enroll(app: &mut Runtime, key: &Key, path: &str, session: &str, args: &Value) -> Result<(), &'static str> {
    let result = (|| {
        let (root, id) = key;
        join_as(app, root, session, args["title"].as_str().expect("Jam starts have a label"))?;
        app.services.boards.set_member_node(root, session, id, path).map_err(|e| e.to_string())?;
        let (start, _) = run(app, key).unwrap().pending_agent(path).unwrap();
        enroll_channels(app, key, path, &start.main, start.channel.as_deref(), &[session.to_owned()])
    })();
    result.map_err(|error| {
        app.notify(error);
        "board_membership_unavailable"
    })
}

pub(super) fn enroll_channels(app: &Runtime, key: &Key, path: &str, main: &str, channel: Option<&str>, members: &[String]) -> Result<(), String> {
    let root = &key.0;
    let boards = &app.services.boards;
    let run = run(app, key).expect("enrollment has an active run");
    for name in [Some(main), channel.filter(|name| *name != main)].into_iter().flatten().filter(|name| *name != MAIN) {
        boards.channel(root, root, name, members).map_err(|e| e.to_string())?;
        if let Some(origin) = run.channel_origin(path, name) {
            boards.set_channel_origin(root, name, origin).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn opening(start: &Start, definition: Option<&AgentDefinition>, outcomes: &[String]) -> String {
    let mut prompt = String::new();
    if let Some(body) = definition.map(|definition| definition.body.trim()).filter(|body| !body.is_empty()) {
        prompt.push_str(body);
        prompt.push_str("\n\n");
    }
    prompt.push_str(&start.prompt);
    if start.main != MAIN { prompt.push_str(&format!("\n\nFor this node, #main is {}.", start.main)); }
    prompt.push_str(&format!("\n\nFinish by calling jam_done with outcome one of [{}] and a summary.", outcomes.join(", ")));
    prompt
}

fn summary(run: &Run, status: RunStatus) -> (String, String) {
    let graph = &run.loaded.top().name;
    let text = match status {
        RunStatus::Finished { outcome } => format!("Run {graph} finished: {}", outcome.as_deref().unwrap_or("no outcome")),
        RunStatus::Cancelled => format!("Run {graph} cancelled"),
        _ => format!("Run {graph} failed"),
    };
    let mut summary = String::new();
    append_summary(&mut summary, &text);
    for node in &run.nodes {
        let Some(outcome) = node.outcome.as_deref() else { continue };
        for part in ["\n\n", &node.path, ": ", outcome, "\n", node.summary.as_deref().unwrap_or("")] {
            append_summary(&mut summary, part);
        }
        if summary.len() >= CONTENT_MAX.saturating_sub(3) { break; }
    }
    (text, summary)
}

fn append_summary(summary: &mut String, text: &str) {
    let limit = text.len().min(CONTENT_MAX - summary.len());
    summary.push_str(&text[..text.floor_char_boundary(limit)]);
}

#[cfg(test)]
mod tests;
