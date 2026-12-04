use crate::sessions::StateAccess as _;
use std::sync::Arc;

use iced::Task;
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts::harness::{Adapter, Feature, GoalOp, HarnessSession, SessionConfig};
use omgui_contracts::session::SessionSummary;
use omgui_core::{Dom, Draft, ElementKind, NodeId, PatchSink, attr};
use omgui_session::Compaction;
use omgui_session::library::Library;

use omgui_ui_core::app::{App, Message, fallible};
use omgui_ui_core::commands::Command;
use super::{Spawn, SpawnStart};

pub enum Branching { Tree, Compacts(SessionId) }

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.compact", "", "", compact).hidden().slash("compact", "Summarize the session and continue with the summary"),
    Command::new("sessions.fork", "Fork session", "Session", |app, _| fork_active(app)).shown(crate::sessions::has_active).slash("fork", "Fork the session into a new one"),
    Command::new("sessions.compact", "Compact session", "Session", compact).shown(crate::sessions::has_active),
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
    Compact { running: Arc<dyn HarnessSession>, source: Dom, writer: Arc<SessionWriter>, small: omgui_projects::Summarizers, instructions: Option<String> },
}

fn title_of(dom: &Dom) -> String { SessionSummary::from_dom(dom).map_or_else(|| "session".to_owned(), |s| s.title) }

impl Branch {
    fn verb(&self) -> &'static str {
        match self {
            Branch::Fork(_) => "fork",
            Branch::Compact { .. } => "compact",
        }
    }

    fn title(&self) -> String {
        match self {
            Branch::Fork(target) => format!("Fork of {}", title_of(target)),
            Branch::Compact { source, .. } => format!("{} (compacted)", title_of(source)),
        }
    }

    fn harness(&self) -> Option<String> {
        match self {
            Branch::Fork(target) => target.root()?.str_attr(attr::HARNESS).map(str::to_owned),
            Branch::Compact { running, .. } => Some(running.harness().to_owned()),
        }
    }

    async fn run(&self, adapter: &dyn Adapter, library: &Library, config: SessionConfig) -> Result<Box<dyn HarnessSession>, String> {
        let text = |error: omgui_util::error::Error| error.msg;
        match self {
            Branch::Fork(target) => omgui_session::fork(adapter, library, target, config).await.map_err(text),
            Branch::Compact { running, source, writer, small, instructions } => {
                let request = Compaction { running: running.as_ref(), source, source_sink: writer.as_ref() as &dyn PatchSink, next: config, smol_model: super::SMALL_MODEL, instructions: instructions.as_deref() };
                let compacted = omgui_session::compact(adapter, library, &small(Some(super::SMALL_MODEL)).0, request).await.map_err(text)?;
                compacted.ok_or_else(|| "the harness compacted the session itself".to_owned())
            }
        }
    }
}

pub(super) fn activated(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some((_, branching)) = app.sessions_mut().branching.take_if(|(new, _)| new == id) else { return Task::none() };
    match branching {
        Branching::Tree => omgui_ui_core::shell::reveal_tab(app, "session"),
        Branching::Compacts(old) => {
            if let Some(session) = app.sessions_mut().get_mut(old.as_str()) {
                session.harness = None;
                session.interrupt_btw();
            }
            super::replace(app, old.as_str(), Some(id.clone()), false)
        }
    }
}

fn spawn(app: &mut App, source: &str, branch: Branch) -> Task<Message> {
    let verb = branch.verb();
    if app.sessions().get(source).is_some_and(|session| session.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()))) {
        app.notify(format!("Can't {verb} a delegated session"));
        return Task::none();
    }
    let Some(harness) = branch.harness() else {
        app.notify(format!("Can't {verb} a session that never started"));
        return Task::none();
    };
    let Some(adapter) = app.services.harnesses.runnable(&harness) else {
        app.notify(format!("Can't {verb}: {} is unavailable", app.services.harnesses.label(&harness)));
        return Task::none();
    };
    if app.sessions().starting.is_some() {
        app.notify("A session is already starting");
        return Task::none();
    }
    let id = super::new_session_id();
    let branching = if let Branch::Compact { .. } = branch {
        app.notify("Summarizing the session with the small model…");
        Branching::Compacts(SessionId::from(source))
    } else {
        if app.sessions().get(source).is_some_and(super::Session::busy) { app.notify("The earlier branch keeps running; stop it from its own session if it should end") }
        Branching::Tree
    };
    app.sessions_mut().branching = Some((SessionId::from(id.as_str()), branching));
    let (title, library, branch, new_id) = (branch.title(), Arc::clone(&app.services.library), Arc::new(branch), id.clone());
    let start: SpawnStart = Arc::new(move |config: SessionConfig| {
        let (adapter, library, branch, title, id) = (Arc::clone(&adapter), Arc::clone(&library), Arc::clone(&branch), title.clone(), new_id.clone());
        Box::pin(async move {
            let running = branch.run(adapter.as_ref(), &library, SessionConfig { named: true, ..config }).await?;
            name(&library, &id, &title)?;
            // Naming is best effort. An adapter that never answers must not hold the newly created branch.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), running.rename(title)).await;
            Ok(Arc::from(running))
        })
    });
    super::spawn(app, Spawn { id: SessionId::from(id), harness, start, prompt: None, delegated: None })
}

fn name(library: &Library, id: &str, title: &str) -> Result<(), String> {
    let live = library.live(id).ok_or_else(|| format!("session {id} isn't open"))?;
    let root = live.writer.with_dom(|dom| dom.root().map(|root| root.id)).ok_or_else(|| format!("session {id} has no root"))?;
    live.writer.commit(Draft::set(root, attr::TITLE, title)).map(drop).map_err(|error| error.to_string())
}

fn fork_active(app: &mut App) -> Task<Message> {
    let Some(id) = app.sessions().active.as_ref().map(ToString::to_string) else {
        app.notify("Open a session to fork it");
        return Task::none();
    };
    if let Some(reason) = app.sessions().get(&id).and_then(super::Session::rewind_block) { return notice(app, reason.to_owned()) }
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
    if let Some(reason) = app.sessions().get(id).and_then(super::Session::rewind_block) { return notice(app, reason.to_owned()) }
    match app.services.library.through_turn(id, turn) {
        Ok(target) => spawn(app, id, Branch::Fork(target)),
        Err(error) => notice(app, format!("Can't fork this session: {error}")),
    }
}

fn has_feature(app: &App, feature: Feature) -> bool {
    app.sessions().active().and_then(super::Session::harness_id).is_some_and(|h| app.services.harnesses.has(h, feature))
}

fn turn_of(dom: &Dom, node: NodeId) -> Option<NodeId> {
    std::iter::once(node).chain(dom.ancestors(node).map(|n| n.id)).find(|n| dom.get(*n).is_some_and(|n| n.kind == ElementKind::Turn))
}

#[doc(hidden)]
pub fn target_user(dom: &Dom, node: NodeId) -> Option<&omgui_core::Node> {
    let is_user = |n: &&omgui_core::Node| n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some("user");
    dom.get(node).filter(is_user).or_else(|| dom.descendants(turn_of(dom, node)?).find(is_user))
}

pub fn user_msg_pos(dom: &Dom, node: NodeId) -> Option<(usize, String)> {
    let target = target_user(dom, node)?.id;
    let root = dom.root()?;
    dom.descendants(root.id)
        .filter(|n| n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some("user"))
        .enumerate().find(|(_, n)| n.id == target).map(|(i, n)| (i, n.text.clone()))
}

pub(super) fn refresh_stats(app: &App, id: &SessionId) -> Task<Message> {
    let Some(open) = app.sessions().get(id.as_str()) else { return Task::none() };
    let Some(running) = open.harness.clone() else { return Task::none() };
    if !app.services.harnesses.has(running.harness(), Feature::SessionExtras) {
        return Task::none();
    }
    let session = id.clone();
    Task::perform(
        async move { running.stats().await.map_err(|e| e.msg) },
        move |result| Message::from(super::Msg::StatsLoaded { session: session.clone(), result }),
    )
}

fn goal_cmd(app: &mut App, op: GoalOp) -> Task<Message> {
    let Some(session) = app.sessions().active() else { return notice(app, "Open a session first".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Goal mode needs the session running".to_owned()) };
    Task::perform(
        async move {
            running.goal(op).await.map(|goal| match goal {
                Some(g) => format!("Goal ({}): {}", g.status, g.objective),
                None => "No active goal".to_owned(),
            }).map_err(|e| format!("Goal failed: {}", e.msg))
        },
        |result| Message::from(super::Msg::Notify(result)),
    )
}

fn handoff(app: &mut App, instructions: &str) -> Task<Message> {
    let Some(session) = app.sessions().active() else { return notice(app, "Open a session to hand it off".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Handoff needs the session running".to_owned()) };
    if let Some(reason) = session.rewind_block() { return notice(app, reason.to_owned()) }
    if session.turn_busy() { return notice(app, "Wait for the turn to end before handing off".to_owned()) }
    let instructions = (!instructions.trim().is_empty()).then(|| instructions.trim().to_owned());
    app.notify("Handing off session…");
    Task::perform(
        async move { running.handoff(instructions).await.map(|()| "Handoff complete".to_owned()).map_err(|e| format!("Handoff failed: {}", e.msg)) },
        |result| Message::from(super::Msg::Notify(result)),
    )
}

fn compact(app: &mut App, instructions: &str) -> Task<Message> {
    let instructions = (!instructions.is_empty()).then(|| instructions.to_owned());
    let Some(session) = app.sessions().active() else { return notice(app, "Open a session to compact it".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Compaction needs the session running: send a message to resume it first".to_owned()) };
    if let Some(reason) = session.rewind_block() { return notice(app, reason.to_owned()) }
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
    let id = app.sessions().active.as_ref().map(ToString::to_string).unwrap_or_default();
    let small = Arc::clone(&app.services.summarizer);
    spawn(app, &id, Branch::Compact { running, source, writer, small, instructions })
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{DomWriter, MemorySink};
    use omgui_session::rewind::truncate_from;

    #[test]
    fn rewind_selects_the_user_message_and_its_suffix() {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink);
        let root = w.insert(NodeId(0), ElementKind::Session, vec![(attr::ID, omgui_core::Value::from("s1")), (attr::HARNESS, omgui_core::Value::from("omp")), (attr::NODE, omgui_core::Value::from("n1")), (attr::CREATED, omgui_core::Value::from(1i64)), (attr::SCHEMA, omgui_core::Value::from(omgui_core::SCHEMA_VERSION as i64))], "").unwrap();
        let t1 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let _m1 = w.insert(t1, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user"))], "first").unwrap();
        let t2 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let m2a = w.insert(t2, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user"))], "second").unwrap();
        let m2b = w.insert(t2, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user"))], "steer").unwrap();
        let c2 = w.insert(root, ElementKind::Compaction, [] as [(&str, &str); 0], "summary").unwrap();
        let t3 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let dom = sink.dom();
        assert_eq!(user_msg_pos(&dom, t1), Some((0, "first".to_owned())));
        assert_eq!(user_msg_pos(&dom, m2a), Some((1, "second".to_owned())));
        assert_eq!(user_msg_pos(&dom, m2b), Some((2, "steer".to_owned())));
        assert_eq!(truncate_from(&dom, m2a), vec![t2, c2, t3]);
        assert_eq!(truncate_from(&dom, m2b), vec![m2b, c2, t3]);
        assert_eq!(truncate_from(&dom, t1), vec![t1, t2, c2, t3]);
    }
}
