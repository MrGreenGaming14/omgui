use iced::widget::{column, container, pane_grid::Direction};
use iced::{Element, Fill, Task};
use omgui_bus::SessionId;
use omgui_contracts_base::session::SessionSummary;
use omgui_ui_chat::chat;
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::tiles::{Edit, SESSION_CHAT_PREFIX, chat_session, shown_ids};
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use omgui_ui_kit::widgets::{label, text_button};
use omgui_ui_session::sessions::{self, StateAccess as _};

pub(super) fn choices(app: &App) -> Vec<&SessionSummary> {
    let sessions = app.sessions();
    let mut choices: Vec<_> = sessions.rows().filter(|row| {
        !sessions.is_active(row.id.as_str()) && !sessions.is_attached_delegation(row.id.as_str())
    }).collect();
    choices.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    choices
}

pub(super) fn commands(app: &App) -> Vec<(String, String)> {
    choices(app).into_iter().map(|row| (row.id.to_string(), format!("Open Chat for {}", name(row)))).collect()
}

pub(super) fn name(summary: &SessionSummary) -> String {
    match summary.project.as_deref() {
        Some(project) => format!("{} · {project}", summary.title),
        None => summary.title.clone(),
    }
}

pub(super) fn open(app: &mut App, id: &str) -> Task<Message> {
    if app.sessions().summary(id).is_none() || app.sessions().is_attached_delegation(id) {
        app.notify("This session is not available for a pinned Chat");
        return Task::none();
    }
    let tab = format!("{SESSION_CHAT_PREFIX}{id}");
    if app.shell.tiles.holds(&tab) {
        return super::tiles::reveal(app, &tab);
    }
    let tiles = &app.shell.tiles;
    let target = tiles.focus.filter(|pane| tiles.grid.get(*pane).is_some_and(|stack| stack.tabs[stack.active] != "sidebar"))
        .or_else(|| tiles.find("chat").map(|(pane, _)| pane)).or(tiles.focus);
    let Some(pane) = target else { return Task::none() };
    let opened = super::tiles::update(app, omgui_ui_core::shell::tiles::Msg::EditKind(pane, Edit::Split(Direction::Right), tab.clone()));
    opened.chain(app.shell.tiles.find(&tab).map_or_else(Task::none, |(pane, _)| super::tiles::focus_keyboard(app, pane)))
}

pub(super) fn load(app: &mut App, id: &str) -> Task<Message> {
    load_session(app, SessionId::from(id))
}

pub(super) fn load_tab(app: &mut App, tab: &str) -> Task<Message> {
    chat_session(tab).map_or_else(Task::none, |id| load(app, id))
}

pub(super) fn load_active(app: &mut App, pane: iced::widget::pane_grid::Pane) -> Task<Message> {
    let id = app.shell.tiles.grid.get(pane).and_then(|stack| chat_session(&stack.tabs[stack.active]))
        .filter(|id| app.sessions().get(id).is_none()).map(SessionId::from);
    id.map_or_else(Task::none, |id| load_session(app, id))
}

fn load_session(app: &mut App, id: SessionId) -> Task<Message> {
    match sessions::open_in_tile(app, id) {
        Ok(task) => task,
        Err(error) => { app.notify(error); Task::none() }
    }
}

pub(super) fn restore(app: &mut App) -> Task<Message> {
    let tabs = shown_ids(app);
    Task::batch(tabs.iter().filter_map(|tab| chat_session(tab)).map(|id| load(app, id)))
}

pub(super) fn primary_owns(app: &App, id: &str) -> bool {
    app.sessions().is_active(id) && ["chat", "composer"].iter().any(|tile| {
        app.shell.tiles.rendered(tile) || app.shell.windows.is_detached(tile)
    })
}

pub(super) fn view<'a>(app: &'a App, id: &str) -> Element<'a, Message> {
    let session = app.sessions().get(id);
    let summary = app.sessions().summary(id);
    let heading = label(summary.map_or("Pinned Chat", |summary| summary.title.as_str()), T::Heading, Tone::Normal);
    let project = summary.and_then(|summary| summary.project.as_deref()).map(|project| label(project, T::Caption, Tone::Muted));
    let status = session.and_then(|session| sessions::turn_status(&session.dom)).map(|status| label(status, T::Caption, Tone::Muted));
    let body = if primary_owns(app, id) {
        label("This session is open in the main Chat. Choose another session in the sidebar to compare them.", T::Body, Tone::Muted).into()
    } else if session.is_some() {
        chat::view_pinned(app, &SessionId::from(id))
    } else {
        let open = Message::Run(format!("chat.load.{id}"));
        column![label("The pinned session is not open.", T::Body, Tone::Muted),
            text_button("Open session here", ButtonKind::Secondary, Some(open))].spacing(sp(Sp::S)).into()
    };
    column![container(column![heading, project, status].spacing(sp(Sp::Xs))).padding(sp(Sp::M)), container(body).height(Fill)]
        .width(Fill).height(Fill).into()
}
