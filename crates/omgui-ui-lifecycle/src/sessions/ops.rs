use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_session::harness::StateAccess as _;
use omgui_ui_session::harness::{clear_launch_mode, launch_mode};
use std::path::Path;
use std::sync::{Arc, Weak};

use iced::Task;
use iced::futures::FutureExt as _;
use omgui_bus::{Listing, SessionId, SessionWriter};
use omgui_contracts_harness::{CacheWarming, Feature, HarnessSession, InterruptMode, Prompt, QueueMode, SessionConfig, SessionEvent, SessionOption, SessionState};
use omgui_core::{Dom, DomWriter, Draft, JobStatus, PatchSink, SessionMode, attr};
use omgui_util::error::{Errc, Error};

use super::{Change, Feed, How, Msg, Session, Source, Spawn, Started, Stored, Target, TurnRows, apply, derive, hooks, new_session_id, react, turns};
use omgui_ui_core::app::{App, Message, fallible};
use omgui_ui_core::shell;

fn own(msg: Msg) -> Message { Message::from(msg) }

fn session_config(app: &mut App, session: &SessionId, harness: &str, resume: bool, dom: Option<&Dom>) -> (SessionConfig, Option<super::Events>) {
    app.read_config("settings, starting the session on the defaults");
    let capabilities = app.services.harnesses.adapter(harness).map(|a| a.capabilities()).unwrap_or_default();
    let mut config = super::config(app, &Target { session, harness, capabilities: capabilities.clone(), resume }, dom);
    let events = (config.delegated_access.is_none() && (capabilities.has(Feature::SessionExtras) || capabilities.has(Feature::NativeTitles))).then(|| {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        config.session_events = Some(sender);
        super::Events::new(receiver)
    });
    app.sessions_mut().starting_hooks = hooks::start(app, &mut config, harness);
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
    omgui_ui_session::hooks::transition_failed(app, &notice);
    app.notify(notice);
    prompt.map_or_else(Task::none, |prompt| omgui_ui_session::hooks::unsent_prompt(app, key, prompt))
}

pub fn start(app: &mut App, prompt: Option<Prompt>) -> Task<Message> { start_session(app, prompt, false) }

pub fn start_from_center(app: &mut App, prompt: Option<Prompt>) -> Task<Message> { start_session(app, prompt, true) }

fn start_session(app: &mut App, prompt: Option<Prompt>, from_center: bool) -> Task<Message> {
    if app.shell.workspace.project.as_deref().is_some_and(|project| app.shell.sidebar.renaming_project(project)) {
        return refuse(app, None, "Wait for the project rename to finish".to_owned(), prompt);
    }
    if app.sessions().starting.is_some() { return refuse(app, None, "A session is already starting".to_owned(), prompt) }
    let Some(harness) = app.harness().default.clone() else { return refuse(app, None, "No harness is available on this machine".to_owned(), prompt) };
    let Some(adapter) = app.services.harnesses.runnable(&harness) else {
        let label = app.services.harnesses.label(&harness).to_owned();
        return refuse(app, None, format!("{label} is unavailable"), prompt);
    };
    let mode = from_center.then(|| launch_mode(app, &harness)).flatten();
    if mode == Some(SessionMode::Plan) && let Some(reason) = super::plan::launch_plan_block(app, &harness) {
        return refuse(app, None, reason.to_owned(), prompt);
    }
    let native_mode = super::plan::native(app, &harness);
    let app_plan = !native_mode && mode == Some(SessionMode::Plan);
    let id = new_session_id();
    let writer = match app.services.library.create(&id) {
        Ok(live) => live.writer,
        Err(error) => {
            omgui_ui_session::hooks::start_failed(app);
            return refuse(app, None, format!("Can't create session {id}: {error}"), prompt);
        }
    };
    let id = SessionId::from(id);
    let mut session = Session::new(Source::Local, Some(Arc::clone(&writer)), Dom::new());
    session.sent = prompt.is_some();
    omgui_ui_session::hooks::starting(app, from_center, session.sent);
    app.sessions_mut().open.insert(id.clone(), session);
    app.sessions_mut().starting = Some(id.clone());
    let attempt = omgui_ui_session::hooks::session_starting(app);
    app.shell.notice = None;
    let (mut config, events) = session_config(app, &id, &harness, false, None);
    if native_mode && mode.is_some() { config.mode = mode; }
    let access = omgui_ui_session::harness::configured_access(app, &harness).cloned();
    let updater = omgui_ui_session::hooks::installation(app, &harness);
    Task::perform(launch_session(updater, config, async move |config| {
        let binding = adapter.start(config, writer.clone()).await?;
        if app_plan {
            let dom = writer.with_dom(Dom::clone);
            if let Err(error) = omgui_session::plan::begin(&dom, writer.as_ref()) {
                let _ = binding.shutdown().await;
                return Err(Error::new(error.code, format!("Can't start in Plan mode: {error}")));
            }
        }
        Ok(Arc::from(binding))
    }), move |result| {
        own(Msg::Started { id: id.clone(), attempt, how: How::New, prompt: prompt.clone(), events: events.clone(), access: access.clone(), launch_mode: mode, result })
    })
}

pub fn spawn(app: &mut App, spawn: Spawn) -> Task<Message> {
    spawn_with(app, spawn, How::Spawned)
}

pub(super) fn spawn_recovery_fork(app: &mut App, spawn: Spawn) -> Task<Message> {
    spawn_with(app, spawn, How::RecoveryFork)
}

fn spawn_with(app: &mut App, spawn: Spawn, how: How) -> Task<Message> {
    if app.sessions().starting.is_some() {
        app.notify("A session is already starting");
        return Task::none();
    }
    let Spawn { id, harness, start, prompt, delegated } = spawn;
    app.sessions_mut().starting = Some(id.clone());
    let attempt = omgui_ui_session::hooks::session_starting(app);
    let (config, how, events) = match delegated {
        Some((mut config, parent)) => {
            let capabilities = app.services.harnesses.adapter(&harness).map(|a| a.capabilities()).unwrap_or_default();
            omgui_ui_session::hooks::contribute_delegated(app, &mut config, &Target { session: &id, harness: &harness, capabilities, resume: false }, Some(parent));
            (config, How::Delegated, None)
        }
        None => {
            let (config, events) = session_config(app, &id, &harness, false, None);
            (config, how, events)
        }
    };
    let access = omgui_ui_session::harness::configured_access(app, &harness).cloned();
    let updater = omgui_ui_session::hooks::installation(app, &harness);
    let renaming = app.shell.sidebar.rename.as_ref().is_some_and(|r| r.saving && matches!(r.target, shell::sidebar::RenameTarget::Project(_)));
    Task::perform(async move {
        if renaming { return Err(Error::new(Errc::Busy, "Wait for the project rename to finish")); }
        launch_session(updater, config, async move |config| start(config).await.map_err(|e| Error::new(Errc::Io, e))).await
    }, move |result| {
        own(Msg::Started { id: id.clone(), attempt, how, prompt: prompt.clone(), events: events.clone(), access: access.clone(), launch_mode: None, result })
    })
}

pub fn open(app: &mut App, id: SessionId) -> Task<Message> {
    match load(app, &id) {
        _ if app.sessions().is_active(id.as_str()) => {
            // Reopening the active session still reveals its chat over a full-screen view.
            app.shell.screen = None;
            Task::none()
        }
        Ok(()) => activate(app, Some(id)),
        Err(error) => {
            if omgui_ui_session::hooks::transition_failed(app, &error) { return Task::none() }
            Task::done(Message::Notice(error))
        }
    }
}

fn load(app: &mut App, id: &SessionId) -> Result<(), String> {
    if app.sessions().get(id.as_str()).is_some_and(Session::is_local) { return Ok(()) }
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
    app.sessions_mut().open.insert(id.clone(), Session::new(Source::Local, Some(live.writer.clone()), dom));
    drop(super::rewind::present(app, id, &live, rewind, None, false));
    Ok(())
}

pub fn release_worker(app: &mut App, id: &str) {
    let closed = if app.sessions().get(id).is_none() { app.services.library.close(id).map(drop) } else { Ok(()) };
    app.report(&format!("Can't close the worker session {id}"), closed);
}

pub fn open_copy(app: &mut App, id: &str, title: Option<String>) -> Result<(SessionId, Task<Message>), String> {
    let key = SessionId::from(id);
    if app.sessions().get(id).is_some() { return Ok((key, Task::none())) }
    let library = &app.services.library;
    let known = library.store().list().is_ok_and(|list| list.iter().any(|l| matches!(l, Listing::Session(info) if info.id == id)));
    let path = std::path::PathBuf::from(id);
    let unreadable = |error: omgui_util::error::Error| format!("Can't open the subagent's transcript: {error}");
    let dom = if known {
        library.load(id).map(Arc::unwrap_or_clone).map_err(unreadable)?
    } else if !path.is_file() {
        return Err(format!("The subagent's session {id} isn't on this machine"));
    } else {
        let adapter = app.sessions().active().and_then(Session::harness_id).and_then(|h| app.services.harnesses.adapter(h));
        let (adapter, sink) = (adapter.ok_or("The parent session's harness isn't supported here")?, omgui_core::MemorySink::new());
        adapter.import(&path, &sink).map_err(unreadable)?;
        sink.dom()
    };
    app.sessions_mut().open.insert(key.clone(), Session::new(Source::Copy { title }, None, dom));
    let loaded = react(app, &Change::Loaded(key.clone()));
    Ok((key, loaded))
}

pub fn load_child(app: &mut App, key: &SessionId, parent: &SessionId, dom: Dom) -> Task<Message> {
    let session = app.sessions_mut().open.entry(key.clone()).or_insert_with(|| Session::new(Source::Child { parent: parent.clone() }, None, Dom::new()));
    session.dom = dom;
    react(app, &Change::Loaded(key.clone()))
}

#[doc(hidden)]
pub fn activate(app: &mut App, id: Option<SessionId>) -> Task<Message> {
    if app.sessions().active != id {
        app.sessions_mut().active = id.clone();
        omgui_ui_session::hooks::context_changed(app);
    }
    react(app, &Change::Activated(id))
}

pub fn parse_shell_command(text: &str) -> Option<(&str, bool)> {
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
    app.sessions().active().and_then(|s| s.harness.as_ref()).is_some_and(|h| app.services.harnesses.has(h.harness(), feature))
}

pub(super) fn rename_active(app: &mut App, name: &str) -> Task<Message> {
    let name = name.trim();
    if name.is_empty() {
        app.notify("Name the session: /rename <name>");
        return Task::none();
    }
    let Some(id) = app.sessions().active.clone() else { return Task::none() };
    rename(app, &id, name)
}

pub fn rename(app: &mut App, id: &SessionId, name: &str) -> Task<Message> {
    let name = name.trim();
    let session = app.sessions().get(id.as_str());
    if omgui_ui_session::sessions::remote::is_remote(id.as_str()) || session.is_some_and(|s| !s.is_local()) {
        app.notify("Can't rename a read-only session");
        return Task::none();
    }
    let Some(session) = session else { return rename_unopened(app, id.clone(), name.to_owned()) };
    if let Some(reason) = session.rewind_block() { return refuse(app, None, reason.to_owned(), None) }

    let harness = session.live_harness().cloned();
    if let Some(native) = harness.as_ref().filter(|h| h.publishes_rename()) {
        return super::title::rename(app, id.clone(), Arc::clone(native), name.to_owned(), None);
    }

    let Some(writer) = session.writer.clone() else {
        app.notify("Can't rename a read-only session");
        return Task::none();
    };
    let renamed = store_title(&writer, name, |harness_id| {
        harness.is_none() && app.services.harnesses.has(harness_id, Feature::NativeTitles)
    });
    if app.report("Can't rename session", renamed).is_none() { return Task::none(); }
    let Some(harness) = harness else { return Task::none() };
    let name = name.to_owned();
    fallible(async move {
        match harness.rename(name).await {
            Err(error) if error.code == Errc::Unsupported => Ok(()),
            other => other,
        }
    })
}

fn store_title(writer: &SessionWriter, name: &str, native_titles: impl FnOnce(&str) -> bool) -> omgui_util::error::Result<()> {
    let (root, offline) = writer.with_dom(|dom| {
        let root = dom.root().ok_or_else(|| Error::new(Errc::Closed, "The session has no root"))?;
        Ok::<_, Error>((root.id, root.str_attr(attr::HARNESS).is_some_and(native_titles)))
    })?;
    if offline {
        super::title::store_offline(writer, name)
    } else {
        writer.commit(Draft::set(root, attr::TITLE, name)).map(drop)
    }
}

fn rename_unopened(app: &App, id: SessionId, name: String) -> Task<Message> {
    let library = Arc::clone(&app.services.library);
    let native: Vec<_> = app.services.harnesses.list.iter()
        .filter(|h| h.adapter.capabilities().has(Feature::NativeTitles)).map(|h| h.id.clone()).collect();
    let target = id.clone();
    let rename = async move {
        tokio::task::spawn_blocking(move || {
            library.edit(target.as_str(), |writer| store_title(writer, &name, |h| native.iter().any(|id| id == h)))?;
            Ok(name)
        }).await?
    };
    Task::perform(rename, move |result: omgui_util::error::Result<String>| own(Msg::RenamedStored(id.clone(), result.map_err(|error| error.to_string()))))
}

pub(super) fn clear_context(app: &mut App) -> Task<Message> {
    if let Some(reason) = app.sessions().active().and_then(Session::rewind_block) { return refuse(app, None, reason.to_owned(), None) }
    let Some(harness) = app.sessions().active().and_then(|s| s.harness.clone()) else {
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
    if let Some(reason) = app.sessions().active().and_then(Session::rewind_block) { return refuse(app, None, reason.to_owned(), None) }
    let Some(&(_, _, option)) = supported_options(app).find(|&&(key, ..)| key == arg) else { return Task::none() };
    let Some(harness) = app.sessions().active().and_then(|s| s.harness.clone()) else { return Task::none() };
    fallible(async move { harness.set_option(option).await })
}

pub(super) fn send(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> {
    send_prompt(app, id, prompt, None)
}

pub fn reserve_notice(app: &mut App, id: &SessionId) -> Result<omgui_contracts_harness::NoticeSender, Task<Message>> {
    use omgui_contracts_harness::NoticeAdmission;
    let session = app.sessions().get(id.as_str()).ok_or_else(Task::none)?;
    if session.waiting_to_notify || session.binding_send_block().is_some() { return Err(Task::none()); }
    let harness = session.live_harness().cloned().ok_or_else(Task::none)?;
    if super::plan::prepare_send(app, id).is_some() { return Err(Task::none()); }
    let binding = Arc::downgrade(&harness);
    match harness.reserve_notice() {
        NoticeAdmission::Ready(send) => Ok(send),
        NoticeAdmission::Wait(ready) => {
            if let Some(session) = app.sessions_mut().get_mut(id.as_str()) { session.waiting_to_notify = true; }
            let id = id.clone();
            Err(Task::perform(ready, move |()| own(Msg::NoticeReady(id.clone(), binding.clone()))))
        }
    }
}

/// The interop queue has already reserved this parent's turn. Keep notice failures out of the editor.
pub fn send_notice(app: &mut App, id: SessionId, mut prompt: Prompt, send: omgui_contracts_harness::NoticeSender) -> Task<Message> {
    let Some(session) = app.sessions_mut().get_mut(id.as_str()) else { return Task::none() };
    let Some(harness) = session.live_harness().cloned() else { return Task::none() };
    session.sent = true;
    if !session.is_delegated() { super::before_send(app, &id, &mut prompt); }
    let binding = Arc::downgrade(&harness);
    let delegated = omgui_ui_session::sessions::delegation::DelegatedSend::begin(app, id.as_str());
    Task::future(async move {
        send(prompt).await.err().map(|error| own(Msg::NoticeFailed(id, binding, delegated, error.msg)))
    }).and_then(Task::done)
}

pub fn send_recovered(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> {
    match super::rewind::prepare_delivery(app, &id, &prompt.text) {
        Ok(delivery) => send_prompt(app, id, prompt, Some(delivery)),
        Err(error) => refuse(app, Some(&id), error.msg, Some(prompt)),
    }
}

/// Whether a prompt is a slash command omp runs itself. Its RPC dispatch executes the advertised skill,
/// builtin, extension, custom and file commands from prompt text, so those go verbatim without wrappers.
fn is_native_command(dom: &omgui_core::Dom, text: &str) -> bool { omgui_ui_session::sessions::native_command(dom, text) }

fn send_prompt(app: &mut App, id: SessionId, mut prompt: Prompt, delivery: Option<omgui_ui_session::sessions::rewind::Delivery>) -> Task<Message> {
    let Some(session) = app.sessions().get(id.as_str()) else { return start(app, Some(prompt)) };
    let restart_for_access = session.restart_for_access;
    if let Some(reason) = session.binding_send_block().or_else(|| super::plan::prepare_send(app, &id)) {
        if restart_for_access && let Some(retire) = retire_for_access(app, &id) {
            let send = send_prompt(app, id, prompt, delivery);
            return Task::batch([retire, send]);
        }
        return match delivery {
            Some(delivery) => super::rewind::reject_before_send(delivery, app, &id, reason.to_owned()),
            None => refuse(app, Some(&id), reason.to_owned(), Some(prompt)),
        };
    }
    if let Err(reason) = omgui_ui_session::hooks::reserve_delegated_turn(app, id.as_str()) {
        return match delivery {
            Some(delivery) => super::rewind::reject_before_send(delivery, app, &id, reason.to_owned()),
            None => refuse(app, Some(&id), reason.into(), Some(prompt)),
        };
    }
    let session = app.sessions_mut().get_mut(id.as_str()).expect("the session remains open");
    session.sent = true;
    let Some(harness) = session.live_harness().cloned() else {
        if delivery.is_some() { session.draft_delivery = delivery; }
        return resume(app, id, Some(prompt));
    };
    let binding = Arc::downgrade(&harness);
    let original = prompt.clone();
    let delegated = session.is_delegated();
    let native = !delegated && is_native_command(&session.dom, &prompt.text);
    let shell = (!delegated && app.services.harnesses.has(harness.harness(), Feature::Shell))
        .then(|| parse_shell_command(prompt.text.trim()).map(|(command, exclude)| (command.to_owned(), exclude)))
        .flatten();
    let recovered_rename = delivery.is_some() && harness.is_recovered_rename(&prompt);
    if !delegated && !native && shell.is_none() && !recovered_rename { super::before_send(app, &id, &mut prompt); }
    let shell_command = shell.is_some();
    let delegated_send = omgui_ui_session::sessions::delegation::DelegatedSend::begin(app, id.as_str());
    match delivery {
        Some(mut delivery) => {
            delivery.delegated_send = delegated_send;
            use omgui_contracts_harness::RecoveredInput;
            let input = match shell {
                Some((command, exclude)) => RecoveredInput::Shell { command, exclude },
                None => RecoveredInput::Prompt(prompt),
            };
            let rename = recovered_rename.then(|| super::title::begin(app.sessions_mut().get_mut(id.as_str()).expect("the open session"), &harness));
            let attempt = delivery.clone();
            let pending = rename.clone();
            Task::perform(async move {
                super::rewind::send_delivery(&attempt, harness.deliver_recovered(input)).await?;
                if let Some(operation) = pending { super::title::acknowledge(&operation)?; }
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

fn missing_resume_folder(folder: &Path) -> Option<String> {
    (!folder.is_dir()).then(|| format!("Can't resume this session: its folder is unavailable ({})", folder.display()))
}

pub fn resume(app: &mut App, id: SessionId, prompt: Option<Prompt>) -> Task<Message> {
    if let Some(reason) = app.sessions().get(id.as_str()).and_then(Session::rewind_block) {
        return refuse(app, Some(&id), reason.to_owned(), prompt);
    }
    if app.sessions().starting.is_some() {
        unsend(app, &id);
        let reason = "A session is already starting".to_owned();
        if let Some(delivery) = take_draft_delivery(app, &id) { return super::rewind::reject_before_send(delivery, app, &id, reason); }
        return refuse(app, Some(&id), reason, prompt);
    }
    let (sessions, services) = app.state_with_services::<super::State>();
    let Some(session) = sessions.get_mut(id.as_str()) else { return Task::none() };
    if let Some(reason) = session.cwd_attr().map(Path::new).and_then(missing_resume_folder) {
        unsend(app, &id);
        if let Some(delivery) = take_draft_delivery(app, &id) { return super::rewind::reject_before_send(delivery, app, &id, reason); }
        return refuse(app, Some(&id), reason, prompt);
    }
    let harness = session.harness_id().map(str::to_owned);
    let (Some(harness), Some(adapter)) = (harness.clone(), harness.as_deref().and_then(|h| services.harnesses.runnable(h))) else {
        let delegated = session.is_delegated();
        unsend(app, &id);
        if let Some(delivery) = take_draft_delivery(app, &id) {
            return super::rewind::reject_before_send(delivery, app, &id, "This session's harness isn't available here".to_owned());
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
        if let Some(delivery) = take_draft_delivery(app, &id) { return super::rewind::reject_before_send(delivery, app, &id, reason); }
        return refuse(app, Some(&id), reason, prompt);
    };
    let dictated = session.dictation.is_some();
    let retired = if session.harness.is_some() { detach_harness(session) } else { None };
    // A retired harness may still hold the microphone; release it through the guarded path.
    if dictated && let Some(old) = &retired { omgui_ui_session::hooks::dictation_closing(app, old) }
    let retire = retired.map_or_else(Task::none, |harness| remember_retirement(app, &id, harness));
    let retiring = app.sessions().get(id.as_str()).and_then(|session| session.retiring.clone());
    let dom = sink.with_dom(Dom::clone);
    app.harness_mut().default = Some(harness.clone());
    app.sessions_mut().starting = Some(id.clone());
    let attempt = omgui_ui_session::hooks::session_starting(app);
    let (config, events) = session_config(app, &id, &harness, true, Some(&dom));
    let access = omgui_ui_session::harness::configured_access(app, &harness).cloned();
    let updater = omgui_ui_session::hooks::installation(app, &harness);
    let resumed = Task::perform(launch_session(updater, config, async move |config| {
        let dom = if let Some(retiring) = retiring {
            let _ = retiring.await;
            if sink.seq() == dom.seq() { dom } else { sink.with_dom(Dom::clone) }
        } else { dom };
        adapter.resume(config, &dom, sink as Arc<dyn PatchSink>).await.map(Arc::from)
    }), move |result| {
        own(Msg::Started { id: id.clone(), attempt, how: How::Resumed, prompt: prompt.clone(), events: events.clone(), access: access.clone(), launch_mode: None, result })
    });
    Task::batch([retire, resumed])
}

fn take_draft_delivery(app: &mut App, id: &SessionId) -> Option<omgui_ui_session::sessions::rewind::Delivery> {
    app.sessions_mut().get_mut(id.as_str())?.draft_delivery.take()
}

fn unsend(app: &mut App, id: &SessionId) { if let Some(session) = app.sessions_mut().get_mut(id.as_str()) { session.sent = false } }

fn has_binding(app: &App, id: &SessionId, binding: &Weak<dyn HarnessSession>) -> bool {
    app.sessions().get(id.as_str()).and_then(|session| session.harness.as_ref())
        .is_some_and(|harness| Weak::ptr_eq(binding, &Arc::downgrade(harness)))
}

pub(super) fn stop_subagents(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some(session) = app.sessions().get(id.as_str()) else { return Task::none() };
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
    tasks.extend(delegated.into_iter().map(|child| omgui_ui_session::hooks::cancel_delegation(app, id.as_str(), &child)));
    Task::batch(tasks)
}

pub fn interrupt(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some(harness) = app.sessions().get(id.as_str()).filter(|session| session.rewind_block().is_none()).and_then(Session::live_harness).cloned() else { return Task::none() };
    let binding = Arc::downgrade(&harness);
    let id = id.clone();
    Task::perform(async move { harness.interrupt().await.map_err(|e| e.msg) }, move |r| own(Msg::Interrupted(id.clone(), binding.clone(), r)))
}

pub fn close(app: &mut App, id: &str, delete: bool) -> Task<Message> { close_for(app, id, delete, None, false) }

pub fn replace(app: &mut App, id: &str, successor: Option<SessionId>, delete: bool) -> Task<Message> { close_for(app, id, delete, Some(successor), false) }

pub fn interrupt_and_close(app: &mut App, id: &str) -> Task<Message> { close_for(app, id, false, None, true) }

fn close_for(app: &mut App, id: &str, delete: bool, successor: Option<Option<SessionId>>, interrupt: bool) -> Task<Message> {
    if app.sessions().get(id).is_some_and(|session| session.rewinding) {
        return refuse(app, None, "Wait for the rewind to finish".to_owned(), None);
    }
    let journal = if let Some(writer) = app.sessions().get(id)
        .filter(|session| session.is_local() && (session.harness.is_some() || session.retiring.is_some()))
        .and_then(|session| session.writer.as_ref())
    {
        match app.services.library.defer_close(writer) {
            Ok(close) => Some(close),
            Err(error) => return refuse(app, None, format!("Can't close session {id}: {error}"), None),
        }
    } else {
        None
    };
    let id = SessionId::from(id);
    if app.sessions_mut().starting.take_if(|starting| *starting == id).is_some() {
        omgui_ui_session::hooks::session_cancelled(app);
    }
    let mut tasks = vec![omgui_ui_session::hooks::close_delegations(app, id.as_str())];
    if app.sessions().is_active(id.as_str()) { tasks.push(activate(app, None)); }
    let session = app.sessions_mut().open.remove(id.as_str());
    let local = session.as_ref().is_none_or(Session::is_local);
    if local && journal.is_none() {
        let closed = if delete { app.services.library.delete(id.as_str()) } else { app.services.library.close(id.as_str()).map(drop) };
        if app.report(&format!("Can't close session {id}"), closed).is_some() && delete {
            app.sessions_mut().stored.remove(&id);
        }
    }
    let Some(mut session) = session else {
        omgui_ui_session::hooks::forget_session(app, id.as_str());
        shell::sidebar::reorder(app);
        return Task::batch(tasks);
    };
    if let Some(summary) = session.summary.take().filter(|_| local && !delete) {
        app.sessions_mut().stored.insert(id.clone(), session.with_journal(|dom| Stored::of(dom, summary)));
    }
    let children: Vec<SessionId> = app.sessions().open.iter().filter(|(_, s)| matches!(&s.source, Source::Child { parent } if *parent == id)).map(|(key, _)| key.clone()).collect();
    for child in children {
        app.sessions_mut().open.remove(child.as_str());
        tasks.push(react(app, &Change::Closed(child)));
    }
    if let Some(successor) = successor { omgui_ui_session::hooks::succeeded(app, &id, successor.as_ref()) }
    tasks.push(react(app, &Change::Closed(id)));
    let harness = session.harness.take();
    if session.dictation.is_some() && let Some(harness) = &harness {
        // The dictation capture lives until its harness is torn down.
        omgui_ui_session::hooks::dictation_closing(app, harness);
    }
    if let Some(harness) = harness {
        tasks.push(release_session(app, harness, journal, delete, interrupt));
    } else if let (Some(journal), Some(retiring)) = (journal, session.retiring.take()) {
        let close = Arc::new(journal);
        tasks.push(Task::perform(retiring, move |_| own(Msg::CloseReady { close: close.clone(), delete, released: None })));
    }
    shell::sidebar::reorder(app);
    Task::batch(tasks)
}

pub fn delete(app: &mut App, id: &str) -> Task<Message> {
    let task = close(app, id, true);
    if app.shell.sidebar.pins.contains(id) {
        shell::sidebar::save_pin(app, false, id, false);
        shell::sidebar::reorder(app);
    }
    Task::batch([task, omgui_ui_session::hooks::tree_refresh(app)])
}

fn release(harness: Arc<dyn HarnessSession>) -> Task<Message> {
    fallible(async move { harness.shutdown().await })
}

/// Releases a harness whose session is gone and reports the teardown to the microphone guard.
fn release_closed(released: fn(usize, Option<String>) -> Message, harness: Arc<dyn HarnessSession>) -> Task<Message> {
    let instance = super::harness_instance(&harness);
    Task::perform(async move { harness.shutdown().await }, move |result| released(instance, result.err().map(|error| error.msg)))
}

fn release_session(app: &App, harness: Arc<dyn HarnessSession>, journal: Option<omgui_session::library::Closing>, delete: bool, interrupt: bool) -> Task<Message> {
    let released = omgui_ui_session::hooks::audio_released(app);
    let instance = super::harness_instance(&harness);
    let journal = journal.map(Arc::new);
    Task::perform(async move {
        if interrupt {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), harness.interrupt()).await;
        }
        let shutdown_error = harness.shutdown().await.err().map(|error| error.msg);
        (journal, shutdown_error)
    }, move |(journal, shutdown_error)| match journal {
        Some(close) => own(Msg::CloseReady { close, delete, released: Some((instance, shutdown_error)) }),
        None => released(instance, shutdown_error),
    })
}

pub fn restart_for_access(app: &mut App, adapter: &str) -> (bool, Task<Message>) {
    for session in app.sessions_mut().open.values_mut().filter(|s| s.is_local() && !s.is_delegated() && s.harness.as_ref().is_some_and(|h| h.harness() == adapter)) {
        session.restart_for_access = true;
    }
    let restart = app.sessions().active.clone().and_then(|id| retire_for_access(app, &id)).unwrap_or_else(Task::none);
    let pending = app.sessions().starting.is_some()
        || app.sessions().active().is_some_and(|s| s.rewind_block().is_some() || s.restart_for_access);
    (!pending, restart)
}

// Detach synchronously before another send can acquire the superseded binding.
pub(super) fn retire_for_access(app: &mut App, id: &SessionId) -> Option<Task<Message>> {
    let session = app.sessions_mut().get_mut(id.as_str())?;
    if !session.restart_for_access || session.rewind_block().is_some() || session.busy() || session.btw_running() || session.pending_renames > 0 {
        return None;
    }
    let dictated = session.dictation.is_some();
    let harness = detach_harness(session)?;
    if dictated { omgui_ui_session::hooks::dictation_closing(app, &harness) }
    Some(remember_retirement(app, id, harness))
}

fn remember_retirement(app: &mut App, id: &SessionId, harness: Arc<dyn HarnessSession>) -> Task<Message> {
    let released = omgui_ui_session::hooks::audio_released(app);
    let instance = super::harness_instance(&harness);
    let retiring = async move { harness.shutdown().await }.boxed().shared();
    app.sessions_mut().get_mut(id.as_str()).expect("the retiring session is open").retiring = Some(retiring.clone());
    Task::perform(retiring, move |result| released(instance, result.err().map(|error| error.msg)))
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
    session.btw_follow_up_draft.clear();
    session.interrupt_btw();
    session.harness.take()
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Feed(id, generation, feed) => feed_batch(app, id, generation, feed),
        Msg::Event(token, id, event) => {
            let Some(session) = app.sessions_mut().get_mut(id.as_str()).filter(|session| session.events_id() == Some(token)) else { return Task::none() };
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
                        tasks.push(omgui_ui_session::hooks::script_insert(app, &key, &text));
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
            let current = app.sessions_mut().get_mut(id.as_str()).filter(|session| session.events_id() == Some(token)).is_some();
            if current {
                match result {
                    Ok(records) => {
                        if let Some(session) = app.sessions_mut().get_mut(id.as_str()) { session.merge_btw(records) }
                    }
                    Err(error) => app.notify(format!("Can't read side questions: {error}")),
                }
            }
            Task::none()
        }
        Msg::QueueEnded(token, id) => {
            let Some(session) = app.sessions_mut().get_mut(id.as_str()).filter(|session| session.events_id() == Some(token)) else { return Task::none() };
            session.events = None;
            session.queue = super::Queue::default();
            let dictated = session.dictation.take().is_some();
            let harness = session.harness.clone();
            session.interrupt_btw();
            // The stream ending is not proof the process exited: shut down a harness that owns the microphone.
            // It stays on the session so a pending send's failure still settles against it; resume retires it.
            let Some(harness) = harness else { return Task::none() };
            if dictated { omgui_ui_session::hooks::dictation_closing(app, &harness); }
            let restart = super::maybe_restart(app, &id);
            if !has_binding(app, &id, &Arc::downgrade(&harness)) { return restart }
            if !dictated && !omgui_ui_session::hooks::audio_owns(app, &harness) { return restart }
            Task::batch([restart, release_closed(omgui_ui_session::hooks::audio_released(app), harness)])
        }
        Msg::Started { id, attempt, how, prompt, events, access, launch_mode, result } => {
            if !omgui_ui_session::hooks::current_session_attempt(app, attempt) {
                return result.map_or_else(|_| Task::none(), release);
            }
            let started_id = id.clone();
            omgui_ui_session::hooks::session_started(app, &id, move |app| started(app, started_id, how, prompt, events, access, launch_mode, result))
        }
        Msg::DraftSent { session, delivery, shell, rename, result } => {
            let completed_control = rename.is_some_and(|operation| super::title::finish(&operation, app, &session));
            if result.is_err() && let Some(hooks) = app.sessions_mut().get_mut(session.as_str()).and_then(|s| s.hooks.as_mut()) {
                hooks.clear_rules();
            }
            super::rewind::finish_delivery(delivery, app, &session, shell || completed_control, result)
        }
        Msg::Renamed(id, operation, result) => super::title::finished(app, &id, operation, result),
        Msg::RenamedStored(id, result) => {
            if let Some(name) = app.report("Can't rename session", result)
                && app.sessions().get(id.as_str()).is_none()
                && let Some(stored) = app.sessions_mut().stored.get_mut(&id)
            {
                stored.summary.title = name;
                shell::sidebar::reorder(app);
            }
            Task::none()
        }
        Msg::NoticeReady(id, binding) if has_binding(app, &id, &binding) => {
            app.sessions_mut().get_mut(id.as_str()).unwrap().waiting_to_notify = false;
            omgui_ui_session::hooks::release_delegation_results(app, &id)
        }
        Msg::NoticeFailed(id, binding, send, error) if has_binding(app, &id, &binding) => {
            let finish = send.is_some_and(|send| send.opens_current_turn(app, id.as_str()));
            unsend(app, &id);
            app.notify(error.clone());
            let delegation = if finish { omgui_ui_session::hooks::finish_delegation(app, id.as_str(), JobStatus::Error, error) } else { Task::none() };
            Task::batch([delegation, super::turn_ended(app, &id)])
        }
        Msg::Sent(_, _, _, Ok(())) => Task::none(),
        Msg::Sent(id, binding, prompt, Err(error)) if has_binding(app, &id, &binding) => super::undelivered(app, &id, prompt, error),
        Msg::DelegatedSendFailed(id, binding, send, prompt, error) if has_binding(app, &id, &binding) => {
            if !send.opens_current_turn(app, id.as_str()) {
                app.notify(error);
                return omgui_ui_session::hooks::unsent_prompt(app, Some(&id), prompt);
            }
            let delegation = omgui_ui_session::hooks::finish_delegation(app, id.as_str(), JobStatus::Error, error.clone());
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
                if let Some(session) = app.sessions_mut().get_mut(id.as_str()) { session.stop = false }
            }
            let open = |dom: &Dom| turns(dom).any(omgui_core::Node::is_open_turn);
            let settled = |s: &Session| s.harness.as_ref().is_some_and(|h| matches!(h.state(), SessionState::Idle | SessionState::Closed))
                && !open(&s.dom) && !s.with_journal(open);
            if !app.sessions().get(id.as_str()).is_some_and(settled) { return Task::none() }
            unsend(app, &id);
            super::turn_ended(app, &id)
        }
        Msg::CloseReady { close, delete, released } => {
            let writer = close.writer();
            let id = writer.session();
            if app.report(&format!("Can't close session {id}"), close.finish(delete)) == Some(true) {
                if delete {
                    app.sessions_mut().stored.remove(id);
                } else if let Some(stored) = writer.with_dom(|dom| omgui_contracts_base::session::SessionSummary::from_dom(dom).map(|summary| Stored::of(dom, summary))) {
                    app.sessions_mut().stored.insert(id.clone(), stored);
                }
                shell::sidebar::reorder(app);
            }
            let audio = released.map_or_else(Task::none, |(instance, error)| Task::done(omgui_ui_session::hooks::audio_released(app)(instance, error)));
            Task::batch([audio, omgui_ui_session::hooks::tree_refresh(app)])
        }
        Msg::Stored { rows, problems, empty } => {
            stored(app, rows, problems, empty);
            omgui_ui_session::hooks::tree_refresh(app)
        }
        Msg::Turns(read) => {
            turns_read(app, read);
            omgui_ui_session::hooks::tree_turns_read(app)
        }
        _ => Task::none(),
    }
}

fn feed_batch(app: &mut App, id: SessionId, generation: u64, feed: Feed) -> Task<Message> {
    let Some(session) = app.sessions_mut().get_mut(id.as_str()).filter(|s| s.feed_generation == generation) else { return Task::none() };
    let mut was_busy = session.busy();
    let mut tasks = Vec::new();
    match feed {
        Feed::Synced(dom) => {
            if session.dom.seq() == dom.seq() { return Task::none() }
            // An instant first reply can finish before the journal subscription attaches.
            let completed = turns(&dom).last().filter(|turn| session.sent && turn.str_attr(attr::STATUS) == Some("done")
                && session.dom.get(turn.id).and_then(|old| old.str_attr(attr::STATUS)) != Some("done")).map(|turn| turn.id);
            session.dom = Arc::unwrap_or_clone(dom);
            tasks.push(react(app, &Change::Loaded(id.clone())));
            if let Some(turn) = completed { tasks.push(hooks::advise(app, &id, turn)); }
        }
        Feed::Events(events) => {
            for event in events {
                let Some(session) = app.sessions_mut().get_mut(id.as_str()) else { break };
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
    let Some(session) = app.sessions_mut().get_mut(id.as_str()) else { return Task::batch(tasks) };
    if was_busy && !session.turn_busy() && !session.running() {
        session.sent = false;
        let done = omgui_ui_session::sessions::turn_status(&session.dom).is_none();
        if app.sessions().is_active(id.as_str()) {
            tasks.push(omgui_ui_session::hooks::diff_refresh(app));
        } else if done {
            app.shell.sidebar.done.insert(id.as_str().to_owned());
        }
        tasks.push(omgui_ui_session::hooks::files_refresh(app));
        tasks.push(super::turn_ended(app, &id));
    }
    Task::batch(tasks)
}

fn started(app: &mut App, id: SessionId, how: How, prompt: Option<Prompt>, events: Option<super::Events>, access: Option<omgui_settings::app::ApprovalPreference>, chosen_mode: Option<SessionMode>, result: Started) -> (Task<Message>, Result<(), String>) {
    app.sessions_mut().starting = None;
    let hooks = app.sessions_mut().starting_hooks.take();
    if how == How::Delegated && !omgui_ui_session::hooks::starting_delegation(app, id.as_str()) {
        omgui_ui_session::hooks::forget_session(app, id.as_str());
        let library = &app.services.library;
        let release = match result {
            Ok(harness) => {
                let journal = library.live(id.as_str()).map(|live| library.defer_close(&live.writer));
                let journal = journal.and_then(|result| app.report(&format!("Can't close session {id}"), result));
                release_session(app, harness, journal, false, false)
            }
            Err(_) => {
                let _ = library.close(id.as_str());
                Task::none()
            }
        };
        return (release, Err("parent_not_active".into()));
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
        omgui_ui_session::hooks::forget_session(app, id.as_str());
        let delegation = omgui_ui_session::hooks::finish_delegation(app, id.as_str(), JobStatus::Error, error.clone());
        return (Task::batch([release(harness), delegation]), Err(error));
    }
    // A permission change can arrive after the launch captured its config.
    let stale_access = how != How::Delegated && !app.sessions().get(id.as_str()).is_some_and(Session::is_delegated) && access.as_ref() != omgui_ui_session::harness::configured_access(app, harness.harness());
    if stale_access && chosen_mode.is_some() {
        let reason = "Access changed while starting. Send the draft again to use the new access.".to_owned();
        let failure = start_failed(app, id, how, prompt, Error::new(Errc::Rejected, reason.clone()));
        return (Task::batch([release(harness), failure]), Err(reason));
    }
    if chosen_mode.is_some() && launch_mode(app, harness.harness()) == chosen_mode {
        clear_launch_mode(app);
    }
    let Some(session) = app.sessions_mut().get_mut(id.as_str()) else {
        return (release(harness), Err(format!("Session {id} is no longer open")));
    };
    session.pending_renames = 0;
    session.waiting_to_notify = false;
    session.harness = Some(harness);
    session.retiring = None;
    session.restart_for_access = stale_access;
    if stale_access { session.sent = false }
    session.mcp_auth = Default::default();
    session.events = events;
    session.queue = super::Queue::default();
    session.hooks = hooks;
    session.btw.clear();
    session.btw_draft.clear();
    session.btw_target = None;
    session.btw_follow_up_draft.clear();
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
    if chosen_mode == Some(SessionMode::Plan) { super::plan::restore(app, &id); }
    let follow = match how {
        How::New if omgui_ui_session::hooks::pending_center_send(app) => app.sessions().active.is_none(),
        How::Resumed => false,
        _ => true,
    };
    let retire = retire_for_access(app, &id).unwrap_or_else(Task::none);
    let presentation = if follow && !app.sessions().is_active(id.as_str()) {
        activate(app, Some(id.clone()))
    } else {
        react(app, &Change::Loaded(id.clone()))
    };
    let mut tasks = vec![retire, presentation];
    if how == How::Resumed
        && let Some((title, h)) = app.sessions().get(id.as_str()).and_then(|s| Some((s.dom.root()?.str_attr(attr::TITLE)?.to_owned(), s.harness.clone()?)))
        && !h.publishes_rename()
    {
        tasks.push(fallible(async move { match h.rename(title).await { Err(e) if e.code == Errc::Unsupported => Ok(()), other => other } }));
    } else if how != How::Resumed {
        omgui_ui_session::hooks::started(app, &id);
        tasks.extend([omgui_ui_session::hooks::files_refresh(app), omgui_ui_session::hooks::diff_refresh(app)]);
    }
    tasks.extend(prompt.map(|prompt| {
        let delivery = take_draft_delivery(app, &id);
        send_prompt(app, id.clone(), prompt, delivery)
    }));
    if how == How::Resumed { tasks.push(omgui_ui_session::hooks::release_delegation_results(app, &id)); }
    if !stale_access { tasks.extend(history) }
    (Task::batch(tasks), Ok(()))
}

fn start_failed(app: &mut App, id: SessionId, how: How, prompt: Option<Prompt>, error: Error) -> Task<Message> {
    omgui_ui_session::hooks::forget_session(app, id.as_str());
    app.sessions_mut().branching.take_if(|(pending, _)| pending == &id);
    omgui_ui_session::hooks::audio_start_failed(app, &id);
    match how {
        How::New => {
            app.sessions_mut().open.remove(id.as_str());
            let closed = app.services.library.delete(id.as_str()).err().map(|closed| format!("; Can't close session {id}: {closed}"));
            app.notify(format!("{}{}", error.msg, closed.unwrap_or_default()));
            app.harness_mut().default = app.sessions().active().and_then(Session::harness_id).map(str::to_owned).or(app.harness_mut().default.take());
            omgui_ui_session::hooks::start_failed(app);
            prompt.map_or_else(Task::none, |prompt| omgui_ui_session::hooks::unsent_prompt(app, None, prompt))
        }
        How::Delegated => {
            let _ = app.services.library.delete(id.as_str());
            omgui_ui_session::hooks::finish_delegation(app, id.as_str(), JobStatus::Error, error.msg)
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
                return super::rewind::reject_before_send(delivery, app, &id, error.msg);
            }
            let Some(prompt) = prompt else {
                app.notify(error.msg);
                return Task::none();
            };
            if app.sessions().get(id.as_str()).is_some_and(Session::is_delegated) {
                return super::undelivered(app, &id, prompt, error.msg);
            }
            let continued = match error.code {
                Errc::Unsupported | Errc::Parse => format!("Can't resume this session ({error}); continuing in a new session"),
                Errc::NotFound => "This session's harness history is gone; continuing in a new session".to_owned(),
                _ if error.msg.contains("not found") => "This session's harness history is gone; continuing in a new session".to_owned(),
                _ => return super::undelivered(app, &id, prompt, error.msg),
            };
            let folder = app.sessions().get(id.as_str()).and_then(Session::cwd);
            if let Some(reason) = folder.as_deref().and_then(missing_resume_folder) {
                return refuse(app, Some(&id), reason, Some(prompt));
            }
            app.notify(continued);
            let moved = folder.filter(|folder| *folder != app.shell.workspace.cwd)
                .map_or_else(Task::none, |folder| shell::workspace::set_folder(app, folder));
            Task::batch([moved, start(app, Some(prompt))])
        }
    }
}

pub(super) fn read_stored(app: &App) -> Task<Message> {
    let library = Arc::clone(&app.services.library);
    let read = async move { tokio::task::spawn_blocking(move || omgui_ui_session::sessions::scan(&library)).await.unwrap_or_else(|error| (Vec::new(), vec![format!("Can't read sessions: {error}")], Vec::new())) };
    Task::perform(read, |(rows, problems, empty)| own(Msg::Stored { rows, problems, empty }))
}

pub fn stored(app: &mut App, rows: Vec<(SessionId, Stored)>, mut problems: Vec<String>, empty: Vec<String>) {
    let closed = empty.into_iter().filter(|id| app.sessions().get(id).is_none());
    problems.extend(closed.filter_map(|id| app.services.library.delete(&id).err().map(|error| format!("Can't delete empty session {id}: {error}"))));
    let open = &app.sessions().open;
    let rows: Vec<_> = rows.into_iter().filter(|(id, _)| !open.get(id).is_some_and(Session::is_local)).collect();
    app.sessions_mut().stored.extend(rows);
    if !problems.is_empty() { app.notify(problems.join("; ")) }
    shell::sidebar::reorder(app);
}

pub fn read_turns(app: &mut App, ids: Vec<SessionId>) -> Task<Message> {
    let wanted: Vec<(SessionId, bool)> = ids.into_iter().map(|id| match app.sessions_mut().get_mut(id.as_str()) {
        Some(session) => {
            session.turns.get_or_insert_with(Vec::new);
            (id, false)
        }
        None => (id, true),
    }).collect();
    let library = Arc::clone(&app.services.library);
    let read = move || -> TurnRows {
        wanted.into_iter().map(|(id, closed)| {
            let seqs = library.turn_seqs(id.as_str()).unwrap_or_default();
            let lines = closed.then(|| {
                let dom = library.load(id.as_str()).ok();
                seqs.iter().map(|&(node, seq)| (node, seq, dom.as_ref().and_then(|dom| omgui_contracts_base::session::turn_prompt(dom, node)).unwrap_or_default())).collect()
            });
            (id, seqs, lines)
        }).collect()
    };
    Task::perform(async move { tokio::task::spawn_blocking(read).await.expect("the turn read panicked") }, |read| own(Msg::Turns(read)))
}

fn turns_read(app: &mut App, read: TurnRows) {
    for (id, mut seqs, lines) in read {
        if let Some(session) = app.sessions_mut().get_mut(id.as_str()) {
            let mut known = std::collections::HashSet::new();
            seqs.extend(session.turns.take().unwrap_or_default());
            seqs.retain(|(node, _)| known.insert(*node));
            seqs.sort_by_key(|(_, seq)| *seq);
            session.turns = Some(seqs);
        } else if let Some(stored) = app.sessions_mut().stored.get_mut(&id) {
            stored.turns = Some(lines.unwrap_or_default());
        }
    }
}


#[cfg(test)]
mod tests {
    use super::parse_shell_command;

    #[tokio::test]
    async fn rewind_launch_holds_the_installation_until_the_adapter_is_ready() {
        use omgui_contracts_harness::SessionConfig;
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
