use std::sync::Arc;

use iced::Task;
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts::harness::{Adapter, Feature, GoalOp, HarnessSession, SessionConfig};
use omgui_contracts::session::SessionSummary;
use omgui_core::{Dom, Draft, ElementKind, NodeId, PatchSink, attr};
use omgui_session::Compaction;
use omgui_session::library::Library;

use crate::app::{App, Message, fallible};
use crate::commands::Command;
use super::{Spawn, SpawnStart, Target};

pub enum Branching { Tree, Compacts(SessionId) }

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.compact", "", "", compact).hidden().slash("compact", "Summarize the session and continue with the summary"),
    Command::new("sessions.fork", "Fork session", "Session", |app, _| fork_active(app)).session().slash("fork", "Fork the session into a new one"),
    Command::new("sessions.compact", "Compact session", "Session", compact).session(),
    Command::new("sessions.goal", "Goal mode", "Session", |app, arg| {
        let op = if arg.trim().is_empty() { GoalOp::Get } else { GoalOp::Create { objective: arg.trim().to_owned(), token_budget: None } };
        goal_cmd(app, op)
    }).shown(|app| has_feature(app, Feature::SessionExtras)).slash("goal", "Goal mode: /goal <objective> or /goal to inspect"),
    Command::new("sessions.goal.pause", "Pause goal", "Session", |app, _| goal_cmd(app, GoalOp::Pause)).shown(|app| has_feature(app, Feature::SessionExtras)).slash("goal-pause", "Pause the active goal"),
    Command::new("sessions.goal.resume", "Resume goal", "Session", |app, _| goal_cmd(app, GoalOp::Resume)).shown(|app| has_feature(app, Feature::SessionExtras)).slash("goal-resume", "Resume the paused goal"),
    Command::new("sessions.goal.drop", "Drop goal", "Session", |app, _| goal_cmd(app, GoalOp::Drop)).shown(|app| has_feature(app, Feature::SessionExtras)).slash("goal-drop", "Drop the active goal"),
    Command::new("sessions.handoff", "Hand off session", "Session", handoff).shown(|app| has_feature(app, Feature::SessionExtras)).slash("handoff", "Hand off this session into a fresh one"),
];

enum Branch {
    Fork(Dom),
    Rewind { current: Dom, target: Dom },
    Compact { running: Arc<dyn HarnessSession>, source: Dom, writer: Arc<SessionWriter>, small: omgui_projects::Summarizers, instructions: Option<String> },
}

fn title_of(dom: &Dom) -> String { SessionSummary::from_dom(dom).map_or_else(|| "session".to_owned(), |s| s.title) }

impl Branch {
    fn verb(&self) -> &'static str {
        match self {
            Branch::Fork(_) => "fork",
            Branch::Rewind { .. } => "rewind",
            Branch::Compact { .. } => "compact",
        }
    }

    fn title(&self) -> String {
        match self {
            Branch::Fork(target) => format!("Fork of {}", title_of(target)),
            Branch::Rewind { current, .. } => format!("{} (rewound)", title_of(current)),
            Branch::Compact { source, .. } => format!("{} (compacted)", title_of(source)),
        }
    }

    fn harness(&self) -> Option<String> {
        match self {
            Branch::Fork(target) | Branch::Rewind { target, .. } => target.root()?.str_attr(attr::HARNESS).map(str::to_owned),
            Branch::Compact { running, .. } => Some(running.harness().to_owned()),
        }
    }

    async fn run(&self, adapter: &dyn Adapter, library: &Library, config: SessionConfig) -> Result<Box<dyn HarnessSession>, String> {
        let text = |error: omgui_util::error::Error| error.msg;
        match self {
            Branch::Fork(target) => omgui_session::fork(adapter, library, target, config).await.map_err(text),
            Branch::Rewind { current, target } => omgui_session::rewind(adapter, library, current, target, config).await.map_err(text),
            Branch::Compact { running, source, writer, small, instructions } => {
                let request = Compaction { running: running.as_ref(), source, source_sink: writer.as_ref() as &dyn PatchSink, next: config, smol_model: super::SMALL_MODEL, instructions: instructions.as_deref() };
                let compacted = omgui_session::compact(adapter, library, &small(Some(super::SMALL_MODEL)).0, request).await.map_err(text)?;
                compacted.ok_or_else(|| "the harness compacted the session itself".to_owned())
            }
        }
    }
}

pub(super) fn activated(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some((_, branching)) = app.sessions.branching.take_if(|(new, _)| new == id) else { return Task::none() };
    match branching {
        Branching::Tree => crate::shell::reveal_tab(app, "session"),
        Branching::Compacts(old) => {
            if let Some(session) = app.sessions.get_mut(old.as_str()) {
                session.harness = None;
                session.interrupt_btw();
            }
            super::replace(app, old.as_str(), Some(id.clone()), false)
        }
    }
}

fn spawn(app: &mut App, source: &str, branch: Branch) -> Task<Message> {
    let verb = branch.verb();
    let Some(harness) = branch.harness() else {
        app.notify(format!("Can't {verb} a session that never started"));
        return Task::none();
    };
    let Some(adapter) = app.services.harnesses.runnable(&harness) else {
        app.notify(format!("Can't {verb}: {} is unavailable", app.services.harnesses.label(&harness)));
        return Task::none();
    };
    if app.sessions.starting.is_some() {
        app.notify("A session is already starting");
        return Task::none();
    }
    let id = super::new_session_id();
    let branching = if let Branch::Compact { .. } = branch {
        app.notify("Summarizing the session with the small model…");
        Branching::Compacts(SessionId::from(source))
    } else {
        if app.sessions.get(source).is_some_and(super::Session::busy) { app.notify("The earlier branch keeps running; stop it from its own session if it should end") }
        Branching::Tree
    };
    app.sessions.branching = Some((SessionId::from(id.as_str()), branching));
    let (title, library, branch, new_id) = (branch.title(), Arc::clone(&app.services.library), Arc::new(branch), id.clone());
    let start: SpawnStart = Arc::new(move |config: SessionConfig| {
        let (adapter, library, branch, title, id) = (Arc::clone(&adapter), Arc::clone(&library), Arc::clone(&branch), title.clone(), new_id.clone());
        Box::pin(async move {
            let running = branch.run(adapter.as_ref(), &library, SessionConfig { named: true, ..config }).await?;
            name(&library, &id, &title)?;
            let _ = running.rename(title).await;
            Ok(Arc::from(running))
        })
    });
    super::spawn(app, Spawn { id: SessionId::from(id), harness, start, prompt: None })
}

fn name(library: &Library, id: &str, title: &str) -> Result<(), String> {
    let live = library.live(id).ok_or_else(|| format!("session {id} isn't open"))?;
    let root = live.writer.with_dom(|dom| dom.root().map(|root| root.id)).ok_or_else(|| format!("session {id} has no root"))?;
    live.writer.commit(Draft::set(root, attr::TITLE, title)).map(drop).map_err(|error| error.to_string())
}

fn fork_active(app: &mut App) -> Task<Message> {
    let Some(id) = app.sessions.active.as_ref().map(ToString::to_string) else {
        app.notify("Open a session to fork it");
        return Task::none();
    };
    match app.services.library.load(&id).map(Arc::unwrap_or_clone) {
        Ok(target) => spawn(app, &id, Branch::Fork(target)),
        Err(error) => notice(app, format!("Can't fork this session: {error}")),
    }
}

fn notice(app: &mut App, text: String) -> Task<Message> {
    app.notify(text);
    Task::none()
}

pub fn fork_at(app: &mut App, id: &str, turn: NodeId) -> Task<Message> {
    match app.services.library.through_turn(id, turn) {
        Ok(target) => spawn(app, id, Branch::Fork(target)),
        Err(error) => notice(app, format!("Can't fork this session: {error}")),
    }
}

fn has_feature(app: &App, feature: Feature) -> bool {
    app.sessions.active().and_then(super::Session::harness_id).is_some_and(|h| app.services.harnesses.has(h, feature))
}

fn turn_of(dom: &Dom, node: NodeId) -> Option<NodeId> {
    std::iter::once(node).chain(dom.ancestors(node).map(|n| n.id)).find(|n| dom.get(*n).is_some_and(|n| n.kind == ElementKind::Turn))
}

fn parse_entry_id(raw: &str) -> Option<String> {
    if raw.starts_with('{') {
        serde_json::from_str::<serde_json::Value>(raw).ok()?.get("id")?.as_str().map(str::to_owned)
    } else {
        (!raw.is_empty()).then(|| raw.to_owned())
    }
}

pub fn entry_id_of(dom: &Dom, node: NodeId) -> Option<String> {
    if let Some(id) = dom.get(node).and_then(|n| n.str_attr("x-omp-entry")).and_then(parse_entry_id) {
        return Some(id);
    }
    let turn = turn_of(dom, node)?;
    dom.descendants(turn).find_map(|d| d.str_attr("x-omp-entry").and_then(parse_entry_id))
}

pub fn user_msg_pos(dom: &Dom, node: NodeId) -> Option<(usize, String)> {
    let is_user = |n: &omgui_core::Node| n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some("user");
    let target = if dom.get(node).is_some_and(is_user) {
        node
    } else {
        dom.descendants(turn_of(dom, node)?).find(|d| is_user(d))?.id
    };
    let root = dom.root()?;
    dom.descendants(root.id).filter(|n| is_user(n)).enumerate().find(|(_, n)| n.id == target).map(|(i, n)| (i, n.text.clone()))
}

pub fn truncate_from(dom: &Dom, node: NodeId) -> Vec<NodeId> {
    let Some(turn) = turn_of(dom, node) else { return Vec::new() };
    let Some(root) = dom.root() else { return Vec::new() };
    let mut turns = root.children.iter().copied().filter(|id| dom.get(*id).is_some_and(|n| matches!(n.kind, ElementKind::Turn | ElementKind::Compaction))).skip_while(|id| *id != turn);
    let mut out = Vec::new();
    if let Some(t) = dom.get(turn) && node != turn && t.children.first() != Some(&node) {
        out.extend(t.children.iter().copied().skip_while(|id| *id != node));
        turns.next();
    }
    out.extend(turns);
    out
}

fn fork_rewind(app: &mut App, id: &str, node: NodeId) -> Task<Message> {
    let library = Arc::clone(&app.services.library);
    match library.load(id).and_then(|current| Ok(Branch::Rewind { target: library.before_turn(id, node)?, current: Arc::unwrap_or_clone(current) })) {
        Ok(branch) => spawn(app, id, branch),
        Err(error) => notice(app, format!("Can't rewind this session: {error}")),
    }
}

pub fn rewind(app: &mut App, session: &SessionId, node: NodeId) -> Task<Message> {
    let Some(open) = app.sessions.get(session.as_str()) else { return fork_rewind(app, session.as_str(), node) };
    if open.harness_id() == Some(omgui_harness::claude::HARNESS) {
        return rewind_claude(app, session, node);
    }
    if let Some(writer) = open.writer.clone()
        && let Some(running) = open.harness.clone()
        && app.services.harnesses.has(running.harness(), Feature::RewindInPlace)
    {
        let entry = entry_id_of(&open.dom, node);
        if let Some((index, text)) = user_msg_pos(&open.dom, node).or_else(|| entry.is_some().then(|| (0, String::new()))) {
            let session = session.clone();
            return Task::perform(
                async move { running.rewind_in_place(entry.as_deref(), index, &text).await.map_err(|e| e.msg) },
                move |result| Message::Sessions(super::Msg::Rewound { session: session.clone(), node, claude: false, writer: Arc::clone(&writer), result }),
            );
        }
    }
    fork_rewind(app, session.as_str(), node)
}

fn rewind_claude(app: &mut App, session: &SessionId, node: NodeId) -> Task<Message> {
    let Some(open) = app.sessions.get(session.as_str()) else { return Task::none() };
    let harness = omgui_harness::claude::HARNESS;
    let running = open.harness.clone().filter(|h| h.state() != omgui_contracts::harness::SessionState::Closed);
    if open.rewinding || open.busy() || running.as_ref().is_some_and(|h| h.state() != omgui_contracts::harness::SessionState::Idle) {
        return notice(app, "Wait for the Claude turn or rewind to finish".to_owned());
    }
    let Some(writer) = open.writer.clone() else { return notice(app, "Claude rewind requires the local journal".to_owned()) };
    let Some((node, entry, index, text)) = writer.with_dom(|dom| {
        let turn = turn_of(dom, node)?;
        let is_user = |n: &&omgui_core::Node| n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some("user");
        let user = dom.get(node).filter(is_user).or_else(|| dom.descendants(turn).find(is_user))?;
        let (index, text) = user_msg_pos(dom, user.id)?;
        let entry = user.str_attr(attr::ID)?.to_owned();
        Some((user.id, entry, index, text))
    }) else { return notice(app, "The rewind point lacks a native Claude message id".to_owned()) };
    let resume = if running.is_none() {
        let Some(adapter) = app.services.harnesses.runnable(harness) else {
            return notice(app, "Claude Code is unavailable".to_owned());
        };
        let dom = writer.with_dom(Dom::clone);
        let config = super::config(app, &Target { session, harness, capabilities: adapter.capabilities(), resume: true }, Some(&dom));
        Some((adapter, config, dom, Arc::clone(&writer)))
    } else {
        None
    };
    let Some(open) = app.sessions.get_mut(session.as_str()) else { return Task::none() };
    open.rewinding = true;
    let session = session.clone();
    Task::perform(async move {
        let result = if let Some(running) = running {
            running.rewind_in_place(Some(&entry), index, &text).await
        } else if let Some((adapter, config, dom, sink)) = resume {
            let resumed = adapter.resume(config, &dom, sink).await.map_err(|error| error.msg)?;
            let result = resumed.rewind_in_place(Some(&entry), index, &text).await;
            let _ = resumed.shutdown().await;
            result
        } else {
            return Err("Claude Code is unavailable".to_owned());
        };
        result.map_err(|error| error.msg)
    }, move |result| Message::Sessions(super::Msg::Rewound { session: session.clone(), node, claude: true, writer: Arc::clone(&writer), result }))
}

pub(super) fn rewound(app: &mut App, session: SessionId, node: NodeId, claude: bool, writer: Arc<SessionWriter>, result: Result<String, String>) -> Task<Message> {
    let Some(open) = app.sessions.get_mut(session.as_str()).filter(|open| open.writer.as_ref().is_some_and(|current| Arc::ptr_eq(current, &writer))) else {
        return Task::none();
    };
    open.rewinding = false;
    let editor_text = match result {
        Ok(text) => text,
        Err(error) if claude => return notice(app, format!("Can't rewind Claude: {error}")),
        Err(_) => return fork_rewind(app, session.as_str(), node),
    };
    for target in writer.with_dom(|dom| truncate_from(dom, node)).into_iter().rev() {
        if let Err(error) = writer.commit(Draft::remove(target)) {
            return notice(app, format!("Can't save the rewound transcript: {error}"));
        }
    }
    if !editor_text.is_empty() {
        crate::chat::unsent(app, Some(&session), &editor_text)
    } else {
        Task::none()
    }
}

pub(super) fn refresh_stats(app: &App, id: &SessionId) -> Task<Message> {
    let Some(open) = app.sessions.get(id.as_str()) else { return Task::none() };
    let Some(running) = open.harness.clone() else { return Task::none() };
    if !app.services.harnesses.has(running.harness(), Feature::SessionExtras) {
        return Task::none();
    }
    let session = id.clone();
    Task::perform(
        async move { running.stats().await.map_err(|e| e.msg) },
        move |result| Message::Sessions(super::Msg::StatsLoaded { session: session.clone(), result }),
    )
}

fn goal_cmd(app: &mut App, op: GoalOp) -> Task<Message> {
    let Some(session) = app.sessions.active() else { return notice(app, "Open a session first".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Goal mode needs the session running".to_owned()) };
    Task::perform(
        async move {
            running.goal(op).await.map(|goal| match goal {
                Some(g) => format!("Goal ({}): {}", g.status, g.objective),
                None => "No active goal".to_owned(),
            }).map_err(|e| format!("Goal failed: {}", e.msg))
        },
        |result| Message::Sessions(super::Msg::Notify(result)),
    )
}

fn handoff(app: &mut App, instructions: &str) -> Task<Message> {
    let Some(session) = app.sessions.active() else { return notice(app, "Open a session to hand it off".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Handoff needs the session running".to_owned()) };
    if session.turn_busy() { return notice(app, "Wait for the turn to end before handing off".to_owned()) }
    let instructions = (!instructions.trim().is_empty()).then(|| instructions.trim().to_owned());
    app.notify("Handing off session…");
    Task::perform(
        async move { running.handoff(instructions).await.map(|()| "Handoff complete".to_owned()).map_err(|e| format!("Handoff failed: {}", e.msg)) },
        |result| Message::Sessions(super::Msg::Notify(result)),
    )
}

fn compact(app: &mut App, instructions: &str) -> Task<Message> {
    let instructions = (!instructions.is_empty()).then(|| instructions.to_owned());
    let Some(session) = app.sessions.active() else { return notice(app, "Open a session to compact it".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Compaction needs the session running: send a message to resume it first".to_owned()) };
    if session.turn_busy() { return notice(app, "Wait for the turn to end before compacting".to_owned()) }
    if app.services.harnesses.has(running.harness(), Feature::Compaction) {
        app.notify("Compacting…");
        return fallible(async move { running.compact(instructions).await });
    }
    if !super::small_model_available() {
        return notice(app, "Compaction needs a small model call through omp, and omp isn't installed".to_owned());
    }
    let Some(writer) = session.writer.clone() else { return Task::none() };
    let source = writer.with_dom(Dom::clone);
    let id = app.sessions.active.as_ref().map(ToString::to_string).unwrap_or_default();
    let small = Arc::clone(&app.services.summarizer);
    spawn(app, &id, Branch::Compact { running, source, writer, small, instructions })
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{DomWriter, MemorySink};

    #[test]
    fn rewind_in_place_finds_entry_id_and_truncates_from_message() {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink);
        let root = w.insert(NodeId(0), ElementKind::Session, vec![(attr::ID, omgui_core::Value::from("s1")), (attr::HARNESS, omgui_core::Value::from("omp")), (attr::NODE, omgui_core::Value::from("n1")), (attr::CREATED, omgui_core::Value::from(1i64)), (attr::SCHEMA, omgui_core::Value::from(omgui_core::SCHEMA_VERSION as i64))], "").unwrap();
        let t1 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let _m1 = w.insert(t1, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user")), ("x-omp-entry", omgui_core::Value::from("{\"id\":\"e1\"}"))], "first").unwrap();
        let t2 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let m2a = w.insert(t2, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user")), ("x-omp-entry", omgui_core::Value::from("e2a"))], "second").unwrap();
        let m2b = w.insert(t2, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user")), ("x-omp-entry", omgui_core::Value::from("e2b"))], "steer").unwrap();
        let c2 = w.insert(root, ElementKind::Compaction, [] as [(&str, &str); 0], "summary").unwrap();
        let t3 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let dom = sink.dom();
        assert_eq!(entry_id_of(&dom, t1).as_deref(), Some("e1"));
        assert_eq!(entry_id_of(&dom, m2b).as_deref(), Some("e2b"));
        assert_eq!(user_msg_pos(&dom, t1), Some((0, "first".to_owned())));
        assert_eq!(user_msg_pos(&dom, m2a), Some((1, "second".to_owned())));
        assert_eq!(user_msg_pos(&dom, m2b), Some((2, "steer".to_owned())));
        assert_eq!(truncate_from(&dom, m2a), vec![t2, c2, t3]);
        assert_eq!(truncate_from(&dom, m2b), vec![m2b, c2, t3]);
        assert_eq!(truncate_from(&dom, t1), vec![t1, t2, c2, t3]);
    }
}
