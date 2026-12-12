mod native;
mod save;

pub use save::save_config;
pub(crate) use native::{native_live_count, native_root};

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use omgui_bus::SessionId;
use omgui_contracts_harness::Prompt;
use omgui_core::attr;
use omgui_jam::{MAIN, USER};
use omgui_jam::board::{Board, CONTENT_MAX, RunEntry};
use omgui_jam::graph::{self, Execution, Graph, Loaded, LoadError, NodeKind, Roots};
use omgui_jam::run::{Action, AgentSettings, Control, Defaults, FaultKind, NodeState, Resolve, ResolvedInvocation, Run, RunStatus, Start};
use omgui_projects::FileSettingsStore;
use omgui_settings::app::{InteropSettings, JamSettings};
use omgui_settings::models::agents::{self, AgentDefinition, AgentSource, ModelSpec};
use omgui_settings::models::config::OmpConfig;
use omgui_settings::models::files::OmpFiles;
use omgui_settings::models::selector::BUILTIN_ROLES;
use omgui_util::time::now_ms;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::delegation::{self as interop, Delegate, Isolation, Runtime, Effects, sessions::{self, Change}};
use crate::delegation::admission::{self, Attempt, Entry, SESSION_TASKS};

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
type Definitions = BTreeMap<String, AgentDefinition>;

#[derive(Default)]
struct Agents {
    defaults: Definitions,
    folders: BTreeMap<PathBuf, Definitions>,
}

struct Binding { key: Key, path: String, main: String, channel: Option<String>, terminal: bool }
struct Active { run: Run, agents: Agents }
struct Notice { ask: bool, text: String }
struct Launch { session: String, task: Effects, model: Option<String>, effort: Option<String> }

#[derive(Default)]
pub struct Runs {
    active: BTreeMap<Key, Active>,
    sessions: HashMap<String, Binding>,
    native: HashMap<String, native::Binding>,
    notices: HashMap<String, VecDeque<Notice>>,
}

pub fn main_of(app: &Runtime, session: &str) -> Option<String> {
    let runs = &app.state.jam.runs;
    runs.sessions.get(session).map(|binding| binding.main.clone())
        .or_else(|| runs.native.get(session).map(|binding| binding.main.clone()))
}

pub(super) fn suppress_ping(app: &Runtime, session: &str, channel_add: Option<&str>) -> bool {
    if let Some(binding) = app.state.jam.runs.sessions.get(session) {
        return binding.terminal || channel_add.is_some_and(|channel| channel == binding.main || binding.channel.as_deref() == Some(channel));
    }
    // Native workers can read board activity, but do not have a session notice inbox.
    if native::is_member(session) { return true; }
    // Reopened workers from an earlier process no longer belong to a running node.
    let Some(open) = app.sessions().get(session).filter(|open| open.is_local() && open.is_delegated()) else { return false };
    let parent = open.with_journal(|dom| dom.root()?.str_attr(attr::PARENT_SESSION).map(str::to_owned));
    parent.is_some_and(|parent| interop::runner_child(app, &parent, session))
}

pub fn done(app: &mut Runtime, caller: &str, args: DoneArgs) -> Result<String, String> {
    let native = native_root(app, caller).is_some();
    let location = app.state.jam.runs.sessions.get(caller).filter(|binding| !binding.terminal)
        .map(|binding| (&binding.key, binding.path.as_str()))
        .or_else(|| app.state.jam.runs.native.get(caller).filter(|_| native).map(|binding| (&binding.key, binding.path.as_str())));
    let (key, path) = location.ok_or("jam_done is only available to a running graph node")?;
    let run = &mut app.state.jam.runs.active.get_mut(key).ok_or("This graph node is no longer running")?.run;
    run.set_clock(now_ms());
    run.done(path, &args.outcome, &args.summary, args.items.unwrap_or_default())?;
    save(app, &key.0, &app.state.jam.runs.active[key].run)?;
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
    let run = prepare_run(loaded, effective)?;
    install_config(app, root, previous, run, agents, name, file.as_deref())
}

/// Start the exact bytes the user reviewed, without resolving the top-level name again for loading.
pub(super) fn start_library_config(
    app: &mut Runtime, root: &str, name: &str, path: &Path, reviewed: &str,
    effective: Effective, verify_current: impl FnOnce(&Effective) -> Result<(), String>,
) -> Result<Effects, String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    if let Some(entry) = board.live_run() { return Err(live_error(entry)); }
    let (roots, agents) = graph_roots(app, &effective)?;
    let loaded = graph::load_source_at(reviewed, path, &roots, BTreeMap::new()).map_err(load_errors)?;
    verify_current(&effective)?;
    let run = prepare_run(loaded, effective)?;
    install_config(app, root, None, run, agents, name, Some(path))
}

fn install_config(
    app: &mut Runtime, root: &str, previous: Option<&RunEntry>, mut run: Run, agents: Agents, name: &str, file: Option<&Path>,
) -> Result<Effects, String> {
    run.config = Some(name.into());
    let id = run.id.clone();
    let task = install_replacement(app, root, previous, run, agents, false)?;
    // A layout arranged in the config's preview carries over to its runs.
    if let Some(layout) = file.and_then(|file| std::fs::read_to_string(graph::layout_path(file)).ok()) {
        app.report("Can't copy the jam layout", app.services.run_store.save_layout(root, &id, &layout));
    }
    Ok(task)
}

/// Saved jam configs a session can open, whether or not it is in a jam yet.
pub fn list_for(app: &Runtime, session: &str) -> Result<Vec<graph::ConfigInfo>, String> {
    let root = interop::ancestors(app, session).map_err(str::to_owned)?.pop().ok_or("No session.")?;
    Ok(graph::list_configs(&settings_for_root(app, &root)?.config_roots(app)?))
}

pub(super) fn settings_for_root(app: &Runtime, root: &str) -> Result<Effective, String> {
    if !app.services.boards.exists(root) { return effective(app, root, &Default::default()); }
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    effective_settings(app, root, &board)
}

/// A saved config loaded for display, its required args bound to blanks; nothing runs.
pub fn preview(app: &Runtime, root: &str, name: &str) -> Result<(Loaded, PathBuf), String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let effective = effective_settings(app, root, &board)?;
    let (roots, _) = graph_roots(app, &effective)?;
    let file = graph::find(name, &roots).ok_or_else(|| format!("No saved jam named {name:?}."))?;
    let source = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let args = graph::parse(&file, &source).map(|graph| graph.args.into_keys().map(|arg| (arg, String::new())).collect()).unwrap_or_default();
    Ok((graph::load(name, &roots, args).map_err(load_errors)?, file))
}

pub fn start_source(app: &mut Runtime, root: &str, source: &str, source_path: Option<&Path>, args: BTreeMap<String, String>, paused: bool, replace: bool) -> Result<Effects, String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let previous = board.live_run();
    if let Some(entry) = previous.filter(|_| !replace) { return Err(live_error(entry)); }
    let effective = effective_settings(app, root, &board)?;
    let (roots, agents) = graph_roots(app, &effective)?;
    let loaded = match source_path {
        Some(path) => graph::load_source_at(source, path, &roots, args),
        None => graph::load_source(source, &roots, args),
    }.map_err(load_errors)?;
    let run = prepare_run(loaded, effective)?;
    install_replacement(app, root, previous, run, agents, paused)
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
        if let Some(active) = app.state.jam.runs.active.get_mut(&key) {
            active.run = old;
        } else {
            app.state.jam.runs.active.insert(key.clone(), Active { run: old, agents: Agents::default() });
        }
        incidents::close_cards(app, &key);
        stop = apply(app, &key, actions);
    }
    let agents = agents.resolve(&mut run);
    let actions = start_prepared(&mut run, paused, USER);
    if let Err(error) = save(app, root, &run) {
        if previous.is_none() { return Err(error); }
        app.notify(format!("Can't save replacement jam run: {error}"));
        return Ok(stop);
    }
    let key = (root.to_owned(), run.id.clone());
    Ok(Effects::batch([stop, install_run(app, key, run, agents, actions)]))
}

/// Apply from the user-facing tile. Omitting the run ID creates a new run.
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
    let runs = &app.state.jam.runs.active;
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
        // An edit retains the source path so scripts, bundled agents and sibling graphs keep resolving.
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
        let mut run = prepare_run(loaded, effective)?;
        let actions = start_prepared(&mut run, paused, by);
        let changes = node_changes(None, run.loaded.top());
        key.1.clone_from(&run.id);
        (run, actions, changes, approvals)
    };
    let agents = agents.resolve(&mut run);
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
    interop: InteropSettings,
}

pub(super) fn effective_settings(app: &Runtime, root: &str, board: &Board) -> Result<Effective, String> {
    effective(app, root, &board.settings)
}

fn effective(app: &Runtime, root: &str, overrides: &omgui_settings::app::JamOverrides) -> Result<Effective, String> {
    let config = app.services.config.load().map_err(|e| e.to_string())?;
    let (project, cwd) = interop::session_tools::with_local_dom(app, root, |dom| {
        let Some(root) = dom.root() else { return (None, None) };
        let project = root.str_attr(attr::PROJECT).map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned);
        let cwd = root.str_attr(attr::CWD).filter(|cwd| !cwd.is_empty()).map(PathBuf::from);
        (project, cwd)
    }).unwrap_or_default();
    let mut jam = config.jam;
    if let Some(project) = project {
        let settings = FileSettingsStore::in_data_dir(&app.handle.data_dir()).load(&project).map_err(|e| e.to_string())?;
        if !settings.jam.is_empty() { jam = jam.with(&settings.jam); }
    }
    if !overrides.is_empty() { jam = jam.with(overrides); }
    Ok(Effective { jam, cwd, interop: config.interop })
}

impl Effective {
    fn project_graph_dir(&self) -> Option<PathBuf> {
        self.cwd.as_ref().map(|dir| dir.join(&self.jam.project_dir))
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
            project: self.project_graph_dir(), extra, global: app.handle.data_dir().join("jams").clone(),
            max_depth: self.jam.max_depth, ..Roots::default()
        })
    }
}

fn graph_roots(app: &Runtime, effective: &Effective) -> Result<(Roots, Agents), String> {
    let cwd = effective.cwd.as_deref().ok_or("The jam's root session has no working directory.")?;
    let agent_dir = agent_dir(app);
    let agents = Agents::load(&agent_dir, Some(cwd));
    let mut roots = effective.config_roots(app)?;
    roots.agents = agents.defaults.keys().cloned().collect();
    let (roles, complete) = model_roles(&agent_dir, Some(cwd));
    roots.roles = complete.then_some(roles);
    Ok((roots, agents))
}

pub(super) fn library_graph_roots(app: &Runtime, effective: &Effective) -> Result<Roots, String> {
    graph_roots(app, effective).map(|(roots, _)| roots)
}

pub fn configured_model_roles(app: &Runtime, root: &str) -> Vec<String> {
    let cwd = root_cwd(app, root).ok();
    model_roles(&agent_dir(app), cwd.as_deref()).0
}

fn model_roles(agent_dir: &Path, cwd: Option<&Path>) -> (Vec<String>, bool) {
    let mut roles: BTreeSet<_> = BUILTIN_ROLES.map(str::to_owned).into();
    let mut complete = true;
    let project = cwd.map(|cwd| OmpFiles::new(cwd.join(".omp")).config());
    for path in [OmpFiles::new(agent_dir).config()].into_iter().chain(project) {
        match OmpConfig::load(&path).and_then(|config| config.model_roles()) {
            Ok(assignments) => roles.extend(assignments.into_iter().map(|assignment| assignment.role)),
            Err(_) => complete = false,
        }
    }
    (roles.into_iter().collect(), complete)
}

pub fn configs(app: &Runtime, root: &str) -> Result<Vec<graph::ConfigInfo>, String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let roots = effective_settings(app, root, &board)?.config_roots(app)?;
    Ok(graph::list_configs(&roots))
}

/// Unpack a zipped jam folder into the project's jam folder; returns the jam's name.
pub fn import_config(app: &Runtime, root: &str, zip: &Path) -> Result<String, String> {
    let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
    let dir = effective_settings(app, root, &board)?.project_graph_dir().ok_or("The jam's root session has no working directory.")?;
    omgui_jam::folder::import_zip(zip, &dir)
}

pub fn validate_graph(app: &Runtime, root: &str, run: &Run, source: &str) -> Vec<LoadError> {
    let roots = app.services.boards.load(root).map_err(|e| e.to_string())
        .and_then(|board| effective_settings(app, root, &board))
        .and_then(|effective| graph_roots(app, &effective).map(|(roots, _)| roots));
    let roots = match roots {
        Ok(roots) => roots,
        Err(message) => return vec![LoadError { file: PathBuf::from("session graph"), line: 0, message, node: None, edge: None }],
    };
    graph::load_source_at(source, &run.loaded.top().path, &roots, run.loaded.args.clone()).err().unwrap_or_default()
}

pub(super) fn load_errors(errors: Vec<LoadError>) -> String {
    errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
}

fn prepare_run(loaded: Loaded, effective: Effective) -> Result<Run, String> {
    let Effective { jam, interop: policy, .. } = effective;
    if !policy.inject("omp") || !policy.target("omp") { return Err("Jam runs require omp interop and delegation to be enabled.".into()); }
    if policy.max_live == 0 { return Err("Jam runs require at least one live delegation slot.".into()); }
    let limit = jam.max_live.unwrap_or(policy.max_live).min(policy.max_live);
    let mut run = Run::new(sessions::new_session_id(), loaded, live_count(limit));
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
    app.state.jam.runs.active.insert(key.clone(), Active { run, agents });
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

    // Persist before changing the active scheduler or sending stop/start effects.
    let mut next = current.clone();
    next.set_clock(now_ms());
    let actions = next.control(control, by);
    save(app, root, &next)?;
    app.state.jam.runs.active.get_mut(&key).unwrap().run = next;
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
    app.state.jam.runs.active.get_mut(&key).unwrap().run = next;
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
    // Like the Jam tile's Run again, retain the saved graph, bound arguments and
    // source path; resolve dependencies and apply current approvals normally.
    start_source(app, root, &graph::to_toml(graph), Some(&graph.path), run.loaded.args, false, false)
}

fn run_entry<'a>(board: &'a Board, id: &str) -> Result<&'a RunEntry, String> {
    board.runs.iter().find(|entry| entry.id == id).ok_or_else(|| format!("No jam run with ID {id:?} on this board."))
}

pub fn changed(app: &mut Runtime, change: &Change) -> Effects {
    let (id, closed) = match change {
        Change::TurnEnded { session, .. } => (session.as_str(), false),
        Change::Closed(session) => (session.as_str(), true),
        Change::Loaded(session) => {
            interop::recover_graph_jobs(app, session.as_str());
            return Effects::none();
        }
        _ => return Effects::none(),
    };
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

pub(crate) fn launch_settled(app: &mut Runtime, id: &SessionId, started: bool) -> Effects {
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
    let keys: Vec<_> = app.state.jam.runs.active.iter()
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
            let cwd = root_cwd(app, &root).ok();
            let agents = Agents::load(&agent_dir(app), cwd.as_deref()).resolve(&mut run);
            let key = (root.clone(), run.id.clone());
            app.state.jam.runs.active.insert(key.clone(), Active { run, agents });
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
    Some(&app.state.jam.runs.active.get(key)?.run)
}

pub(super) fn run_mut<'a>(app: &'a mut Runtime<'_>, key: &Key) -> Option<&'a mut Run> {
    Some(&mut app.state.jam.runs.active.get_mut(key)?.run)
}

pub(super) fn keys(app: &Runtime, root: &str) -> Vec<Key> {
    app.state.jam.runs.active.keys().filter(|key| key.0 == root).cloned().collect()
}

pub(super) fn root_cwd(app: &Runtime, root: &str) -> Result<PathBuf, String> {
    interop::session_tools::with_local_dom(app, root, |dom| {
        dom.root()?.str_attr(attr::CWD).filter(|cwd| !cwd.is_empty()).map(PathBuf::from)
    }).flatten().ok_or_else(|| "The jam's root session has no working directory.".to_owned())
}

fn agent_dir(app: &Runtime) -> PathBuf {
    std::env::var_os("PI_CODING_AGENT_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| app.services.home.join(".omp/agent"))
}

impl Agents {
    fn load(agent_dir: &Path, cwd: Option<&Path>) -> Self {
        let (files, _) = agents::list(agent_dir, cwd);
        let mut defaults = BTreeMap::new();
        for file in files.into_iter().filter(|file| file.enabled) {
            let Some(name) = file.path.file_stem().and_then(|name| name.to_str()) else { continue };
            if file.source == AgentSource::Project || !defaults.contains_key(name) {
                defaults.insert(name.to_owned(), file.definition);
            }
        }
        Self { defaults, folders: BTreeMap::new() }
    }

    fn resolve(mut self, run: &mut Run) -> Self {
        // Several graphs can share one folder; load each referenced definition there once.
        let mut names_by_folder = BTreeMap::<&Path, BTreeSet<&str>>::new();
        for graph in run.loaded.graphs.values() {
            let Some(folder) = graph.folder() else { continue };
            let names = names_by_folder.entry(folder).or_default();
            names.extend(graph.nodes.iter().filter_map(|node| match &node.kind {
                NodeKind::Agent(agent) => agent.agent.as_deref(),
                _ => None,
            }));
        }
        // Load original roles even if a retained visit's graph is no longer in the loaded graph.
        for (folder, name) in run.live_bundled_agents() {
            names_by_folder.entry(folder).or_default().insert(name);
        }
        self.folders = names_by_folder.into_iter().filter_map(|(folder, names)| {
            let definitions = names.into_iter().filter_map(|name| {
                Some((name.to_owned(), graph::bundled_agent(folder, name)?))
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
    let model = match definition.model() {
        Some(ModelSpec::One(model)) => Some(model),
        Some(ModelSpec::Chain(models)) => models.into_iter().next(),
        None => None,
    };
    let effort = definition.thinking_level().filter(|effort| *effort != "inherit").map(str::to_owned);
    AgentSettings { model, effort }
}

fn save(app: &Runtime, root: &str, run: &Run) -> Result<(), String> {
    app.services.run_store.save(root, run).map_err(|e| e.to_string())?;
    app.services.boards.index_run(root, &run.id, &run.loaded.top().name, run.status.as_str()).map_err(|e| e.to_string())
}

pub(super) fn report_step(app: &mut Runtime, key: &Key) {
    let result = save(app, &key.0, &app.state.jam.runs.active[key].run);
    app.report("Can't save jam run", result);
}

pub(super) fn wait_for_host_capacity(app: &mut Runtime, key: &Key, path: &str) {
    if app.state.jam.runs.active.get_mut(key).unwrap().run.set_waiting(path, Some("host capacity")) {
        report_step(app, key);
    }
}

pub(super) fn advance(app: &mut Runtime, key: &Key, step: impl FnOnce(&mut Run) -> Vec<Action>) -> Effects {
    let Some(active) = app.state.jam.runs.active.get_mut(key) else { return Effects::none() };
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
    let runs = &app.state.jam.runs;
    let Some(binding) = runs.sessions.get(session).filter(|binding| !binding.terminal) else { return Effects::none() };
    if runs.active.get(&binding.key).and_then(|active| active.run.outcomes(&binding.path)).is_none() { return Effects::none(); }
    let (key, path) = (binding.key.clone(), binding.path.clone());
    let effect = advance(app, &key, |run| step(run, &path));
    if !app.state.jam.runs.active.get(&key).is_some_and(|active| active.run.outcomes(&path).is_some()) {
        retire_binding(app, session);
    }
    if !closed && app.state.jam.runs.sessions.get(session).is_some_and(|binding| binding.terminal) {
        return Effects::batch([sessions::interrupt_and_close(app, session), effect]);
    }
    effect
}

fn retire_binding(app: &mut Runtime, session: &str) {
    if let Some(binding) = app.state.jam.runs.sessions.get_mut(session) { binding.terminal = true; }
    remove_ask(app, session);
    pings::discard(app, session);
}

fn remove_ask(app: &mut Runtime, session: &str) {
    let notices = &mut app.state.jam.runs.notices;
    if let Some(queue) = notices.get_mut(session) {
        queue.retain(|notice| !notice.ask);
        if queue.is_empty() { notices.remove(session); }
    }
}

fn apply(app: &mut Runtime, key: &Key, actions: Vec<Action>) -> Effects {
    let mut tasks = Vec::new();
    for action in actions {
        match action {
            Action::Start(start) => app.state.admission.push(Entry::Agent { key: key.clone(), start }),
            Action::Ask { path, session } => {
                let run = &app.state.jam.runs.active[key].run;
                if let Some(outcomes) = run.outcomes(&path) {
                    let text = format!("This node ended its turn without reporting an outcome. Call jam_done with outcome one of [{}] and a summary, then end this turn.", outcomes.join(", "));
                    enqueue_notice(app, &session, Notice { ask: true, text });
                    tasks.extend(release(app, &SessionId::from(session.as_str())));
                }
            }
            Action::Stop { session, .. } => {
                retire_binding(app, &session);
                tasks.push(sessions::interrupt_and_close(app, &session));
            }
            Action::RecoverNative { path, owner_session, attempt_id, worker_id, main, .. } => {
                tasks.push(native::recover(app, key, path, owner_session, attempt_id, worker_id, main));
            }
            Action::StopNative { owner_session, attempt_id, .. } => {
                tasks.push(native::stop(app, key, owner_session, attempt_id));
            }
            Action::Exec(exec) => tasks.push(super::exec::start(app, key, exec)),
            Action::Kill { path } => {
                app.state.admission.remove_jam(key, Some(&path));
                super::exec::kill(app, key, path);
            }
            Action::Incident { id } => tasks.push(incidents::raise(app, key, id)),
            Action::Finished(status) => {
                let runs = &mut app.state.jam.runs;
                let run = runs.active.remove(key).unwrap().run;
                app.state.admission.remove_jam(key, None);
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
    app.state.jam.runs.notices.entry(session.to_owned()).or_default().push_back(notice);
}

pub(crate) fn has_queued_ask(app: &Runtime, id: &str) -> bool {
    app.state.jam.runs.notices.get(id).is_some_and(|queue| queue.iter().any(|notice| notice.ask))
}

pub fn release(app: &mut Runtime, id: &SessionId) -> Option<Effects> {
    let queue = app.state.jam.runs.notices.get(id.as_str())?;
    let session = app.sessions().get(id.as_str())?;
    if session.live_harness().is_none() || session.busy() || session.with_journal(sessions::dom_busy) { return None; }
    let ask = queue.front()?.ask;
    let send = match sessions::reserve_notice(app, id) {
        Ok(send) => send,
        Err(wait) => return Some(wait),
    };
    if ask && interop::reserve_turn(app, id.as_str()).is_err() { return None; }
    let queues = &mut app.state.jam.runs.notices;
    let queue = queues.get_mut(id.as_str()).unwrap();
    let text = queue.pop_front().unwrap().text;
    if queue.is_empty() { queues.remove(id.as_str()); }
    let mut prompt = Prompt { text, by: "jam".into(), ..Default::default() };
    pings::attach_context(app, id.as_str(), &mut prompt);
    Some(sessions::send_notice(app, id.clone(), prompt, send))
}

pub(crate) fn drive(app: &mut Runtime) -> Effects {
    let mut tasks = Vec::new();
    let waiting: Vec<_> = app.state.jam.runs.notices.iter().filter(|(_, queue)| queue.front().is_some_and(|notice| notice.ask))
        .map(|(session, _)| SessionId::from(session.as_str())).collect();
    tasks.extend(waiting.iter().filter_map(|id| release(app, id)));
    let runs = &app.state.jam.runs;
    app.state.admission.retain(|entry| match entry {
        Entry::Agent { key, start } => runs.active.get(key).is_some_and(|active| active.run.outcomes(&start.path).is_some()),
        _ => true,
    });
    tasks.push(admission::drive(app));
    Effects::batch(tasks)
}

pub(crate) fn launch_queued(app: &mut Runtime, key: Key, mut start: Start) -> Attempt {
    let Some(run) = run(app, &key).filter(|run| run.outcomes(&start.path).is_some()) else {
        return Attempt::done(Effects::none());
    };
    if run.status == RunStatus::Paused || app.state.interop.starting.is_some() {
        return Attempt::Retry(Entry::Agent { key, start }, Effects::none());
    }
    let config = match app.services.config.load() {
        Ok(config) => config,
        Err(_) => return refuse(app, &key, &start.path, "interop_disabled"),
    };
    let args = match start_args(app, &key, &start) {
        Ok(args) => args,
        Err(reason) => return refuse(app, &key, &start.path, reason),
    };
    if start.execution != Execution::Session {
        match native::route(app, &key, &start, &args, &config) {
            Ok(native::Route::Start(owner, access)) => {
                return native::launch(app, key, start, args, owner, access);
            }
            Ok(native::Route::Session(reason)) if start.execution == Execution::Auto => {
                let run = &mut app.state.jam.runs.active.get_mut(&key).unwrap().run;
                run.set_clock(now_ms());
                if !run.session_fallback(&start.path, reason) { return Attempt::done(Effects::none()); }
                if let Err(error) = save(app, &key.0, &app.state.jam.runs.active[&key].run) {
                    app.notify(format!("Can't save jam node fallback: {error}"));
                    return refuse(app, &key, &start.path, "run_record_unavailable");
                }
                start.execution = Execution::Session;
            }
            Ok(native::Route::Session(reason)) | Err(reason) => {
                if reason == "too_many_children" {
                    return Attempt::Retry(Entry::Agent { key, start }, Effects::none());
                }
                return refuse(app, &key, &start.path, reason);
            }
        }
    }
    if config.interop.target(&start.harness) && app.needs_target_probe(&start.harness) {
        let effects = if std::mem::replace(&mut app.state.probe_for_jam, true) {
            Effects::none()
        } else {
            let harness = start.harness.clone();
            Effects::job(move |app| async move {
                let ready = app.probe_delegation_targets(Some(&harness)).await;
                app.with_orchestration(|runtime| {
                    runtime.state.probe_for_jam = false;
                    // Unknown probes are not cached; let the queue timer pace retries.
                    if ready {
                        let effects = drive(runtime);
                        runtime.launch(effects);
                    }
                });
            })
        };
        return Attempt::Retry(Entry::Agent { key, start }, effects);
    }
    if !app.state.admission.has_task_room(SESSION_TASKS) {
        wait_for_host_capacity(app, &key, &start.path);
        return Attempt::Retry(Entry::Agent { key, start }, Effects::none());
    }
    match launch(app, &key, &start, args, &config.interop) {
        Ok(Launch { session, task, model, effort }) => {
            let launched = app.state.interop.starting.as_deref() == Some(session.as_str());
            let runs = &mut app.state.jam.runs;
            let run = &mut runs.active.get_mut(&key).unwrap().run;
            run.set_clock(now_ms());
            run.started(&start.path, &session, model, effort);
            runs.sessions.insert(session, Binding {
                key: key.clone(), path: start.path, main: start.main, channel: start.channel, terminal: false,
            });
            report_step(app, &key);
            if launched { Attempt::launched(task) } else { Attempt::done(task) }
        }
        Err("session_starting" | "too_many_children") => Attempt::Retry(Entry::Agent { key, start }, Effects::none()),
        Err(error) => refuse(app, &key, &start.path, error),
    }
}

fn refuse(app: &mut Runtime, key: &Key, path: &str, reason: &str) -> Attempt {
    Attempt::done(advance(app, key, |run| run.launch_refused(path, reason)))
}

pub(crate) fn launch_paused(app: &Runtime, session: &str) -> bool {
    app.state.jam.runs.sessions.get(session).and_then(|binding| run(app, &binding.key))
        .is_some_and(|run| run.status == RunStatus::Paused)
}

fn start_args(app: &Runtime, key: &Key, start: &Start) -> Result<Delegate, &'static str> {
    let active = &app.state.jam.runs.active[key];
    let folder = active.run.agent_role_folder(&start.path);
    let definition = start.agent.as_deref().map(|name| active.agents.get(folder, name).ok_or("agent_definition_unavailable")).transpose()?;
    let outcomes = active.run.outcomes(&start.path).unwrap();
    let task = opening(start, definition, outcomes);
    let (model, effort) = active.run.start_settings(folder, start);
    let isolation = match start.isolation.as_str() {
        "shared" => Isolation::Shared,
        "worktree" => Isolation::Worktree,
        _ => return Err("unknown_isolation"),
    };
    Ok(Delegate { task, model, isolation, harness: start.harness.clone(), access: Some(start.access.clone()),
        title: Some(start.label.clone()), role: start.agent.clone(), effort, mode: Default::default(),
        cwd: start.cwd.clone(), answer_by: Default::default(), timeout_ms: None, request_id: None })
}

fn launch(app: &mut Runtime, key: &Key, start: &Start, args: Delegate, policy: &InteropSettings) -> Result<Launch, &'static str> {
    let root = &key.0;
    let (session, task) = interop::start_run_node(app, root, &args, policy, |app, session| {
        if let Err(error) = enroll(app, key, session, start) {
            app.notify(error);
            return Err("board_membership_unavailable");
        }
        let mut prompt = args.task.clone();
        interop::append_jam_prompt(&mut prompt, opening_prompt(app, root, session));
        Ok(prompt)
    })?;
    Ok(Launch { session, task, model: args.model, effort: args.effort })
}

fn enroll(app: &mut Runtime, key: &Key, session: &str, start: &Start) -> Result<(), String> {
    let (root, run) = key;
    join_as(app, root, session, &start.label)?;
    let boards = &app.services.boards;
    boards.set_member_node(root, session, run, &start.path).map_err(|e| e.to_string())?;
    let members = [session.to_owned()];
    enroll_channels(app, key, &start.path, &start.main, start.channel.as_deref(), &members)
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
    if let Some(body) = definition.map(|definition| definition.body().trim()).filter(|body| !body.is_empty()) {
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
