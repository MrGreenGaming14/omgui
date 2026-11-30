//! `/role`: switches a running session to one of omp's model roles, once it is idle; the next prompt announces the role.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use iced::Task;
use loa_bus::SessionId;
use loa_contracts::harness::Prompt;
use loa_util::error::{Errc, Error, fail};

use super::Msg;
use crate::app::{App, Message};

/// omp's model roles with their candidate models in order.
type Roles = Vec<(String, Vec<String>)>;

/// A session's role switch: `pending` was picked while it ran a turn or switched, and applies once it is idle;
/// `held`: its queued prompts wait for the switch; `note`: the role its next prompt announces.
#[derive(Default)]
pub struct Role { pending: Option<String>, switching: bool, held: bool, note: Option<String> }

/// Where omp's `config.yml` is, and its roles as last read.
#[derive(Default)]
pub struct Cache { config: Option<Result<PathBuf, String>>, roles: RefCell<Option<(SystemTime, Roles)>> }

pub(super) fn locate(app: &App) -> Task<Message> {
    let backend = app.services.models.clone();
    Task::perform(async move { backend.files().await.map(|files| files.config()).map_err(|e| e.msg) }, |r| Message::Sessions(Msg::ConfigLocated(r)))
}

pub(super) fn locate_if_missing(app: &App) -> Task<Message> { if matches!(app.sessions.roles.config, Some(Ok(_))) { Task::none() } else { locate(app) } }

pub(super) fn located(app: &mut App, result: Result<PathBuf, String>) -> Task<Message> {
    app.sessions.roles.config = Some(result);
    Task::none()
}

/// omp's model roles, read again when `config.yml` changed; `None` until it is located.
fn roles(app: &App) -> Option<Result<Roles, String>> {
    let cache = &app.sessions.roles;
    let path = match cache.config.as_ref()? {
        Ok(path) => path,
        Err(error) => return Some(Err(format!("Can't find omp's config: {error}"))),
    };
    let mtime = std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
    if let (Some(mtime), Some((cached, roles))) = (mtime, cache.roles.borrow().as_ref())
        && *cached == mtime
    {
        return Some(Ok(roles.clone()));
    }
    let roles = model_roles(path).map_err(|e| e.msg);
    if let (Some(mtime), Ok(roles)) = (mtime, &roles) { *cache.roles.borrow_mut() = Some((mtime, roles.clone())) }
    Some(roles)
}

/// Reads omp's model roles, candidates in order, from `config.yml`.
pub fn model_roles(path: &Path) -> loa_util::error::Result<Roles> {
    let parse = |what: String| move |error: Error| Error::new(Errc::Parse, format!("{what}: {error}"));
    let config = loa_settings::models::config::OmpConfig::load(path).map_err(parse(format!("Can't read {}", path.display())))?;
    let roles = config.model_roles().map_err(parse(format!("Can't read the model roles in {}", path.display())))?;
    Ok(roles.into_iter().map(|role| (role.role, role.candidates.iter().map(ToString::to_string).collect())).collect())
}

/// The palette's rows: one per role while a session is open.
pub(super) fn rows(app: &App) -> Vec<(String, String)> {
    let roles = app.sessions.active.as_ref().and_then(|_| roles(app)?.ok()).unwrap_or_default();
    roles.into_iter().map(|(role, models)| {
        let title = format!("Model role: {role} ({})", models.first().map_or("no model", String::as_str));
        (role, title)
    }).collect()
}

/// Switches the active session to one of omp's model roles.
pub(super) fn role(app: &mut App, role: String) -> Task<Message> {
    let Some((id, running, busy)) = app.sessions.active.clone().and_then(|id| app.sessions.get(id.as_str()).map(|s| (id.clone(), s.harness.is_some(), s.turn_busy()))) else {
        app.notify("Open a session to switch its model role");
        return Task::none();
    };
    if !running {
        app.notify("Model roles switch a running session: send a message to resume it first");
        return Task::none();
    }
    let problem = match roles(app) {
        Some(Err(error)) => Some(error),
        Some(Ok(roles)) if !roles.iter().any(|(name, _)| *name == role) => {
            let names: Vec<&str> = roles.iter().map(|(name, _)| name.as_str()).collect();
            Some(if role.is_empty() { format!("Name a model role: /role <{}>", names.join("|")) } else { format!("omp has no model role {role}; its roles: {}", names.join(", ")) })
        }
        None if role.is_empty() => Some("Name a model role: /role <name>".to_owned()),
        _ => None,
    };
    if let Some(problem) = problem { return Task::done(Message::Notice(problem)) }
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    if session.role.switching || busy {
        session.role.pending = Some(role);
        return Task::none();
    }
    switch(app, id, role)
}

fn switch(app: &mut App, id: SessionId, role: String) -> Task<Message> {
    let running = app.sessions.get(id.as_str()).and_then(|s| Some((s.harness.clone()?, s.dom.root()?.id, Arc::clone(s.writer.as_ref()?))));
    let Some((harness, root, writer)) = running else {
        app.notify(format!("Can't switch to model role {role}: the session no longer runs"));
        return release_held(app, &id);
    };
    // Prompts sent while the switch runs wait for it, so the first carries the role note.
    let hold = app.sessions.is_active(id.as_str()) && !crate::chat::composer::busy(app);
    let capabilities = app.services.harnesses.adapter(harness.harness()).map(|adapter| adapter.capabilities()).unwrap_or_default();
    let backend = app.services.models.clone();
    if let Some(session) = app.sessions.get_mut(id.as_str()) {
        session.role.switching = true;
        session.sent |= hold;
        session.role.held |= hold;
    }
    let switch = async move {
        let roles = model_roles(&backend.files().await?.config())?;
        let Some((_, candidates)) = roles.iter().find(|(name, _)| *name == role) else {
            let names: Vec<&str> = roles.iter().map(|(name, _)| name.as_str()).collect();
            return fail(Errc::NotFound, format!("omp has no model role {role}; its roles: {}", names.join(", ")));
        };
        loa_session::select_role(harness.as_ref(), &capabilities, writer.as_ref(), root, &role, candidates).await.map(|selected| (role, selected))
    };
    Task::perform(switch, move |result| Message::Sessions(Msg::RoleSet { session: id.clone(), result: result.map_err(|e| e.msg) }))
}

/// A switch finished: the role is announced with the next prompt; a role picked meanwhile switches next.
pub(super) fn set(app: &mut App, id: SessionId, result: Result<(String, loa_session::RoleSelected), String>) -> Task<Message> {
    let selected = app.report("Can't switch the model role", result);
    if let Some((role, selected)) = &selected {
        app.notify(format!("Model role {role}: {}{}", selected.model, selected.effort_error.as_ref().map(|error| format!("; {error}")).unwrap_or_default()));
    }
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    session.role.switching = false;
    session.role.note = selected.map(|(role, _)| role).or(session.role.note.take());
    match session.role.pending.take() {
        Some(role) => switch(app, id, role),
        None => release_held(app, &id),
    }
}

/// A turn of `id` ended: a role picked during it switches now.
pub(super) fn turn_ended(app: &mut App, id: &SessionId) -> Task<Message> {
    match app.sessions.get_mut(id.as_str()).and_then(|s| s.role.pending.take()) {
        Some(role) => switch(app, id.clone(), role),
        None => Task::none(),
    }
}

/// Holds the active session's queued prompts while a role switch is due; `true` when it does.
pub(super) fn hold(app: &mut App) -> bool {
    let Some(session) = app.sessions.active_mut().filter(|s| s.role.pending.is_some() || s.role.switching) else { return false };
    (session.role.held, session.sent) = (true, false);
    true
}

fn release_held(app: &mut App, id: &SessionId) -> Task<Message> {
    let active = app.sessions.is_active(id.as_str());
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    if !std::mem::take(&mut session.role.held) || !active || session.turn_busy() { return Task::none() }
    session.sent = false;
    crate::chat::composer::release(app)
}

/// The first prompt after a switch announces the role.
pub(super) fn before_send(app: &mut App, id: &SessionId, prompt: &mut Prompt) {
    if let Some(role) = app.sessions.get_mut(id.as_str()).and_then(|s| s.role.note.take()) { prompt.text = format!("{}\n\n{}", loa_contracts::session::role_note(&role), prompt.text) }
}
