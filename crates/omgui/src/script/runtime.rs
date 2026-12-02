use std::collections::HashMap;

use iced::Task;
use omgui_bus::SessionId;
use omgui_contracts::harness::{Feature, Prompt};
use omgui_settings::app::Origin;

use super::{Action, Context, process};
use crate::app::{App, Message};
use crate::chat::{self, composer};
use crate::shell::{self, tiles};
use crate::{commands, sessions};

#[derive(Clone, Debug)]
pub enum Msg {
    Resume { run: u64, rest: Vec<Action>, result: Result<Option<String>, String> },
}

#[derive(Default)]
pub struct State {
    next: u64,
    runs: HashMap<u64, Run>,
    next_attempt: u64,
    starting: Option<Starting>,
    initiating: Option<u64>,
    failure: Option<String>,
}

struct Run {
    profile: String,
    button: String,
    label: String,
    invalidated: bool,
    // A `Shell` task for this run is in flight (spawned, not yet resumed).
    shell: bool,
}

struct Starting {
    attempt: u64,
    waiting: Option<Waiting>,
}

struct Waiting {
    run: u64,
    // A failed resume may start a fallback session without reviving this continuation.
    rest: Option<Vec<Action>>,
}

pub fn run(app: &mut App, id: &str) -> Task<Message> {
    let profile = &app.profiles;
    let Some(button) = profile.profile.buttons.iter().find(|button| button.id == id) else {
        return notify_none(app, format!("Unknown button `{id}`"));
    };
    if profile.profile.origin == Origin::Imported {
        return notify_none(app, "Imported button not yet trusted".to_owned());
    }
    let label = button.label.clone();
    if app.script.runs.values().any(|run| run.profile == profile.slug && run.button == id) {
        return notify_none(app, format!("Button `{label}`: already running"));
    }
    let actions = match profile.programs.get(id) {
        Some(Ok(program)) => program.actions(context(app)),
        Some(Err(error)) => Err(error.clone()),
        None => Err("No compiled program for this button".to_owned()),
    };
    let actions = match actions {
        Ok(actions) => actions,
        Err(error) => return notify_none(app, format!("Button `{label}`: {error}")),
    };
    app.script.next += 1;
    let run = app.script.next;
    app.script.runs.insert(run, Run { profile: profile.slug.clone(), button: id.to_owned(), label, invalidated: false, shell: false });
    apply(app, run, actions)
}
/// Whether `id`'s run is currently executing a shell action (its task is
/// in flight). A run waiting on a session or an invalidated/stale run is
/// not reported as running.
pub fn is_shell_running(app: &App, id: &str) -> bool {
    app.script.runs.values().any(|run| run.button == id && run.shell && !run.invalidated)
}

fn notify_none(app: &mut App, text: String) -> Task<Message> {
    app.notify(text);
    Task::none()
}

fn context(app: &App) -> Context {
    let active = app.sessions.active.as_ref();
    Context {
        session: active.map(ToString::to_string),
        busy: sessions::busy(app, active),
        project: app.shell.workspace.project.clone(),
        cwd: app.shell.workspace.cwd.to_string_lossy().into_owned(),
        profile: app.profiles.slug.clone(),
        theme: app.shell.appearance.theme.0.clone(),
        tiles: tiles::shown_ids(app),
        draft: chat::draft_text(app, active),
    }
}

pub fn context_changed(app: &mut App) {
    let initiating = app.script.initiating;
    for (&id, run) in &mut app.script.runs {
        if Some(id) != initiating { run.invalidated = true; }
    }
}

pub(crate) fn in_transition(app: &App) -> bool { app.script.initiating.is_some() }

pub(crate) fn transition_failed(app: &mut App, error: &str) -> bool {
    if !in_transition(app) { return false }
    if app.script.failure.is_none() { app.script.failure = Some(error.to_owned()) }
    true
}

fn scoped<T>(app: &mut App, run: u64, action: impl FnOnce(&mut App) -> T) -> (T, Option<String>) {
    let old = app.script.initiating.replace(run);
    let previous = app.script.failure.take();
    let result = action(app);
    app.script.initiating = old;
    (result, std::mem::replace(&mut app.script.failure, previous))
}

fn stop(app: &mut App, run: u64, error: &str) {
    if let Some(run) = app.script.runs.remove(&run) {
        let reason = if run.invalidated { "stopped because the active context changed" } else { error };
        app.notify(format!("Button `{}`: {reason}", run.label));
    }
}

pub(crate) fn session_starting(app: &mut App) -> u64 {
    app.script.next_attempt += 1;
    let attempt = app.script.next_attempt;
    let waiting = app.script.initiating.map(|run| Waiting { run, rest: None });
    app.script.starting = Some(Starting { attempt, waiting });
    attempt
}

pub(crate) fn current_session_attempt(app: &App, attempt: u64) -> bool {
    app.script.starting.as_ref().is_some_and(|starting| starting.attempt == attempt)
}

pub(crate) fn session_started(
    app: &mut App,
    id: &SessionId,
    commit: impl FnOnce(&mut App) -> (Task<Message>, Result<(), String>),
) -> Task<Message> {
    let Some(Waiting { run, rest }) = app.script.starting.take().and_then(|starting| starting.waiting) else { return commit(app).0 };
    let ((task, status), _) = scoped(app, run, commit);
    let Some(rest) = rest else { return task };
    let result = status.and_then(|()| app.sessions.is_active(id.as_str()).then_some(None)
        .ok_or_else(|| "The started session did not become active".to_owned()));
    Task::batch([task, update(app, Msg::Resume { run, rest, result })])
}

pub(crate) fn session_cancelled(app: &mut App) {
    if let Some(Waiting { run, .. }) = app.script.starting.take().and_then(|starting| starting.waiting) {
        stop(app, run, "Session start cancelled");
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let Msg::Resume { run, rest, result } = msg;
    let Some(active) = app.script.runs.get_mut(&run) else { return Task::none() };
    active.shell = false;
    let invalidated = active.invalidated;
    match result {
        Ok(line) if !invalidated => {
            if let Some(line) = line { app.notify(line) }
            apply(app, run, rest)
        }
        result => {
            stop(app, run, result.as_ref().err().map_or("", String::as_str));
            Task::none()
        }
    }
}

fn apply(app: &mut App, run: u64, actions: Vec<Action>) -> Task<Message> {
    let mut tasks = Vec::new();
    let mut actions = actions.into_iter();
    while let Some(action) = actions.next() {
        if let Action::Shell(command) = action {
            let cwd = app.shell.workspace.cwd.clone();
            let rest = actions.collect::<Vec<_>>();
            tasks.push(Task::perform(async move { (rest, process::run(cwd, command).await) }, move |(rest, result)| {
                Message::Script(Msg::Resume { run, rest, result })
            }));
            app.script.runs.get_mut(&run).expect("the run exists").shell = true;
            return Task::batch(tasks);
        }
        let (result, transition_error) = scoped(app, run, |app| dispatch(app, action));
        let error = match result {
            Ok(task) => { tasks.push(task); transition_error }
            Err(error) => Some(error),
        };
        if error.is_some() || app.script.runs[&run].invalidated {
            stop(app, run, error.as_deref().unwrap_or(""));
            return Task::batch(tasks);
        }
        if let Some(waiting) = app.script.starting.as_mut().and_then(|starting| starting.waiting.as_mut()).filter(|waiting| waiting.run == run) {
            waiting.rest = Some(actions.collect());
            return Task::batch(tasks);
        }
    }
    app.script.runs.remove(&run);
    Task::batch(tasks)
}

fn dispatch(app: &mut App, action: Action) -> Result<Task<Message>, String> {
    Ok(match action {
        Action::Command(id) => return command(app, &id),
        Action::Prompt(text) => {
            if text.trim().is_empty() { return Ok(Task::none()) }
            let key = app.sessions.active.clone();
            if key.is_none() {
                sessions::start(app, Some(Prompt { text: text.trim().to_owned(), ..Prompt::default() }))
            } else {
                sessions::can_send(app, key.as_ref()).map_err(|e| if e.is_empty() { "The active session is read-only".to_owned() } else { e })?;
                composer::script_prompt(app, &key, &text)
            }
        }
        Action::Insert(text) => {
            let key = app.sessions.active.clone();
            composer::script_insert(app, &key, &text)
        }
        Action::Open(tile) => return command(app, &format!("tab.{tile}")),
        Action::Close(tile) => tiles::close_tab(app, &tile),
        Action::Focus(tile) => tiles::focus_tab(app, &tile),
        Action::Theme(theme) => return command(app, &format!("theme.{theme}")),
        Action::Profile(slug) => {
            let task = crate::profiles::switch(app, &slug, false);
            require_profile(app, &slug)?;
            task
        }
        Action::Set(key, value) => {
            let parsed = format!("value = {value}").parse::<toml::Table>().ok()
                .and_then(|mut table| table.remove("value")).unwrap_or_else(|| toml::Value::String(value));
            shell::edit_appearance(app, |appearance| crate::kit::theme::set_override(&mut appearance.overrides, &key, Some(parsed)));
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
    if app.profiles.slug == slug { Ok(()) } else { Err(format!("Couldn't switch to profile `{slug}`")) }
}

fn command(app: &mut App, id: &str) -> Result<Task<Message>, String> {
    let (command, arg) = commands::find(id).ok_or_else(|| format!("Unknown command `{id}`"))?;
    if command.id == "button." { return Err("Nested button commands are not allowed".to_owned()) }
    match command.id {
        "theme." if !crate::kit::theme::theme_choices().iter().any(|(theme, _)| theme == arg) => return Err(format!("No theme named `{arg}`")),
        "tab." if tiles::title(app, arg).is_none() && !app.shell.tiles.contains(arg) && !app.shell.windows.is_detached(arg) =>
            return Err(format!("There is no `{arg}` tab")),
        "session.goto." if arg.parse::<usize>().ok().is_none_or(|index| index == 0 || index > shell::sidebar::order(app).len()) =>
            return Err(format!("There is no session `{arg}` in the sidebar")),
        "session.next" | "session.previous" if shell::sidebar::order(app).is_empty() => return Err("No sessions yet".to_owned()),
        "sessions.delete" if app.sessions.active.is_none() => return Err("No active session to delete".to_owned()),
        "harness." => {
            if !app.services.harnesses.get(arg).is_some_and(|harness| harness.available) {
                return Err(format!("Harness `{arg}` is unavailable"));
            }
            if app.sessions.starting.is_some() { return Err("A session is already starting".to_owned()) }
        }
        _ => {}
    }
    let native_compact = command.id == "sessions.compact" && app.sessions.active().is_some_and(|session| {
        !session.turn_busy() && session.harness.as_ref().is_some_and(|h| app.services.harnesses.has(h.harness(), Feature::Compaction))
    });
    let before = app.script.next_attempt;
    let task = commands::run(app, id);
    if command.id == "profile." { require_profile(app, arg)? }
    let must_start = matches!(command.id, "session.new" | "sessions.fork") || command.id == "sessions.compact" && !native_compact;
    if must_start && app.script.next_attempt == before && app.script.failure.is_none() {
        return Err(format!("`{id}` did not start a session"));
    }
    Ok(task)
}

#[cfg(test)]
mod tests;
