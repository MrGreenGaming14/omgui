use std::sync::Arc;

use iced::Task;
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts::harness::{Adapter, Feature, HarnessSession, SessionConfig};
use omgui_contracts::session::SessionSummary;
use omgui_core::{Dom, Draft, NodeId, PatchSink, attr};
use omgui_session::Compaction;
use omgui_session::library::Library;

use crate::app::{App, Message, fallible};
use crate::commands::Command;
use super::{Spawn, SpawnStart};

pub enum Branching { Tree, Compacts(SessionId) }

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.compact", "", "", compact).hidden().slash("compact", "Summarize the session and continue with the summary"),
    Command::new("sessions.fork", "Fork session", "Session", |app, _| fork_active(app)).session().slash("fork", "Fork the session into a new one"),
    Command::new("sessions.compact", "Compact session", "Session", compact).session(),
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
            if let Some(session) = app.sessions.get_mut(old.as_str()) { session.harness = None }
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

pub fn rewind(app: &mut App, session: &SessionId, node: NodeId) -> Task<Message> {
    let (id, library) = (session.as_str(), Arc::clone(&app.services.library));
    match library.load(id).and_then(|current| Ok(Branch::Rewind { target: library.before_turn(id, node)?, current: Arc::unwrap_or_clone(current) })) {
        Ok(branch) => spawn(app, id, branch),
        Err(error) => notice(app, format!("Can't rewind this session: {error}")),
    }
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
