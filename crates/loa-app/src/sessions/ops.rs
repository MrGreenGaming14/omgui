//! Session lifecycle: start, resume, open, send, interrupt, close, delete, spawn, restart, and the feed applied.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use iced::Task;
use loa_bus::{Listing, SessionId};
use loa_contracts::harness::{HarnessSession, Prompt, SessionConfig};
use loa_contracts::session::SessionSummary;
use loa_core::{Dom, NodeId, PatchSink};
use loa_session::library::Library;
use loa_util::error::{Errc, Error};

use super::{Change, Feed, How, Msg, Session, Source, Started, Stored, Target, Turns, apply, derive, hooks, react, turns};
use crate::app::{App, Message};
use crate::{chat, panels, shell};

/// Starts a session the closure created in the library, with its full config.
pub type SpawnStart = Arc<dyn Fn(SessionConfig) -> Pin<Box<dyn Future<Output = Result<Arc<dyn HarnessSession>, String>> + Send>> + Send + Sync>;

/// A session a feature creates itself (fork, rewind, compaction); it becomes the active session.
#[derive(Clone)]
pub struct Spawn { pub id: SessionId, pub harness: String, pub start: SpawnStart, pub prompt: Option<Prompt> }

fn own(msg: Msg) -> Message { Message::Sessions(msg) }

/// A unique session id: creation time, process and a counter.
pub fn new_session_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!("loa-{}-{}-{}", loa_core::now_ms(), std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// The [`super::config`] of `session` on `harness`, with the turn hooks of a harness that lacks them; features fill it from
/// `config.toml`, so a file that doesn't read is reported.
fn session_config(app: &mut App, session: &SessionId, harness: &str, resume: bool, dom: Option<&Dom>) -> SessionConfig {
    app.read_config("settings, starting the session on the defaults");
    let capabilities = app.services.harnesses.adapter(harness).map(|a| a.capabilities()).unwrap_or_default();
    let advisor = capabilities.has(loa_contracts::harness::Feature::AdvisorRules);
    let mut config = super::config(app, &Target { session, harness, capabilities, resume }, dom);
    app.sessions.starting_hooks = hooks::start(app, &mut config, advisor);
    config
}

/// Says why a start can't happen and gives its prompt back to the composer.
fn refuse(app: &mut App, notice: String, prompt: Option<Prompt>) -> Task<Message> {
    app.notify(notice);
    prompt.map_or_else(Task::none, |prompt| chat::composer::give_back(app, &prompt.text))
}

/// Starts a session on the harness new sessions use; `prompt` is sent once it runs.
pub fn start(app: &mut App, prompt: Option<Prompt>) -> Task<Message> {
    if app.sessions.starting.is_some() { return refuse(app, "A session is already starting".to_owned(), prompt) }
    let Some(harness) = app.harness.default.clone() else { return refuse(app, "No harness is available on this machine".to_owned(), prompt) };
    let Some(adapter) = app.services.harnesses.runnable(&harness) else {
        let label = app.services.harnesses.label(&harness).to_owned();
        return refuse(app, format!("{label} is unavailable"), prompt);
    };
    let id = new_session_id();
    let writer = match app.services.library.create(&id) {
        Ok(live) => live.writer,
        Err(error) => return refuse(app, format!("Can't create session {id}: {error}"), prompt),
    };
    let id = SessionId::from(id);
    let mut session = Session::new(Source::Local, Some(Arc::clone(&writer)), Dom::new());
    session.sent = prompt.is_some();
    app.sessions.open.insert(id.clone(), session);
    app.sessions.starting = Some(id.clone());
    app.shell.notice = None;
    let config = session_config(app, &id, &harness, false, None);
    Task::perform(async move { adapter.start(config, writer as Arc<dyn PatchSink>).await.map(Arc::from) }, move |result| {
        own(Msg::Started { id: id.clone(), how: How::New, prompt: prompt.clone(), result })
    })
}

/// Starts a session a feature created in the library.
pub fn spawn(app: &mut App, spawn: Spawn) -> Task<Message> {
    if app.sessions.starting.is_some() {
        app.notify("A session is already starting");
        return Task::none();
    }
    let Spawn { id, harness, start, prompt } = spawn;
    app.sessions.starting = Some(id.clone());
    let config = session_config(app, &id, &harness, false, None);
    Task::perform(async move { start(config).await.map_err(|e| Error::new(Errc::Io, e)) }, move |result| {
        own(Msg::Started { id: id.clone(), how: How::Spawned, prompt: prompt.clone(), result })
    })
}

/// Shows session `id`, loading it from its journal when needed.
pub fn open(app: &mut App, id: SessionId) -> Task<Message> {
    match load(app, &id) {
        _ if app.sessions.is_active(id.as_str()) => Task::none(),
        Ok(()) => activate(app, Some(id)),
        Err(error) => Task::done(Message::Notice(error)),
    }
}

fn load(app: &mut App, id: &SessionId) -> Result<(), String> {
    if app.sessions.get(id.as_str()).is_some_and(Session::is_local) { return Ok(()) }
    let live = app.services.library.open(id.as_str()).map_err(|error| format!("Can't open session {id}: {error}"))?;
    let dom = live.writer.with_dom(Dom::clone);
    app.sessions.open.insert(id.clone(), Session::new(Source::Local, Some(live.writer), dom));
    Ok(())
}

/// Creates journals for sessions a service starts off the UI thread: the sandbox's workers.
pub fn journal(app: &App) -> impl Fn(&str) -> loa_util::error::Result<Arc<dyn PatchSink>> + Send + Sync + 'static {
    use loa_util::error::Context;
    let library = Arc::clone(&app.services.library);
    move |id: &str| {
        let live = library.create(id).with_context(|| format!("can't create the worker session {id}"))?;
        Ok(live.writer as Arc<dyn PatchSink>)
    }
}

/// A worker session finished: its journal is released unless it is open here.
pub fn release_worker(app: &mut App, id: &str) {
    let closed = if app.sessions.get(id).is_none() { app.services.library.close(id).map(drop) } else { Ok(()) };
    app.report(&format!("Can't close the worker session {id}"), closed);
}

/// Opens a read-only copy of session `id` (the library's, else a native file `id` names read by the active
/// session's harness) as a session of its own, named `title` or by its summary; its id, or why it can't.
pub fn open_copy(app: &mut App, id: &str, title: Option<String>) -> Result<SessionId, String> {
    let key = SessionId::from(id);
    if app.sessions.get(id).is_some() { return Ok(key) }
    let library = &app.services.library;
    let known = library.store().list().is_ok_and(|list| list.iter().any(|l| matches!(l, Listing::Session(info) if info.id == id)));
    let path = std::path::PathBuf::from(id);
    let unreadable = |error: loa_util::error::Error| format!("Can't open the subagent's transcript: {error}");
    let dom = if known {
        library.load(id).map_err(unreadable)?
    } else if !path.is_file() {
        return Err(format!("The subagent's session {id} isn't on this machine"));
    } else {
        let adapter = app.sessions.active().and_then(Session::harness_id).and_then(|h| app.services.harnesses.adapter(h));
        let (adapter, sink) = (adapter.ok_or("The parent session's harness isn't supported here")?, loa_core::MemorySink::new());
        adapter.import(&path, &sink).map_err(unreadable)?;
        sink.dom()
    };
    app.sessions.open.insert(key.clone(), Session::new(Source::Copy { title }, None, dom));
    Ok(key)
}

/// Opens (or replaces) the read-only DOM of a subagent of session `parent` under `key`, with its transcript view.
pub fn load_child(app: &mut App, key: &SessionId, parent: &SessionId, dom: Dom) {
    let session = app.sessions.open.entry(key.clone()).or_insert_with(|| Session::new(Source::Child { parent: parent.clone() }, None, Dom::new()));
    session.dom = dom;
    match &mut session.view {
        Some(view) => view.load(&session.dom),
        None => session.view = Some(chat::transcript::State::of(&session.dom, &app.shell.theme, true)),
    }
}

pub(super) fn activate(app: &mut App, id: Option<SessionId>) -> Task<Message> {
    app.sessions.active = id.clone();
    react(app, &Change::Activated(id))
}

/// Sends `prompt` to session `id`, resuming it first when no harness runs it; every feature may rewrite it first.
pub fn send(app: &mut App, id: SessionId, mut prompt: Prompt) -> Task<Message> {
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return start(app, Some(prompt)) };
    session.sent = true;
    let Some(harness) = session.harness.clone() else { return resume(app, id, prompt) };
    super::before_send(app, &id, &mut prompt);
    Task::perform(async move { harness.send(prompt).await.map_err(|e| e.msg) }, move |r| own(Msg::Sent(id.clone(), r)))
}

fn resume(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> {
    if app.sessions.starting.is_some() {
        unsend(app, &id);
        return refuse(app, "A session is already starting".to_owned(), Some(prompt));
    }
    let Some(session) = app.sessions.get(id.as_str()) else { return Task::none() };
    let harness = session.harness_id().map(str::to_owned);
    let (Some(harness), Some(adapter)) = (harness.clone(), harness.as_deref().and_then(|h| app.services.harnesses.runnable(h))) else {
        unsend(app, &id);
        app.notify("This session's harness isn't available here; continuing in a new session");
        return start(app, Some(prompt));
    };
    let Some(sink) = session.writer.clone() else { return Task::none() };
    let dom = session.dom.clone();
    app.harness.default = Some(harness.clone());
    app.sessions.starting = Some(id.clone());
    let (config, prompt) = (session_config(app, &id, &harness, true, Some(&dom)), Some(prompt));
    Task::perform(async move { adapter.resume(config, &dom, sink as Arc<dyn PatchSink>).await.map(Arc::from) }, move |result| {
        own(Msg::Started { id: id.clone(), how: How::Resumed, prompt: prompt.clone(), result })
    })
}

fn unsend(app: &mut App, id: &SessionId) { if let Some(session) = app.sessions.get_mut(id.as_str()) { session.sent = false } }

/// Stops the active session's running turn, even before its turn-start patch arrived.
pub fn interrupt(app: &mut App) -> Task<Message> {
    let Some((id, harness)) = app.sessions.active.clone().zip(app.sessions.active().and_then(|s| s.harness.clone())) else { return Task::none() };
    Task::perform(async move { harness.interrupt().await.map_err(|e| e.msg) }, move |r| own(Msg::Interrupted(id.clone(), r)))
}

/// Closes session `id`, deleting its journal when `delete`; its harness stops and its subagent transcripts close.
pub fn close(app: &mut App, id: &str, delete: bool) -> Task<Message> { close_for(app, id, delete, None) }

/// Closes `id` because `successor` takes its place (`None`: the next session that starts); its unsent composer text moves on.
pub fn replace(app: &mut App, id: &str, successor: Option<SessionId>, delete: bool) -> Task<Message> { close_for(app, id, delete, Some(successor)) }

fn close_for(app: &mut App, id: &str, delete: bool, successor: Option<Option<SessionId>>) -> Task<Message> {
    let id = SessionId::from(id);
    app.sessions.starting.take_if(|starting| *starting == id);
    // The chat leaves the session first, so its unsent text is the session's draft.
    let mut tasks = if app.sessions.is_active(id.as_str()) { vec![activate(app, None)] } else { Vec::new() };
    let session = app.sessions.open.remove(id.as_str());
    let local = session.as_ref().is_none_or(Session::is_local);
    if local {
        let closed = if delete { app.services.library.delete(id.as_str()) } else { app.services.library.close(id.as_str()).map(drop) };
        app.report(&format!("Can't close session {id}"), closed);
    }
    if delete {
        app.sessions.stored.remove(&id);
    }
    let Some(mut session) = session else {
        shell::sidebar::reorder(app);
        return Task::batch(tasks);
    };
    if let Some(summary) = session.summary.take().filter(|_| local && !delete) {
        app.sessions.stored.insert(id.clone(), Stored::of(&session.dom, summary));
    }
    app.sessions.open.retain(|_, s| !matches!(&s.source, Source::Child { parent } if *parent == id));
    match (successor, session.draft.take()) {
        (Some(Some(successor)), Some(draft)) => chat::composer::hand_over(app, Some(successor), draft),
        (Some(None), Some(draft)) => chat::composer::carry(app, draft),
        _ => {}
    }
    tasks.push(react(app, &Change::Closed(id)));
    tasks.extend(session.harness.map(release));
    shell::sidebar::reorder(app);
    Task::batch(tasks)
}

/// Deletes session `id` and its journal, its draft and its pin.
pub fn delete(app: &mut App, id: &str) -> Task<Message> {
    let task = close(app, id, true);
    if app.shell.sidebar.pins.contains(id) {
        shell::sidebar::save_pin(app, false, id, false);
        shell::sidebar::reorder(app);
    }
    Task::batch([task, panels::tree::refresh(app)])
}

fn release(harness: Arc<dyn HarnessSession>) -> Task<Message> {
    Task::perform(async move { harness.shutdown().await.map_err(|e| e.msg) }, |r| own(Msg::ShutDown(r)))
}

/// The approval mode changed: the active session restarts on it now, or once its running turn ends; `false` when it waits.
pub fn restart_for_access(app: &mut App) -> (bool, Task<Message>) {
    let busy = app.sessions.active().filter(|s| s.harness.is_some()).map(Session::turn_busy);
    app.sessions.restart_for_access = busy == Some(true);
    if busy == Some(false) { (true, restart(app)) } else { (busy.is_none(), Task::none()) }
}

/// Stops the active session's harness; the next send resumes it on a new one.
fn restart(app: &mut App) -> Task<Message> {
    app.sessions.restart_for_access = false;
    app.sessions.active_mut().and_then(|s| s.harness.take()).map_or_else(Task::none, release)
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Feed(id, feed) => feed_batch(app, id, feed),
        Msg::Started { id, how, prompt, result } => started(app, id, how, prompt, result),
        // A failed send or interrupt ends the busy turn, so the queue releases.
        Msg::Sent(id, Err(error)) | Msg::Interrupted(id, Err(error)) => {
            app.notify(error);
            unsend(app, &id);
            super::turn_ended(app)
        }
        Msg::ShutDown(Err(error)) => Task::done(Message::Notice(error)),
        Msg::Stored { rows, problems, empty } => {
            stored(app, rows, problems, empty);
            panels::tree::refresh(app)
        }
        Msg::Turns(read) => {
            turns_read(app, read);
            panels::tree::turns_read(app)
        }
        _ => Task::none(),
    }
}

/// Applies one frame of a session's feed, reacting to each change as it lands.
fn feed_batch(app: &mut App, id: SessionId, feed: Feed) -> Task<Message> {
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    // A prompt that went out counts as a running turn, even before its turn shows.
    let mut was_busy = session.busy();
    let mut tasks = Vec::new();
    match feed {
        Feed::Synced(dom) => {
            if session.dom.seq() == dom.seq() { return Task::none() }
            session.dom = Arc::unwrap_or_clone(dom);
            tasks.push(react(app, &Change::Loaded(id.clone())));
        }
        Feed::Events(events) => {
            for event in events {
                let Some(session) = app.sessions.get_mut(id.as_str()) else { break };
                let patch = match apply(&mut session.dom, event) {
                    Ok(Some(patch)) => patch,
                    Ok(None) => continue,
                    Err(_) => {
                        session.dom = session.with_journal(Dom::clone);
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
        Feed::Ended => {
            super::remote::ended(app, &id);
            return Task::none();
        }
    }
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::batch(tasks) };
    if was_busy && !session.turn_busy() {
        session.sent = false;
        if app.sessions.is_active(id.as_str()) {
            if app.sessions.restart_for_access { tasks.push(restart(app)) }
            tasks.push(panels::diff::refresh(app));
            tasks.push(super::turn_ended(app));
        }
    }
    Task::batch(tasks)
}

fn started(app: &mut App, id: SessionId, how: How, prompt: Option<Prompt>, result: Started) -> Task<Message> {
    if app.sessions.starting.as_ref() != Some(&id) {
        // Closed meanwhile: stop what started for it.
        return result.map_or_else(|_| Task::none(), release);
    }
    app.sessions.starting = None;
    let hooks = app.sessions.starting_hooks.take();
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
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return release(harness) };
    session.harness = Some(harness);
    session.hooks = hooks.or(session.hooks.take());
    session.dom = session.with_journal(Dom::clone);
    let mut tasks = vec![if app.sessions.is_active(id.as_str()) { react(app, &Change::Loaded(id.clone())) } else { activate(app, Some(id.clone())) }];
    if how != How::Resumed {
        chat::composer::started(app, &id);
        tasks.extend([panels::files::refresh(app), panels::diff::refresh(app)]);
    }
    tasks.extend(prompt.map(|prompt| send(app, id, prompt)));
    Task::batch(tasks)
}

fn start_failed(app: &mut App, id: SessionId, how: How, prompt: Option<Prompt>, error: Error) -> Task<Message> {
    match how {
        How::New => {
            app.sessions.open.remove(id.as_str());
            let closed = app.services.library.delete(id.as_str()).err().map(|closed| format!("; Can't close session {id}: {closed}"));
            app.notify(format!("{}{}", error.msg, closed.unwrap_or_default()));
            // The harness picker follows the active session again.
            app.harness.default = app.sessions.active().and_then(Session::harness_id).map(str::to_owned).or(app.harness.default.take());
            chat::composer::start_failed(app);
            Task::none()
        }
        How::Spawned => {
            let _ = app.services.library.delete(id.as_str());
            Task::done(Message::Notice(error.msg))
        }
        How::Resumed => {
            unsend(app, &id);
            let Some(prompt) = prompt else { return Task::none() };
            let continued = match error.code {
                Errc::Unsupported | Errc::Parse => format!("Can't resume this session ({error}); continuing in a new session"),
                Errc::NotFound => "This session's harness history is gone; continuing in a new session".to_owned(),
                _ if error.msg.contains("not found") => "This session's harness history is gone; continuing in a new session".to_owned(),
                _ => {
                    app.notify(error.msg);
                    return super::turn_ended(app);
                }
            };
            app.notify(continued);
            let cwd = &app.shell.workspace.cwd;
            let folder = app.sessions.get(id.as_str()).and_then(Session::cwd).filter(|folder| folder.is_dir() && folder != cwd);
            let moved = folder.map_or_else(Task::none, |folder| shell::workspace::set_folder(app, folder));
            Task::batch([moved, start(app, Some(prompt))])
        }
    }
}

/// Reads the sessions on disk off the UI thread.
pub(super) fn read_stored(app: &App) -> Task<Message> {
    let library = Arc::clone(&app.services.library);
    let read = async move { tokio::task::spawn_blocking(move || scan(&library)).await.unwrap_or_else(|error| (Vec::new(), vec![format!("Can't read sessions: {error}")], Vec::new())) };
    Task::perform(read, |(rows, problems, empty)| own(Msg::Stored { rows, problems, empty }))
}

/// The library's sessions with history, read problems, and empty session ids.
pub fn scan(library: &Library) -> (Vec<(SessionId, Stored)>, Vec<String>, Vec<String>) {
    let (mut rows, mut problems, mut empty) = (Vec::new(), Vec::new(), Vec::new());
    let keeps_history = |dom: &Dom| turns(dom).next().is_some() || dom.root().is_some_and(|root| root.attr(loa_core::attr::PARENT_SESSION).is_some());
    let listings = match library.store().list() {
        Ok(listings) => listings,
        Err(error) => return (rows, vec![format!("Can't list sessions: {error}")], empty),
    };
    for listing in listings {
        let info = match listing {
            Listing::Session(info) => info,
            Listing::Unreadable { id, error } => { problems.push(format!("Session {id} can't be read: {error}")); continue }
        };
        match library.load(&info.id) {
            Ok(dom) => match SessionSummary::from_dom(&dom, false).filter(|_| keeps_history(&dom)) {
                Some(summary) => rows.push((SessionId::from(info.id), Stored::of(&dom, summary))),
                None => empty.push(info.id),
            },
            Err(error) => problems.push(format!("Session {} can't be read: {error}", info.id)),
        }
    }
    (rows, problems, empty)
}

/// Takes in the sessions read from disk; empty ones not open are deleted.
pub fn stored(app: &mut App, rows: Vec<(SessionId, Stored)>, mut problems: Vec<String>, empty: Vec<String>) {
    let closed = empty.into_iter().filter(|id| app.sessions.get(id).is_none());
    problems.extend(closed.filter_map(|id| app.services.library.delete(&id).err().map(|error| format!("Can't delete empty session {id}: {error}"))));
    let open = &app.sessions.open;
    let rows: Vec<_> = rows.into_iter().filter(|(id, _)| !open.get(id).is_some_and(Session::is_local)).collect();
    app.sessions.stored.extend(rows);
    if !problems.is_empty() { app.notify(problems.join("; ")) }
    shell::sidebar::reorder(app);
}

/// Reads the turn rows of `ids` from their journals, with first prompt lines for sessions not open.
pub fn read_turns(app: &mut App, ids: Vec<SessionId>) -> Task<Message> {
    let wanted: Vec<(SessionId, bool)> = ids.into_iter().map(|id| match app.sessions.get_mut(id.as_str()) {
        // Turns started from now on are noted while the read runs.
        Some(session) => {
            session.turns.get_or_insert_with(Vec::new);
            (id, false)
        }
        None => (id, true),
    }).collect();
    let library = Arc::clone(&app.services.library);
    let read = move || -> Vec<(SessionId, Vec<(NodeId, u64)>, Option<Turns>)> {
        wanted.into_iter().map(|(id, closed)| {
            let seqs = library.turn_seqs(id.as_str()).unwrap_or_default();
            let lines = closed.then(|| {
                let dom = library.load(id.as_str()).ok();
                seqs.iter().map(|&(node, seq)| (node, seq, dom.as_ref().map(|dom| first_line(dom, node)).unwrap_or_default())).collect()
            });
            (id, seqs, lines)
        }).collect()
    };
    Task::perform(async move { tokio::task::spawn_blocking(read).await.expect("the turn read panicked") }, |read| own(Msg::Turns(read)))
}

fn turns_read(app: &mut App, read: Vec<(SessionId, Vec<(NodeId, u64)>, Option<Turns>)>) {
    for (id, mut seqs, lines) in read {
        if let Some(session) = app.sessions.get_mut(id.as_str()) {
            let mut known = std::collections::HashSet::new();
            seqs.extend(session.turns.take().unwrap_or_default());
            seqs.retain(|(node, _)| known.insert(*node));
            seqs.sort_by_key(|(_, seq)| *seq);
            session.turns = Some(seqs);
        } else if let Some(stored) = app.sessions.stored.get_mut(&id) {
            stored.turns = Some(lines.unwrap_or_default());
        }
    }
}

/// First line of the user's prompt in `turn`.
pub fn first_line(dom: &Dom, turn: NodeId) -> String {
    use loa_core::{ElementKind, Role, attr};
    dom.children_of_kind(turn, ElementKind::Message).find(|m| m.str_attr(attr::ROLE) == Some(Role::User.as_str()))
        .and_then(|m| m.text.lines().map(str::trim).find(|l| !l.is_empty())).unwrap_or_default().to_owned()
}

