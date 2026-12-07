use omgui_bus::SessionId;
use omgui_core::NodeId;
use iced::{Element, Task};
use omgui_contracts_harness::Answer;
use omgui_ui_core::app::{App, Message};

#[derive(Clone, Debug)]
pub enum Msg {
    Answered { session: SessionId, decision: NodeId, result: Result<(String, Option<NodeId>), String> },
}

/// A session in plan mode: the plan step a revision answers.
pub struct Plan { pub step: Option<NodeId> }

pub fn chip(app: &App, compact: bool) -> Element<'_, Message> { (crate::hooks::lifecycle(app).plan_chip)(app, compact) }
pub fn answer_plan(app: &mut App, session: SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let f = crate::hooks::lifecycle(app).answer_plan;
    f(app, session, decision, answer)
}
