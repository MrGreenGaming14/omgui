use crate::sessions::StateAccess as _;
use std::sync::Arc;

use iced::widget::{column, container, row};
use iced::{Alignment, Element, Fill, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{Answer, Prompt};
use omgui_contracts::session::SessionSummary;
use omgui_core::{Dom, NodeId};
use omgui_p2p::{RemoteSession, RemoteView};
use omgui_trust::Action;

use super::{Change, Session, Source, Stored, react};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp};
use omgui_ui_kit::widgets::{icon_button, label, text_button};
use omgui_ui_core::shell;

const PREFIX: &str = "peer:";
const SCREEN: &str = "peers";

#[derive(Clone, Debug)]
pub enum Msg {
    Answered(NodeId, Result<(), String>),
    Sent(SessionId, String, Result<(), String>),
    Fork,
    Close,
}

pub struct Remote { pub view: Arc<RemoteView>, peer_name: String, ended: Option<String> }

impl Remote {
    fn can_drive(&self) -> bool { self.ended.is_none() && self.view.can(Action::Drive) }
    pub fn view_only(&self) -> bool { !self.can_drive() }
    pub(super) fn can_send(&self) -> Result<(), String> {
        match &self.ended {
            Some(reason) => Err(format!("No longer following {}: {reason}", self.peer_name)),
            None if self.can_drive() => Ok(()),
            None => Err(format!("View only: {}'s grant doesn't let this node prompt or answer", self.peer_name)),
        }
    }
}

fn own(msg: Msg) -> Message { Message::from(super::Msg::Remote(msg)) }

pub fn is_remote(id: &str) -> bool { id.starts_with(PREFIX) }

fn key(peer: &str, session: &str) -> SessionId { SessionId::from(format!("{PREFIX}{peer}:{session}")) }

pub fn split(id: &str) -> Option<(&str, &str)> { id.strip_prefix(PREFIX)?.split_once(':') }

pub fn title(s: &RemoteSession) -> String { if s.title.is_empty() { format!("Session {}", s.id) } else { s.title.clone() } }

fn shown(app: &App) -> Option<(&SessionId, &Session, &Remote)> { app.sessions().open.iter().find_map(|(id, s)| Some((id, s, s.remote()?))) }

fn shown_mut(app: &mut App) -> Option<&mut Remote> { app.sessions_mut().open.values_mut().find_map(|s| if let Source::Remote(remote) = &mut s.source { Some(remote) } else { None }) }

pub fn list(app: &mut App, shared: &[RemoteSession]) {
    app.sessions_mut().stored.retain(|id, _| !is_remote(id.as_str()));
    for session in shared {
        let id = key(&session.peer.to_string(), &session.id);
        let title = title(session);
        let summary = SessionSummary { id: id.to_string(), title, project: None, node: session.peer.to_string(), waiting: false, updated: session.created_ms };
        app.sessions_mut().stored.insert(id, Stored { summary, parent: None, forked_at: None, harness: None, model: None, delegated: false, attached_delegation: false, turns: None });
    }
    shell::sidebar::reorder(app);
}

pub fn show(app: &mut App, id: &str) -> Option<Task<Message>> {
    let followed = app.sessions().get(id).and_then(Session::remote).is_some_and(|r| r.ended.is_none());
    followed.then(|| shell::show_screen(app, SCREEN))
}

pub fn opened(app: &mut App, view: Arc<RemoteView>, peer_name: String) -> Task<Message> {
    let close = close(app);
    let writer = Arc::clone(view.writer());
    let dom = writer.with_dom(Dom::clone);
    let id = key(&view.peer().to_string(), view.session());
    let session = Session::new(Source::Remote(Remote { view, peer_name, ended: None }), Some(writer), dom);
    app.sessions_mut().open.insert(id.clone(), session);
    let show = shell::show_screen(app, SCREEN);
    Task::batch([close, show, react(app, &Change::Loaded(id))])
}

pub fn close(app: &mut App) -> Task<Message> { shown(app).map(|(id, ..)| id.clone()).map_or_else(Task::none, |id| super::close(app, id.as_str(), false)) }

pub(super) fn ended(app: &mut App, id: &SessionId) {
    if let Some(Session { source: Source::Remote(remote), .. }) = app.sessions_mut().get_mut(id.as_str()) {
        remote.ended = Some(remote.view.ended().unwrap_or_else(|| "the owner closed the session".to_owned()));
    }
}

pub fn answer(app: &mut App, decision: NodeId, answer: Answer) -> Task<Message> {
    let Some(view) = shown(app).map(|(.., r)| Arc::clone(&r.view)) else { return Task::none() };
    Task::perform(async move { view.answer(decision, answer.values, answer.reason).await.map_err(|e| e.to_string()) }, move |r| own(Msg::Answered(decision, r)))
}

pub(super) fn send(app: &mut App, id: &SessionId, prompt: Prompt) -> Task<Message> {
    let Some(remote) = app.sessions().get(id.as_str()).and_then(Session::remote) else { return Task::none() };
    let (checked, view) = (remote.can_send(), Arc::clone(&remote.view));
    if let Err(reason) = checked {
        app.notify(reason);
        return crate::hooks::unsent(app, Some(id), &prompt.text);
    }
    let (id, text) = (id.clone(), prompt.text);
    if let Some(session) = app.sessions_mut().get_mut(id.as_str()) { session.sent = true }
    let sent = text.clone();
    Task::perform(async move { view.prompt(&sent).await.map_err(|e| e.to_string()) }, move |r| own(Msg::Sent(id.clone(), text.clone(), r)))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    if let Msg::Close = msg {
        return Task::batch([shell::close_screen(app, SCREEN), close(app)]);
    }
    if let Msg::Sent(id, text, result) = msg {
        let Some(session) = app.sessions().get(id.as_str()) else { return Task::none() };
        let Err(error) = result else { return Task::none() };
        let peer = session.remote().map_or_else(String::new, |r| r.peer_name.clone());
        return super::undelivered(app, &id, Prompt { text, ..Default::default() }, format!("{peer} didn't take the prompt: {error}"));
    }
    let Some(remote) = shown_mut(app) else { return Task::none() };
    match msg {
        Msg::Answered(_, Err(error)) => return Task::done(Message::Notice(format!("{} didn't take the answer: {error}", remote.peer_name))),
        Msg::Fork => {
            let (peer, session) = (remote.view.peer().to_string(), remote.view.session().to_owned());
            return crate::hooks::fork_remote(app, peer, session);
        }
        Msg::Answered(_, Ok(())) | Msg::Sent(..) | Msg::Close => {}
    }
    Task::none()
}

pub fn view(app: &App) -> Option<Element<'_, Message>> {
    let (id, session, remote) = shown(app)?;
    let access: Vec<&str> = remote.view.actions().iter().map(|action| action.as_str()).collect();
    let harness = session.harness_id().unwrap_or("harness");
    let subtitle = format!("{} · {harness} · {}", remote.peer_name, if access.is_empty() { "some prompts".to_owned() } else { access.join(", ") });
    let title = session.summary().map_or_else(|| format!("Session {}", remote.view.session()), |s| s.title.clone());
    let fork = remote.view.can(Action::Fork).then(|| text_button("Fork to this node", ButtonKind::Secondary, Some(own(Msg::Fork))));
    let title = column![label(title, TextRole::Title, Tone::Normal), label(subtitle, TextRole::Caption, Tone::Muted)].spacing(sp(SpaceRole::Xs)).width(Fill);
    let header = row![title].push(fork).push(icon_button(Icon::X, "Close", Some(own(Msg::Close)))).spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
    Some(column![container(header).padding([sp(SpaceRole::L), sp(SpaceRole::Xl)]), container(crate::hooks::chat_view(app, Some(id))).height(Fill)].into())
}

/// A node's display name: this machine's label, or the peer's name, or the key's short form.
pub fn peer_name(app: &App, key: &str) -> String {
    let local = &app.services.node;
    if key == local.key && !local.label.is_empty() {
        return local.label.clone();
    }
    omgui_p2p::Node::parse_key(key).map_or_else(|_| key.to_owned(), |key| app.services.peer.get().map_or_else(|| key.fmt_short(), |node| node.peer_name(&key)))
}
