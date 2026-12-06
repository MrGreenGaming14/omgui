//! Goal mode's session view: the chip read from `goal_updated`, and the reply's notice.

use iced::{Element, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::GoalInfo;
use omgui_core::schema::native_attr;
use omgui_core::{Dom, Draft, ElementKind, Value};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::picker::{Choice, picker};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::text::{capitalized, format_count};
use omgui_ui_session::sessions::StateAccess as _;
use omgui_util::text::ellipsize;

pub(super) fn chip(app: &App) -> Option<Element<'_, Message>> {
    let session = app.sessions().active()?;
    let goal = read(&session.dom)?;
    let progress = progress(&goal);
    let objective = ellipsize(&goal.objective, 48);
    let label = format!("Goal · {} · {objective} · {progress}", capitalized(&goal.status));
    let mut choices = vec![Choice { label: ellipsize(&goal.objective, 90), detail: Some(progress), current: false, on: None }];
    if goal.status == "paused" {
        choices.push(Choice { label: "Resume goal".to_owned(), detail: None, current: false, on: Some(Message::Run("sessions.goal.resume".to_owned())) });
    } else {
        choices.push(Choice { label: "Pause goal".to_owned(), detail: None, current: false, on: Some(Message::Run("sessions.goal.pause".to_owned())) });
    }
    choices.push(Choice { label: "Drop goal".to_owned(), detail: None, current: false, on: Some(Message::Run("sessions.goal.drop".to_owned())) });
    Some(picker(app, "goal", Icon::CircleDot, label, false, false, choices))
}

struct Goal {
    objective: String,
    status: String,
    tokens: i64,
    budget: Option<i64>,
}

fn read(dom: &Dom) -> Option<Goal> {
    let root = dom.root().filter(|node| node.kind == ElementKind::Session)?;
    let objective = root.str_attr(native_attr::OMP_GOAL_OBJECTIVE)?.trim();
    if objective.is_empty() {
        return None;
    }
    let status = root.str_attr(native_attr::OMP_GOAL_STATUS).filter(|status| !status.is_empty()).unwrap_or("active");
    if status == "dropped" { return None; }
    Some(Goal {
        objective: objective.to_owned(),
        status: status.to_owned(),
        tokens: root.int_attr(native_attr::OMP_GOAL_TOKENS).unwrap_or(0),
        budget: root.int_attr(native_attr::OMP_GOAL_BUDGET).filter(|budget| *budget > 0),
    })
}

fn progress(goal: &Goal) -> String {
    goal.budget.map_or_else(|| format!("{} tokens", format_count(goal.tokens)), |budget| format!("{} / {}", format_count(goal.tokens), format_count(budget)))
}

/// A goal operation's reply. `goal_updated` stays authoritative: a reply only fills the projection when
/// no event has written one, and an inspection's empty result is reported only for the live session.
pub(super) fn loaded(app: &mut App, session: &SessionId, announce: bool, result: Result<Option<GoalInfo>, String>) -> Task<Message> {
    let live = app.sessions().is_active(session.as_str());
    match result {
        Err(error) => {
            if live { app.notify(format!("Goal failed: {error}")); }
        }
        Ok(_) if !announce => {}
        Ok(goal) => inspected(app, session, live, goal),
    }
    Task::none()
}

fn inspected(app: &mut App, session: &SessionId, live: bool, goal: Option<GoalInfo>) {
    let Some(open) = app.sessions().get(session.as_str()) else { return };
    // A newer event may still be waiting in the UI feed; read the writer's projection.
    let status = open.writer.as_ref().and_then(|writer| {
        writer.with_dom(|dom| dom.root()?.str_attr(native_attr::OMP_GOAL_STATUS).map(|s| s == "dropped"))
    });
    if let Some(dropped) = status {
        if dropped && live && goal.is_none() { app.notify("No active goal".to_owned()); }
        return;
    }
    match goal.filter(|goal| goal.status != "dropped") {
        Some(goal) => {
            let Some(root) = open.dom.root().map(|root| root.id) else { return };
            let attrs = [
                (native_attr::OMP_GOAL_OBJECTIVE, Value::from(goal.objective)),
                (native_attr::OMP_GOAL_STATUS, Value::from(goal.status)),
                (native_attr::OMP_GOAL_TOKENS, Value::from(goal.tokens_used as i64)),
                (native_attr::OMP_GOAL_BUDGET, Value::from(goal.token_budget.map_or(0, |budget| budget as i64))),
            ];
            let failure = attrs.into_iter().find_map(|(name, value)| open.commit(Draft::set(root, name, value)).err());
            if let Some(error) = failure {
                app.notify(format!("Can't show the inspected goal: {error}"));
            }
        }
        None if live => app.notify("No active goal".to_owned()),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{DomWriter, MemorySink, NodeId, attr};

    #[test]
    fn the_goal_view_reads_the_objective_status_and_budget() {
        let sink = MemorySink::new();
        let writer = DomWriter::new(&sink);
        let root = writer.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from("s1")), (attr::HARNESS, Value::from("omp")),
            (attr::NODE, Value::from("n1")), (attr::CREATED, Value::from(1i64)),
            (attr::SCHEMA, Value::from(omgui_core::SCHEMA_VERSION as i64)),
        ], "").unwrap();
        writer.set(root, native_attr::OMP_GOAL_OBJECTIVE, "ship the thing").unwrap();
        writer.set(root, native_attr::OMP_GOAL_STATUS, "paused").unwrap();
        writer.set(root, native_attr::OMP_GOAL_TOKENS, 1200i64).unwrap();
        writer.set(root, native_attr::OMP_GOAL_BUDGET, 5000i64).unwrap();
        let goal = read(&sink.dom()).expect("an active goal");
        assert_eq!((goal.objective.as_str(), goal.status.as_str(), goal.budget), ("ship the thing", "paused", Some(5000)));
        assert_eq!(progress(&goal), "1.2k / 5k");
        writer.set(root, native_attr::OMP_GOAL_OBJECTIVE, "").unwrap();
        assert!(read(&sink.dom()).is_none());
    }
}
