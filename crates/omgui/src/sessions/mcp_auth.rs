use std::sync::Arc;
use std::time::Duration;

use iced::widget::{column, container, row, scrollable};
use iced::{Center, Element, Fill, Subscription, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{HarnessSession, McpAuthChallenge, McpAuthStatus, SessionState};
use omgui_core::Op;
use omgui_harness::claude::{HARNESS, MCP_AUTH_NOTICE_ATTR};
use omgui_util::error::Result;

use crate::app::{App, Message};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use crate::kit::widgets::{action, field, label};
use super::{Change, Session};

#[derive(Default)]
pub struct State {
    required: Vec<String>,
    checking: bool,
    check_again: bool,
    attempt: Option<Attempt>,
}

struct Attempt {
    server: String,
    challenge: Option<McpAuthChallenge>,
    callback: String,
    opened: bool,
    busy: bool,
}

#[derive(Clone)]
pub enum Msg {
    Poll,
    Checked(SessionId, Arc<dyn HarnessSession>, Result<McpAuthStatus>),
    Begin(SessionId, String),
    OpenBrowser(SessionId),
    Callback(SessionId, String),
    Submit(SessionId),
    Reconnect(SessionId),
    Cancel(SessionId),
    Finished(SessionId, Arc<dyn HarnessSession>, Result<Completion>),
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("mcp_auth::Msg") }
}

#[derive(Clone)]
pub enum Completion {
    Started(Option<McpAuthChallenge>),
    CallbackAccepted,
    Reconnected,
}

fn own(msg: Msg) -> Message { Message::Sessions(super::Msg::McpAuth(msg)) }

fn harness(session: &Session) -> Option<&Arc<dyn HarnessSession>> {
    session.harness.as_ref().filter(|h| session.is_local() && h.harness() == HARNESS && h.state() != SessionState::Closed)
}

fn check(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    let Some(running) = harness(session).cloned() else { return Task::none() };
    if session.mcp_auth.checking {
        session.mcp_auth.check_again = true;
        return Task::none();
    }
    session.mcp_auth.checking = true;
    let id = id.clone();
    Task::perform(async move {
        let status = running.mcp_auth_status().await;
        Msg::Checked(id, running, status)
    }, own)
}

pub(super) fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Loaded(id) | Change::Activated(Some(id))
        | Change::TurnStarted { session: id, .. } | Change::TurnEnded { session: id, .. } => check(app, id),
        Change::Patch(id, patch) if matches!(&patch.op, Op::Insert { attrs, .. } if attrs.contains_key(MCP_AUTH_NOTICE_ATTR)) => check(app, id),
        _ => Task::none(),
    }
}

fn polling(session: &Session) -> bool {
    harness(session).is_some() && session.mcp_auth.attempt.as_ref().is_some_and(|a| a.opened && !a.busy)
}

pub(super) fn subscription(app: &App) -> Subscription<Message> {
    if app.sessions.open.values().any(polling) {
        iced::time::every(Duration::from_secs(2)).map(|_| own(Msg::Poll))
    } else {
        Subscription::none()
    }
}

fn run<F, Fut>(id: SessionId, running: Arc<dyn HarnessSession>, work: F) -> Task<Message>
where
    F: FnOnce(Arc<dyn HarnessSession>) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Completion>> + Send + 'static,
{
    Task::perform(async move {
        let result = work(running.clone()).await;
        Msg::Finished(id, running, result)
    }, own)
}

fn reconnect(id: SessionId, running: Arc<dyn HarnessSession>, attempt: &mut Attempt) -> Task<Message> {
    attempt.busy = true;
    let server = attempt.server.clone();
    run(id, running, move |h| async move {
        h.reconnect_mcp(&server).await?;
        Ok(Completion::Reconnected)
    })
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    if matches!(msg, Msg::Poll) {
        let ids: Vec<_> = app.sessions.open.iter().filter(|(_, session)| polling(session)).map(|(id, _)| id.clone()).collect();
        return Task::batch(ids.iter().map(|id| check(app, id)));
    }
    let id = match &msg {
        Msg::Checked(id, ..) | Msg::Begin(id, _) | Msg::OpenBrowser(id) | Msg::Callback(id, _)
        | Msg::Submit(id) | Msg::Reconnect(id) | Msg::Cancel(id) | Msg::Finished(id, ..) => id.clone(),
        Msg::Poll => return Task::none(),
    };
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    let Some(running) = harness(session).cloned() else { return Task::none() };
    let state = &mut session.mcp_auth;
    match msg {
        Msg::Checked(_, source, status) if Arc::ptr_eq(&source, &running) => {
            state.checking = false;
            let check_again = std::mem::take(&mut state.check_again);
            if let Ok(status) = status {
                state.required = status.required;
                if state.attempt.as_ref().is_some_and(|a| !a.busy && status.connected.contains(&a.server)) {
                    state.attempt = None;
                    app.notify("MCP server connected");
                }
            }
            if check_again {
                return check(app, &id);
            }
        }
        Msg::Begin(_, server) if state.attempt.is_none() && state.required.contains(&server) => {
            state.attempt = Some(Attempt { server: server.clone(), challenge: None, callback: String::new(), opened: false, busy: true });
            return run(id, running, move |h| async move { h.start_mcp_auth(&server).await.map(Completion::Started) });
        }
        Msg::Finished(_, source, result) if Arc::ptr_eq(&source, &running) => {
            let Some(attempt) = state.attempt.as_mut() else { return Task::none() };
            attempt.busy = false;
            match result {
                Ok(Completion::Started(Some(challenge))) => attempt.challenge = Some(challenge),
                Ok(Completion::Started(None) | Completion::CallbackAccepted) => {
                    attempt.challenge = None;
                    attempt.opened = true;
                    return reconnect(id, running, attempt);
                }
                Ok(Completion::Reconnected) => {
                    state.required.retain(|name| *name != attempt.server);
                    state.attempt = None;
                    app.notify("MCP server connected");
                    return check(app, &id);
                }
                Err(error) => {
                    if !attempt.opened && attempt.challenge.is_none() {
                        state.attempt = None;
                    }
                    app.notify(error.msg);
                    return check(app, &id);
                }
            }
        }
        Msg::Cancel(_) => {
            if state.attempt.as_ref().is_some_and(|a| !a.busy) {
                state.attempt = None;
                return check(app, &id);
            }
        }
        _ => {
            let Some(attempt) = state.attempt.as_mut().filter(|a| !a.busy) else { return Task::none() };
            match msg {
                Msg::OpenBrowser(_) => {
                    let Some(challenge) = &attempt.challenge else { return Task::none() };
                    if app.services.opener.open_url(&challenge.url).is_ok() {
                        attempt.opened = true;
                    } else {
                        app.notify("Could not open the MCP sign-in page");
                    }
                }
                Msg::Callback(_, value) if takes_callback(attempt) => attempt.callback = value,
                Msg::Submit(_) if takes_callback(attempt) && !attempt.callback.trim().is_empty() => {
                    attempt.busy = true;
                    let callback = std::mem::take(&mut attempt.callback);
                    let server = attempt.server.clone();
                    return run(id, running, move |h| async move {
                        h.finish_mcp_auth(&server, callback.trim()).await?;
                        Ok(Completion::CallbackAccepted)
                    });
                }
                Msg::Reconnect(_) if attempt.opened && !takes_callback(attempt) => return reconnect(id, running, attempt),
                _ => {}
            }
        }
    }
    Task::none()
}

fn takes_callback(attempt: &Attempt) -> bool {
    attempt.opened && attempt.challenge.as_ref().is_some_and(|challenge| challenge.callback_expected)
}

pub(crate) fn view<'a>(session: &'a Session, id: &SessionId) -> Option<Element<'a, Message>> {
    harness(session)?;
    let state = &session.mcp_auth;
    let space = sp(Sp::S);
    let panel = if let Some(attempt) = &state.attempt {
        let title = label(format!("Sign in to MCP server {}", attempt.server), T::Label, Tone::Normal);
        let cancel = action("Cancel", ButtonKind::Ghost, (!attempt.busy).then(|| own(Msg::Cancel(id.clone()))));
        let mut panel = column![row![title.width(Fill), cancel].align_y(Center)].spacing(space);
        if attempt.busy {
            panel = panel.push(label("Waiting for Claude…", T::Caption, Tone::Muted));
        } else {
            if attempt.challenge.is_some() {
                panel = panel.push(action("Open sign-in page", ButtonKind::Secondary, Some(own(Msg::OpenBrowser(id.clone())))));
            }
            if takes_callback(attempt) {
                let submit = (!attempt.callback.trim().is_empty()).then(|| own(Msg::Submit(id.clone())));
                let key = id.clone();
                let input = field("Paste the full redirect URL", &attempt.callback, move |value| own(Msg::Callback(key.clone(), value)))
                    .secure(true).on_submit_maybe(submit.clone());
                panel = panel.push(row![input, action("Submit", ButtonKind::Primary, submit)].spacing(space));
            } else if attempt.opened {
                panel = panel.push(action("Reconnect", ButtonKind::Primary, Some(own(Msg::Reconnect(id.clone())))));
            }
        }
        panel
    } else {
        if state.required.is_empty() { return None }
        column(state.required.iter().map(|server| {
            row![
                label(format!("MCP server {server} needs sign-in"), T::Label, Tone::Normal).width(Fill),
                action("Sign in", ButtonKind::Secondary, Some(own(Msg::Begin(id.clone(), server.clone())))),
            ].spacing(space).align_y(Center).into()
        })).spacing(space)
    };
    Some(container(scrollable(panel).style(style::scrollbar)).padding(space).width(Fill).max_height(170).style(style::container(Surface::Card)).into())
}
