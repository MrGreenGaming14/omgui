use omgui_ui_session::sessions::StateAccess as _;
use std::sync::Arc;

use iced::widget::text::Wrapping;
use iced::widget::{column, container, operation, row};
use iced::{Alignment, Element, Fill, Task};
use omgui_bus::SessionId;
use omgui_contracts_harness::{BtwRecord, BtwTurn, HarnessSession};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use omgui_ui_kit::widgets::{badge, card, icon_button, input, label, scrollable, text_button};
use omgui_ui_core::shell;

const FOLLOW_UP_ID: &str = "omgui-btw-follow-up";

#[derive(Clone, Debug)]
pub enum Msg {
    Typed(String),
    Ask,
    FollowUp(String),
    FollowUpTyped(String),
    AskFollowUp,
    CloseFollowUp,
    Cancel(String),
    Asked { session: SessionId, question: String, target: Option<String>, clear: bool, result: Result<(), String> },
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

use omgui_ui_session::sessions::btw::available;

fn active_harness(app: &App) -> Option<Arc<dyn HarnessSession>> {
    let session = app.sessions().active().filter(|_| available(app))?;
    session.harness.clone()
}

pub fn ask(app: &mut App, question: &str) -> Task<Message> {
    let open = shell::open_tab(app, "btw");
    Task::batch([open, send(app, question, None, false)])
}

fn send(app: &mut App, question: &str, target: Option<String>, clear: bool) -> Task<Message> {
    let question = question.trim().to_owned();
    if question.is_empty() { return Task::none() }
    let Some(id) = app.sessions().active.clone().filter(|_| available(app)) else { return Task::none() };
    let session = app.sessions().active().unwrap();
    if let Some(reason) = session.binding_send_block() {
        app.notify(reason);
        return Task::none();
    }
    if session.btw_running() {
        app.notify("A side question is already running");
        return Task::none();
    }
    let Some(harness) = active_harness(app) else { return Task::none() };
    let sent = (question.clone(), target.clone());
    Task::perform(
        async move { harness.btw(sent.0, sent.1).await.map(drop).map_err(|error| error.msg) },
        move |result| own(Msg::Asked { session: id, question, target, clear, result }),
    )
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Typed(text) => {
            if let Some(session) = app.sessions_mut().active_mut() { session.btw_draft = text }
            Task::none()
        }
        Msg::Ask => {
            let Some(session) = app.sessions().active() else { return Task::none() };
            let question = session.btw_draft.clone();
            send(app, &question, None, true)
        }
        Msg::FollowUp(id) => {
            if let Some(session) = app.sessions_mut().active_mut() { session.btw_target = Some(id) }
            operation::focus(FOLLOW_UP_ID)
        }
        Msg::FollowUpTyped(text) => {
            if let Some(session) = app.sessions_mut().active_mut() { session.btw_follow_up_draft = text }
            Task::none()
        }
        Msg::AskFollowUp => {
            let Some(session) = app.sessions().active() else { return Task::none() };
            let Some(target) = session.btw_target.clone() else { return Task::none() };
            let question = session.btw_follow_up_draft.clone();
            send(app, &question, Some(target), true)
        }
        Msg::CloseFollowUp => {
            if let Some(session) = app.sessions_mut().active_mut() { session.btw_target = None }
            Task::none()
        }
        Msg::Cancel(id) => match active_harness(app) {
            Some(harness) => omgui_ui_core::app::fallible(async move { harness.btw_cancel(Some(id)).await.map(drop) }),
            None => Task::none(),
        },
        Msg::Asked { session, question, target, clear, result } => {
            match result {
                Ok(()) => {
                    if clear && let Some(session) = app.sessions_mut().get_mut(session.as_str()) {
                        let draft = if target.is_some() { &mut session.btw_follow_up_draft } else { &mut session.btw_draft };
                        if draft.trim() == question { draft.clear() }
                        if session.btw_target == target { session.btw_target = None }
                    }
                }
                Err(error) => app.notify(format!("Can't ask a side question: {error}")),
            }
            Task::none()
        }
    }
}

fn tone(status: &str) -> Tone {
    match status {
        "running" => Tone::Accent,
        "error" => Tone::Danger,
        "complete" => Tone::Ok,
        _ => Tone::Muted,
    }
}

fn turn<'a>(question: &'a str, answer: &'a str, status: &'a str, error: Option<&'a str>) -> Element<'a, Message> {
    let mut body = column![
        row![label(question, T::Body, Tone::Normal), (!status.is_empty()).then(|| badge(status, tone(status)))].spacing(sp(Sp::S)).align_y(Alignment::Center),
    ].spacing(sp(Sp::Xs)).width(Fill);
    if !answer.is_empty() { body = body.push(label(answer, T::Body, Tone::Muted).wrapping(Wrapping::WordOrGlyph).width(Fill)) }
    if let Some(error) = error { body = body.push(label(error, T::Label, Tone::Danger).wrapping(Wrapping::WordOrGlyph)) }
    body.into()
}

fn record_card<'a>(record: &'a BtwRecord, follow_up: Option<&'a str>, can_ask: bool) -> Element<'a, Message> {
    let mut body = column![turn(&record.question, &record.answer, &record.status, record.error.as_deref())].spacing(sp(Sp::S)).width(Fill);
    for BtwTurn { question, answer, status, error } in &record.follow_ups {
        let head = label(format!("Follow-up: {question}"), T::Label, Tone::Normal);
        body = body.push(column![row![head, (!status.is_empty()).then(|| badge(status.as_str(), tone(status)))].spacing(sp(Sp::S)).align_y(Alignment::Center)]).spacing(sp(Sp::Xs));
        if !answer.is_empty() { body = body.push(label(answer.as_str(), T::Body, Tone::Muted).wrapping(Wrapping::WordOrGlyph).width(Fill)) }
        if let Some(error) = error { body = body.push(label(error.as_str(), T::Label, Tone::Danger).wrapping(Wrapping::WordOrGlyph)) }
    }
    let mut actions = match follow_up {
        Some(draft) => row![
            input("Ask a follow-up question", draft, T::Label, [sp(Sp::S), sp(Sp::M)]).id(FOLLOW_UP_ID).on_input(|text| own(Msg::FollowUpTyped(text))).on_submit(own(Msg::AskFollowUp)).width(Fill),
            text_button("Ask", ButtonKind::Primary, can_ask.then(|| own(Msg::AskFollowUp))),
            icon_button(Icon::X, "Close follow-up", Some(own(Msg::CloseFollowUp))),
        ],
        None => row![text_button("Follow up", ButtonKind::Ghost, Some(own(Msg::FollowUp(record.id.clone()))))],
    }.spacing(sp(Sp::S)).align_y(Alignment::Center);
    if record.running() {
        actions = actions.push(text_button("Cancel", ButtonKind::Secondary, Some(own(Msg::Cancel(record.id.clone())))));
    }
    card(column![body, actions].spacing(sp(Sp::S)).width(Fill)).width(Fill).into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    if !available(app) { return need_omp() }
    let Some(session) = app.sessions().active() else { return need_omp() };
    let can_ask = !session.btw_running();
    let head = row![
        input("Ask a side question about this session", &session.btw_draft, T::Label, [sp(Sp::S), sp(Sp::M)]).on_input(|text| own(Msg::Typed(text))).on_submit(own(Msg::Ask)).width(Fill),
        text_button("Ask", ButtonKind::Primary, can_ask.then(|| own(Msg::Ask))),
    ].spacing(sp(Sp::S)).align_y(Alignment::Center).width(Fill);
    let records = session.btw.iter().map(|record| {
        let follow_up = (session.btw_target.as_deref() == Some(record.id.as_str())).then_some(session.btw_follow_up_draft.as_str());
        record_card(record, follow_up, can_ask)
    });
    let body = column![head, column(records).spacing(sp(Sp::M)).width(Fill)].spacing(sp(Sp::M)).width(Fill);
    scrollable(container(body).padding(sp(Sp::M)).width(Fill)).height(Fill).into()
}

fn need_omp<'a>() -> Element<'a, Message> {
    container(label("Side questions need an omp session", T::Body, Tone::Muted)).center(Fill).into()
}
