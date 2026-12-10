use crate::profiles::StateAccess as _;
use omgui_ui_session::sessions::StateAccess as _;
use std::collections::HashMap;

use iced::Task;
use omgui_bus::SessionId;
use omgui_contracts_harness::{Feature, Prompt};
use omgui_settings::app::Origin;

use super::{Action, Context, process};
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::{self, tiles};
use omgui_ui_core::shell::windows::Overlay;
use omgui_ui_core::commands;
use omgui_ui_session::sessions;

#[derive(Clone, Debug)]
pub enum Msg {
    Confirm { run: u64, trust: bool },
    Resume { run: u64, result: Result<Option<String>, String> },
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[derive(Default)]
pub struct State {
    next: u64,
    runs: HashMap<u64, Run>,
    pending: Option<Pending>,
    next_attempt: u64,
    starting: Option<Starting>,
    initiating: Option<u64>,
    failure: Option<String>,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn script(&self) -> &State;
    fn script_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn script(&self) -> &State { self.state() }
    fn script_mut(&mut self) -> &mut State { self.state_mut() }
}


struct Pending {
    id: u64,
    run: Run,
}

struct Run {
    profile: String,
    button: String,
    label: String,
    invalidated: bool,
    // A `Shell` task for this run is in flight (spawned, not yet resumed).
    shell: bool,
    // Only imported runs carry a digest. This follows the run across context changes.
    digest: Option<String>,
    once: bool,
    actions: std::vec::IntoIter<Action>,
}

struct Starting {
    attempt: u64,
    waiting: Option<Waiting>,
}

struct Waiting {
    run: u64,
    // A failed resume may start a fallback session without reviving this continuation.
    ready: bool,
}

pub fn run(app: &mut App, id: &str) -> Task<Message> {
    let profile = &app.profiles();
    let Some(button) = profile.profile.buttons.iter().find(|button| button.id == id) else {
        return notify_none(app, format!("Unknown button `{id}`"));
    };
    let label = button.label.clone();
    let same_button = |run: &Run| run.profile == profile.slug && run.button == id;
    if app.script().runs.values().any(same_button)
        || app.script().pending.as_ref().is_some_and(|pending| same_button(&pending.run))
    {
        return notify_none(app, format!("Button `{label}`: already running"));
    }
    let program = match profile.programs.get(id) {
        Some(Ok(program)) => program,
        Some(Err(error)) => return notify_none(app, format!("Button `{label}`: {error}")),
        None => return notify_none(app, format!("Button `{label}`: No compiled program for this button")),
    };
    let actions = match program.actions(context(app)) {
        Ok(actions) => actions,
        Err(error) => return notify_none(app, format!("Button `{label}`: {error}")),
    };
    let digest = (profile.profile.origin == Origin::Imported).then(|| program.digest().to_owned());
    let unapproved = digest.as_deref().is_some_and(|digest| !approved(app, digest));
    let mut needs_confirmation = false;
    for action in &actions {
        if let Err(error) = check_command(app, action, || unapproved) {
            return notify_none(app, format!("Button `{label}`: {error}"));
        }
        needs_confirmation |= unapproved && privileged(action);
    }
    if needs_confirmation && app.script().pending.is_some() {
        return notify_none(app, format!("Button `{label}`: another script is awaiting confirmation"));
    }
    let slug = profile.slug.clone();
    app.script_mut().next += 1;
    let run_id = app.script().next;
    let run = Run {
        profile: slug, button: id.to_owned(), label, invalidated: false, shell: false,
        digest, once: false, actions: actions.into_iter(),
    };
    if needs_confirmation {
        app.script_mut().pending = Some(Pending { id: run_id, run });
        shell::close_palette(app);
        let windows = &mut app.shell.windows;
        windows.overlay = Some(Overlay::ConfirmScript { run: run_id });
        return windows.main.filter(|id| Some(*id) != windows.focused)
            .map_or_else(Task::none, iced::window::gain_focus);
    }
    start(app, run_id, run)
}

pub(crate) fn approved(app: &App, digest: &str) -> bool {
    app.services.config.load().is_ok_and(|config| config.approved_scripts.contains(digest))
}

fn privileged(action: &Action) -> bool {
    matches!(action, Action::Shell(_) | Action::Prompt(_))
}

pub(crate) fn check_command(app: &App, action: &Action, unapproved: impl FnOnce() -> bool) -> Result<(), String> {
    let (prefix, id) = match action {
        Action::Command(id) => {
            if super::steps::is_nested_button(id) {
                return Err("Nested button commands are not allowed".to_owned());
            }
            ("", id.as_str())
        }
        Action::Open(tile) => ("tab.", tile.as_str()),
        Action::Theme(theme) => ("theme.", theme.as_str()),
        Action::Profile(slug) => ("profile.", slug.as_str()),
        // The composer can dispatch recognized slash commands, including from its queue.
        Action::Prompt(text) => {
            let Some((command, _)) = commands::find_slash(app, text) else { return Ok(()) };
            if command.id == "button." {
                return Err("Nested button commands are not allowed".to_owned());
            }
            ("", command.id)
        }
        _ => return Ok(()),
    };
    if !matches!((prefix, id), ("", "tab.diff") | ("tab.", "diff")) && unapproved() {
        return Err(format!("Command `{prefix}{id}` is not allowed for unapproved imported scripts"));
    }
    Ok(())
}

pub fn pending(app: &App, run: u64) -> Option<(&str, &[Action])> {
    let pending = app.script().pending.as_ref().filter(|pending| pending.id == run)?;
    Some((&pending.run.label, pending.run.actions.as_slice()))
}

pub fn cancel_pending(app: &mut App) {
    if let Some(pending) = app.script_mut().pending.take()
        && app.shell.windows.overlay == Some(Overlay::ConfirmScript { run: pending.id })
    {
        app.shell.windows.overlay = None;
    }
}

#[doc(hidden)]
pub fn program_replaced(app: &mut App, id: Option<&str>) {
    if app.script().pending.as_ref().is_some_and(|pending| id.is_none_or(|id| pending.run.button == id)) {
        cancel_pending(app);
    }
}

fn confirm(app: &mut App, run_id: u64, trust: bool) -> Task<Message> {
    if app.shell.windows.overlay != Some(Overlay::ConfirmScript { run: run_id })
        || pending(app, run_id).is_none()
    {
        return Task::none();
    }
    let Pending { mut run, .. } = app.script_mut().pending.take().expect("the pending run matches");
    app.shell.windows.overlay = None;
    shell::close_palette(app);
    if trust {
        let digest = run.digest.as_ref().expect("only imported scripts require confirmation");
        if app.edit_config("script approval", |config| config.approved_scripts.insert(digest.clone())).is_none() {
            return Task::none();
        }
    } else {
        // The exact pending iterator moves with this grant. Neither resume path accepts actions.
        run.once = true;
    }
    start(app, run_id, run)
}

fn start(app: &mut App, run_id: u64, run: Run) -> Task<Message> {
    app.script_mut().runs.insert(run_id, run);
    apply(app, run_id)
}

/// Whether `id`'s run has a shell task in flight (not waiting or invalidated).
pub fn is_shell_running(app: &App, id: &str) -> bool {
    app.script().runs.values().any(|run| run.button == id && run.shell && !run.invalidated)
}

fn notify_none(app: &mut App, text: String) -> Task<Message> {
    app.notify(text);
    Task::none()
}

pub(crate) fn context(app: &App) -> Context {
    let active = app.sessions().active.as_ref();
    Context {
        session: active.map(ToString::to_string),
        busy: sessions::busy(app, active),
        project: app.shell.workspace.project.clone(),
        cwd: app.shell.workspace.cwd.to_string_lossy().into_owned(),
        profile: app.profiles().slug.clone(),
        theme: app.shell.appearance.theme.0.clone(),
        tiles: tiles::shown_ids(app),
        draft: (omgui_ui_session::hooks::chat(app).draft_text)(app, active),
    }
}

pub fn context_changed(app: &mut App) {
    crate::tiles::context_changed(app);
    cancel_pending(app);
    let initiating = app.script().initiating;
    for (&id, run) in &mut app.script_mut().runs {
        if Some(id) != initiating { run.invalidated = true; }
    }
}

pub fn in_transition(app: &App) -> bool { app.script().initiating.is_some() }

pub fn transition_failed(app: &mut App, error: &str) -> bool {
    if !in_transition(app) { return false }
    if app.script().failure.is_none() { app.script_mut().failure = Some(error.to_owned()) }
    true
}

fn scoped<T>(app: &mut App, run: u64, action: impl FnOnce(&mut App) -> T) -> (T, Option<String>) {
    let old = app.script_mut().initiating.replace(run);
    let previous = app.script_mut().failure.take();
    let result = action(app);
    app.script_mut().initiating = old;
    (result, std::mem::replace(&mut app.script_mut().failure, previous))
}

fn stop(app: &mut App, run: u64, error: &str) {
    if let Some(run) = app.script_mut().runs.remove(&run) {
        let reason = if run.invalidated { "stopped because the active context changed" } else { error };
        app.notify(format!("Button `{}`: {reason}", run.label));
    }
}

pub fn session_starting(app: &mut App) -> u64 {
    app.script_mut().next_attempt += 1;
    let attempt = app.script().next_attempt;
    let waiting = app.script().initiating.map(|run| Waiting { run, ready: false });
    app.script_mut().starting = Some(Starting { attempt, waiting });
    attempt
}

pub fn current_session_attempt(app: &App, attempt: u64) -> bool {
    app.script().starting.as_ref().is_some_and(|starting| starting.attempt == attempt)
}

pub fn session_started(
    app: &mut App,
    id: &SessionId,
    commit: impl FnOnce(&mut App) -> (Task<Message>, Result<(), String>),
) -> Task<Message> {
    let Some(Waiting { run, ready }) = app.script_mut().starting.take().and_then(|starting| starting.waiting) else { return commit(app).0 };
    let ((task, status), _) = scoped(app, run, commit);
    if !ready { return task }
    let result = status.and_then(|()| app.sessions().is_active(id.as_str()).then_some(None)
        .ok_or_else(|| "The started session did not become active".to_owned()));
    Task::batch([task, resume(app, run, result)])
}

pub fn session_cancelled(app: &mut App) {
    if let Some(Waiting { run, .. }) = app.script_mut().starting.take().and_then(|starting| starting.waiting) {
        stop(app, run, "Session start cancelled");
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Confirm { run, trust } => confirm(app, run, trust),
        Msg::Resume { run, result } => {
            let Some(active) = app.script_mut().runs.get_mut(&run).filter(|active| active.shell) else { return Task::none() };
            active.shell = false;
            resume(app, run, result)
        }
    }
}

fn resume(app: &mut App, run: u64, result: Result<Option<String>, String>) -> Task<Message> {
    let Some(active) = app.script().runs.get(&run) else { return Task::none() };
    let invalidated = active.invalidated;
    match result {
        Ok(line) if !invalidated => {
            if let Some(line) = line { app.notify(line) }
            apply(app, run)
        }
        result => {
            stop(app, run, result.as_ref().err().map_or("", String::as_str));
            Task::none()
        }
    }
}

fn apply(app: &mut App, run: u64) -> Task<Message> {
    let mut tasks = Vec::new();
    let accepted = app.script().runs[&run].digest.as_deref().map(|digest| approved(app, digest));
    while let Some(action) = app.script_mut().runs.get_mut(&run).expect("the run exists").actions.next() {
        let active = &app.script().runs[&run];
        if let Err(error) = authorize(active, app, &action, accepted) {
            stop(app, run, &error);
            break;
        }
        if let Action::Shell(command) = action {
            let cwd = app.shell.workspace.cwd.clone();
            tasks.push(Task::perform(process::run(cwd, command), move |result| {
                Message::from(Msg::Resume { run, result })
            }));
            app.script_mut().runs.get_mut(&run).expect("the run exists").shell = true;
            return Task::batch(tasks);
        }
        let (result, transition_error) = scoped(app, run, |app| dispatch(app, action));
        let error = match result {
            Ok(task) => { tasks.push(task); transition_error }
            Err(error) => Some(error),
        };
        if error.is_some() || app.script().runs[&run].invalidated {
            stop(app, run, error.as_deref().unwrap_or(""));
            return Task::batch(tasks);
        }
        if let Some(waiting) = app.script_mut().starting.as_mut().and_then(|starting| starting.waiting.as_mut()).filter(|waiting| waiting.run == run) {
            waiting.ready = true;
            return Task::batch(tasks);
        }
    }
    app.script_mut().runs.remove(&run);
    Task::batch(tasks)
}

fn authorize(run: &Run, app: &App, action: &Action, accepted: Option<bool>) -> Result<(), String> {
    let Some(accepted) = accepted else { return Ok(()) };
    check_command(app, action, || !accepted)?;
    if privileged(action) && !run.once && !accepted {
        return Err("Shell or prompt action requires script approval".to_owned());
    }
    Ok(())
}

pub(crate) fn dispatch(app: &mut App, action: Action) -> Result<Task<Message>, String> {
    Ok(match action {
        Action::Command(id) => return command(app, &id),
        Action::Prompt(text) => {
            if text.trim().is_empty() { return Ok(Task::none()) }
            let key = app.sessions().active.clone();
            if key.is_none() {
                sessions::start(app, Some(Prompt { text: text.trim().to_owned(), ..Prompt::default() }))
            } else {
                sessions::can_send(app, key.as_ref()).map_err(|e| if e.is_empty() { "The active session is read-only".to_owned() } else { e })?;
                (omgui_ui_session::hooks::chat(app).script_prompt)(app, &key, &text)
            }
        }
        Action::Insert(text) => {
            let key = app.sessions().active.clone();
            (omgui_ui_session::hooks::chat(app).script_insert)(app, &key, &text)
        }
        Action::Open(tile) => return command(app, &format!("tab.{tile}")),
        Action::Close(tile) => shell::close_tab(app, &tile),
        Action::Focus(tile) => shell::focus_tab(app, &tile),
        Action::Theme(theme) => return command(app, &format!("theme.{theme}")),
        Action::Profile(slug) => {
            let task = crate::profiles::switch(app, &slug, false);
            require_profile(app, &slug)?;
            task
        }
        Action::Set(key, value) => {
            let parsed = format!("value = {value}").parse::<toml::Table>().ok()
                .and_then(|mut table| table.remove("value")).unwrap_or_else(|| toml::Value::String(value));
            crate::profiles::edit_appearance(app, |appearance| omgui_ui_kit::theme::set_override(&mut appearance.overrides, &key, Some(parsed)));
            Task::none()
        }
        Action::Notify(text) => { app.notify(text); Task::none() }
        Action::Copy(text) => {
            arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text)).map_err(|e| format!("Can't copy to the clipboard: {e}"))?;
            Task::none()
        }
        Action::Shell(_) => unreachable!("shell actions suspend before dispatch"),
    })
}

fn require_profile(app: &App, slug: &str) -> Result<(), String> {
    if app.profiles().slug == slug { Ok(()) } else { Err(format!("Couldn't switch to profile `{slug}`")) }
}

fn command(app: &mut App, id: &str) -> Result<Task<Message>, String> {
    let (command, arg) = commands::find(commands::table(app), id).ok_or_else(|| format!("Unknown command `{id}`"))?;
    if command.id == "button." { return Err("Nested button commands are not allowed".to_owned()) }
    match command.id {
        "theme." if !omgui_ui_kit::theme::theme_choices().iter().any(|(theme, _)| theme == arg) => return Err(format!("No theme named `{arg}`")),
        "tab." if shell::tile_title(app, arg).is_none() && !app.shell.tiles.contains(arg) && !app.shell.windows.is_detached(arg) =>
            return Err(format!("There is no `{arg}` tab")),
        "session.goto." if arg.parse::<usize>().ok().is_none_or(|index| index == 0 || index > shell::sidebar::order(app).len()) =>
            return Err(format!("There is no session `{arg}` in the sidebar")),
        "session.next" | "session.previous" if shell::sidebar::order(app).is_empty() => return Err("No sessions yet".to_owned()),
        "sessions.delete" if app.sessions().active.is_none() => return Err("No active session to delete".to_owned()),
        "harness." => {
            if !app.services.harnesses.get(arg).is_some_and(|harness| harness.available) {
                return Err(format!("Harness `{arg}` is unavailable"));
            }
            if app.sessions().starting.is_some() { return Err("A session is already starting".to_owned()) }
        }
        _ => {}
    }
    let native_compact = command.id == "sessions.compact" && app.sessions().active().is_some_and(|session| {
        !session.turn_busy() && session.harness.as_ref().is_some_and(|h| app.services.harnesses.has(h.harness(), Feature::Compaction))
    });
    let before = app.script().next_attempt;
    let task = commands::run(app, id);
    if command.id == "profile." { require_profile(app, arg)? }
    let must_start = matches!(command.id, "session.new" | "sessions.fork") || command.id == "sessions.compact" && !native_compact;
    if must_start && app.script().next_attempt == before && app.script().failure.is_none() {
        return Err(format!("`{id}` did not start a session"));
    }
    Ok(task)
}

/// Closes the shell overlay, cancelling a script run waiting for confirmation.
pub fn close_overlay(app: &mut App) {
    if matches!(app.shell.windows.overlay.take(), Some(Overlay::ConfirmScript { .. })) {
        cancel_pending(app);
    }
}
