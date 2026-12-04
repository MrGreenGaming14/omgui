use crate::sessions::StateAccess as _;

use iced::widget::{column, container, row};
use iced::{Element, Fill};
use omgui_bus::SessionId;
use omgui_contracts::harness::VerifiedRewindCheckpoint;
use omgui_core::NodeId;
use omgui_session::{library::Live, rewind as journal};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use omgui_ui_kit::widgets::{label, text_button};
use super::Msg;

#[derive(Clone)]
pub enum Finished {
    Rejected { reason: String, checkpoint: Option<(u64, journal::RewindDraft)> },
    Recover { retire: bool, reason: Option<String> },
}

/// A rewind that needs recovery: why, the draft it left, the fork it offers and an uncertain delivery.
pub struct Recovery {
    pub blocked: bool,
    pub reason: String,
    pub draft: Option<journal::RewindDraft>,
    pub fork: Option<Fork>,
    pub delivery: Option<UncertainDelivery>,
}

impl Recovery {
    pub fn block_reason(&self) -> Option<&'static str> {
        if self.delivery.is_some() { Some("Resolve the recovered prompt delivery before continuing") }
        else { self.blocked.then_some("Recover this rewind before continuing") }
    }
}

pub struct UncertainDelivery {
    pub operation: NodeId,
    pub id: NodeId,
    pub text: String,
}

/// A recovered draft on its way to the harness.
#[derive(Clone)]
pub struct Delivery {
    pub delegated_send: Option<crate::sessions::delegation::DelegatedSend>,
    pub live: Live,
    pub operation: NodeId,
    pub id: NodeId,
}

#[derive(Clone)]
pub struct Fork {
    pub seq: u64,
    pub turn: usize,
    pub verified: VerifiedRewindCheckpoint,
}

#[doc(hidden)]
pub fn has_draft(app: &App, id: &SessionId) -> bool {
    app.sessions().get(id.as_str()).is_some_and(|session| session.rewind_draft.is_some())
}

#[doc(hidden)]
pub fn remember_draft(app: &mut App, id: &SessionId) { let f = crate::hooks::lifecycle(app).remember_draft; f(app, id) }

pub fn view<'a>(session: &'a super::Session, id: &SessionId) -> Option<Element<'a, Message>> {
    let recovery = session.rewind_recovery.as_ref()?;
    if let Some(delivery) = &recovery.delivery {
        let action = |restore| Some(Message::from(Msg::ResolveDraftDelivery { session: id.clone(), restore }));
        return Some(container(column![
            label("Recovered prompt delivery is uncertain", T::Body, Tone::Danger),
            label(&recovery.reason, T::Caption, Tone::Muted),
            label(&delivery.text, T::Body, Tone::Muted),
            row![
                text_button("Restore submitted text", ButtonKind::Ghost, action(true)),
                text_button("Keep current draft", ButtonKind::Ghost, action(false)),
            ].spacing(sp(Sp::S)),
        ].spacing(sp(Sp::Xs))).padding(sp(Sp::M)).width(Fill).into());
    }
    let action = |fork| Message::from(Msg::RecoverRewind { session: id.clone(), fork });
    let actions = row![
        recovery.fork.as_ref().map(|fork| text_button(format!("Fork from turn {}", fork.turn), ButtonKind::Ghost, Some(action(true)))),
        (recovery.blocked && recovery.draft.is_some()).then(|| text_button("Start fresh with draft", ButtonKind::Ghost, Some(action(false)))),
    ].spacing(sp(Sp::S));
    Some(container(column![
        label(if recovery.blocked { "Rewind needs recovery" } else { "Rewind rejected" }, T::Body, Tone::Danger),
        label(&recovery.reason, T::Caption, Tone::Muted),
        actions,
    ].spacing(sp(Sp::Xs))).padding(sp(Sp::M)).width(Fill).into())
}
