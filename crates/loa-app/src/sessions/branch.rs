//! Branching a session into a new one: fork, rewind and compaction share one spawn.

use std::collections::HashMap;
use std::sync::Arc;

use iced::Task;
use loa_bus::{SessionId, SessionWriter};
use loa_contracts::harness::{Adapter, Feature, HarnessSession, SessionConfig};
use loa_contracts::session::SessionSummary;
use loa_core::{Dom, Draft, NodeId, PatchSink, attr};
use loa_session::Compaction;
use loa_session::library::Library;

use crate::app::{App, Message};
use crate::commands::Command;
use crate::live::{self, Change, Spawn, SpawnStart};

/// Model or omp role of the compaction summary.
const SMALL_MODEL: &str = "@smol";

#[derive(Clone, Debug)]
pub enum Msg {
    Done(Result<(), String>),
}

#[derive(Default)]
pub struct State {
    /// Compacted successor id -> the session it replaces.
    compacted: HashMap<String, String>,
    /// The fork or rewind being started, to show the Session tree tab once it is active.
    branching: Option<String>,
}

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.compact", "", "", compact).hidden().slash("compact", "Summarize the session and continue with the summary"),
    Command::new("sessions.fork", "Fork session", "Session", |app, _| fork_active(app)).session().slash("fork", "Fork the session into a new one"),
    Command::new("sessions.compact", "Compact session", "Session", compact).session(),
];

/// How a new session branches off its source.
enum Branch {
    Fork(Dom),
    Rewind { current: Dom, target: Dom },
    Compact { running: Arc<dyn HarnessSession>, source: Dom, writer: Arc<SessionWriter>, small: loa_projects::Summarizers, instructions: Option<String> },
}

fn title_of(dom: &Dom) -> String { SessionSummary::from_dom(dom, false).map_or_else(|| "session".to_owned(), |s| s.title) }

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
        let text = |error: loa_util::error::Error| error.msg;
        match self {
            Branch::Fork(target) => loa_session::fork(adapter, library, target, config).await.map_err(text),
            Branch::Rewind { current, target } => loa_session::rewind(adapter, library, current, target, config).await.map_err(text),
            Branch::Compact { running, source, writer, small, instructions } => {
                let request = Compaction { running: running.as_ref(), source, source_sink: writer.as_ref() as &dyn PatchSink, next: config, smol_model: SMALL_MODEL, instructions: instructions.as_deref() };
                let compacted = loa_session::compact(adapter, library, &small(Some(SMALL_MODEL)).0, request).await.map_err(text)?;
                compacted.ok_or_else(|| "the harness compacted the session itself".to_owned())
            }
        }
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let Msg::Done(result) = msg;
    if let Err(error) = result {
        app.notify(error);
    }
    Task::none()
}

/// A compacted successor replaces its source once active; a fork or rewind shows the Session tree tab.
pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let Change::Activated(Some(id)) = change else { return Task::none() };
    let mut tasks = Vec::new();
    if let Some(old) = app.sessions.branch.compacted.remove(id.as_str()) {
        // The compacted session's harness already stopped: closing must not stop it again.
        if let Some(session) = app.live.sessions.get_mut(old.as_str()) {
            session.harness = None;
        }
        tasks.push(live::replace(app, &old, Some(id.clone()), false));
    }
    if app.sessions.branch.branching.as_deref() == Some(id.as_str()) {
        app.sessions.branch.branching = None;
        tasks.push(crate::shell::reveal_tab(app, "session"));
    }
    Task::batch(tasks)
}

/// Starts the session `branch` makes of session `source`; it becomes the active one.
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
    let id = live::new_session_id();
    if let Branch::Compact { .. } = branch {
        app.sessions.branch.compacted.insert(id.clone(), source.to_owned());
        app.notify("Summarizing the session with the small model…");
    } else {
        if app.live.get(source).is_some_and(live::Session::busy) {
            app.notify("The earlier branch keeps running; stop it from its own session if it should end");
        }
        app.sessions.branch.branching = Some(id.clone());
    }
    let (title, library, branch, new_id) = (branch.title(), Arc::clone(&app.services.library), Arc::new(branch), id.clone());
    let start: SpawnStart = Arc::new(move |config: SessionConfig| {
        let (adapter, library, branch, title, id) = (Arc::clone(&adapter), Arc::clone(&library), Arc::clone(&branch), title.clone(), new_id.clone());
        Box::pin(async move {
            let running = branch.run(adapter.as_ref(), &library, SessionConfig { named: true, ..config }).await?;
            name(&library, &id, &title)?;
            Ok(Arc::from(running))
        })
    });
    live::spawn(app, Spawn { id: SessionId::from(id), harness, start, prompt: None })
}

/// Titles the new session `id`.
fn name(library: &Library, id: &str, title: &str) -> Result<(), String> {
    let live = library.live(id).ok_or_else(|| format!("session {id} isn't open"))?;
    let root = live.writer.with_dom(|dom| dom.root().map(|root| root.id)).ok_or_else(|| format!("session {id} has no root"))?;
    live.writer.commit(Draft::set(root, attr::TITLE, title)).map(drop).map_err(|error| error.to_string())
}

fn fork_active(app: &mut App) -> Task<Message> {
    let Some(id) = app.live.active.as_ref().map(ToString::to_string) else {
        app.notify("Open a session to fork it");
        return Task::none();
    };
    match app.services.library.load(&id) {
        Ok(target) => spawn(app, &id, Branch::Fork(target)),
        Err(error) => notice(app, format!("Can't fork this session: {error}")),
    }
}

fn notice(app: &mut App, text: String) -> Task<Message> {
    app.notify(text);
    Task::none()
}

/// Forks session `id` through turn `turn`.
pub fn fork_at(app: &mut App, id: &str, turn: NodeId) -> Task<Message> {
    match app.services.library.through_turn(id, turn) {
        Ok(target) => spawn(app, id, Branch::Fork(target)),
        Err(error) => notice(app, format!("Can't fork this session: {error}")),
    }
}

/// Rewinds session `session` to before the turn holding `node`.
pub fn rewind(app: &mut App, session: &SessionId, node: NodeId) -> Task<Message> {
    let (id, library) = (session.as_str(), Arc::clone(&app.services.library));
    match library.load(id).and_then(|current| Ok(Branch::Rewind { target: library.before_turn(id, node)?, current })) {
        Ok(branch) => spawn(app, id, branch),
        Err(error) => notice(app, format!("Can't rewind this session: {error}")),
    }
}

/// Compacts the active session: natively when its harness can, else into a summarized new session.
fn compact(app: &mut App, instructions: &str) -> Task<Message> {
    let instructions = (!instructions.is_empty()).then(|| instructions.to_owned());
    let Some(session) = app.live.active() else { return notice(app, "Open a session to compact it".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Compaction needs the session running: send a message to resume it first".to_owned()) };
    if session.busy() {
        return notice(app, "Wait for the turn to end before compacting".to_owned());
    }
    if app.services.harnesses.adapter(running.harness()).is_some_and(|a| a.capabilities().has(Feature::Compaction)) {
        app.notify("Compacting…");
        return Task::perform(async move { running.compact(instructions).await.map_err(|e| e.msg) }, |r| Message::Sessions(super::Msg::Branch(Msg::Done(r))));
    }
    // Tests never make model calls; omp runs the small model.
    if cfg!(test) || loa_util::exec::which("omp").is_none() {
        return notice(app, "Compaction needs a small model call through omp, and omp isn't installed".to_owned());
    }
    let (source, writer) = (session.writer.with_dom(Dom::clone), Arc::clone(&session.writer));
    let id = app.live.active.as_ref().map(ToString::to_string).unwrap_or_default();
    let small = Arc::clone(&app.services.summarizer);
    spawn(app, &id, Branch::Compact { running, source, writer, small, instructions })
}
