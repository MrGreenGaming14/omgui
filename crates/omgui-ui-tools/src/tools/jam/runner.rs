use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::Task;
use omgui_bus::SessionId;
use omgui_contracts::harness::Prompt;
use omgui_core::attr;
use omgui_jam::MAIN;
use omgui_jam::board::CONTENT_MAX;
use omgui_jam::graph::{self, Roots};
use omgui_jam::run::{Action, Control, Run, RunStatus, Start};
use omgui_settings::app::InteropSettings;
use omgui_settings::models::agents::{self, AgentDefinition, AgentSource};
use omgui_ui_core::app::{App, Message};
use omgui_ui_session::sessions::{self, Change, StateAccess as _};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::tools::StateAccess as _;
use crate::tools::interop::{self, Delegate, Isolation};

use super::{join_as, opening_prompt, pings};

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DoneArgs {
    pub outcome: String,
    pub summary: String,
    #[serde(default)]
    pub items: Option<Vec<String>>,
}

type Key = (String, String);
type Agents = BTreeMap<String, AgentDefinition>;

struct Binding { key: Key, path: String, main: String }
struct Active { run: Run, agents: Arc<Agents> }
struct Notice { ask: bool, text: String }

#[derive(Default)]
pub struct Runs {
    active: BTreeMap<Key, Active>,
    sessions: HashMap<String, Binding>,
    pending: VecDeque<(Key, Start)>,
    notices: HashMap<String, VecDeque<Notice>>,
}

pub fn main_of(app: &App, session: &str) -> Option<String> {
    Some(app.tools().jam.runs.sessions.get(session)?.main.clone())
}

pub fn done(app: &mut App, caller: &str, args: DoneArgs) -> Result<String, String> {
    let boards = app.services.boards.clone();
    let runs = &mut app.tools_mut().jam.runs;
    let binding = runs.sessions.get(caller).ok_or("jam_done is only available to a running graph node")?;
    let run = &mut runs.active.get_mut(&binding.key).ok_or("This graph node is no longer running")?.run;
    run.done(&binding.path, &args.outcome, &args.summary, args.items.unwrap_or_default())?;
    boards.save_run(&binding.key.0, &run.id, &run.loaded.root, &run.to_record()).map_err(|e| e.to_string())?;
    Ok("Outcome recorded. End this turn to complete the node.".into())
}

pub fn start_run(app: &mut App, root: &str, graph: &str, args: BTreeMap<String, String>) -> Result<Task<Message>, String> {
    let cwd = root_cwd(app, root)?;
    let agents = agent_definitions(app, &cwd);
    let roots = Roots { project: Some(cwd.join(".omp/jams")), global: app.services.dirs.jams.clone(), agents: agents.keys().cloned().collect() };
    let loaded = graph::load(graph, &roots, args).map_err(|errors| errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))?;
    let policy = app.services.config.load().map_err(|e| e.to_string())?.interop;
    if !policy.inject("omp") || !policy.target("omp") { return Err("Jam runs require omp interop and delegation to be enabled.".into()); }
    if policy.max_live == 0 { return Err("Jam runs require at least one live delegation slot.".into()); }
    let mut run = Run::new(sessions::new_session_id(), loaded, policy.max_live.try_into().unwrap_or(u32::MAX));
    let actions = run.start();
    save(app, root, &run)?;
    let key = (root.to_owned(), run.id.clone());
    app.tools_mut().jam.runs.active.insert(key.clone(), Active { run, agents: Arc::new(agents) });
    let effects = apply(app, &key, actions);
    Ok(Task::batch([effects, drive(app)]))
}

pub fn control(app: &mut App, root: &str, run: &str, control: Control) -> Task<Message> {
    let key = (root.into(), run.into());
    let effect = advance(app, &key, |run| run.control(control));
    Task::batch([effect, drive(app)])
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let (id, closed) = match change {
        Change::TurnEnded { session, .. } => (session.as_str(), false),
        Change::Closed(session) => (session.as_str(), true),
        Change::Loaded(session) => {
            interop::recover_graph_jobs(app, session.as_str());
            return Task::none();
        }
        _ => return Task::none(),
    };
    let awaiting_ask = has_queued_ask(app, id);
    let effect = node_event(app, id, |run, path| {
        let reported = run.nodes.iter().any(|node| node.path == path && node.outcome.is_some());
        if !reported {
            if closed { return run.failed(path); }
            if awaiting_ask { return Vec::new(); }
        }
        run.ended(path)
    });
    Task::batch([effect, drive(app)])
}

pub fn launch_settled(app: &mut App, id: &SessionId, started: bool) -> Task<Message> {
    if started { drive(app) } else { send_failed(app, id.as_str()) }
}

pub fn send_failed(app: &mut App, id: &str) -> Task<Message> {
    let effect = if has_queued_ask(app, id) { Task::none() } else { node_event(app, id, Run::failed) };
    Task::batch([effect, drive(app)])
}

pub fn boot(app: &mut App) -> Task<Message> {
    let boards = app.services.boards.clone();
    let roots = boards.roots();
    let Some(roots) = app.report("Can't list saved jam runs", roots) else { return Task::none() };
    let mut tasks = Vec::new();
    for root in roots {
        let Some(board) = app.report("Can't read saved jam runs", boards.load(&root)) else { continue };
        let mut agents = None;
        for entry in &board.runs {
            let run = Run::from_record(&entry.record);
            let Some(run) = app.report("Can't restore jam run", run) else { continue };
            if !matches!(run.status, RunStatus::Running | RunStatus::Paused) { continue; }
            let agents = agents.get_or_insert_with(|| Arc::new(root_cwd(app, &root)
                .map(|cwd| agent_definitions(app, &cwd)).unwrap_or_default()));
            let key = (root.clone(), run.id.clone());
            app.tools_mut().jam.runs.active.insert(key.clone(), Active { run, agents: Arc::clone(agents) });
            tasks.push(advance(app, &key, Run::restarted));
        }
    }
    tasks.push(drive(app));
    Task::batch(tasks)
}

fn root_cwd(app: &App, root: &str) -> Result<PathBuf, String> {
    interop::session_tools::with_local_dom(app, root, |dom| {
        dom.root()?.str_attr(attr::CWD).filter(|cwd| !cwd.is_empty()).map(PathBuf::from)
    }).flatten().ok_or_else(|| "The jam's root session has no working directory.".to_owned())
}

fn agent_definitions(app: &App, cwd: &Path) -> Agents {
    let user = std::env::var_os("PI_CODING_AGENT_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| app.services.home.join(".omp/agent"));
    let (files, _) = agents::list(&user, Some(cwd));
    let mut result = BTreeMap::new();
    for file in files.into_iter().filter(|file| file.enabled) {
        let Some(name) = file.path.file_stem().and_then(|name| name.to_str()) else { continue };
        if file.source == AgentSource::Project || !result.contains_key(name) {
            result.insert(name.to_owned(), file.definition);
        }
    }
    result
}

fn save(app: &App, root: &str, run: &Run) -> Result<(), String> {
    app.services.boards.save_run(root, &run.id, &run.loaded.root, &run.to_record()).map_err(|e| e.to_string())
}

fn report_step(app: &mut App, key: &Key) {
    let result = save(app, &key.0, &app.tools().jam.runs.active[key].run);
    app.report("Can't save jam run", result);
}

fn advance(app: &mut App, key: &Key, step: impl FnOnce(&mut Run) -> Vec<Action>) -> Task<Message> {
    let Some(active) = app.tools_mut().jam.runs.active.get_mut(key) else { return Task::none() };
    let actions = step(&mut active.run);
    report_step(app, key);
    apply(app, key, actions)
}

fn node_event(app: &mut App, session: &str, step: impl FnOnce(&mut Run, &str) -> Vec<Action>) -> Task<Message> {
    let runs = &app.tools().jam.runs;
    let Some(binding) = runs.sessions.get(session) else { return Task::none() };
    if runs.active.get(&binding.key).and_then(|active| active.run.outcomes(&binding.path)).is_none() { return Task::none(); }
    let (key, path) = (binding.key.clone(), binding.path.clone());
    let effect = advance(app, &key, |run| step(run, &path));
    if !app.tools().jam.runs.active.get(&key).is_some_and(|active| active.run.outcomes(&path).is_some()) {
        remove_ask(app, session);
    }
    effect
}

fn remove_ask(app: &mut App, session: &str) {
    let notices = &mut app.tools_mut().jam.runs.notices;
    if let Some(queue) = notices.get_mut(session) {
        queue.retain(|notice| !notice.ask);
        if queue.is_empty() { notices.remove(session); }
    }
}

fn apply(app: &mut App, key: &Key, actions: Vec<Action>) -> Task<Message> {
    let mut tasks = Vec::new();
    for action in actions {
        match action {
            Action::Start(start) => app.tools_mut().jam.runs.pending.push_back((key.clone(), start)),
            Action::Ask { path, session } => {
                let run = &app.tools().jam.runs.active[key].run;
                if let Some(outcomes) = run.outcomes(&path) {
                    let text = format!("This node ended its turn without reporting an outcome. Call jam_done with outcome one of [{}] and a summary, then end this turn.", outcomes.join(", "));
                    enqueue_notice(app, &session, Notice { ask: true, text });
                    tasks.extend(release(app, &SessionId::from(session.as_str())));
                }
            }
            Action::Stop { session, .. } => {
                remove_ask(app, &session);
                tasks.push(sessions::interrupt_and_close(app, &session));
            }
            Action::Finished(status) => {
                let runs = &mut app.tools_mut().jam.runs;
                let run = runs.active.remove(key).unwrap().run;
                runs.pending.retain(|(owner, _)| owner != key);
                let (text, summary) = summary(&run, status);
                let result = app.services.boards.post(&key.0, &key.0, Some(MAIN), "Jam run result", &summary);
                app.report("Can't post jam run result", result);
                enqueue_notice(app, &key.0, Notice { ask: false, text });
                tasks.extend(release(app, &SessionId::from(key.0.as_str())));
            }
        }
    }
    Task::batch(tasks)
}

fn enqueue_notice(app: &mut App, session: &str, notice: Notice) {
    app.tools_mut().jam.runs.notices.entry(session.to_owned()).or_default().push_back(notice);
}

pub(in crate::tools) fn has_queued_ask(app: &App, id: &str) -> bool {
    app.tools().jam.runs.notices.get(id).is_some_and(|queue| queue.iter().any(|notice| notice.ask))
}

pub fn release(app: &mut App, id: &SessionId) -> Option<Task<Message>> {
    let queue = app.tools().jam.runs.notices.get(id.as_str())?;
    let session = app.sessions().get(id.as_str())?;
    if session.live_harness().is_none() || session.busy() || session.with_journal(sessions::dom_busy) { return None; }
    let ask = queue.front()?.ask;
    let delegated = session.is_delegated();
    let send = match sessions::reserve_notice(app, id) {
        Ok(send) => send,
        Err(wait) => return Some(wait),
    };
    if ask && interop::reserve_turn(app, id.as_str()).is_err() { return None; }
    let queues = &mut app.tools_mut().jam.runs.notices;
    let queue = queues.get_mut(id.as_str()).unwrap();
    let mut text = queue.pop_front().unwrap().text;
    if queue.is_empty() { queues.remove(id.as_str()); }
    if delegated { pings::append_notice(app, id.as_str(), &mut text); }
    Some(sessions::send_notice(app, id.clone(), Prompt { text, by: "jam".into(), ..Default::default() }, send))
}

fn drive(app: &mut App) -> Task<Message> {
    let mut tasks = Vec::new();
    let waiting: Vec<_> = app.tools().jam.runs.notices.iter().filter(|(_, queue)| queue.front().is_some_and(|notice| notice.ask))
        .map(|(session, _)| SessionId::from(session.as_str())).collect();
    tasks.extend(waiting.iter().filter_map(|id| release(app, id)));
    while app.sessions().starting.is_none() {
        let runs = &mut app.tools_mut().jam.runs;
        runs.pending.retain(|(key, start)| runs.active.get(key).is_some_and(|active| active.run.outcomes(&start.path).is_some()));
        let Some(index) = runs.pending.iter().position(|(key, _)| runs.active[key].run.status == RunStatus::Running) else { break };
        let (key, start) = runs.pending.remove(index).unwrap();
        let policy = app.services.config.load().map(|config| config.interop).map_err(|_| "interop_disabled");
        match policy.and_then(|policy| launch(app, &key, &start, &policy)) {
            Ok((session, task)) => {
                let runs = &mut app.tools_mut().jam.runs;
                runs.active.get_mut(&key).unwrap().run.started(&start.path, &session);
                runs.sessions.insert(session, Binding { key: key.clone(), path: start.path, main: start.main });
                report_step(app, &key);
                tasks.push(task);
            }
            Err("session_starting" | "too_many_children") => {
                app.tools_mut().jam.runs.pending.insert(index, (key, start));
                break;
            }
            Err(error) => {
                app.notify(format!("Can't start jam node {}: {error}", start.path));
                tasks.push(advance(app, &key, |run| run.failed(&start.path)));
            }
        }
    }
    Task::batch(tasks)
}

fn launch(app: &mut App, key: &Key, start: &Start, policy: &InteropSettings) -> Result<(String, Task<Message>), &'static str> {
    let active = &app.tools().jam.runs.active[key];
    let definition = start.agent.as_ref().map(|name| active.agents.get(name).ok_or("agent_definition_unavailable")).transpose()?;
    let outcomes = active.run.outcomes(&start.path).unwrap();
    let (task, model) = opening(start, definition, outcomes);
    let isolation = match start.isolation.as_str() {
        "shared" => Isolation::Shared,
        "worktree" => Isolation::Worktree,
        _ => return Err("unknown_isolation"),
    };
    let args = Delegate { task, model, isolation, harness: start.harness.clone(), access: Some(start.access.clone()),
        title: Some(start.label.clone()), role: start.agent.clone(), effort: None, mode: Default::default(),
        answer_by: Default::default(), timeout_ms: None, request_id: None };
    let root = &key.0;
    interop::start_run_node(app, root, &args, policy, |app, session| {
        if let Err(error) = enroll(app, root, session, start) {
            app.notify(error);
            return Err("board_membership_unavailable");
        }
        let mut prompt = args.task.clone();
        interop::append_jam_prompt(&mut prompt, opening_prompt(app, root, session));
        Ok(prompt)
    })
}

fn enroll(app: &mut App, root: &str, session: &str, start: &Start) -> Result<(), String> {
    join_as(app, root, session, &start.label)?;
    let boards = &app.services.boards;
    let members = [session.to_owned()];
    if start.main != MAIN { boards.channel(root, root, &start.main, &members).map_err(|e| e.to_string())?; }
    if let Some(channel) = start.channel.as_deref().filter(|channel| *channel != MAIN && *channel != start.main) {
        boards.channel(root, root, channel, &members).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn opening(start: &Start, definition: Option<&AgentDefinition>, outcomes: &[String]) -> (String, Option<String>) {
    let mut prompt = String::new();
    if let Some(body) = definition.map(|definition| definition.body().trim()).filter(|body| !body.is_empty()) {
        prompt.push_str(body);
        prompt.push_str("\n\n");
    }
    prompt.push_str(&start.prompt);
    if start.main != MAIN { prompt.push_str(&format!("\n\nFor this node, #main is {}.", start.main)); }
    prompt.push_str(&format!("\n\nFinish by calling jam_done with outcome one of [{}] and a summary.", outcomes.join(", ")));
    let model = start.model.clone().or_else(|| definition.and_then(AgentDefinition::model)
        .and_then(|model| model.entries().iter().find(|name| !name.trim().is_empty()).cloned()));
    (prompt, model)
}

fn summary(run: &Run, status: RunStatus) -> (String, String) {
    let graph = &run.loaded.root;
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
mod tests {
    use super::*;

    #[test]
    fn opening_keeps_agent_body_and_outcomes_and_prefers_node_model() {
        let definition = agents::parse("---\nname: reviewer\nmodel: [default/model, fallback/model]\n---\nReview for correctness.\n").unwrap();
        let mut start = Start {
            path: "chip/review".into(), label: "chip/review".into(), agent: Some("reviewer".into()),
            prompt: "Inspect this change.".into(), harness: "omp".into(), model: None, access: "read-only".into(),
            isolation: "shared".into(), main: "#chip".into(), channel: None,
        };
        let outcomes = ["approve".into(), "changes".into()];
        let (prompt, model) = opening(&start, Some(&definition), &outcomes);
        assert_eq!(prompt, "Review for correctness.\n\nInspect this change.\n\nFor this node, #main is #chip.\n\nFinish by calling jam_done with outcome one of [approve, changes] and a summary.");
        assert_eq!(model.as_deref(), Some("default/model"));
        start.model = Some("chosen/model".into());
        assert_eq!(opening(&start, Some(&definition), &outcomes).1.as_deref(), Some("chosen/model"));
    }
}
