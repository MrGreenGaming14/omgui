use omgui_ui_session::sessions::StateAccess as _;
use iced::{Element, Task};
use omgui_bus::SessionId;
use omgui_contracts_harness::{Answer, Feature};
use omgui_core::{NodeId, SessionMode, attr};
use omgui_session::plan as plan_mode;

use omgui_ui_core::app::{App, Message, fallible};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::icons::Icon;
use omgui_ui_session::harness::{StateAccess as _, configured_access, effective_access, launch_mode, set_launch_mode};
use omgui_ui_core::shell::picker::{Choice, picker};
use omgui_ui_session::sessions::{self as session, Session};
use omgui_ui_session::sessions::plan::Msg;

fn own(msg: Msg) -> Message { Message::from(session::Msg::Plan(msg)) }

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.plan", "", "Session", |app, _| {
        let next = if current(app) == SessionMode::Plan { SessionMode::Normal } else { SessionMode::Plan };
        pick_mode(app, next)
    })
    .each(|app| match app.sessions().active() {
        Some(s) if s.is_local() => vec![(String::new(), (if current(app) == SessionMode::Plan { "Leave plan mode" } else { "Enter plan mode" }).to_owned())],
        _ => Vec::new(),
    }),
    Command::new("sessions.mode.plan", "", "", |app, _| pick_mode(app, SessionMode::Plan)).slash_only().slash("plan", "Plan mode: read only until you approve a plan"),
    Command::new("sessions.mode.normal", "", "", |app, _| pick_mode(app, SessionMode::Normal)).slash_only().slash("normal", "Leave plan mode"),
    Command::new("composer.mode.", "", "Composer", |app, mode| match SessionMode::parse(mode) {
        Some(mode) => pick_mode(app, mode),
        None => omgui_ui_core::commands::unknown(app, "composer.mode.", mode),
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
    match app.sessions().active() {
        Some(session) => session.mode(),
        None => app.harness().default.as_deref().and_then(|harness| {
            launch_mode(app, harness).or_else(|| {
                configured_access(app, harness).filter(|p| p.mode == SessionMode::Plan.as_str()).map(|_| SessionMode::Plan)
            })
        }).unwrap_or(SessionMode::Normal),
    }
}

fn mode_block(app: &App, mode: SessionMode) -> Option<&'static str> {
    if let Some(session) = app.sessions().active() {
        if session.writer.is_none() { return Some("This session is read-only"); }
        let harness = session.harness_id().unwrap_or_default();
        if native(app, harness) {
            return session.live_harness().is_none().then_some("Resume this session to change its mode");
        }
        return (mode == SessionMode::Plan && !planned(session)).then(|| {
            if session.busy() { Some("Wait until the current turn ends") }
            else { access_block(app, Some(session), harness) }
        }).flatten();
    }
    if app.sessions().starting.is_some() { return Some("Wait for the session to start"); }
    let Some(harness) = app.harness().default.as_deref() else { return Some("Choose an available harness first"); };
    if mode == SessionMode::Plan { launch_plan_block(app, harness) } else { None }
}

pub(super) fn launch_plan_block(app: &App, harness: &str) -> Option<&'static str> {
    access_block(app, None, harness)
}

fn access_block(app: &App, session: Option<&Session>, harness: &str) -> Option<&'static str> {
    let modes = app.services.harnesses.traits(harness).approval_modes;
    omgui_app::plan_access_block(native(app, harness), modes, &effective_access(app, session, harness))
}

fn planned(session: &Session) -> bool {
    session.with_journal(|dom| dom.root().is_some_and(|root| root.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str())))
}

pub(super) fn prepare_send(app: &App, id: &SessionId) -> Option<&'static str> {
    let session = app.sessions().get(id.as_str())?;
    let harness = session.harness_id().unwrap_or_default();
    if native(app, harness) || !planned(session) { return None; }
    access_block(app, Some(session), harness).or_else(|| session.with_journal(|dom| {
        dom.iter().any(|node| node.is_waiting_decision() && plan_mode::is_app_plan(dom, node.id))
            .then_some("Answer the plan review before sending another prompt")
    }))
}

pub(super) fn native(app: &App, harness: &str) -> bool { app.services.harnesses.has(harness, Feature::PlanMode) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Answered { session, decision, result: Err(error) } => {
            (omgui_ui_session::hooks::decisions(app).answer_failed)(app, session.as_str(), decision, Some(format!("Can't answer the plan: {error}")));
        }
        Msg::Answered { .. } => {}
    }
    Task::none()
}

pub(super) fn restore(app: &mut App, id: &SessionId) {
    if let Some(reason) = prepare_send(app, id) { app.notify(reason); }
}

pub fn pick_mode(app: &mut App, mode: SessionMode) -> Task<Message> {
    if let Some(reason) = mode_block(app, mode) {
        app.notify(reason);
        return Task::none();
    }
    let Some(id) = app.sessions().active.clone() else {
        let harness = app.harness().default.clone().expect("a selectable launch mode requires a harness");
        set_launch_mode(app, harness, mode);
        return Task::none();
    };
    let application = app.services.application.clone();
    fallible(async move { application.set_mode(id.as_str(), mode).await })
}

pub fn answer_plan(app: &mut App, session: SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let Some(running) = app.sessions().get(session.as_str()).and_then(Session::live_harness) else {
        (omgui_ui_session::hooks::decisions(app).answer_failed)(app, session.as_str(), decision, Some("The session isn't running: send a message to resume it, then answer the plan".to_owned()));
        return Task::none();
    };
    let answer = app.services.application.answer_bound(session.as_str(), running, decision, answer);
    Task::perform(
        async move { answer.await.map_err(|error| error.msg) },
        move |result| own(Msg::Answered { session: session.clone(), decision, result }),
    )
}
