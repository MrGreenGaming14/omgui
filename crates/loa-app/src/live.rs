//! The open sessions. Each session's DOM is its state: busy, waiting, status and summaries are read
//! from it. Operations return tasks whose results come back as [`Msg`]; every change a feed brings
//! is handed to the reacting features by name.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iced::futures::{Stream, stream};
use iced::{Subscription, Task};
use loa_bus::{Event, Listing, Policy, SessionId, SessionWriter};
use loa_contracts::harness::{Capabilities, HarnessSession, Prompt, SessionConfig};
use loa_contracts::session::SessionSummary;
use loa_contracts::tools::ToolSpec;
use loa_core::{DecisionStatus, Dom, ElementKind, NodeId, Op, Patch, PatchSink, SessionMode, TurnStatus, attr};
use loa_session::library::Library;
use loa_util::LockExt;
use loa_util::error::{Errc, Error};

use crate::app::{App, Message};
use crate::{decisions, panels, sandbox, sessions, settings, surfaces, tools};

/// How long a feed gathers events: one frame.
const FRAME: Duration = Duration::from_millis(16);
/// Undelivered patches a session feed may hold before it resubscribes.
const FEED_CAPACITY: usize = 4096;

/// The permission picker's choices: omp's approval modes, as id, label and detail.
pub const ACCESS: [(&str, &str, &str); 4] = [
    ("always-ask", "Ask first", "Reads run; edits and commands ask"),
    ("always-ask-cached", "Ask and remember", "Asks before file reads and writes, remembers answers"),
    ("write", "Auto-edit", "Reads and edits run; commands ask"),
    ("yolo", "Full access", "Everything runs without asking"),
];
pub const ACCESS_DEFAULT: &str = "always-ask";

/// What happened to a session, as every reacting feature sees it.
#[derive(Clone, Debug)]
pub enum Change {
    /// The session the chat shows; `None` when none is.
    Activated(Option<SessionId>),
    /// The DOM was replaced wholesale: started, opened, or resynced.
    Loaded(SessionId),
    Patch(SessionId, Arc<Patch>),
    TurnStarted { session: SessionId, turn: NodeId },
    TurnEnded { session: SessionId, turn: NodeId, status: TurnStatus },
    DecisionWaiting { session: SessionId, decision: NodeId },
    DecisionAnswered { session: SessionId, decision: NodeId },
    Compaction { session: SessionId, node: NodeId },
    Closed(SessionId),
}

/// What a session writer's feed delivers.
#[derive(Clone, Debug)]
pub enum Feed {
    Synced(Arc<Dom>),
    Events(Vec<Event>),
    Ended,
}

/// How a harness came to run a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How { New, Spawned, Resumed }

type Started = Result<Arc<dyn HarnessSession>, Error>;

#[derive(Clone)]
pub enum Msg {
    Feed(SessionId, Feed),
    Started { id: SessionId, how: How, prompt: Option<Prompt>, result: Started },
    Sent(Result<(), String>),
    Interrupted(Result<(), String>),
    ShutDown(Result<(), String>),
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("live::Msg") }
}

/// Starts a session the closure created in the library, with its full config.
pub type SpawnStart = Arc<dyn Fn(SessionConfig) -> Pin<Box<dyn Future<Output = Result<Arc<dyn HarnessSession>, String>> + Send>> + Send + Sync>;

/// A session a feature creates itself (fork, rewind, compaction); it becomes the active session.
#[derive(Clone)]
pub struct Spawn {
    pub id: SessionId,
    pub harness: String,
    pub start: SpawnStart,
    pub prompt: Option<Prompt>,
}

/// The harness and session a config is being built for.
pub struct Target<'a> {
    pub session: &'a SessionId,
    pub harness: &'a str,
    pub capabilities: Capabilities,
    pub resume: bool,
}

pub struct Session {
    pub writer: Arc<SessionWriter>,
    pub dom: Dom,
    pub harness: Option<Arc<dyn HarnessSession>>,
}

impl Session {
    /// The running harness's id, else the `harness` attribute of its `<session>`.
    pub fn harness_id(&self) -> Option<&str> { self.harness.as_ref().map(|h| h.harness()).or_else(|| self.dom.root()?.str_attr(attr::HARNESS)) }
    pub fn busy(&self) -> bool { busy(&self.dom) }
    pub fn summary(&self) -> Option<SessionSummary> { SessionSummary::from_dom(&self.dom, false) }
    pub fn cwd(&self) -> Option<PathBuf> { self.dom.root()?.str_attr(attr::CWD).map(PathBuf::from) }
    pub fn mode(&self) -> SessionMode { self.dom.root().and_then(|root| root.str_attr(attr::MODE)).and_then(SessionMode::parse).unwrap_or(SessionMode::Normal) }
}

pub struct Live {
    pub sessions: HashMap<SessionId, Session>,
    pub active: Option<SessionId>,
    /// The session whose harness is starting or resuming.
    pub starting: Option<SessionId>,
    /// The active project new sessions join.
    pub project: Option<String>,
    /// The folder new sessions run in.
    pub cwd: PathBuf,
    pub access: Option<String>,
    /// Harness new sessions start on.
    pub harness: Option<String>,
    /// The approval mode changed while a turn ran: the active session restarts once it ends.
    restart_for_access: bool,
}

impl Live {
    pub fn new(cwd: PathBuf, project: Option<String>, access: Option<String>, harness: Option<String>) -> Self {
        Self { sessions: HashMap::new(), active: None, starting: None, project, cwd, access, harness, restart_for_access: false }
    }
    pub fn active(&self) -> Option<&Session> { self.sessions.get(self.active.as_ref()?) }
    pub fn get(&self, id: &str) -> Option<&Session> { self.sessions.get(id) }
    pub fn is_active(&self, id: &str) -> bool { self.active.as_ref().is_some_and(|active| active.as_str() == id) }
    /// Whether session `id` runs a turn on a live or starting harness.
    pub fn running(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|s| s.busy() && (s.harness.is_some() || self.starting.as_ref().is_some_and(|st| st.as_str() == id)))
    }
}

/// The `<turn>` children of the session root, oldest first.
pub fn turns(dom: &Dom) -> impl Iterator<Item = &loa_core::Node> { dom.root().into_iter().flat_map(|root| dom.children_of_kind(root.id, ElementKind::Turn)) }

/// Whether a turn runs or waits.
pub fn busy(dom: &Dom) -> bool {
    turns(dom).any(|turn| matches!(turn.str_attr(attr::STATUS).and_then(TurnStatus::parse), Some(TurnStatus::Running | TurnStatus::Waiting)))
}

/// The top bar status: the latest turn's state unless it finished normally.
pub fn turn_status(dom: &Dom) -> Option<&'static str> {
    match turns(dom).last()?.str_attr(attr::STATUS).and_then(TurnStatus::parse)? {
        TurnStatus::Running => Some("Running"),
        TurnStatus::Waiting => Some("Waiting"),
        TurnStatus::Cancelled => Some("Interrupted"),
        TurnStatus::Error => Some("Error"),
        TurnStatus::Done => None,
    }
}

/// The change `patch` (applied to `dom`) stands for, besides itself.
fn derive(session: &SessionId, dom: &Dom, patch: &Patch) -> Option<Change> {
    let session = session.clone();
    let node = dom.get(patch.node)?;
    let status = || node.str_attr(attr::STATUS);
    match (&patch.op, node.kind) {
        (Op::Insert { .. }, ElementKind::Turn) => Some(Change::TurnStarted { session, turn: node.id }),
        (Op::Insert { .. }, ElementKind::Compaction) => Some(Change::Compaction { session, node: node.id }),
        (Op::Set { name, .. }, ElementKind::Decision) if name != attr::STATUS => None,
        (Op::Insert { .. } | Op::Set { .. }, ElementKind::Decision) => match status().and_then(DecisionStatus::parse)? {
            DecisionStatus::Waiting => Some(Change::DecisionWaiting { session, decision: node.id }),
            DecisionStatus::Answered => Some(Change::DecisionAnswered { session, decision: node.id }),
            DecisionStatus::Expired | DecisionStatus::Cancelled => None,
        },
        (Op::Set { name, .. }, ElementKind::Turn) if name == attr::STATUS => match status().and_then(TurnStatus::parse)? {
            status @ (TurnStatus::Done | TurnStatus::Error | TurnStatus::Cancelled) => Some(Change::TurnEnded { session, turn: node.id, status }),
            TurnStatus::Running | TurnStatus::Waiting => None,
        },
        _ => None,
    }
}

/// Applies one feed event to `dom`; the patch applied, if any.
fn apply(dom: &mut Dom, event: Event) -> loa_util::error::Result<Option<Arc<Patch>>> {
    let seq = dom.seq();
    match event {
        Event::Patch(patch) if patch.seq <= seq => Ok(None),
        Event::Patch(patch) => dom.apply(&patch).map(|()| Some(patch)),
        Event::Appends(appends) if appends.last_seq <= seq => Ok(None),
        Event::Appends(appends) => {
            let patch = Patch { seq: appends.first_seq, node: appends.node, ts: appends.ts, op: Op::Append { text: appends.text } };
            dom.apply(&patch)?;
            for seq in appends.first_seq + 1..=appends.last_seq {
                dom.apply(&Patch { seq, node: patch.node, ts: patch.ts, op: Op::Append { text: String::new() } })?;
            }
            Ok(Some(Arc::new(patch)))
        }
        Event::Lagged { .. } => Ok(None),
    }
}

/// Hands `change` to every reacting feature, in order.
pub fn react(app: &mut App, change: &Change) -> Task<Message> {
    if matches!(change, Change::Activated(Some(_))) {
        app.shell.screen = None;
    }
    Task::batch([
        sessions::changed(app, change),
        decisions::changed(app, change),
        settings::projects::changed(app, change),
        tools::changed(app, change),
        surfaces::changed(app, change),
        settings::models::changed(app, change),
        settings::peers::changed(app, change),
        settings::updates::changed(app, change),
        sandbox::changed(app, change),
        settings::harness::changed(app, change),
        settings::workflows::changed(app, change),
    ])
}

/// The full config of a session on `target`: the base from the live state (and `dom` when resumed), then every feature's part.
pub fn config(app: &App, target: &Target<'_>, dom: Option<&Dom>) -> SessionConfig {
    let live = &app.live;
    let attr = |name| dom.and_then(Dom::root).and_then(|root| root.str_attr(name));
    let mut c = SessionConfig {
        session_id: target.session.to_string(),
        node: app.services.node.key.clone(),
        cwd: attr(attr::CWD).map_or_else(|| live.cwd.clone(), PathBuf::from),
        project: attr(attr::PROJECT).map(str::to_owned).or_else(|| live.project.clone()),
        mode: Some(attr(attr::MODE).and_then(SessionMode::parse).unwrap_or(SessionMode::Normal)),
        executable: app.services.harnesses.get(target.harness).and_then(|h| h.executable.clone()),
        approval_mode: live.access.clone(),
        ..SessionConfig::default()
    };
    sessions::contribute(app, &mut c, target);
    tools::contribute(app, &mut c, target);
    surfaces::contribute(app, &mut c, target);
    settings::models::contribute(app, &mut c, target);
    settings::projects::contribute(app, &mut c, target);
    settings::updates::contribute(app, &mut c, target);
    settings::workflows::contribute(app, &mut c, target);
    let host: [Vec<ToolSpec>; 4] = [tools::host_tools(app, target), surfaces::host_tools(app, target), settings::projects::host_tools(app, target), sandbox::host_tools(app, target)];
    c.host_tools.extend(host.into_iter().flatten());
    c
}

/// The [`config`] of `session` on `harness`; features fill it from `config.toml`, so a file that doesn't read is reported.
fn session_config(app: &mut App, session: &SessionId, harness: &str, resume: bool, dom: Option<&Dom>) -> SessionConfig {
    app.read_config("settings, starting the session on the defaults");
    let capabilities = app.services.harnesses.adapter(harness).map(|a| a.capabilities()).unwrap_or_default();
    config(app, &Target { session, harness, capabilities, resume }, dom)
}

/// A unique session id: creation time, process and a counter.
pub fn new_session_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!("loa-{}-{}-{}", loa_core::now_ms(), std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// Says why a start can't happen and gives its prompt back to the composer.
fn refuse(app: &mut App, notice: String, prompt: Option<Prompt>) -> Task<Message> {
    app.notify(notice);
    match prompt {
        Some(prompt) => sessions::composer::give_back(app, &prompt.text),
        None => Task::none(),
    }
}

/// Starts a session on the selected harness; `prompt` is sent once it runs.
pub fn start(app: &mut App, prompt: Option<Prompt>) -> Task<Message> {
    if app.live.starting.is_some() {
        return refuse(app, "A session is already starting".to_owned(), prompt);
    }
    let Some(harness) = app.live.harness.clone() else { return refuse(app, "No harness is available on this machine".to_owned(), prompt) };
    let Some(adapter) = app.services.harnesses.runnable(&harness) else {
        let label = app.services.harnesses.label(&harness).to_owned();
        return refuse(app, format!("{label} is unavailable"), prompt);
    };
    let id = new_session_id();
    let live = match app.services.library.create(&id) {
        Ok(live) => live,
        Err(error) => return refuse(app, format!("Can't create session {id}: {error}"), prompt),
    };
    let (id, writer) = (SessionId::from(id), live.writer);
    app.live.sessions.insert(id.clone(), Session { writer: Arc::clone(&writer), dom: Dom::new(), harness: None });
    app.live.starting = Some(id.clone());
    app.shell.notice = None;
    let config = session_config(app, &id, &harness, false, None);
    Task::perform(
        async move {
            let sink: Arc<dyn PatchSink> = writer;
            adapter.start(config, sink).await.map(Arc::from)
        },
        move |result| Message::Live(Msg::Started { id: id.clone(), how: How::New, prompt: prompt.clone(), result }),
    )
}

/// Starts a session a feature created in the library.
pub fn spawn(app: &mut App, spawn: Spawn) -> Task<Message> {
    if app.live.starting.is_some() {
        app.notify("A session is already starting");
        return Task::none();
    }
    let Spawn { id, harness, start, prompt } = spawn;
    app.live.starting = Some(id.clone());
    let config = session_config(app, &id, &harness, false, None);
    Task::perform(async move { start(config).await.map_err(|e| Error::new(Errc::Io, e)) }, move |result| {
        Message::Live(Msg::Started { id: id.clone(), how: How::Spawned, prompt: prompt.clone(), result })
    })
}

/// Shows session `id`, loading it from its journal when needed.
pub fn open(app: &mut App, id: SessionId) -> Task<Message> {
    if app.live.is_active(id.as_str()) {
        return Task::none();
    }
    if let Err(error) = load(app, &id) {
        app.notify(error);
        return Task::none();
    }
    activate(app, Some(id))
}

fn load(app: &mut App, id: &SessionId) -> Result<(), String> {
    if app.live.sessions.contains_key(id.as_str()) {
        return Ok(());
    }
    let live = app.services.library.open(id.as_str()).map_err(|error| format!("Can't open session {id}: {error}"))?;
    let dom = live.writer.with_dom(Dom::clone);
    app.live.sessions.insert(id.clone(), Session { writer: live.writer, dom, harness: None });
    Ok(())
}

fn activate(app: &mut App, id: Option<SessionId>) -> Task<Message> {
    app.live.active = id.clone();
    react(app, &Change::Activated(id))
}

/// Sends `prompt` to session `id`, resuming it first when no harness runs it; every feature may rewrite it first.
pub fn send(app: &mut App, id: SessionId, mut prompt: Prompt) -> Task<Message> {
    let Some(session) = app.live.get(id.as_str()) else { return start(app, Some(prompt)) };
    let Some(harness) = session.harness.clone() else { return resume(app, id, prompt) };
    sessions::before_send(app, &id, &mut prompt);
    settings::updates::before_send(app, &id, &mut prompt);
    Task::perform(async move { harness.send(prompt).await.map_err(|e| e.msg) }, |r| Message::Live(Msg::Sent(r)))
}

fn resume(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> {
    if app.live.starting.is_some() {
        return refuse(app, "A session is already starting".to_owned(), Some(prompt));
    }
    let Some(session) = app.live.get(id.as_str()) else { return Task::none() };
    let harness = session.harness_id().map(str::to_owned);
    let (Some(harness), Some(adapter)) = (harness.clone(), harness.as_deref().and_then(|h| app.services.harnesses.runnable(h))) else {
        app.notify("This session's harness isn't available here; continuing in a new session");
        return start(app, Some(prompt));
    };
    let (dom, sink) = (session.dom.clone(), Arc::clone(&session.writer) as Arc<dyn PatchSink>);
    app.live.harness = Some(harness.clone());
    app.live.starting = Some(id.clone());
    let config = session_config(app, &id, &harness, true, Some(&dom));
    let prompt = Some(prompt);
    Task::perform(async move { adapter.resume(config, &dom, sink).await.map(Arc::from) }, move |result| {
        Message::Live(Msg::Started { id: id.clone(), how: How::Resumed, prompt: prompt.clone(), result })
    })
}

/// Stops the active session's running turn, even before its turn-start patch arrived.
pub fn interrupt(app: &mut App) -> Task<Message> {
    let Some(harness) = app.live.active().and_then(|s| s.harness.clone()) else { return Task::none() };
    Task::perform(async move { harness.interrupt().await.map_err(|e| e.msg) }, |r| Message::Live(Msg::Interrupted(r)))
}

/// Closes session `id`, deleting its journal when `delete`; its harness stops.
pub fn close(app: &mut App, id: &str, delete: bool) -> Task<Message> {
    let id = SessionId::from(id);
    let session = app.live.sessions.remove(id.as_str());
    if app.live.starting.as_ref() == Some(&id) {
        app.live.starting = None;
    }
    let closed = if delete { app.services.library.delete(id.as_str()) } else { app.services.library.close(id.as_str()).map(drop) };
    if let Err(error) = closed {
        app.notify(format!("Can't close session {id}: {error}"));
    }
    if delete {
        crate::shell::sidebar::remove(app, id.as_str());
    }
    let Some(session) = session else { return Task::none() };
    let mut tasks = Vec::new();
    if app.live.is_active(id.as_str()) {
        tasks.push(activate(app, None));
    }
    tasks.push(react(app, &Change::Closed(id)));
    tasks.extend(session.harness.map(release));
    Task::batch(tasks)
}

/// Closes `id` because `successor` takes its place (`None`: the next session that starts); its unsent composer text moves on.
pub fn replace(app: &mut App, id: &str, successor: Option<SessionId>, delete: bool) -> Task<Message> {
    if app.live.get(id).is_some() {
        app.sessions.composer.successors.insert(SessionId::from(id), successor);
    }
    close(app, id, delete)
}

fn release(harness: Arc<dyn HarnessSession>) -> Task<Message> {
    Task::perform(async move { harness.shutdown().await.map_err(|e| e.msg) }, |r| Message::Live(Msg::ShutDown(r)))
}

/// A permission level was picked: saved, new sessions start on it, the open one restarts on it.
pub fn set_access(app: &mut App, id: String) -> Task<Message> {
    if id == app.live.access.as_deref().unwrap_or(ACCESS_DEFAULT) {
        return Task::none();
    }
    settings::harness::save_access(app, &id);
    let label = ACCESS.iter().find(|(each, _, _)| *each == id).map_or("", |(_, label, _)| *label);
    app.live.access = Some(id);
    let running = app.live.active().filter(|s| s.harness.is_some()).map(Session::busy);
    if running == Some(true) {
        app.live.restart_for_access = true;
        app.notify(format!("{label}: applies once this turn ends"));
        return Task::none();
    }
    app.notify(format!("{label}: applies from your next message"));
    if running.is_some() { restart(app) } else { Task::none() }
}

/// The access levels the active (or next) session's harness offers, and the current one.
pub fn access_options(app: &App) -> (Vec<&'static (&'static str, &'static str, &'static str)>, &str) {
    let harness = app.live.active().and_then(Session::harness_id).or(app.live.harness.as_deref());
    let modes = harness.map_or(&[][..], |h| app.services.harnesses.traits(h).approval_modes);
    (ACCESS.iter().filter(|(id, _, _)| modes.contains(id)).collect(), app.live.access.as_deref().unwrap_or(ACCESS_DEFAULT))
}

/// Stops the active session's harness; the next send resumes it on a new one.
fn restart(app: &mut App) -> Task<Message> {
    app.live.restart_for_access = false;
    let harness = app.live.active.clone().and_then(|id| app.live.sessions.get_mut(&id)?.harness.take());
    match harness {
        Some(h) => Task::perform(async move { h.shutdown().await.map_err(|e| e.msg) }, |r| Message::Live(Msg::Sent(r))),
        None => Task::none(),
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Feed(id, feed) => feed_batch(app, id, feed),
        Msg::Started { id, how, prompt, result } => started(app, id, how, prompt, result),
        // A failed send or interrupt ends the busy turn, so the queue releases.
        Msg::Sent(Err(error)) | Msg::Interrupted(Err(error)) => {
            app.notify(error);
            sessions::turn_ended(app)
        }
        Msg::ShutDown(Err(error)) => {
            app.notify(error);
            Task::none()
        }
        Msg::Sent(Ok(())) | Msg::Interrupted(Ok(())) | Msg::ShutDown(Ok(())) => Task::none(),
    }
}

/// Applies one frame of a session's feed, reacting to each change as it lands.
fn feed_batch(app: &mut App, id: SessionId, feed: Feed) -> Task<Message> {
    // A prompt that went out counts as a running turn, even before its turn shows.
    let mut was_busy = app.live.get(id.as_str()).is_some_and(Session::busy) || (app.live.is_active(id.as_str()) && app.sessions.composer.sending);
    let mut tasks = Vec::new();
    match feed {
        Feed::Synced(dom) => {
            let Some(session) = app.live.sessions.get_mut(id.as_str()).filter(|s| s.dom.seq() != dom.seq()) else { return Task::none() };
            session.dom = Arc::unwrap_or_clone(dom);
            tasks.push(react(app, &Change::Loaded(id.clone())));
        }
        Feed::Events(events) => {
            for event in events {
                let Some(session) = app.live.sessions.get_mut(id.as_str()) else { break };
                let patch = match apply(&mut session.dom, event) {
                    Ok(Some(patch)) => patch,
                    Ok(None) => continue,
                    Err(_) => {
                        session.dom = session.writer.with_dom(Dom::clone);
                        tasks.push(react(app, &Change::Loaded(id.clone())));
                        continue;
                    }
                };
                let derived = derive(&id, &session.dom, &patch);
                // A whole turn may arrive in one frame.
                was_busy |= matches!(derived, Some(Change::TurnEnded { .. }));
                tasks.push(react(app, &Change::Patch(id.clone(), patch)));
                tasks.extend(derived.map(|change| react(app, &change)));
            }
        }
        Feed::Ended => return Task::none(),
    }
    let now_busy = app.live.get(id.as_str()).is_some_and(Session::busy);
    if was_busy && !now_busy && app.live.is_active(id.as_str()) {
        if app.live.restart_for_access {
            tasks.push(restart(app));
        }
        tasks.push(panels::diff::refresh(app));
        tasks.push(sessions::turn_ended(app));
    }
    Task::batch(tasks)
}

fn started(app: &mut App, id: SessionId, how: How, prompt: Option<Prompt>, result: Started) -> Task<Message> {
    if app.live.starting.as_ref() != Some(&id) {
        // Closed meanwhile: stop what started for it.
        return result.map_or_else(|_| Task::none(), release);
    }
    app.live.starting = None;
    let harness = match result {
        Ok(harness) => harness,
        Err(error) => return start_failed(app, id, how, prompt, error),
    };
    if how == How::Spawned
        && let Err(error) = load(app, &id)
    {
        app.notify(error);
        return release(harness);
    }
    let Some(session) = app.live.sessions.get_mut(id.as_str()) else { return release(harness) };
    session.harness = Some(harness);
    session.dom = session.writer.with_dom(Dom::clone);
    let mut tasks = vec![if app.live.is_active(id.as_str()) { react(app, &Change::Loaded(id.clone())) } else { activate(app, Some(id.clone())) }];
    if how != How::Resumed {
        sessions::composer::started(app, &id);
        tasks.extend([panels::files::refresh(app), panels::diff::refresh(app)]);
    }
    tasks.extend(prompt.map(|prompt| send(app, id, prompt)));
    Task::batch(tasks)
}

fn start_failed(app: &mut App, id: SessionId, how: How, prompt: Option<Prompt>, error: Error) -> Task<Message> {
    match how {
        How::New => {
            app.live.sessions.remove(id.as_str());
            let closed = app.services.library.delete(id.as_str()).err().map(|closed| format!("; Can't close session {id}: {closed}"));
            app.notify(format!("{}{}", error.msg, closed.unwrap_or_default()));
            // The harness picker follows the active session again.
            if let Some(harness) = app.live.active().and_then(Session::harness_id).map(str::to_owned) {
                app.live.harness = Some(harness);
            }
            sessions::composer::start_failed(app);
            Task::none()
        }
        How::Spawned => {
            let _ = app.services.library.delete(id.as_str());
            app.notify(error.msg);
            Task::none()
        }
        How::Resumed => {
            let Some(prompt) = prompt else { return Task::none() };
            let continued = match error.code {
                Errc::Unsupported | Errc::Parse => format!("Can't resume this session ({error}); continuing in a new session"),
                Errc::NotFound => "This session's harness history is gone; continuing in a new session".to_owned(),
                _ if error.msg.contains("not found") => "This session's harness history is gone; continuing in a new session".to_owned(),
                _ => {
                    app.notify(error.msg);
                    return sessions::turn_ended(app);
                }
            };
            app.notify(continued);
            let folder = app.live.get(id.as_str()).and_then(Session::cwd).filter(|folder| folder.is_dir() && *folder != app.live.cwd);
            let moved = folder.map_or_else(Task::none, |folder| crate::shell::workspace::set_folder(app, folder));
            Task::batch([moved, start(app, Some(prompt))])
        }
    }
}

/// Lists the library's sessions for Recents, newest first: summaries, read problems, and empty session ids.
pub fn recents(library: &Library) -> (Vec<SessionSummary>, Vec<String>, Vec<String>) {
    let (mut summaries, mut problems, mut empty) = (Vec::new(), Vec::new(), Vec::new());
    let keeps_history = |dom: &Dom| turns(dom).next().is_some() || dom.root().is_some_and(|root| root.attr(attr::PARENT_SESSION).is_some());
    let listings = match library.store().list() {
        Ok(listings) => listings,
        Err(error) => return (summaries, vec![format!("Can't list sessions: {error}")], empty),
    };
    for listing in listings {
        let info = match listing {
            Listing::Session(info) => info,
            Listing::Unreadable { id, error } => {
                problems.push(format!("Session {id} can't be read: {error}"));
                continue;
            }
        };
        match library.load(&info.id) {
            Ok(dom) => match SessionSummary::from_dom(&dom, false).filter(|_| keeps_history(&dom)) {
                Some(summary) => summaries.push(summary),
                None => empty.push(info.id),
            },
            Err(error) => problems.push(format!("Session {} can't be read: {error}", info.id)),
        }
    }
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary.updated));
    (summaries, problems, empty)
}

/// A feed read item by item until it ends.
pub trait Source: Send + 'static {
    type Item: Send + 'static;
    fn next(&mut self) -> impl Future<Output = Option<Self::Item>> + Send;
}

impl<T: Clone + Send + 'static> Source for tokio::sync::broadcast::Receiver<T> {
    /// `Err(skipped)` after the receiver fell behind.
    type Item = Result<T, u64>;
    async fn next(&mut self) -> Option<Result<T, u64>> {
        match self.recv().await {
            Ok(item) => Some(Ok(item)),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => Some(Err(skipped)),
            Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
        }
    }
}

impl<T: Send + Sync + 'static> Source for tokio::sync::watch::Receiver<T> {
    type Item = ();
    async fn next(&mut self) -> Option<()> { self.changed().await.ok() }
}

impl<T: Send + 'static> Source for tokio::sync::mpsc::UnboundedReceiver<T> {
    type Item = T;
    async fn next(&mut self) -> Option<T> { self.recv().await }
}

/// The writer's DOM, then each frame's events as one batch; resubscribes after falling behind.
struct WriterFeed {
    writer: Arc<SessionWriter>,
    subscription: Option<loa_bus::Subscription>,
    ended: bool,
}

impl Source for WriterFeed {
    type Item = Feed;

    async fn next(&mut self) -> Option<Feed> {
        loop {
            if self.ended {
                return None;
            }
            let Some(subscription) = &mut self.subscription else {
                let (dom, subscription) = self.writer.subscribe(Policy::coalescing(FEED_CAPACITY));
                self.subscription = Some(subscription);
                return Some(Feed::Synced(Arc::new(dom)));
            };
            let first = match subscription.recv().await {
                None => {
                    self.ended = true;
                    return Some(Feed::Ended);
                }
                Some(Event::Lagged { .. }) => {
                    self.subscription = None;
                    continue;
                }
                Some(event) => event,
            };
            let mut batch = vec![first];
            tokio::time::sleep(FRAME).await;
            loop {
                match subscription.try_recv() {
                    Some(Event::Lagged { .. }) => {
                        self.subscription = None;
                        break;
                    }
                    Some(event) => batch.push(event),
                    None => break,
                }
            }
            return Some(Feed::Events(batch));
        }
    }
}

/// A subscription key naming a shared value by its address.
pub struct PtrKey<'a, T: ?Sized>(pub &'a Arc<T>);

impl<T: ?Sized> Hash for PtrKey<'_, T> {
    fn hash<H: Hasher>(&self, state: &mut H) { std::ptr::hash(Arc::as_ptr(self.0).cast::<()>(), state) }
}

/// The items of the feed `open` returns, mapped to messages (`None` skips one).
pub fn watch<S: Source, M: Send + 'static>(key: impl Hash, open: impl FnOnce() -> S + Send + 'static, map: fn(S::Item) -> Option<M>) -> Subscription<M> {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    (map as usize).hash(&mut hasher);
    Subscription::run_with(Watch { key: hasher.finish(), open: Mutex::new(Some(Box::new(open))), map }, items::<S, M>)
}

struct Watch<S: Source, M> {
    key: u64,
    open: Mutex<Option<Box<dyn FnOnce() -> S + Send>>>,
    map: fn(S::Item) -> Option<M>,
}

impl<S: Source, M> Hash for Watch<S, M> {
    fn hash<H: Hasher>(&self, state: &mut H) { self.key.hash(state) }
}

fn items<S: Source, M: Send + 'static>(watch: &Watch<S, M>) -> impl Stream<Item = M> + use<S, M> {
    let source = watch.open.locked().take().map(|open| open());
    let map = watch.map;
    stream::unfold(source, move |source| async move {
        let mut source = source?;
        loop {
            if let Some(message) = map(source.next().await?) {
                return Some((message, Some(source)));
            }
        }
    })
}

/// One feed per open session.
pub fn subscription(app: &App) -> Subscription<Message> {
    Subscription::batch(app.live.sessions.iter().map(|(id, session)| {
        let writer = Arc::clone(&session.writer);
        let open = move || WriterFeed { writer, subscription: None, ended: false };
        watch(PtrKey(&session.writer), open, |feed| (!matches!(feed, Feed::Ended)).then_some(feed)).with(id.clone()).map(|(id, feed)| Message::Live(Msg::Feed(id, feed)))
    }))
}
