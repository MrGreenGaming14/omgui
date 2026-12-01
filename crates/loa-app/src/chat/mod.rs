//! The center for the active session: the transcript with the composer floating over its bottom edge. UI state only;
//! the session itself is read from `app.sessions`.

pub mod composer;
pub mod transcript;

use iced::widget::{column, container, stack};
use iced::{Element, Fill, Padding, Subscription, Task};
use loa_core::{ElementKind, Op, attr};

use crate::app::{App, Message};
use crate::kit::style;
use crate::kit::theme::{LayoutRole, SpaceRole, sp, width};
use crate::sessions::{Change, Session};

#[derive(Clone, Debug)]
pub enum Msg {
    Composer(composer::Message),
    Transcript(transcript::Message),
}

#[derive(Default)]
pub struct State {
    pub composer: composer::State,
    pub transcript: transcript::State,
}

fn own(msg: Msg) -> Message { Message::Chat(msg) }

pub fn boot(app: &mut App) {
    app.chat.transcript.set_bottom_inset(width(LayoutRole::ComposerInset));
    composer::refresh_commands(app);
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Composer(msg) => composer::update(app, msg),
        Msg::Transcript(msg) => {
            if matches!(msg, transcript::Message::Copy(_)) && (app.shell.palette.is_open() || app.shell.windows.overlay.is_some()) {
                return Task::none();
            }
            let (task, intent) = app.chat.transcript.update(msg);
            if let Some(session) = app.sessions.active_mut() {
                session.scroll = app.chat.transcript.saved_scroll();
            }
            let task = task.map(|m| own(Msg::Transcript(m)));
            let follow = match intent {
                Some(transcript::Intent::Rewind(node)) => match app.sessions.active.clone() {
                    Some(id) => crate::sessions::branch::rewind(app, &id, node),
                    None => Task::none(),
                },
                Some(transcript::Intent::OpenLink(link)) => {
                    open_link(app, &link);
                    Task::none()
                }
                None => Task::none(),
            };
            Task::batch([task, follow])
        }
    }
}

/// The center for the active session: the transcript with the composer floating over its bottom edge.
pub fn view(app: &App) -> Element<'_, Message> {
    let Some((id, session)) = app.sessions.active.as_ref().and_then(|id| Some((id, app.sessions.get(id.as_str())?))) else { return composer::view(app) };
    let transcript = app.chat.transcript.view(&session.dom, |m| own(Msg::Transcript(m)), move |slot| crate::decisions::card(app, id, slot.node));
    let composer = container(container(composer::view(app)).width(Fill).max_width(width(LayoutRole::ComposerWidth)));
    let composer = composer.center_x(Fill).padding(Padding::from([sp(SpaceRole::M), sp(SpaceRole::Xl)]).top(sp(SpaceRole::Xl))).style(style::composer_fade);
    let parent: Element<'_, Message> = stack![container(transcript).height(Fill), container(composer).align_bottom(Fill)].into();
    match crate::panels::subagents::view_child_center(app) {
        Some((strip, child)) => column![strip, container(child.unwrap_or(parent)).height(Fill)].into(),
        None => parent,
    }
}

/// Restores the active session's transcript scroll position after the chat becomes visible again.
pub fn restore_scroll(app: &mut App) -> Task<Message> {
    let Some(saved) = app.sessions.active().map(|s| s.scroll) else { return Task::none() };
    app.chat.transcript.restore(saved).map(|m| own(Msg::Transcript(m)))
}

/// Shows the active session in the chat, composer and frame.
fn present(app: &mut App) -> Task<Message> {
    let empty = loa_core::Dom::new();
    let active = app.sessions.active();
    app.chat.transcript.load(active.map_or(&empty, |s| &s.dom));
    let cwd = active.and_then(Session::cwd).unwrap_or_else(|| app.shell.workspace.cwd.clone());
    let restore = restore_scroll(app);
    composer::follow(app);
    crate::shell::workspace::sync_project_tabs(app);
    Task::batch([restore, crate::terminal::follow(app, cwd)])
}

/// Draws each change into the transcripts that show its session.
pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(_) => present(app),
        Change::Loaded(id) => {
            if let Some(Session { view: Some(view), dom, .. }) = app.sessions.get_mut(id.as_str()) { view.load(dom) }
            if app.sessions.is_active(id.as_str()) { present(app) } else { Task::none() }
        }
        Change::Patch(id, patch) => {
            let active = app.sessions.is_active(id.as_str());
            let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
            if let Some(view) = &mut session.view { view.apply(patch, &session.dom) }
            if !active { return Task::none() }
            app.chat.transcript.apply(patch, &session.dom);
            let commands = matches!(patch.op, Op::Insert { kind: ElementKind::Ext, .. }) && session.dom.get(patch.node).and_then(|n| n.str_attr(attr::TYPE)) == Some(composer::COMMANDS_EXT);
            if commands { composer::refresh_commands(app) }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Opens a web link from a transcript in the browser.
pub fn open_link(app: &mut App, link: &str) {
    if !(link.starts_with("https://") || link.starts_with("http://")) {
        app.notify(format!("Only web links open in the browser: {link}"));
    } else if let Err(error) = app.services.opener.open_url(link) {
        app.notify(format!("Can't open {link}: {error}"));
    }
}

pub fn subscription(app: &App) -> Subscription<Message> { composer::subscription(app) }
