//! Plan mode: the harness's own, or for harnesses without one the app's read-only gate until the user approves a plan.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use iced::Task;
use loa_bus::SessionId;
use loa_contracts::harness::{Answer, Feature, Prompt, SessionConfig};
use loa_core::{Dom, Draft, NodeId, PatchSink, SessionMode, TurnStatus, answer, attr};
use loa_session::plan::{self as plan_mode, Outcome, Permit, PlanGate, Verdict};
use loa_util::LockExt;

use crate::app::{App, Message};
use crate::commands::Command;
use crate::live::{self, Change, Target};

/// A plan permit carried by a message.
#[derive(Clone)]
pub struct Held(Arc<Mutex<Option<Permit>>>);

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Held") }
}

#[derive(Clone, Debug)]
pub enum Msg {
    /// A plan review was answered: the prompt to send, and the permit and step when the plan is revised.
    Answered { session: SessionId, decision: NodeId, result: Result<(String, Option<(Held, NodeId)>), String> },
    Done(Result<(), String>),
}

/// A session in app plan mode: its permit keeps the gate on; `step` is open while no plan waits for review.
struct Plan { permit: Permit, step: Option<NodeId> }

pub struct State { gate: Arc<PlanGate>, plans: HashMap<String, Plan> }

impl Default for State {
    fn default() -> Self { Self { gate: PlanGate::new(), plans: HashMap::new() } }
}

fn own(msg: Msg) -> Message { Message::Sessions(super::Msg::Plan(msg)) }

/// The command id that toggles plan mode, listed with the mode it switches to.
pub const COMMANDS: &[Command] = &[
    Command::new("sessions.plan", "", "Session", |app, _| {
        let next = if in_plan(app) { SessionMode::Normal } else { SessionMode::Plan };
        pick_mode(app, next)
    })
    .each(|app| match app.live.active() {
        Some(s) => vec![(String::new(), (if in_plan(app) || s.mode() == SessionMode::Plan { "Leave plan mode" } else { "Enter plan mode" }).to_owned())],
        None => Vec::new(),
    }),
    Command::new("sessions.mode.plan", "", "", |app, _| pick_mode(app, SessionMode::Plan)).hidden().slash("plan", "Plan mode: read only until you approve a plan"),
    Command::new("sessions.mode.normal", "", "", |app, _| pick_mode(app, SessionMode::Normal)).hidden().slash("normal", "Leave plan mode"),
];

/// Whether `harness` runs on an approval mode that asks before tools that write or execute.
fn asks_first(app: &App, harness: &str) -> bool { !app.services.harnesses.traits(harness).approval_modes.is_empty() }

fn native(app: &App, harness: &str) -> bool { app.services.harnesses.adapter(harness).is_some_and(|a| a.capabilities().has(Feature::PlanMode)) }

fn in_plan(app: &App) -> bool { app.live.active.as_ref().is_some_and(|id| app.sessions.plan.plans.contains_key(id.as_str())) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Done(Err(error)) => app.notify(error),
        Msg::Done(Ok(())) => {}
        Msg::Answered { session, decision, result } => {
            let prompt = match result {
                Ok((prompt, revise)) => {
                    if let Some((held, step)) = revise
                        && let Some(permit) = held.0.locked().take()
                    {
                        app.sessions.plan.plans.insert(session.to_string(), Plan { permit, step: Some(step) });
                    }
                    prompt
                }
                Err(error) => {
                    crate::decisions::answer_failed(app, session.as_str(), decision, Some(format!("Can't answer the plan: {error}")));
                    restore(app);
                    return Task::none();
                }
            };
            if app.live.is_active(session.as_str()) {
                return live::send(app, session, Prompt { text: prompt, by: app.services.node.key.clone(), ..Prompt::default() });
            }
        }
    }
    Task::none()
}

/// Takes a reopened session that is in app plan mode back into it.
fn restore(app: &mut App) {
    let Some(session) = app.live.active() else { return };
    let id = app.live.active.as_ref().map(ToString::to_string).unwrap_or_default();
    let harness = session.harness_id().unwrap_or_default();
    let plan = &app.sessions.plan;
    if asks_first(app, harness) {
        plan.gate.enforce_through_approvals(&id);
    }
    if session.mode() != SessionMode::Plan || plan.plans.contains_key(&id) || native(app, harness) {
        return;
    }
    let step = plan_mode::open_step(&session.dom);
    match plan.gate.permit(&id) {
        Ok(permit) => drop(app.sessions.plan.plans.insert(id, Plan { permit, step })),
        Err(error) => app.notify(format!("Plan mode can't be enforced here: {error}")),
    }
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(Some(_)) => restore(app),
        Change::Loaded(id) if app.live.is_active(id.as_str()) => restore(app),
        // The gate answers the tool approvals it blocks.
        Change::DecisionWaiting { session, decision } => {
            let Some(open) = app.live.get(session.as_str()) else { return Task::none() };
            let (Some(node), Some(harness)) = (open.dom.get(*decision), open.harness.clone()) else { return Task::none() };
            let Some(answer) = app.sessions.plan.gate.verdict(session.as_str(), node) else { return Task::none() };
            let decision = *decision;
            return Task::perform(async move { harness.answer(decision, answer).await.map_err(|e| e.msg) }, |r| own(Msg::Done(r)));
        }
        // At the end of a turn in plan mode, the plan the agent wrote goes up for review.
        Change::TurnEnded { session, turn, status: TurnStatus::Done } if app.sessions.plan.gate.active(session.as_str()) => {
            let Some(open) = app.live.get(session.as_str()) else { return Task::none() };
            let Some(step) = app.sessions.plan.plans.get(session.as_str()).and_then(|p| p.step) else { return Task::none() };
            let (Some(root), Some(text)) = (open.dom.root().map(|r| r.id), plan_mode::plan_text(&open.dom, *turn)) else { return Task::none() };
            let submitted = plan_mode::submit(open.writer.as_ref(), root, step, text);
            if app.report("Can't raise the plan review", submitted).is_some()
                && let Some(plan) = app.sessions.plan.plans.get_mut(session.as_str())
            {
                plan.step = None;
            }
        }
        Change::Closed(id) => drop(app.sessions.plan.plans.remove(id.as_str())),
        _ => {}
    }
    Task::none()
}

pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    if asks_first(app, target.harness) {
        app.sessions.plan.gate.enforce_through_approvals(&config.session_id);
    }
}

/// Switches the active session to `mode`, typed or picked; the composer's picker shows the DOM's mode.
pub fn pick_mode(app: &mut App, mode: SessionMode) -> Task<Message> {
    let Some(session) = app.live.active() else { return Task::none() };
    let id = app.live.active.as_ref().map(ToString::to_string).unwrap_or_default();
    let harness_id = session.harness_id().unwrap_or_default().to_owned();
    let writer = Arc::clone(&session.writer);
    if native(app, &harness_id) {
        let Some(harness) = session.harness.clone() else {
            app.notify("The mode changes once the session runs: send a message first");
            return Task::none();
        };
        return Task::perform(async move { harness.set_mode(mode).await.map_err(|e| e.msg) }, |r| own(Msg::Done(r)));
    }
    let root = session.dom.root().map(|root| root.id);
    let busy = session.busy();
    match mode {
        SessionMode::Plan if !app.sessions.plan.plans.contains_key(&id) => {
            if busy {
                app.notify("Plan mode starts between turns: wait for this one to end");
                return Task::none();
            }
            let plan = &app.sessions.plan;
            if asks_first(app, &harness_id) {
                plan.gate.enforce_through_approvals(&id);
            }
            // `begin` commits through the writer, so it reads a copy: committing under `with_dom` would deadlock.
            let entered = plan.gate.permit(&id).and_then(|permit| Ok((permit, plan_mode::begin(&writer.with_dom(Dom::clone), writer.as_ref())?)));
            match entered {
                Ok((permit, step)) => {
                    app.sessions.plan.plans.insert(id, Plan { permit, step: Some(step) });
                    app.notify("Plan mode: tools that change files or run commands are blocked until you approve a plan");
                }
                Err(error) => app.notify(format!("Can't enter plan mode on {}: {error}", app.services.harnesses.label(&harness_id))),
            }
        }
        SessionMode::Normal => {
            if app.sessions.plan.plans.remove(&id).is_some()
                && let Some(root) = root
                && let Err(error) = writer.commit(Draft::set(root, attr::MODE, SessionMode::Normal))
            {
                app.notify(error.to_string());
            }
        }
        _ => {}
    }
    Task::none()
}

/// The prompt of a session under the gate carries the plan-step instructions.
pub fn before_send(app: &mut App, session: &SessionId, prompt: &mut Prompt) {
    if app.sessions.plan.gate.active(session.as_str()) && !prompt.text.contains(plan_mode::PLAN_STEP) {
        prompt.text = plan_mode::wrap_prompt(&prompt.text);
    }
}

/// Answers a plan review the app raised: approve to execute, edit or reject to revise.
pub fn answer_plan(app: &mut App, session: SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let Some(open) = app.live.get(session.as_str()) else { return Task::none() };
    let failed = |app: &mut App, error: &str| crate::decisions::answer_failed(app, session.as_str(), decision, Some(error.to_owned()));
    let Some(harness) = open.harness.clone() else {
        failed(app, "The session isn't running: send a message to resume it, then answer the plan");
        return Task::none();
    };
    let (dom, writer) = (open.dom.clone(), Arc::clone(&open.writer));
    let Some(plan) = app.sessions.plan.plans.remove(session.as_str()) else {
        failed(app, "This session isn't in plan mode anymore");
        return Task::none();
    };
    let reason = answer.reason.clone().unwrap_or_default();
    let verdict = match answer.values.first().map(String::as_str) {
        Some(answer::APPROVE) => Verdict::Approve,
        Some(answer::EDIT) => Verdict::Edit(reason),
        _ => Verdict::Reject(reason),
    };
    let by = if answer.by.is_empty() { app.services.node.key.clone() } else { answer.by };
    let id = session.clone();
    Task::perform(
        async move {
            let outcome = plan_mode::answer_plan(harness.as_ref(), &dom, writer.as_ref() as &dyn PatchSink, decision, &by, verdict, plan.permit).await.map_err(|e| e.to_string())?;
            Ok(match outcome {
                Outcome::Execute { prompt } => (prompt, None),
                Outcome::Revise { prompt, permit, step } => (prompt, Some((Held(Arc::new(Mutex::new(Some(permit)))), step))),
            })
        },
        move |result| own(Msg::Answered { session: id.clone(), decision, result }),
    )
}
