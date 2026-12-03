use std::pin::Pin;
use std::sync::{Arc, Weak};

use iced::Task;
use omgui_bus::{Listing, SessionId, SessionWriter};
use omgui_contracts::harness::{CacheWarming, Feature, HarnessSession, InterruptMode, Prompt, QueueMode, SessionConfig, SessionEvent, SessionOption, SessionState};
use omgui_contracts::session::SessionSummary;
use omgui_core::{Dom, DomWriter, Draft, JobStatus, NodeId, PatchSink, attr};
use omgui_session::library::Library;
use omgui_util::error::{Errc, Error};

use super::{Change, Feed, How, Msg, Session, Source, Started, Stored, Target, Turns, apply, derive, hooks, react, turns};
use crate::app::{App, Message, fallible};
use crate::{chat, panels, shell};

pub type SpawnStart = Arc<dyn Fn(SessionConfig) -> Pin<Box<dyn Future<Output = Result<Arc<dyn HarnessSession>, String>> + Send>> + Send + Sync>;

#[derive(Clone)]
pub struct Spawn {
    pub id: SessionId,
    pub harness: String,
    pub start: SpawnStart,
    pub prompt: Option<Prompt>,
    pub delegated: Option<(SessionConfig, String)>,
}

fn own(msg: Msg) -> Message { Message::Sessions(msg) }

pub fn new_session_id() -> String { omgui_util::text::unique("omgui") }

fn session_config(app: &mut App, session: &SessionId, harness: &str, resume: bool, dom: Option<&Dom>) -> (SessionConfig, Option<super::Events>) {
    app.read_config("settings, starting the session on the defaults");
    let capabilities = app.services.harnesses.adapter(harness).map(|a| a.capabilities()).unwrap_or_default();
    let mut config = super::config(app, &Target { session, harness, capabilities: capabilities.clone(), resume }, dom);
    let events = (config.delegated_access.is_none() && (capabilities.has(Feature::SessionExtras) || capabilities.has(Feature::NativeTitles))).then(|| {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        config.session_events = Some(sender);
        Arc::new(tokio::sync::Mutex::new(receiver))
    });
    app.sessions.starting_hooks = if config.delegated_access.is_none() { hooks::start(app, &mut config, harness) } else { None };
    (config, events)
}

pub(super) async fn launch_session<T, F: Future<Output = omgui_util::error::Result<T>>>(
    installation: Option<(omgui_updater::Updater, String)>,
    mut config: SessionConfig,
    start: impl FnOnce(SessionConfig) -> F,
) -> omgui_util::error::Result<T> {
    let Some((updater, product)) = installation else { return start(config).await };
    let lease = updater.launch(&product).await?;
    if let Some(executable) = lease.executable() {
        config.executable = Some(executable.to_owned());
    }
    start(config).await
}

fn refuse(app: &mut App, key: Option<&SessionId>, notice: String, prompt: Option<Prompt>) -> Task<Message> {
    crate::script::transition_failed(app, &notice);
    app.notify(notice);
    prompt.map_or_else(Task::none, |prompt| chat::unsent_prompt(app, key, prompt))
}

pub fn start(app: &mut App, prompt: Option<Prompt>) -> Task<Message> { start_session(app, prompt, false) }

pub(crate) fn start_from_center(app: &mut App, prompt: Option<Prompt>) -> Task<Message> { start_session(app, prompt, true) }

fn start_session(app: &mut App, prompt: Option<Prompt>, from_center: bool) -> Task<Message> {
    if app.sessions.starting.is_some() { return refuse(app, None, "A session is already starting".to_owned(), prompt) }
    let Some(harness) = app.harness.default.clone() else { return refuse(app, None, "No harness is available on this machine".to_owned(), prompt) };
    let Some(adapter) = app.services.harnesses.runnable(&harness) else {
        let label = app.services.harnesses.label(&harness).to_owned();
        return refuse(app, None, format!("{label} is unavailable"), prompt);
    };
    let id = new_session_id();
    let writer = match app.services.library.create(&id) {
        Ok(live) => live.writer,
        Err(error) => {
            chat::start_failed(app);
            return refuse(app, None, format!("Can't create session {id}: {error}"), prompt);
        }
    };
    let id = SessionId::from(id);
    let mut session = Session::new(Source::Local, Some(Arc::clone(&writer)), Dom::new());
    session.sent = prompt.is_some();
    chat::starting(app, from_center, session.sent);
    app.sessions.open.insert(id.clone(), session);
    app.sessions.starting = Some(id.clone());
    let attempt = crate::script::session_starting(app);
    app.shell.notice = None;
    let (config, events) = session_config(app, &id, &harness, false, None);
    let access = crate::settings::harness::configured_access(app, &harness).cloned();
    let updater = crate::settings::updates::installation(app, &harness);
    Task::perform(launch_session(updater, config, async move |config| {
        adapter.start(config, writer as Arc<dyn PatchSink>).await.map(Arc::from)
    }), move |result| {
        own(Msg::Started { id: id.clone(), attempt, how: How::New, prompt: prompt.clone(), events: events.clone(), access: access.clone(), result })
    })
}

pub fn spawn(app: &mut App, spawn: Spawn) -> Task<Message> {
    spawn_with(app, spawn, How::Spawned)
}

pub(super) fn spawn_recovery_fork(app: &mut App, spawn: Spawn) -> Task<Message> {
    spawn_with(app, spawn, How::RecoveryFork)
}

fn spawn_with(app: &mut App, spawn: Spawn, how: How) -> Task<Message> {
    if app.sessions.starting.is_some() {
        app.notify("A session is already starting");
        return Task::none();
    }
    let Spawn { id, harness, start, prompt, delegated } = spawn;
    app.sessions.starting = Some(id.clone());
    let attempt = crate::script::session_starting(app);
    let (config, how, events) = match delegated {
        Some((mut config, parent)) => {
            let capabilities = app.services.harnesses.adapter(&harness).map(|a| a.capabilities()).unwrap_or_default();
            crate::tools::contribute_delegated(app, &mut config, &Target { session: &id, harness: &harness, capabilities, resume: false }, Some(parent));
            (config, How::Delegated, None)
        }
        None => {
            let (config, events) = session_config(app, &id, &harness, false, None);
            (config, how, events)
        }
    };
    let access = crate::settings::harness::configured_access(app, &harness).cloned();
    let updater = crate::settings::updates::installation(app, &harness);
    Task::perform(launch_session(updater, config, async move |config| {
        start(config).await.map_err(|e| Error::new(Errc::Io, e))
    }), move |result| {
        own(Msg::Started { id: id.clone(), attempt, how, prompt: prompt.clone(), events: events.clone(), access: access.clone(), result })
    })
}

pub fn open(app: &mut App, id: SessionId) -> Task<Message> {
    match load(app, &id) {
        _ if app.sessions.is_active(id.as_str()) => {
            // Reopening the active session still reveals its chat over a full-screen view.
            app.shell.screen = None;
            Task::none()
        }
        Ok(()) => activate(app, Some(id)),
        Err(error) => {
            if crate::script::transition_failed(app, &error) { return Task::none() }
            Task::done(Message::Notice(error))
        }
    }
}

fn load(app: &mut App, id: &SessionId) -> Result<(), String> {
    if app.sessions.get(id.as_str()).is_some_and(Session::is_local) { return Ok(()) }
    let library = &app.services.library;
    let (live, recover) = match library.live(id.as_str()) {
        Some(live) => (live, false),
        None => (library.open(id.as_str()).map_err(|error| format!("Can't open session {id}: {error}"))?, true),
    };
    let rewind = omgui_session::rewind::recover(&live);
    let mut dom = live.writer.with_dom(Dom::clone);
    if let Some(adapter) = dom.root().and_then(|root| root.str_attr(attr::HARNESS)).and_then(|id| app.services.harnesses.adapter(id)) {
        dom = live.restore_fork_lineage(adapter.as_ref()).map_err(|error| {
            if recover { let _ = library.close(id.as_str()); }
            format!("Can't restore fork lineage for {id}: {error}")
        })?;
    }
    if recover && matches!(&rewind, Ok(None | Some(omgui_session::rewind::Recovery::Completed { .. } | omgui_session::rewind::Recovery::DeliveryUncertain { .. }))) {
        if let Err(error) = omgui_harness::kit::ledger::cancel_stale(&dom, &DomWriter::new(&*live.writer)) {
            let _ = library.close(id.as_str());
            return Err(format!("Can't repair session {id}: {error}"));
        }
        dom = live.writer.with_dom(Dom::clone);
    }
    app.sessions.open.insert(id.clone(), Session::new(Source::Local, Some(live.writer.clone()), dom));
    drop(super::rewind::present(app, id, &live, rewind, None, false));
    Ok(())
}

pub fn journal(app: &App) -> impl Fn(&str) -> omgui_util::error::Result<Arc<SessionWriter>> + Send + Sync + 'static {
    use omgui_util::error::Context;
    let library = Arc::clone(&app.services.library);
    move |id: &str| {
        let live = library.create(id).with_context(|| format!("can't create the worker session {id}"))?;
        Ok(live.writer)
    }
}

pub fn release_worker(app: &mut App, id: &str) {
    let closed = if app.sessions.get(id).is_none() { app.services.library.close(id).map(drop) } else { Ok(()) };
    app.report(&format!("Can't close the worker session {id}"), closed);
}

pub fn open_copy(app: &mut App, id: &str, title: Option<String>) -> Result<(SessionId, Task<Message>), String> {
    let key = SessionId::from(id);
    if app.sessions.get(id).is_some() { return Ok((key, Task::none())) }
    let library = &app.services.library;
    let known = library.store().list().is_ok_and(|list| list.iter().any(|l| matches!(l, Listing::Session(info) if info.id == id)));
    let path = std::path::PathBuf::from(id);
    let unreadable = |error: omgui_util::error::Error| format!("Can't open the subagent's transcript: {error}");
    let dom = if known {
        library.load(id).map(Arc::unwrap_or_clone).map_err(unreadable)?
    } else if !path.is_file() {
        return Err(format!("The subagent's session {id} isn't on this machine"));
    } else {
        let adapter = app.sessions.active().and_then(Session::harness_id).and_then(|h| app.services.harnesses.adapter(h));
        let (adapter, sink) = (adapter.ok_or("The parent session's harness isn't supported here")?, omgui_core::MemorySink::new());
        adapter.import(&path, &sink).map_err(unreadable)?;
        sink.dom()
    };
    app.sessions.open.insert(key.clone(), Session::new(Source::Copy { title }, None, dom));
    let loaded = react(app, &Change::Loaded(key.clone()));
    Ok((key, loaded))
}

pub fn load_child(app: &mut App, key: &SessionId, parent: &SessionId, dom: Dom) -> Task<Message> {
    let session = app.sessions.open.entry(key.clone()).or_insert_with(|| Session::new(Source::Child { parent: parent.clone() }, None, Dom::new()));
    session.dom = dom;
    react(app, &Change::Loaded(key.clone()))
}

pub(super) fn activate(app: &mut App, id: Option<SessionId>) -> Task<Message> {
    if app.sessions.active != id {
        app.sessions.active = id.clone();
        crate::script::context_changed(app);
    }
    react(app, &Change::Activated(id))
}

pub(crate) fn parse_shell_command(text: &str) -> Option<(&str, bool)> {
    if let Some(rest) = text.strip_prefix("!!") {
        let cmd = rest.trim();
        (!cmd.is_empty()).then_some((cmd, true))
    } else if let Some(rest) = text.strip_prefix('!') {
        let cmd = rest.trim();
        (!cmd.is_empty()).then_some((cmd, false))
    } else {
        None
    }
}

pub(super) fn active_has(app: &App, feature: Feature) -> bool {
    app.sessions.active().and_then(|s| s.harness.as_ref()).is_some_and(|h| app.services.harnesses.has(h.harness(), feature))
}

pub(super) fn rename_active(app: &mut App, name: &str) -> Task<Message> {
    let name = name.trim();
    if name.is_empty() {
        app.notify("Name the session: /rename <name>");
        return Task::none();
    }
    let Some(session) = app.sessions.active() else { return Task::none() };
    if let Some(reason) = session.rewind_block() { return refuse(app, None, reason.to_owned(), None) }
    let native_titles = session.harness_id().is_some_and(|h| app.services.harnesses.has(h, Feature::NativeTitles));
    let (writer, root, harness) = (session.writer.clone(), session.dom.root().map(|r| r.id), session.live_harness().cloned());
    let name = name.to_owned();
    if let Some(native) = harness.as_ref().filter(|h| h.publishes_rename()).cloned() {
        let id = app.sessions.active.clone().expect("the active session");
        return super::title::rename(app, id, native, name, None);
    }
    if native_titles && harness.is_none() && let Some(writer) = &writer {
        app.report("Can't rename session", super::title::store_offline(writer, &name));
        return Task::none();
    }
    if let (Some(writer), Some(root)) = (writer, root) {
        app.report("Can't rename session", writer.commit(Draft::set(root, attr::TITLE, name.clone())).map(drop));
    }
    let Some(harness) = harness else { return Task::none() };
    fallible(async move {
        match harness.rename(name).await {
            Err(error) if error.code == Errc::Unsupported => Ok(()),
            other => other,
        }
    })
}

pub(super) fn clear_context(app: &mut App) -> Task<Message> {
    if let Some(reason) = app.sessions.active().and_then(Session::rewind_block) { return refuse(app, None, reason.to_owned(), None) }
    let Some(harness) = app.sessions.active().and_then(|s| s.harness.clone()) else {
        app.notify("Start or resume a session before clearing its context");
        return Task::none();
    };
    fallible(async move { harness.clear_context().await })
}

const OPTION_ROWS: &[(&str, &str, SessionOption)] = &[
    ("fast_mode=on", "Fast mode: on", SessionOption::Fast(true)),
    ("fast_mode=off", "Fast mode: off", SessionOption::Fast(false)),
    ("slow_mode=on", "Slow mode: on", SessionOption::Slow(true)),
    ("slow_mode=off", "Slow mode: off", SessionOption::Slow(false)),
    ("auto_compaction=on", "Auto compaction: on", SessionOption::AutoCompaction(true)),
    ("auto_compaction=off", "Auto compaction: off", SessionOption::AutoCompaction(false)),
    ("auto_retry=on", "Auto retry: on", SessionOption::AutoRetry(true)),
    ("auto_retry=off", "Auto retry: off", SessionOption::AutoRetry(false)),
    ("cache_warming=off", "Cache warming: off", SessionOption::CacheWarming(CacheWarming::Off)),
    ("cache_warming=streaming", "Cache warming: streaming", SessionOption::CacheWarming(CacheWarming::Streaming)),
    ("cache_warming=idle", "Cache warming: idle", SessionOption::CacheWarming(CacheWarming::Idle)),
    ("steering_mode=all", "Steering mode: all", SessionOption::Steering(QueueMode::All)),
    ("steering_mode=one-at-a-time", "Steering mode: one-at-a-time", SessionOption::Steering(QueueMode::OneAtATime)),
    ("follow_up_mode=all", "Follow-up mode: all", SessionOption::FollowUp(QueueMode::All)),
    ("follow_up_mode=one-at-a-time", "Follow-up mode: one-at-a-time", SessionOption::FollowUp(QueueMode::OneAtATime)),
    ("interrupt_mode=immediate", "Interrupt mode: immediate", SessionOption::Interrupt(InterruptMode::Immediate)),
    ("interrupt_mode=wait", "Interrupt mode: wait", SessionOption::Interrupt(InterruptMode::Wait)),
];

fn supported_options(app: &App) -> impl Iterator<Item = &'static (&'static str, &'static str, SessionOption)> {
    let all = active_has(app, Feature::SessionOptions);
    let fast = active_has(app, Feature::FastMode);
    OPTION_ROWS.iter().filter(move |(_, _, option)| all || fast && matches!(option, SessionOption::Fast(_)))
}

pub(super) fn option_rows(app: &App) -> Vec<(String, String)> {
    supported_options(app).map(|&(arg, title, _)| (arg.to_owned(), title.to_owned())).collect()
}

pub(super) fn set_option(app: &mut App, arg: &str) -> Task<Message> {
    if let Some(reason) = app.sessions.active().and_then(Session::rewind_block) { return refuse(app, None, reason.to_owned(), None) }
    let Some(&(_, _, option)) = supported_options(app).find(|&&(key, ..)| key == arg) else { return Task::none() };
    let Some(harness) = app.sessions.active().and_then(|s| s.harness.clone()) else { return Task::none() };
    fallible(async move { harness.set_option(option).await })
}

pub(super) fn send(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> {
    send_prompt(app, id, prompt, None)
}

pub(crate) fn reserve_notice(app: &mut App, id: &SessionId) -> Result<omgui_contracts::harness::NoticeSender, Task<Message>> {
    use omgui_contracts::harness::NoticeAdmission;
    let session = app.sessions.get_mut(id.as_str()).ok_or_else(Task::none)?;
    if session.waiting_to_notify || session.binding_send_block().is_some() { return Err(Task::none()); }
    let harness = session.live_harness().cloned().ok_or_else(Task::none)?;
    let binding = Arc::downgrade(&harness);
    match harness.reserve_notice() {
        NoticeAdmission::Ready(send) => Ok(send),
        NoticeAdmission::Wait(ready) => {
            session.waiting_to_notify = true;
            let id = id.clone();
            Err(Task::perform(ready, move |()| own(Msg::NoticeReady(id.clone(), binding.clone()))))
        }
    }
}

/// The interop queue has already reserved this parent's turn. Keep notice failures out of the editor.
pub(crate) fn send_notice(app: &mut App, id: SessionId, mut prompt: Prompt, send: omgui_contracts::harness::NoticeSender) -> Task<Message> {
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    let Some(harness) = session.live_harness().cloned() else { return Task::none() };
    session.sent = true;
    if !session.is_delegated() { super::before_send(app, &id, &mut prompt); }
    let binding = Arc::downgrade(&harness);
    let delegated = crate::tools::DelegatedSend::begin(app, id.as_str());
    Task::future(async move {
        send(prompt).await.err().map(|error| own(Msg::NoticeFailed(id, binding, delegated, error.msg)))
    }).and_then(Task::done)
}

pub(crate) fn send_recovered(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> {
    match super::rewind::prepare_delivery(app, &id, &prompt.text) {
        Ok(delivery) => send_prompt(app, id, prompt, Some(delivery)),
        Err(error) => refuse(app, Some(&id), error.msg, Some(prompt)),
    }
}

fn send_prompt(app: &mut App, id: SessionId, mut prompt: Prompt, delivery: Option<super::rewind::Delivery>) -> Task<Message> {
    let Some(session) = app.sessions.get(id.as_str()) else { return start(app, Some(prompt)) };
    if let Some(reason) = session.binding_send_block() {
        if session.restart_for_access && let Some(retire) = retire_for_access(app, &id) {
            let send = send_prompt(app, id, prompt, delivery);
            return Task::batch([retire, send]);
        }
        return match delivery {
            Some(delivery) => delivery.reject_before_send(app, &id, reason.to_owned()),
            None => refuse(app, Some(&id), reason.to_owned(), Some(prompt)),
        };
    }
    if let Some(reason) = crate::sandbox::worker_block(app, id.as_str()) {
        return match delivery {
            Some(delivery) => delivery.reject_before_send(app, &id, reason.to_owned()),
            None => refuse(app, Some(&id), reason.to_owned(), Some(prompt)),
        };
    }
    if let Err(reason) = crate::tools::reserve_delegated_turn(app, id.as_str()) {
        return match delivery {
            Some(delivery) => delivery.reject_before_send(app, &id, reason.to_owned()),
            None => refuse(app, Some(&id), reason.into(), Some(prompt)),
        };
    }
    let session = app.sessions.get_mut(id.as_str()).expect("the session remains open");
    session.sent = true;
    let Some(harness) = session.live_harness().cloned() else {
        if delivery.is_some() { session.draft_delivery = delivery; }
        return resume(app, id, Some(prompt));
    };
    let binding = Arc::downgrade(&harness);
    let original = prompt.clone();
    let delegated = session.is_delegated();
    let shell = (!delegated && app.services.harnesses.has(harness.harness(), Feature::Shell))
        .then(|| parse_shell_command(prompt.text.trim()).map(|(command, exclude)| (command.to_owned(), exclude)))
        .flatten();
    let recovered_rename = delivery.is_some() && harness.is_recovered_rename(&prompt);
    if !delegated && shell.is_none() && !recovered_rename { super::before_send(app, &id, &mut prompt); }
    let shell_command = shell.is_some();
    let delegated_send = crate::tools::DelegatedSend::begin(app, id.as_str());
    match delivery {
        Some(mut delivery) => {
            delivery.delegated_send = delegated_send;
            use omgui_contracts::harness::RecoveredInput;
            let input = match shell {
                Some((command, exclude)) => RecoveredInput::Shell { command, exclude },
                None => RecoveredInput::Prompt(prompt),
            };
            let rename = recovered_rename.then(|| super::title::Operation::begin(app.sessions.get_mut(id.as_str()).expect("the open session"), &harness));
            let attempt = delivery.clone();
            let pending = rename.clone();
            Task::perform(async move {
                attempt.send(harness.deliver_recovered(input)).await?;
                if let Some(operation) = pending { operation.acknowledge()?; }
                Ok(())
            }, move |result| own(Msg::DraftSent {
                session: id.clone(), delivery: delivery.clone(), shell: shell_command, rename: rename.clone(), result,
            }))
        }
        None => Task::perform(async move {
            match shell {
                Some((command, exclude)) => harness.shell(command, exclude).await,
                None => harness.send(prompt).await,
            }.map_err(|error| error.msg)
        }, move |result| {
            if shell_command { own(Msg::ShellDone(id.clone(), binding.clone(), original.clone(), result)) }
            else if let (Some(send), Err(error)) = (&delegated_send, &result) {
                own(Msg::DelegatedSendFailed(id.clone(), binding.clone(), send.clone(), original.clone(), error.clone()))
            } else { own(Msg::Sent(id.clone(), binding.clone(), original.clone(), result)) }
        }),
    }
}

pub(crate) fn resume(app: &mut App, id: SessionId, prompt: Option<Prompt>) -> Task<Message> {
    if let Some(reason) = crate::sandbox::worker_block(app, id.as_str()) {
        unsend(app, &id);
        if let Some(delivery) = take_draft_delivery(app, &id) { return delivery.reject_before_send(app, &id, reason.to_owned()); }
        return refuse(app, Some(&id), reason.to_owned(), prompt);
    }
    if let Some(reason) = app.sessions.get(id.as_str()).and_then(Session::rewind_block) {
        return refuse(app, Some(&id), reason.to_owned(), prompt);
    }
    if app.sessions.starting.is_some() {
        unsend(app, &id);
        let reason = "A session is already starting".to_owned();
        if let Some(delivery) = take_draft_delivery(app, &id) { return delivery.reject_before_send(app, &id, reason); }
        return refuse(app, Some(&id), reason, prompt);
    }
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    let harness = session.harness_id().map(str::to_owned);
    let (Some(harness), Some(adapter)) = (harness.clone(), harness.as_deref().and_then(|h| app.services.harnesses.runnable(h))) else {
        let delegated = session.is_delegated();
        unsend(app, &id);
        if let Some(delivery) = take_draft_delivery(app, &id) {
            return delivery.reject_before_send(app, &id, "This session's harness isn't available here".to_owned());
        }
        if delegated {
            return refuse(app, Some(&id), "The delegated session's harness is unavailable".into(), prompt);
        }
        if let Some(prompt) = prompt {
            app.notify("This session's harness isn't available here; continuing in a new session");
            return start(app, Some(prompt));
        }
        return refuse(app, Some(&id), "This session's harness isn't available here".to_owned(), None);
    };
    let Some(sink) = session.writer.clone() else {
        unsend(app, &id);
        let reason = "The session can't be resumed without its journal".to_owned();
        if let Some(delivery) = take_draft_delivery(app, &id) { return delivery.reject_before_send(app, &id, reason); }
        return refuse(app, Some(&id), reason, prompt);
    };
    // Keep the previous feed identity allocated until any new feed is created.
    let _retired_events = session.events.clone();
    let dictated = session.dictation.is_some();
    let retired = if session.harness.is_some() { detach_harness(session) } else { None };
    // A retired harness may still hold the microphone; release it through the guarded path.
    if dictated && let Some(old) = &retired { chat::audio::dictation_closing(app, old) }
    let retire = retired.map_or_else(Task::none, release_closed);
    let dom = sink.with_dom(Dom::clone);
    app.harness.default = Some(harness.clone());
    app.sessions.starting = Some(id.clone());
    let attempt = crate::script::session_starting(app);
    let (config, events) = session_config(app, &id, &harness, true, Some(&dom));
    let access = crate::settings::harness::configured_access(app, &harness).cloned();
    let updater = crate::settings::updates::installation(app, &harness);
    let resumed = Task::perform(launch_session(updater, config, async move |config| {
        adapter.resume(config, &dom, sink as Arc<dyn PatchSink>).await.map(Arc::from)
    }), move |result| {
        own(Msg::Started { id: id.clone(), attempt, how: How::Resumed, prompt: prompt.clone(), events: events.clone(), access: access.clone(), result })
    });
    Task::batch([retire, resumed])
}

fn take_draft_delivery(app: &mut App, id: &SessionId) -> Option<super::rewind::Delivery> {
    app.sessions.get_mut(id.as_str())?.draft_delivery.take()
}

fn unsend(app: &mut App, id: &SessionId) { if let Some(session) = app.sessions.get_mut(id.as_str()) { session.sent = false } }

fn has_binding(app: &App, id: &SessionId, binding: &Weak<dyn HarnessSession>) -> bool {
    app.sessions.get(id.as_str()).and_then(|session| session.harness.as_ref())
        .is_some_and(|harness| Weak::ptr_eq(binding, &Arc::downgrade(harness)))
}

pub(super) fn stop_subagents(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some(session) = app.sessions.get(id.as_str()) else { return Task::none() };
    if session.rewind_block().is_some() { return Task::none() }
    let mut tasks = Vec::new();
    let mut delegated = Vec::new();
    for target in super::cancellable_subagents(app, id) {
        match target {
            super::StopTarget::Delegated(child) => delegated.push(child.to_owned()),
            super::StopTarget::Native(harness, child) => {
                let harness = Arc::clone(harness);
                let child = child.to_owned();
                tasks.push(fallible(async move {
                    match harness.cancel_subagent(&child).await {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(format!("{child} was no longer running")),
                        Err(error) => Err(error.msg),
                    }
                }));
            }
        }
    }
    tasks.extend(delegated.into_iter().map(|child| crate::tools::cancel_delegation(app, id.as_str(), &child)));
    Task::batch(tasks)
}

pub fn interrupt(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some(harness) = app.sessions.get(id.as_str()).filter(|session| session.rewind_block().is_none()).and_then(Session::live_harness).cloned() else { return Task::none() };
    let binding = Arc::downgrade(&harness);
    let id = id.clone();
    Task::perform(async move { harness.interrupt().await.map_err(|e| e.msg) }, move |r| own(Msg::Interrupted(id.clone(), binding.clone(), r)))
}

pub fn close(app: &mut App, id: &str, delete: bool) -> Task<Message> { close_for(app, id, delete, None, false) }

pub fn replace(app: &mut App, id: &str, successor: Option<SessionId>, delete: bool) -> Task<Message> { close_for(app, id, delete, Some(successor), false) }

pub(crate) fn interrupt_and_close(app: &mut App, id: &str) -> Task<Message> { close_for(app, id, false, None, true) }

fn close_for(app: &mut App, id: &str, delete: bool, successor: Option<Option<SessionId>>, interrupt: bool) -> Task<Message> {
    if app.sessions.get(id).is_some_and(|session| session.rewinding) {
        return refuse(app, None, "Wait for the rewind to finish".to_owned(), None);
    }
    let id = SessionId::from(id);
    if app.sessions.starting.take_if(|starting| *starting == id).is_some() {
        crate::script::session_cancelled(app);
    }
    let mut tasks = vec![crate::tools::close_delegations(app, id.as_str())];
    if app.sessions.is_active(id.as_str()) { tasks.push(activate(app, None)); }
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
        crate::tools::forget_session(app, id.as_str());
        shell::sidebar::reorder(app);
        return Task::batch(tasks);
    };
    if let Some(summary) = session.summary.take().filter(|_| local && !delete) {
        app.sessions.stored.insert(id.clone(), session.with_journal(|dom| Stored::of(dom, summary)));
    }
    let children: Vec<SessionId> = app.sessions.open.iter().filter(|(_, s)| matches!(&s.source, Source::Child { parent } if *parent == id)).map(|(key, _)| key.clone()).collect();
    for child in children {
        app.sessions.open.remove(child.as_str());
        tasks.push(react(app, &Change::Closed(child)));
    }
    if let Some(successor) = successor { chat::succeeded(app, &id, successor.as_ref()) }
    tasks.push(react(app, &Change::Closed(id)));
    let harness = session.harness.take();
    if session.dictation.is_some() && let Some(harness) = &harness {
        // The dictation capture lives until its harness is torn down.
        chat::audio::dictation_closing(app, harness);
    }
    tasks.extend(harness.map(|harness| {
        if !interrupt { return release_closed(harness) }
        let instance = chat::audio::instance(&harness);
        Task::perform(async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), harness.interrupt()).await;
            harness.shutdown().await
        }, move |result| chat::audio::released(instance, result.err().map(|error| error.msg)))
    }));
    shell::sidebar::reorder(app);
    Task::batch(tasks)
}

pub fn delete(app: &mut App, id: &str) -> Task<Message> {
    let task = close(app, id, true);
    if app.shell.sidebar.pins.contains(id) {
        shell::sidebar::save_pin(app, false, id, false);
        shell::sidebar::reorder(app);
    }
    Task::batch([task, panels::tree::refresh(app)])
}

fn release(harness: Arc<dyn HarnessSession>) -> Task<Message> {
    fallible(async move { harness.shutdown().await })
}

/// Releases a harness whose session is gone and reports the teardown to the microphone guard.
fn release_closed(harness: Arc<dyn HarnessSession>) -> Task<Message> {
    let instance = chat::audio::instance(&harness);
    Task::perform(async move { harness.shutdown().await }, move |result| chat::audio::released(instance, result.err().map(|error| error.msg)))
}

pub fn restart_for_access(app: &mut App, adapter: &str) -> (bool, Task<Message>) {
    for session in app.sessions.open.values_mut().filter(|s| s.is_local() && !s.is_delegated() && s.harness.as_ref().is_some_and(|h| h.harness() == adapter)) {
        session.restart_for_access = true;
    }
    let restart = app.sessions.active.clone().and_then(|id| retire_for_access(app, &id)).unwrap_or_else(Task::none);
    let pending = app.sessions.starting.is_some()
        || app.sessions.active().is_some_and(|s| s.rewind_block().is_some() || s.restart_for_access);
    (!pending, restart)
}

// Detach synchronously before another send can acquire the superseded binding.
pub(super) fn retire_for_access(app: &mut App, id: &SessionId) -> Option<Task<Message>> {
    let session = app.sessions.get_mut(id.as_str())?;
    if !session.restart_for_access || session.rewind_block().is_some() || session.busy() || session.btw_running() || session.pending_renames > 0 {
        return None;
    }
    let dictated = session.dictation.is_some();
    let harness = detach_harness(session)?;
    if dictated { chat::audio::dictation_closing(app, &harness) }
    Some(release_closed(harness))
}

pub(super) fn detach_harness(session: &mut Session) -> Option<Arc<dyn HarnessSession>> {
    session.restart_for_access = false;
    session.pending_renames = 0;
    session.waiting_to_notify = false;
    session.stop = false;
    session.mcp_auth = Default::default();
    session.events = None;
    session.queue = super::Queue::default();
    session.dictation = None;
    session.btw_draft.clear();
    session.btw_target = None;
    session.interrupt_btw();
    session.harness.take()
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Feed(id, generation, feed) => feed_batch(app, id, generation, feed),
        Msg::Event(token, id, event) => {
            let Some(session) = app.sessions.get_mut(id.as_str()).filter(|session| session.events_id() == Some(token)) else { return Task::none() };
            match event {
                SessionEvent::QueueUpdate { steering, follow_up } => {
                    session.queue = super::Queue { steering, follow_up };
                    Task::none()
                }
                SessionEvent::DictationState { capture_id, state } => {
                    if let Some(dictation) = session.dictation.as_mut().filter(|d| d.capture == capture_id) {
                        (dictation.state, dictation.confirmed) = (state, true);
                    }
                    Task::none()
                }
                SessionEvent::DictationTranscript { capture_id, text } => {
                    if let Some(dictation) = session.dictation.as_mut().filter(|d| d.capture == capture_id) {
                        dictation.preview = text;
                    }
                    Task::none()
                }
                SessionEvent::DictationEnd { capture_id, text, error } => {
                    let Some(dictation) = session.dictation.take_if(|d| d.capture == capture_id) else { return Task::none() };
                    let key = Some(id.clone());
                    let mut tasks = Vec::new();
                    if !text.is_empty() {
                        tasks.push(chat::composer::script_insert(app, &key, &text));
                    }
                    if let Some(error) = error.filter(|_| !dictation.cancelled) {
                        app.notify(error);
                    }
                    Task::batch(tasks)
                }
                SessionEvent::BtwRecord(record) => {
                    session.apply_btw(record);
                    super::maybe_restart(app, &id)
                }
                SessionEvent::BtwDelta { record_id, delta } => {
                    session.btw_delta(&record_id, &delta);
                    Task::none()
                }
                SessionEvent::NativeTitleReady => super::title::restore(app, &id),
                SessionEvent::McpAuthChanged => super::mcp_auth::check(app, &id),
                SessionEvent::Notice(text) => {
                    app.notify(text);
                    Task::none()
                }
            }
        }
        Msg::BtwHistory { token, session: id, result } => {
            let current = app.sessions.get_mut(id.as_str()).filter(|session| session.events_id() == Some(token)).is_some();
            if current {
                match result {
                    Ok(records) => {
                        if let Some(session) = app.sessions.get_mut(id.as_str()) { session.merge_btw(records) }
                    }
                    Err(error) => app.notify(format!("Can't read side questions: {error}")),
                }
            }
            Task::none()
        }
        Msg::QueueEnded(token, id) => {
            let Some(session) = app.sessions.get_mut(id.as_str()).filter(|session| session.events_id() == Some(token)) else { return Task::none() };
            session.events = None;
            session.queue = super::Queue::default();
            let dictated = session.dictation.take().is_some();
            let harness = session.harness.clone();
            session.interrupt_btw();
            // The stream ending is not proof the process exited: shut down a harness that owns the microphone.
            // It stays on the session so a pending send's failure still settles against it; resume retires it.
            let Some(harness) = harness else { return Task::none() };
            if dictated { chat::audio::dictation_closing(app, &harness); }
            let restart = super::maybe_restart(app, &id);
            if !has_binding(app, &id, &Arc::downgrade(&harness)) { return restart }
            if !dictated && !chat::audio::owns(app, &harness) { return restart }
            Task::batch([restart, release_closed(harness)])
        }
        Msg::Started { id, attempt, how, prompt, events, access, result } => {
            if !crate::script::current_session_attempt(app, attempt) {
                return result.map_or_else(|_| Task::none(), release);
            }
            crate::script::session_started(app, &id, |app| started(app, id.clone(), how, prompt, events, access, result))
        }
        Msg::DraftSent { session, delivery, shell, rename, result } => {
            let completed_control = rename.is_some_and(|operation| operation.finish(app, &session));
            delivery.finished(app, &session, shell || completed_control, result)
        }
        Msg::Renamed(id, operation, result) => super::title::finished(app, &id, operation, result),
        Msg::NoticeReady(id, binding) if has_binding(app, &id, &binding) => {
            app.sessions.get_mut(id.as_str()).unwrap().waiting_to_notify = false;
            crate::tools::release_delegation_results(app, &id)
        }
        Msg::NoticeFailed(id, binding, send, error) if has_binding(app, &id, &binding) => {
            let finish = send.is_some_and(|send| send.opens_current_turn(app, id.as_str()));
            unsend(app, &id);
            app.notify(error.clone());
            let delegation = if finish { crate::tools::finish_delegation(app, id.as_str(), JobStatus::Error, error) } else { Task::none() };
            Task::batch([delegation, super::turn_ended(app, &id)])
        }
        Msg::Sent(_, _, _, Ok(())) => Task::none(),
        Msg::Sent(id, binding, prompt, Err(error)) if has_binding(app, &id, &binding) => super::undelivered(app, &id, prompt, error),
        Msg::DelegatedSendFailed(id, binding, send, prompt, error) if has_binding(app, &id, &binding) => {
            if !send.opens_current_turn(app, id.as_str()) {
                app.notify(error);
                return chat::unsent_prompt(app, Some(&id), prompt);
            }
            let delegation = crate::tools::finish_delegation(app, id.as_str(), JobStatus::Error, error.clone());
            Task::batch([delegation, super::undelivered(app, &id, prompt, error)])
        }
        Msg::StopSubagents(id) => stop_subagents(app, &id),
        Msg::ShellDone(id, binding, _, Ok(())) if has_binding(app, &id, &binding) => {
            unsend(app, &id);
            super::turn_ended(app, &id)
        }
        Msg::ShellDone(id, binding, prompt, Err(error)) if has_binding(app, &id, &binding) =>
            super::undelivered(app, &id, prompt, error),
        Msg::Interrupted(id, binding, result) if has_binding(app, &id, &binding) => {
            if let Err(error) = result {
                app.notify(error);
                if let Some(session) = app.sessions.get_mut(id.as_str()) { session.stop = false }
            }
            let open = |dom: &Dom| turns(dom).any(omgui_core::Node::is_open_turn);
            let settled = |s: &Session| s.harness.as_ref().is_some_and(|h| matches!(h.state(), SessionState::Idle | SessionState::Closed))
                && !open(&s.dom) && !s.with_journal(open);
            if !app.sessions.get(id.as_str()).is_some_and(settled) { return Task::none() }
            unsend(app, &id);
            super::turn_ended(app, &id)
        }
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

fn feed_batch(app: &mut App, id: SessionId, generation: u64, feed: Feed) -> Task<Message> {
    let Some(session) = app.sessions.get_mut(id.as_str()).filter(|s| s.feed_generation == generation) else { return Task::none() };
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
    if was_busy && !session.turn_busy() && !session.running() {
        session.sent = false;
        if app.sessions.is_active(id.as_str()) {
            tasks.push(panels::diff::refresh(app));
        }
        tasks.push(super::turn_ended(app, &id));
    }
    Task::batch(tasks)
}

fn started(app: &mut App, id: SessionId, how: How, prompt: Option<Prompt>, events: Option<super::Events>, access: Option<omgui_settings::app::ApprovalPreference>, result: Started) -> (Task<Message>, Result<(), String>) {
    app.sessions.starting = None;
    let hooks = app.sessions.starting_hooks.take();
    if how == How::Delegated && !crate::tools::starting_delegation(app, id.as_str()) {
        crate::tools::forget_session(app, id.as_str());
        let _ = app.services.library.close(id.as_str());
        return (result.map_or_else(|_| Task::none(), release), Err("parent_not_active".into()));
    }
    let harness = match result {
        Ok(harness) => harness,
        Err(error) => {
            let reason = error.to_string();
            return (start_failed(app, id, how, prompt, error), Err(reason));
        }
    };
    if matches!(how, How::Delegated | How::Spawned | How::RecoveryFork)
        && let Err(error) = load(app, &id)
    {
        app.notify(&error);
        crate::tools::forget_session(app, id.as_str());
        let delegation = crate::tools::finish_delegation(app, id.as_str(), JobStatus::Error, error.clone());
        return (Task::batch([release(harness), delegation]), Err(error));
    }
    // A permission change can arrive after the launch captured its config.
    let stale_access = how != How::Delegated && !app.sessions.get(id.as_str()).is_some_and(Session::is_delegated) && access.as_ref() != crate::settings::harness::configured_access(app, harness.harness());
    let Some(session) = app.sessions.get_mut(id.as_str()) else {
        return (release(harness), Err(format!("Session {id} is no longer open")));
    };
    session.pending_renames = 0;
    session.waiting_to_notify = false;
    session.harness = Some(harness);
    session.restart_for_access = stale_access;
    if stale_access { session.sent = false }
    session.mcp_auth = Default::default();
    session.events = events;
    session.queue = super::Queue::default();
    session.hooks = hooks.or(session.hooks.take());
    session.btw.clear();
    session.btw_draft.clear();
    session.btw_target = None;
    let history = session.harness.clone().filter(|_| session.events.is_some()).map(|harness| {
        let (session, token) = (id.clone(), session.events_id().unwrap_or_default());
        Task::perform(async move { harness.btw_history().await.map_err(|error| error.msg) }, move |result| own(Msg::BtwHistory { token, session: session.clone(), result }))
    });
    session.dom = session.with_journal(Dom::clone);
    if how == How::Delegated {
        shell::sidebar::reorder(app);
        let loaded = react(app, &Change::Loaded(id.clone()));
        let first_prompt = prompt.map_or_else(Task::none, |prompt| send(app, id, prompt));
        return (Task::batch([loaded, first_prompt]), Ok(()));
    }
    let follow = match how {
        How::New if chat::pending_center_send(app) => app.sessions.active.is_none(),
        How::Resumed => false,
        _ => true,
    };
    let retire = retire_for_access(app, &id).unwrap_or_else(Task::none);
    let presentation = if follow && !app.sessions.is_active(id.as_str()) {
        activate(app, Some(id.clone()))
    } else {
        react(app, &Change::Loaded(id.clone()))
    };
    let mut tasks = vec![retire, presentation];
    if how == How::Resumed
        && let Some((title, h)) = app.sessions.get(id.as_str()).and_then(|s| Some((s.dom.root()?.str_attr(attr::TITLE)?.to_owned(), s.harness.clone()?)))
        && !h.publishes_rename()
    {
        tasks.push(fallible(async move { match h.rename(title).await { Err(e) if e.code == Errc::Unsupported => Ok(()), other => other } }));
    } else if how != How::Resumed {
        chat::started(app, &id);
        tasks.extend([panels::files::refresh(app), panels::diff::refresh(app)]);
    }
    tasks.extend(prompt.map(|prompt| {
        let delivery = take_draft_delivery(app, &id);
        send_prompt(app, id.clone(), prompt, delivery)
    }));
    if how == How::Resumed { tasks.push(crate::tools::release_delegation_results(app, &id)); }
    if !stale_access { tasks.extend(history) }
    (Task::batch(tasks), Ok(()))
}

fn start_failed(app: &mut App, id: SessionId, how: How, prompt: Option<Prompt>, error: Error) -> Task<Message> {
    crate::tools::forget_session(app, id.as_str());
    app.sessions.branching.take_if(|(pending, _)| pending == &id);
    chat::audio_start_failed(app, &id);
    match how {
        How::New => {
            app.sessions.open.remove(id.as_str());
            let closed = app.services.library.delete(id.as_str()).err().map(|closed| format!("; Can't close session {id}: {closed}"));
            app.notify(format!("{}{}", error.msg, closed.unwrap_or_default()));
            app.harness.default = app.sessions.active().and_then(Session::harness_id).map(str::to_owned).or(app.harness.default.take());
            chat::start_failed(app);
            prompt.map_or_else(Task::none, |prompt| chat::unsent_prompt(app, None, prompt))
        }
        How::Delegated => {
            let _ = app.services.library.delete(id.as_str());
            crate::tools::finish_delegation(app, id.as_str(), JobStatus::Error, error.msg)
        }
        How::Spawned => {
            let _ = app.services.library.delete(id.as_str());
            app.notify(error.msg);
            Task::none()
        }
        How::RecoveryFork => {
            app.notify(error.msg);
            read_stored(app)
        }
        How::Resumed => {
            unsend(app, &id);
            if let Some(delivery) = take_draft_delivery(app, &id) {
                return delivery.reject_before_send(app, &id, error.msg);
            }
            let Some(prompt) = prompt else {
                app.notify(error.msg);
                return Task::none();
            };
            if app.sessions.get(id.as_str()).is_some_and(Session::is_delegated) {
                return super::undelivered(app, &id, prompt, error.msg);
            }
            let continued = match error.code {
                Errc::Unsupported | Errc::Parse => format!("Can't resume this session ({error}); continuing in a new session"),
                Errc::NotFound => "This session's harness history is gone; continuing in a new session".to_owned(),
                _ if error.msg.contains("not found") => "This session's harness history is gone; continuing in a new session".to_owned(),
                _ => return super::undelivered(app, &id, prompt, error.msg),
            };
            app.notify(continued);
            let cwd = &app.shell.workspace.cwd;
            let folder = app.sessions.get(id.as_str()).and_then(Session::cwd).filter(|folder| folder.is_dir() && folder != cwd);
            let moved = folder.map_or_else(Task::none, |folder| shell::workspace::set_folder(app, folder));
            Task::batch([moved, start(app, Some(prompt))])
        }
    }
}

pub(super) fn read_stored(app: &App) -> Task<Message> {
    let library = Arc::clone(&app.services.library);
    let read = async move { tokio::task::spawn_blocking(move || scan(&library)).await.unwrap_or_else(|error| (Vec::new(), vec![format!("Can't read sessions: {error}")], Vec::new())) };
    Task::perform(read, |(rows, problems, empty)| own(Msg::Stored { rows, problems, empty }))
}

pub fn scan(library: &Library) -> (Vec<(SessionId, Stored)>, Vec<String>, Vec<String>) {
    let (mut rows, mut problems, mut empty) = (Vec::new(), Vec::new(), Vec::new());
    let keeps_history = |dom: &Dom| turns(dom).next().is_some() || omgui_session::rewind::has_recovery_state(dom)
        || dom.root().is_some_and(|root| root.attr(omgui_core::attr::PARENT_SESSION).is_some());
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
            Ok(dom) => match SessionSummary::from_dom(&dom).filter(|_| keeps_history(&dom)) {
                Some(summary) => rows.push((SessionId::from(info.id), Stored::of(&dom, summary))),
                None => empty.push(info.id),
            },
            Err(error) => problems.push(format!("Session {} can't be read: {error}", info.id)),
        }
    }
    (rows, problems, empty)
}

pub fn stored(app: &mut App, rows: Vec<(SessionId, Stored)>, mut problems: Vec<String>, empty: Vec<String>) {
    let closed = empty.into_iter().filter(|id| app.sessions.get(id).is_none());
    problems.extend(closed.filter_map(|id| app.services.library.delete(&id).err().map(|error| format!("Can't delete empty session {id}: {error}"))));
    let open = &app.sessions.open;
    let rows: Vec<_> = rows.into_iter().filter(|(id, _)| !open.get(id).is_some_and(Session::is_local)).collect();
    app.sessions.stored.extend(rows);
    if !problems.is_empty() { app.notify(problems.join("; ")) }
    shell::sidebar::reorder(app);
}

pub fn read_turns(app: &mut App, ids: Vec<SessionId>) -> Task<Message> {
    let wanted: Vec<(SessionId, bool)> = ids.into_iter().map(|id| match app.sessions.get_mut(id.as_str()) {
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
                seqs.iter().map(|&(node, seq)| (node, seq, dom.as_ref().and_then(|dom| omgui_contracts::session::turn_prompt(dom, node)).unwrap_or_default())).collect()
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


#[cfg(test)]
mod tests {
    use super::parse_shell_command;

    #[tokio::test]
    async fn rewind_launch_holds_the_installation_until_the_adapter_is_ready() {
        use omgui_contracts::harness::SessionConfig;
        use omgui_updater::{TurnGate, Updater, UpdaterConfig, default_products};

        let root = tempfile::tempdir().unwrap();
        let products = default_products(semver::Version::new(1, 0, 0));
        let updater = Updater::open(UpdaterConfig::new(root.path(), products)).unwrap();
        let turns = TurnGate::default();
        let (ready, wait_ready) = tokio::sync::oneshot::channel();
        let launch = super::launch_session(Some((updater.clone(), "omp".into())), SessionConfig::default(), |_| async {
            wait_ready.await.unwrap();
            Ok(())
        });
        let mut launch = std::pin::pin!(launch);
        assert!(futures::poll!(&mut launch).is_pending());
        let mut update = std::pin::pin!(updater.swap("omp", &turns));
        assert!(futures::poll!(&mut update).is_pending(), "activation raced the adapter handshake");

        ready.send(()).unwrap();
        launch.await.unwrap();
        // No update was staged. Reaching that check proves activation acquired the lease.
        assert!(matches!(futures::poll!(&mut update), std::task::Poll::Ready(Err(_))));
    }

    #[test]
    fn new_access_retires_the_omp_binding_after_confirmed_or_rejected_rewinds() {
        use omgui_contracts::harness::{Prompt, RewindBinding, RewindReceipt};
        use omgui_session::rewind as journal;

        use crate::{app::App, settings::harness::set_access};
        use crate::sessions::{Msg, rewind::Finished, turns};

        for confirmed in [true, false] {
            let mut test = App::test("omp");
            let caps = omgui_contracts::harness::Capabilities::builder().features(&[omgui_contracts::harness::Feature::SubagentMessages]).build();
            test.app.services.harnesses.add_adapter(std::sync::Arc::new(test.harness.clone().capabilities(caps)), "OMP", true, None, None);
            let access = set_access(&mut test.app, "yolo".into());
            test.run(access);
            let id = omgui_bus::SessionId::from(test.session("an earlier prompt"));
            let child = omgui_bus::SessionId::from(format!("subagent:{id}:worker"));
            let open = crate::panels::subagents::open_child(&mut test.app, "worker".into());
            test.run(open);
            assert!(crate::sessions::can_send(&test.app, Some(&child)).is_ok());
            let live = test.app.services.library.live(id.as_str()).unwrap();
            let dom = live.writer.with_dom(omgui_core::Dom::clone);
            let turn = turns(&dom).next().unwrap().id;
            let target = crate::sessions::branch::target_user(&dom, turn).unwrap().id;
            let operation = journal::begin(&live, dom.seq(), target, "an earlier prompt").unwrap();
            let session = test.app.sessions.get_mut(id.as_str()).unwrap();
            let old = session.harness.as_ref().unwrap().clone();
            session.rewinding = true;

            let access = set_access(&mut test.app, "always-ask".into());
            test.run(access);
            assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.contains("pending")));
            let early_callback = crate::sessions::maybe_restart(&mut test.app, &id);
            test.run(early_callback);
            let session = test.app.sessions.get(id.as_str()).unwrap();
            assert!(session.restart_for_access);
            assert!(std::sync::Arc::ptr_eq(session.harness.as_ref().unwrap(), &old));

            assert!(crate::sessions::can_send(&test.app, Some(&child)).is_err());
            let send = crate::sessions::send(&mut test.app, child.clone(), Prompt { text: "blocked".into(), ..Prompt::default() });
            test.run(send);
            assert!(test.harness.seen().child_messages.is_empty());

            let result = if confirmed {
                let receipt = RewindReceipt {
                    binding: RewindBinding { session_id: id.to_string(), operation_id: operation.to_string(), target },
                    editor_text: "an earlier prompt".into(),
                    root_attrs: Vec::new(),
                };
                journal::confirm(&live, operation, &receipt).unwrap();
                Finished::Recover { retire: false, reason: None }
            } else {
                journal::reject(&live, operation).unwrap();
                Finished::Rejected { reason: "declined".into(), checkpoint: None }
            };
            if !confirmed {
                let deactivate = super::activate(&mut test.app, None);
                test.run(deactivate);
            }
            test.send(super::own(Msg::Rewound { session: id.clone(), writer: live.writer.clone(), result }));
            let session = test.app.sessions.get(id.as_str()).unwrap();
            assert_eq!(session.rewind_block(), None, "confirmed={confirmed}, journal={:?}", journal::recover(&live));
            assert!(!session.busy(), "confirmed={confirmed}");
            assert!(!session.restart_for_access, "confirmed={confirmed}");
            assert!(session.harness.is_none(), "confirmed={confirmed}");

            let send = super::send(&mut test.app, id, Prompt { text: "the next prompt".into(), ..Prompt::default() });
            test.run(send);
            let seen = test.harness.seen();
            assert_eq!(seen.configs.len(), 2);
            assert_eq!(seen.configs[0].approval_mode.as_deref(), Some("yolo"));
            assert_eq!(seen.configs[1].approval_mode.as_deref(), Some("always-ask"));
            assert_eq!(seen.prompts, ["an earlier prompt", "the next prompt"]);
            assert!(crate::sessions::can_send(&test.app, Some(&child)).is_ok());
            let send = crate::sessions::send(&mut test.app, child, Prompt { text: "new binding".into(), ..Prompt::default() });
            test.run(send);
            assert_eq!(test.harness.seen().child_messages, [("worker".into(), "new binding".into())]);
        }
    }

    #[test]
    fn new_access_applies_to_the_prompt_waiting_for_an_earlier_launch() {
        use omgui_contracts::harness::Prompt;

        use crate::{app::App, settings::harness::set_access};

        let mut test = App::test("omp");
        let access = set_access(&mut test.app, "yolo".into());
        test.run(access);
        let launch = super::start(&mut test.app, Some(Prompt { text: "first prompt".into(), ..Prompt::default() }));
        let access = set_access(&mut test.app, "always-ask".into());
        test.run(access);
        test.run(launch);

        let seen = test.harness.seen();
        assert_eq!(seen.configs.len(), 2);
        assert_eq!(seen.configs[0].approval_mode.as_deref(), Some("yolo"));
        assert_eq!(seen.configs[1].approval_mode.as_deref(), Some("always-ask"));
        assert_eq!(seen.prompts, ["first prompt"]);
    }

    #[test]
    fn shell_prefix_parsing() {
        let cases = [
            ("!ls -la", Some(("ls -la", false))),
            ("!  git status ", Some(("git status", false))),
            ("!!echo secret", Some(("echo secret", true))),
            ("!!  pwd ", Some(("pwd", true))),
            ("!", None),
            ("!!", None),
            ("hello", None),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_shell_command(input), expected, "{input}");
        }
    }
}
