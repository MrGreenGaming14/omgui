use crate::sessions::StateAccess as _;
use std::sync::Arc;

use iced::widget::text::Wrapping;
use iced::widget::{column, container, row, scrollable, text_input};
use iced::{Alignment, Element, Fill, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{BtwRecord, BtwTurn, Feature, HarnessSession};

use crate::app::{App, Message};
use crate::kit::style::{self as kit, ButtonKind, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens};
use crate::kit::widgets::{badge, card, label, text_button};
use crate::shell;

#[derive(Clone, Debug)]
pub enum Msg {
    Typed(String),
    Ask,
    FollowUp(String),
    NewTopic,
    Cancel(String),
    Asked { session: SessionId, question: String, target: Option<String>, clear: bool, result: Result<(), String> },
}

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

pub fn available(app: &App) -> bool {
    app.sessions().active().is_some_and(|session| {
        session.is_local() && session.events.is_some() && session.harness.as_ref().is_some_and(|harness| app.services.harnesses.has(harness.harness(), Feature::SessionExtras))
    })
}

fn active_harness(app: &App) -> Option<Arc<dyn HarnessSession>> {
    let session = app.sessions().active().filter(|_| available(app))?;
    session.harness.clone()
}

pub fn blocked_start(app: &mut App, session: Option<&SessionId>, text: &str) -> bool {
    let Some(rest) = text.trim().strip_prefix("/btw") else { return false };
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) { return false }
    let Some(session) = session.and_then(|id| app.sessions().get(id.as_str())) else { return false };
    let dormant = session.harness.is_none() && session.is_local() && session.harness_id().is_some_and(|harness| app.services.harnesses.has(harness, Feature::SessionExtras));
    if !dormant { return false }
    app.notify("Send a message first to start this session");
    true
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
            let (question, target) = (session.btw_draft.clone(), session.btw_target.clone());
            send(app, &question, target, true)
        }
        Msg::FollowUp(id) => {
            if let Some(session) = app.sessions_mut().active_mut() { session.btw_target = Some(id) }
            Task::none()
        }
        Msg::NewTopic => {
            if let Some(session) = app.sessions_mut().active_mut() { session.btw_target = None }
            Task::none()
        }
        Msg::Cancel(id) => match active_harness(app) {
            Some(harness) => crate::app::fallible(async move { harness.btw_cancel(Some(id)).await.map(drop) }),
            None => Task::none(),
        },
        Msg::Asked { session, question, target, clear, result } => {
            match result {
                Ok(()) => {
                    if clear && let Some(session) = app.sessions_mut().get_mut(session.as_str()) {
                        if session.btw_draft.trim() == question { session.btw_draft.clear() }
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

fn record_card(record: &BtwRecord) -> Element<'_, Message> {
    let mut body = column![turn(&record.question, &record.answer, &record.status, record.error.as_deref())].spacing(sp(Sp::S)).width(Fill);
    for BtwTurn { question, answer, status, error } in &record.follow_ups {
        let head = label(format!("Follow-up: {question}"), T::Label, Tone::Normal);
        body = body.push(column![row![head, (!status.is_empty()).then(|| badge(status.as_str(), tone(status)))].spacing(sp(Sp::S)).align_y(Alignment::Center)]).spacing(sp(Sp::Xs));
        if !answer.is_empty() { body = body.push(label(answer.as_str(), T::Body, Tone::Muted).wrapping(Wrapping::WordOrGlyph).width(Fill)) }
        if let Some(error) = error { body = body.push(label(error.as_str(), T::Label, Tone::Danger).wrapping(Wrapping::WordOrGlyph)) }
    }
    let mut actions = row![text_button("Follow up", ButtonKind::Ghost, Some(own(Msg::FollowUp(record.id.clone()))))].spacing(sp(Sp::S)).align_y(Alignment::Center);
    if record.running() {
        actions = actions.push(text_button("Cancel", ButtonKind::Secondary, Some(own(Msg::Cancel(record.id.clone())))));
    }
    body = body.push(actions);
    card(body).width(Fill).into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    if !available(app) { return need_omp() }
    let Some(session) = app.sessions().active() else { return need_omp() };
    let can_ask = !session.btw_running();
    let mut head = column![row![
        text_input("Ask a side question about this session", &session.btw_draft).on_input(|text| own(Msg::Typed(text))).on_submit(own(Msg::Ask)).size(ts(T::Label)).font(tokens().font(T::Label)).style(kit::input).padding([sp(Sp::S), sp(Sp::M)]).width(Fill),
        text_button("Ask", ButtonKind::Primary, can_ask.then(|| own(Msg::Ask))),
    ].spacing(sp(Sp::S)).align_y(Alignment::Center)].spacing(sp(Sp::Xs)).width(Fill);
    if let Some(target) = &session.btw_target {
        head = head.push(row![label(format!("Following up on {target}"), T::Label, Tone::Muted), text_button("New question", ButtonKind::Ghost, Some(own(Msg::NewTopic)))].spacing(sp(Sp::S)).align_y(Alignment::Center));
    }
    let records = session.btw.iter().map(record_card);
    let body = column![head, column(records).spacing(sp(Sp::M)).width(Fill)].spacing(sp(Sp::M)).width(Fill);
    scrollable(container(body).padding(sp(Sp::M)).width(Fill)).height(Fill).into()
}

fn need_omp<'a>() -> Element<'a, Message> {
    container(label("Side questions need an omp session", T::Body, Tone::Muted)).center(Fill).into()
}
