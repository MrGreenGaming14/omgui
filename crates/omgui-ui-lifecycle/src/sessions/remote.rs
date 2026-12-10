use omgui_ui_session::sessions::StateAccess as _;
use omgui_app::remote::{RemoteBinding, RemoteSession, key};

use iced::widget::{column, container, row};
use iced::{Alignment, Element, Fill, Task};
use omgui_bus::SessionId;
use omgui_contracts_harness::{Answer, Prompt};
use omgui_contracts_base::session::SessionSummary;
use omgui_core::{Dom, NodeId};
use omgui_trust::Action;

use omgui_ui_session::sessions::{self as session, Change, Session, Source, Stored};
use omgui_ui_session::sessions::remote::{Msg, Remote, is_remote, title};
use super::react;
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp};
use omgui_ui_kit::widgets::{icon_button, label, text_button};
use omgui_ui_core::shell;

const SCREEN: &str = "peers";

fn own(msg: Msg) -> Message { Message::from(session::Msg::Remote(msg)) }

fn shown(app: &App) -> Option<(&SessionId, &Session, &Remote)> { app.sessions().open.iter().find_map(|(id, s)| Some((id, s, s.remote()?))) }

fn bound<'a>(app: &'a App, binding: &RemoteBinding) -> Option<&'a Remote> {
    app.sessions().get(binding.id().as_str())?.remote().filter(|remote| remote.binding.same_binding(binding))
}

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
    let followed = app.sessions().get(id).and_then(Session::remote).is_some_and(|r| r.binding.ended().is_none());
    followed.then(|| shell::show_screen(app, SCREEN))
}

pub fn opened(app: &mut App, binding: RemoteBinding, peer_name: String) -> Task<Message> {
    let Ok(writer) = binding.journal() else { return Task::none() };
    if bound(app, &binding).is_some() { return shell::show_screen(app, SCREEN) }
    let close = close(app);
    let dom = writer.with_dom(Dom::clone);
    let id = binding.id().clone();
    let session = Session::new(Source::Remote(Remote { binding, peer_name }), Some(writer), dom);
    app.sessions_mut().open.insert(id.clone(), session);
    let show = shell::show_screen(app, SCREEN);
    Task::batch([close, show, react(app, &Change::Loaded(id))])
}

pub fn close(app: &mut App) -> Task<Message> { shown(app).map(|(id, ..)| id.clone()).map_or_else(Task::none, |id| super::close(app, id.as_str(), false)) }

pub fn answer(app: &mut App, id: &SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let Some(remote) = app.sessions().get(id.as_str()).and_then(Session::remote) else { return Task::none() };
    let binding = remote.binding.clone();
    let request = binding.clone();
    Task::perform(async move { request.answer(decision, answer).await.map_err(|e| e.to_string()) }, move |r| own(Msg::Answered(binding.clone(), r)))
}

pub(super) fn send(app: &mut App, id: &SessionId, prompt: Prompt) -> Task<Message> {
    let Some(remote) = app.sessions().get(id.as_str()).and_then(Session::remote) else { return Task::none() };
    if let Err(reason) = remote.can_send() {
        app.notify(reason);
        return (omgui_ui_session::hooks::chat(app).unsent)(app, Some(id), &prompt.text);
    }
    let binding = remote.binding.clone();
    if let Some(session) = app.sessions_mut().get_mut(id.as_str()) { session.sent = true }
    let (request, text) = (binding.clone(), prompt.text.clone());
    Task::perform(async move { request.send(prompt).await.map_err(|e| e.to_string()) }, move |r| own(Msg::Sent(binding.clone(), text.clone(), r)))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Close => Task::batch([shell::close_screen(app, SCREEN), close(app)]),
        Msg::Sent(binding, text, Err(error)) => {
            let Some(remote) = bound(app, &binding) else { return Task::none() };
            let reason = format!("{} didn't take the prompt: {error}", remote.peer_name);
            super::undelivered(app, binding.id(), Prompt { text, ..Default::default() }, reason)
        }
        Msg::Answered(binding, Err(error)) => {
            let Some(remote) = bound(app, &binding) else { return Task::none() };
            Task::done(Message::Notice(format!("{} didn't take the answer: {error}", remote.peer_name)))
        }
        Msg::Fork => {
            let Some((.., remote)) = shown(app) else { return Task::none() };
            let (peer, session) = (remote.binding.peer().to_string(), remote.binding.session().to_owned());
            (omgui_ui_session::hooks::configuration(app).fork_remote)(app, peer, session)
        }
        Msg::Answered(_, Ok(())) | Msg::Sent(_, _, Ok(())) => Task::none(),
    }
}

pub fn view(app: &App) -> Option<Element<'_, Message>> {
    let (id, session, remote) = shown(app)?;
    let (access, can_fork) = remote.binding.with_actions(|actions| {
        (actions.iter().map(|action| action.as_str()).collect::<Vec<_>>().join(", "), actions.contains(&Action::Fork))
    });
    let harness = session.harness_id().unwrap_or("harness");
    let subtitle = format!("{} · {harness} · {}", remote.peer_name, if access.is_empty() { "some prompts" } else { &access });
    let title = session.summary().map_or_else(|| format!("Session {}", remote.binding.session()), |s| s.title.clone());
    let fork = can_fork.then(|| text_button("Fork to this node", ButtonKind::Secondary, Some(own(Msg::Fork))));
    let title = column![label(title, TextRole::Title, Tone::Normal), label(subtitle, TextRole::Caption, Tone::Muted)].spacing(sp(SpaceRole::Xs)).width(Fill);
    let header = row![title].push(fork).push(icon_button(Icon::X, "Close", Some(own(Msg::Close)))).spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
    Some(column![container(header).padding([sp(SpaceRole::L), sp(SpaceRole::Xl)]), container((omgui_ui_session::hooks::chat(app).view)(app, Some(id))).height(Fill)].into())
}
