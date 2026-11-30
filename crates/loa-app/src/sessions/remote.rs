//! Peers' sessions: the ones shared with this node are rows of the sidebar, and one at a time opens as a session
//! mirrored over `omp/session/1`, drawn on the peers screen, prompted and answered as its grant allows.

use std::sync::Arc;

use iced::widget::{button, column, container, row, text_input};
use iced::{Alignment, Element, Fill, Task};
use loa_bus::SessionId;
use loa_contracts::harness::Answer;
use loa_contracts::session::SessionSummary;
use loa_core::{Dom, NodeId, attr};
use loa_p2p::{RemoteSession, RemoteView};
use loa_trust::Action;

use super::{Change, Session, Source, Stored, react};
use crate::app::{App, Message};
use crate::chat::transcript;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, pad_x, sp, text_size as ts, width};
use crate::kit::widgets::{icon_button, label, text_button};
use crate::{decisions, settings, shell};

/// Ids of peers' sessions: `peer:<node key>:<session id>`.
pub const PREFIX: &str = "peer:";
/// The screen that shows the open peer session.
const SCREEN: &str = "peers";

#[derive(Clone, Debug)]
pub enum Msg {
    Chat(transcript::Message),
    Answered(NodeId, Result<(), String>),
    Input(String),
    Send,
    Sent(Result<(), String>),
    Fork,
    Close,
}

/// How this node follows a peer's session; `ended`: why it stopped following the owner.
pub struct Remote { pub view: Arc<RemoteView>, peer_name: String, input: String, sending: bool, ended: Option<String> }

impl Remote {
    fn can_drive(&self) -> bool { self.ended.is_none() && self.view.can(Action::Drive) }
    pub fn view_only(&self) -> bool { !self.can_drive() }
}

fn own(msg: Msg) -> Message { Message::Sessions(super::Msg::Remote(msg)) }

pub fn is_remote(id: &str) -> bool { id.starts_with(PREFIX) }

fn key(peer: &str, session: &str) -> SessionId { SessionId::from(format!("{PREFIX}{peer}:{session}")) }

/// The open peer session.
fn shown(app: &App) -> Option<(&SessionId, &Session, &Remote)> { app.sessions.open.iter().find_map(|(id, s)| Some((id, s, s.remote()?))) }

fn shown_mut(app: &mut App) -> Option<&mut Remote> { app.sessions.open.values_mut().find_map(|s| if let Source::Remote(remote) = &mut s.source { Some(remote) } else { None }) }

/// The sessions peers share with this node, as sidebar rows.
pub fn list(app: &mut App, shared: &[RemoteSession]) {
    app.sessions.stored.retain(|id, _| !is_remote(id.as_str()));
    for session in shared {
        let id = key(&session.peer.to_string(), &session.id);
        let title = if session.title.is_empty() { format!("Session {}", session.id) } else { session.title.clone() };
        let summary = SessionSummary { id: id.to_string(), title, project: None, node: session.peer.to_string(), pinned: false, waiting: false, updated: session.created_ms };
        app.sessions.stored.insert(id, Stored { summary, parent: None, forked_at: None, turns: None });
    }
    shell::sidebar::reorder(app);
}

/// Shows peer session `id` when it is open and still followed; `false` when it must be opened.
pub fn show(app: &mut App, id: &str) -> bool {
    let followed = app.sessions.get(id).and_then(Session::remote).is_some_and(|r| r.ended.is_none());
    if followed { shell::show_screen(app, SCREEN) }
    followed
}

/// A peer's session opened: it replaces the one open before and shows on the peers screen.
pub fn opened(app: &mut App, view: Arc<RemoteView>, peer_name: String) -> Task<Message> {
    let close = close(app);
    let writer = Arc::clone(view.writer());
    let dom = writer.with_dom(Dom::clone);
    let id = key(&view.peer().to_string(), view.session());
    let mut session = Session::new(Source::Remote(Remote { view, peer_name, input: String::new(), sending: false, ended: None }), Some(writer), dom);
    session.view = Some(transcript::State::of(&session.dom, &app.shell.theme, false));
    app.sessions.open.insert(id.clone(), session);
    shell::show_screen(app, SCREEN);
    Task::batch([close, react(app, &Change::Loaded(id))])
}

/// Closes the open peer session.
pub fn close(app: &mut App) -> Task<Message> { shown(app).map(|(id, ..)| id.clone()).map_or_else(Task::none, |id| super::close(app, id.as_str(), false)) }

/// The owner's feed ended.
pub(super) fn ended(app: &mut App, id: &SessionId) {
    if let Some(Session { source: Source::Remote(remote), .. }) = app.sessions.get_mut(id.as_str()) {
        remote.ended = Some(remote.view.ended().unwrap_or_else(|| "the owner closed the session".to_owned()));
    }
}

/// Answers decision `decision` of the open peer session, as its card asked.
pub fn answer(app: &mut App, decision: NodeId, answer: Answer) -> Task<Message> {
    let Some(view) = shown(app).map(|(.., r)| Arc::clone(&r.view)) else { return Task::none() };
    Task::perform(async move { view.answer(decision, answer.values, answer.reason).await.map_err(|e| e.to_string()) }, move |r| own(Msg::Answered(decision, r)))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    if let Msg::Close = msg {
        app.shell.screen.take_if(|screen| *screen == SCREEN);
        return close(app);
    }
    if let Msg::Chat(message) = msg {
        let Some(chat) = app.sessions.open.values_mut().find(|s| s.remote().is_some()).and_then(|s| s.view.as_mut()) else { return Task::none() };
        let (task, intent) = chat.update(message);
        match intent {
            Some(transcript::Intent::Rewind(_)) => app.notify("Only the owner rewinds this session; fork it to rewind a copy on this node"),
            Some(transcript::Intent::OpenLink(url)) => { if let Err(error) = app.services.opener.open_url(&url) { app.notify(error.to_string()) } }
            None => {}
        }
        return task.map(|m| own(Msg::Chat(m)));
    }
    let Some(remote) = shown_mut(app) else { return Task::none() };
    match msg {
        Msg::Answered(_, Err(error)) => return Task::done(Message::Notice(format!("{} didn't take the answer: {error}", remote.peer_name))),
        Msg::Input(input) => remote.input = input,
        Msg::Send => {
            let text = remote.input.trim();
            if text.is_empty() || remote.sending || !remote.can_drive() { return Task::none() }
            let (text, view) = (text.to_owned(), Arc::clone(&remote.view));
            remote.sending = true;
            return Task::perform(async move { view.prompt(&text).await.map_err(|e| e.to_string()) }, |r| own(Msg::Sent(r)));
        }
        Msg::Sent(result) => {
            remote.sending = false;
            match result {
                Ok(()) => remote.input.clear(),
                Err(error) => return Task::done(Message::Notice(format!("{} didn't take the prompt: {error}", remote.peer_name))),
            }
        }
        Msg::Fork => {
            let (peer, session) = (remote.view.peer().to_string(), remote.view.session().to_owned());
            return settings::peers::update(app, settings::peers::Msg::ForkRemote { peer, session });
        }
        Msg::Answered(_, Ok(())) | Msg::Chat(_) | Msg::Close => {}
    }
    Task::none()
}

/// The peers screen's view of the open peer session; `None` when none is open.
pub fn view(app: &App) -> Option<Element<'_, Message>> {
    let (id, session, remote) = shown(app)?;
    let chat = session.view.as_ref()?;
    let access: Vec<&str> = remote.view.actions().iter().map(|action| action.as_str()).collect();
    let harness = session.dom.root().and_then(|root| root.str_attr(attr::HARNESS)).unwrap_or("harness");
    let subtitle = format!("{} · {harness} · {}", remote.peer_name, if access.is_empty() { "some prompts".to_owned() } else { access.join(", ") });
    let title = SessionSummary::from_dom(&session.dom, false).map_or_else(|| format!("Session {}", remote.view.session()), |s| s.title);
    let fork = remote.view.can(Action::Fork).then(|| text_button("Fork to this node", ButtonKind::Secondary, Some(own(Msg::Fork))));
    let title = column![label(title, TextRole::Title, Tone::Normal), label(subtitle, TextRole::Caption, Tone::Muted)].spacing(sp(SpaceRole::Xs)).width(Fill);
    let header = row![title].push(fork).push(icon_button(Icon::X, "Close", Some(own(Msg::Close)))).spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
    let chat = chat.view(&session.dom, |m| own(Msg::Chat(m)), move |slot| decisions::card(app, id, slot.node));
    let footer: Element<'_, Message> = if let Some(reason) = &remote.ended {
        label(format!("No longer following {}: {reason}", remote.peer_name), TextRole::Caption, Tone::Muted).into()
    } else if remote.can_drive() {
        let ready = !remote.sending && !remote.input.trim().is_empty();
        let input = text_input(&format!("Prompt {}'s harness", remote.peer_name), &remote.input).on_input(|s| own(Msg::Input(s))).on_submit_maybe(ready.then_some(own(Msg::Send)));
        let send = button(tinted(Icon::ArrowUp, TextRole::Heading, Tone::OnAccent)).style(style::button(ButtonKind::Primary)).padding(sp(SpaceRole::S)).on_press_maybe(ready.then_some(own(Msg::Send)));
        row![input.style(style::input).padding(sp(SpaceRole::S)).size(ts(TextRole::Body)), send].spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into()
    } else {
        label(format!("View only: {}'s grant doesn't let this node prompt or answer", remote.peer_name), TextRole::Caption, Tone::Muted).into()
    };
    let footer = container(container(footer).width(Fill).max_width(width(LayoutRole::ComposerWidth))).center_x(Fill).padding(pad_x(SpaceRole::Xl).top(sp(SpaceRole::S)).bottom(sp(SpaceRole::L)));
    Some(column![container(header).padding([sp(SpaceRole::L), sp(SpaceRole::Xl)]), container(chat).height(Fill), footer].into())
}
