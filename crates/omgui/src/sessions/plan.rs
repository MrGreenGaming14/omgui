use iced::{Element, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{Answer, Feature, Prompt};
use omgui_core::{Dom, Draft, NodeId, PatchSink, SessionMode, answer, attr};
use omgui_session::plan::{self as plan_mode, Outcome, Verdict};

use crate::app::{App, Message, fallible};
use crate::commands::Command;
use crate::kit::icons::Icon;
use crate::settings::harness::{ACCESS_DEFAULT, configured_access};
use crate::shell::picker::{Choice, picker};

#[derive(Clone, Debug)]
pub enum Msg {
    Answered { session: SessionId, decision: NodeId, result: Result<(String, Option<NodeId>), String> },
}

pub struct Plan { step: Option<NodeId> }

fn own(msg: Msg) -> Message { Message::Sessions(super::Msg::Plan(msg)) }

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.plan", "", "Session", |app, _| {
        let next = if current(app) == SessionMode::Plan { SessionMode::Normal } else { SessionMode::Plan };
        pick_mode(app, next)
    })
    .each(|app| match app.sessions.active() {
        Some(s) if s.is_local() => vec![(String::new(), (if current(app) == SessionMode::Plan { "Leave plan mode" } else { "Enter plan mode" }).to_owned())],
        _ => Vec::new(),
    }),
    Command::new("sessions.mode.plan", "", "", |app, _| pick_mode(app, SessionMode::Plan)).hidden().slash("plan", "Plan mode: read only until you approve a plan"),
    Command::new("sessions.mode.normal", "", "", |app, _| pick_mode(app, SessionMode::Normal)).hidden().slash("normal", "Leave plan mode"),
    Command::new("composer.mode.", "", "Composer", |app, mode| match SessionMode::parse(mode) {
        Some(mode) => pick_mode(app, mode),
        None => crate::commands::unknown(app, "composer.mode.", mode),
    })
    .each(|app| {
        SessionMode::ALL.iter().filter(|&&mode| mode_block(app, mode).is_none())
            .map(|&mode| (mode.as_str().to_owned(), format!("Mode: {}", title(mode)))).collect()
    }),
];

pub fn chip(app: &App, compact: bool) -> Element<'_, Message> {
    let mode = current(app);
    let choices = SessionMode::ALL.iter().map(|&choice| {
        let block = mode_block(app, choice);
        Choice { label: title(choice).to_owned(), detail: block.map(str::to_owned), current: choice == mode,
            on: block.is_none().then(|| Message::Run(format!("composer.mode.{}", choice.as_str()))) }
    }).collect();
    picker(app, "mode", Icon::FileText, title(mode).to_owned(), compact, true, choices)
}

fn title(mode: SessionMode) -> &'static str {
    match mode { SessionMode::Normal => "Normal", SessionMode::Plan => "Plan" }
}

fn current(app: &App) -> SessionMode {
    match app.sessions.active() {
        Some(session) if session.plan.is_some() => SessionMode::Plan,
        Some(session) => session.mode(),
        None => app.harness.default.as_deref().and_then(|harness| {
            crate::chat::launch_mode(app, harness).or_else(|| {
                configured_access(app, harness).filter(|p| p.mode == SessionMode::Plan.as_str()).map(|_| SessionMode::Plan)
            })
        }).unwrap_or(SessionMode::Normal),
    }
}

fn mode_block(app: &App, mode: SessionMode) -> Option<&'static str> {
    if let Some(session) = app.sessions.active() {
        if session.writer.is_none() { return Some("This session is read-only"); }
        let harness = session.harness_id().unwrap_or_default();
        if native(app, harness) {
            return session.live_harness().is_none().then_some("Resume this session to change its mode");
        }
        return (mode == SessionMode::Plan && session.plan.is_none()).then(|| {
            if session.turn_busy() { Some("Wait until the current turn ends") }
            else { access_block(app, Some(session), harness) }
        }).flatten();
    }
    if app.sessions.starting.is_some() { return Some("Wait for the session to start"); }
    let Some(harness) = app.harness.default.as_deref() else { return Some("Choose an available harness first"); };
    if mode == SessionMode::Plan { launch_plan_block(app, harness) } else { None }
}

pub(super) fn launch_plan_block(app: &App, harness: &str) -> Option<&'static str> {
    access_block(app, None, harness)
}

fn access_block(app: &App, session: Option<&super::Session>, harness: &str) -> Option<&'static str> {
    use crate::settings::harness::effective_access;
    if native(app, harness) { return None; }
    let modes = app.services.harnesses.traits(harness).approval_modes;
    if !modes.contains(&ACCESS_DEFAULT) { return Some("This harness cannot enforce Plan mode"); }
    (effective_access(app, session, harness) != ACCESS_DEFAULT).then_some("Choose Ask first access to use Plan mode")
}

pub(super) fn send_block(app: &App, session: &super::Session) -> Option<&'static str> {
    (session.plan.is_some() || session.mode() == SessionMode::Plan)
        .then(|| access_block(app, Some(session), session.harness_id().unwrap_or_default())).flatten()
}

pub(super) fn native(app: &App, harness: &str) -> bool { app.services.harnesses.has(harness, Feature::PlanMode) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Answered { session, decision, result } => {
            let prompt = match result {
                Ok((prompt, revise)) => {
                    if let Some(step) = revise
                        && let Some(open) = app.sessions.get_mut(session.as_str())
                    {
                        open.plan = Some(Plan { step: Some(step) });
                    }
                    prompt
                }
                Err(error) => {
                    crate::decisions::answer_failed(app, session.as_str(), decision, Some(format!("Can't answer the plan: {error}")));
                    restore(app, &session);
                    return Task::none();
                }
            };
            if app.sessions.is_active(session.as_str()) {
                return super::send(app, session, Prompt { text: prompt, by: app.services.node.key.clone(), ..Prompt::default() });
            }
        }
    }
    Task::none()
}

pub(super) fn restore(app: &mut App, id: &SessionId) {
    let Some(session) = app.sessions.get(id.as_str()) else { return };
    let harness = session.harness_id().unwrap_or_default();
    if session.mode() != SessionMode::Plan || session.plan.is_some() || native(app, harness) { return }
    let step = plan_mode::open_step(&session.dom);
    if access_block(app, Some(session), harness).is_some() {
        app.notify("Plan mode can't be enforced here: this harness can't be limited to read-only tools");
        return;
    }
    if let Some(session) = app.sessions.get_mut(id.as_str()) { session.plan = Some(Plan { step }) }
}

pub(super) fn gate(app: &App, session: &SessionId, decision: NodeId) -> Task<Message> {
    let Some(open) = app.sessions.get(session.as_str()) else { return Task::none() };
    if open.plan.is_none() { return Task::none() }
    let (Some(node), Some(harness)) = (open.dom.get(decision), open.harness.clone()) else { return Task::none() };
    let Some(answer) = plan_mode::verdict(node) else { return Task::none() };
    fallible(async move { harness.answer(decision, answer).await })
}

pub(super) fn review(app: &mut App, session: &SessionId, turn: NodeId) -> Task<Message> {
    let Some(open) = app.sessions.get(session.as_str()) else { return Task::none() };
    let Some(step) = open.plan.as_ref().and_then(|p| p.step) else { return Task::none() };
    let (Some(root), Some(text), Some(writer)) = (open.dom.root().map(|r| r.id), plan_mode::plan_text(&open.dom, turn), open.writer.as_ref()) else { return Task::none() };
    let submitted = plan_mode::submit(writer.as_ref(), root, step, text);
    if app.report("Can't raise the plan review", submitted).is_some()
        && let Some(plan) = app.sessions.get_mut(session.as_str()).and_then(|s| s.plan.as_mut())
    {
        plan.step = None;
    }
    Task::none()
}

pub fn pick_mode(app: &mut App, mode: SessionMode) -> Task<Message> {
    if let Some(reason) = mode_block(app, mode) {
        app.notify(reason);
        return Task::none();
    }
    let Some(session) = app.sessions.active() else {
        let harness = app.harness.default.clone().expect("a selectable launch mode requires a harness");
        crate::chat::set_launch_mode(app, harness, mode);
        return Task::none();
    };
    let harness_id = session.harness_id().unwrap_or_default();
    if native(app, harness_id) {
        let harness = session.live_harness().cloned().expect("a selectable native mode requires a live harness");
        return fallible(async move { harness.set_mode(mode).await });
    }
    let writer = session.writer.clone().expect("changing the app's mode requires the journal");
    let root = session.dom.root().map(|root| root.id);
    let planning = session.plan.is_some();
    let recorded_plan = session.mode() == SessionMode::Plan;
    match mode {
        SessionMode::Plan if !planning => {
            match plan_mode::begin(&writer.with_dom(Dom::clone), writer.as_ref()) {
                Ok(step) => {
                    if let Some(session) = app.sessions.active_mut() { session.plan = Some(Plan { step: Some(step) }) }
                    app.notify("Plan mode: tools that change files or run commands are blocked until you approve a plan");
                }
                Err(error) => app.notify(format!("Can't enter plan mode on {}: {error}", app.services.harnesses.label(harness_id))),
            }
        }
        SessionMode::Normal => {
            if (app.sessions.active_mut().and_then(|s| s.plan.take()).is_some() || recorded_plan)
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

pub fn before_send(app: &mut App, session: &SessionId, prompt: &mut Prompt) {
    if app.sessions.get(session.as_str()).is_some_and(|s| s.plan.is_some()) && !prompt.text.contains(plan_mode::PLAN_STEP) { prompt.text = plan_mode::wrap_prompt(&prompt.text) }
}

pub fn answer_plan(app: &mut App, session: SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let Some(open) = app.sessions.get(session.as_str()) else { return Task::none() };
    let failed = |app: &mut App, error: &str| crate::decisions::answer_failed(app, session.as_str(), decision, Some(error.to_owned()));
    let Some(harness) = open.harness.clone() else {
        failed(app, "The session isn't running: send a message to resume it, then answer the plan");
        return Task::none();
    };
    let Some(writer) = open.writer.clone() else { return Task::none() };
    let dom = open.dom.clone();
    if app.sessions.get_mut(session.as_str()).and_then(|s| s.plan.take()).is_none() {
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
            let outcome = plan_mode::answer_plan(harness.as_ref(), &dom, writer.as_ref() as &dyn PatchSink, decision, &by, verdict).await.map_err(|e| e.to_string())?;
            Ok(match outcome {
                Outcome::Execute { prompt } => (prompt, None),
                Outcome::Revise { prompt, step } => (prompt, Some(step)),
            })
        },
        move |result| own(Msg::Answered { session: id.clone(), decision, result }),
    )
}
