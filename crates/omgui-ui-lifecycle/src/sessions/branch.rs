use omgui_ui_session::sessions::StateAccess as _;
use std::sync::Arc;

use iced::Task;
use omgui_bus::SessionId;
use omgui_contracts_harness::{Feature, GoalOp, SessionConfig};
use omgui_contracts_base::session::SessionSummary;
use omgui_core::{Dom, NodeId, attr};

use omgui_ui_core::app::{App, Message, fallible};
use omgui_ui_core::commands::Command;
use omgui_ui_session::sessions::{Session, Spawn, SpawnStart};
use omgui_ui_session::sessions::branch::Branching;

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.compact", "Compact session", "Session", compact)
        .shown(omgui_ui_session::sessions::has_active)
        .native()
        .slash("compact", "Summarize the session and continue with the summary"),
    Command::new("sessions.fork", "Fork session", "Session", |app, _| fork_active(app)).shown(omgui_ui_session::sessions::has_active).slash("fork", "Fork the session into a new one"),
    Command::new("sessions.goal", "Goal mode", "Session", |app, arg| {
        match goal_request(arg) {
            Ok(op) => goal_cmd(app, op),
            Err(problem) => notice(app, problem),
        }
    }).shown(|app| has_feature(app, Feature::SessionExtras)).slash("goal", "Goal mode: /goal <objective> or /goal to inspect"),
    Command::new("sessions.goal.pause", "Pause goal", "Session", |app, _| goal_cmd(app, GoalOp::Pause)).shown(|app| has_feature(app, Feature::SessionExtras)).slash("goal-pause", "Pause the active goal"),
    Command::new("sessions.goal.resume", "Resume goal", "Session", |app, _| goal_cmd(app, GoalOp::Resume)).shown(|app| has_feature(app, Feature::SessionExtras)).slash("goal-resume", "Resume the paused goal"),
    Command::new("sessions.goal.drop", "Drop goal", "Session", |app, _| goal_cmd(app, GoalOp::Drop)).shown(|app| has_feature(app, Feature::SessionExtras)).slash("goal-drop", "Drop the active goal"),
    Command::new("sessions.handoff", "Hand off session", "Session", handoff).shown(|app| has_feature(app, Feature::SessionExtras)).slash("handoff", "Hand off this session into a fresh one"),
];

enum Branch {
    Fork(Dom),
    Compact { source: Dom, small: omgui_projects::Summarizers, instructions: Option<String> },
}

fn title_of(dom: &Dom) -> String { SessionSummary::from_dom(dom).map_or_else(|| "session".to_owned(), |s| s.title) }

impl Branch {
    fn verb(&self) -> &'static str {
        match self {
            Branch::Fork(_) => "fork",
            Branch::Compact { .. } => "compact",
        }
    }

    fn title(&self) -> String {
        match self {
            Branch::Fork(target) => format!("Fork of {}", title_of(target)),
            Branch::Compact { source, .. } => format!("{} (compacted)", title_of(source)),
        }
    }

    fn harness(&self) -> Option<String> {
        let source = match self { Branch::Fork(source) | Branch::Compact { source, .. } => source };
        source.root()?.str_attr(attr::HARNESS).map(str::to_owned)
    }

    async fn run(&self, application: &omgui_app::Application, id: &str, config: SessionConfig) -> Result<Arc<dyn omgui_contracts_harness::HarnessSession>, String> {
        let text = |error: omgui_util::error::Error| error.msg;
        match self {
            Branch::Fork(target) => application.fork_prepared(target, config).await.map_err(text),
            Branch::Compact { small, instructions, .. } => {
                let compacted = application.compact_prepared(id, config, instructions.as_deref(), small(Some(super::SMALL_MODEL)).0).await.map_err(text)?;
                compacted.ok_or_else(|| "the harness compacted the session itself".to_owned())
            }
        }
    }
}

pub(super) fn activated(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some((_, branching)) = app.sessions_mut().branching.take_if(|(new, _)| new == id) else { return Task::none() };
    match branching {
        Branching::Tree => omgui_ui_core::shell::reveal_tab(app, "session"),
        Branching::Compacts(old) => {
            if let Some(session) = app.sessions_mut().get_mut(old.as_str()) {
                session.harness = None;
                session.interrupt_btw();
            }
            super::replace(app, old.as_str(), Some(id.clone()), false)
        }
    }
}

fn spawn(app: &mut App, source: &str, branch: Branch) -> Task<Message> {
    let verb = branch.verb();
    if app.sessions().get(source).is_some_and(|session| session.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()))) {
        app.notify(format!("Can't {verb} a delegated session"));
        return Task::none();
    }
    let Some(harness) = branch.harness() else {
        app.notify(format!("Can't {verb} a session that never started"));
        return Task::none();
    };
    if app.services.harnesses.runnable(&harness).is_none() {
        app.notify(format!("Can't {verb}: {} is unavailable", app.services.harnesses.label(&harness)));
        return Task::none();
    }
    if app.sessions().starting.is_some() {
        app.notify("A session is already starting");
        return Task::none();
    }
    let id = super::new_session_id();
    let branching = if let Branch::Compact { .. } = branch {
        app.notify("Summarizing the session with the small model…");
        Branching::Compacts(SessionId::from(source))
    } else {
        if app.sessions().get(source).is_some_and(super::Session::busy) { app.notify("The earlier branch keeps running; stop it from its own session if it should end") }
        Branching::Tree
    };
    app.sessions_mut().branching = Some((SessionId::from(id.as_str()), branching));
    let (title, application, branch, source) = (branch.title(), app.services.application.clone(), Arc::new(branch), source.to_owned());
    let start: SpawnStart = Arc::new(move |config: SessionConfig| {
        let (application, branch, title, source) = (application.clone(), Arc::clone(&branch), title.clone(), source.clone());
        Box::pin(async move {
            let id = config.session_id.clone();
            let running = branch.run(&application, &source, SessionConfig { named: true, ..config }).await?;
            if let Err(error) = application.name_branch(&id, running.as_ref(), title).await {
                let _ = application.close(&id, true).await;
                return Err(error.msg);
            }
            Ok(running)
        })
    });
    super::spawn(app, Spawn { id: SessionId::from(id), harness, start, prompt: None, delegated: None })
}

fn fork_active(app: &mut App) -> Task<Message> {
    let Some(id) = app.sessions().active.as_ref().map(ToString::to_string) else {
        app.notify("Open a session to fork it");
        return Task::none();
    };
    if let Some(reason) = app.sessions().get(&id).and_then(super::Session::rewind_block) { return notice(app, reason.to_owned()) }
    match app.services.library.load(&id).map(Arc::unwrap_or_clone) {
        Ok(target) => spawn(app, &id, Branch::Fork(target)),
        Err(error) => notice(app, format!("Can't fork this session: {error}")),
    }
}

fn notice(app: &mut App, text: String) -> Task<Message> {
    app.notify(text);
    Task::none()
}

pub fn fork_at(app: &mut App, id: &str, turn: NodeId) -> Task<Message> {
    if let Some(reason) = app.sessions().get(id).and_then(Session::rewind_block) { return notice(app, reason.to_owned()) }
    match app.services.library.through_turn(id, turn) {
        Ok(target) => spawn(app, id, Branch::Fork(target)),
        Err(error) => notice(app, format!("Can't fork this session: {error}")),
    }
}

fn has_feature(app: &App, feature: Feature) -> bool {
    app.sessions().active().and_then(Session::harness_id).is_some_and(|h| app.services.harnesses.has(h, feature))
}

pub(super) fn refresh_stats(app: &App, id: &SessionId) -> Task<Message> {
    let Some(open) = app.sessions().get(id.as_str()) else { return Task::none() };
    let Some(running) = open.harness.clone() else { return Task::none() };
    if !app.services.harnesses.has(running.harness(), Feature::SessionExtras) {
        return Task::none();
    }
    let session = id.clone();
    Task::perform(
        async move { running.stats().await.map_err(|e| e.msg) },
        move |result| Message::from(super::Msg::StatsLoaded { session: session.clone(), result }),
    )
}

/// omp's `/goal` grammar: a recognised subcommand word, else the whole argument is the objective.
fn goal_request(arg: &str) -> Result<GoalOp, String> {
    let arg = arg.trim();
    let (word, rest) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(word, rest)| (word, rest.trim()));
    match word.to_ascii_lowercase().as_str() {
        "" | "show" => Ok(GoalOp::Get),
        "pause" => Ok(GoalOp::Pause),
        "resume" => Ok(GoalOp::Resume),
        "drop" => Ok(GoalOp::Drop),
        "set" if rest.is_empty() => Err("Name the goal: /goal set <objective>".to_owned()),
        "set" => Ok(GoalOp::Create { objective: rest.to_owned(), token_budget: None }),
        "budget" => Err("omp's /goal budget isn't available from omgui; use /goal budget in omp".to_owned()),
        _ => Ok(GoalOp::Create { objective: arg.to_owned(), token_budget: None }),
    }
}

fn goal_cmd(app: &mut App, op: GoalOp) -> Task<Message> {
    let Some(session) = app.sessions().active() else { return notice(app, "Open a session first".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Goal mode needs the session running".to_owned()) };
    let Some(id) = app.sessions().active.clone() else { return Task::none() };
    let announce = matches!(op, GoalOp::Get);
    Task::perform(async move { running.goal(op).await.map_err(|error| error.msg) }, move |result| Message::from(super::Msg::GoalLoaded { session: id.clone(), announce, result }))
}

fn handoff(app: &mut App, instructions: &str) -> Task<Message> {
    let Some(session) = app.sessions().active() else { return notice(app, "Open a session to hand it off".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Handoff needs the session running".to_owned()) };
    if let Some(reason) = session.rewind_block() { return notice(app, reason.to_owned()) }
    if session.turn_busy() { return notice(app, "Wait for the turn to end before handing off".to_owned()) }
    let instructions = (!instructions.trim().is_empty()).then(|| instructions.trim().to_owned());
    app.notify("Handing off session…");
    Task::perform(
        async move { running.handoff(instructions).await.map(|()| "Handoff complete".to_owned()).map_err(|e| format!("Handoff failed: {}", e.msg)) },
        |result| Message::from(super::Msg::Notify(result)),
    )
}

fn compact(app: &mut App, instructions: &str) -> Task<Message> {
    let arg = instructions.trim();
    let (word, focus) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(word, rest)| (word, rest.trim()));
    let mode = word.to_ascii_lowercase();
    let Some(session) = app.sessions().active() else { return notice(app, "Open a session to compact it".to_owned()) };
    let Some(running) = session.harness.clone() else { return notice(app, "Compaction needs the session running: send a message to resume it first".to_owned()) };
    if let Some(reason) = session.rewind_block() { return notice(app, reason.to_owned()) }
    if session.turn_busy() { return notice(app, "Wait for the turn to end before compacting".to_owned()) }
    if matches!(mode.as_str(), "handoff" | "soft" | "remote" | "snapcompact") {
        if !app.services.harnesses.has(running.harness(), Feature::SessionExtras) {
            return notice(app, format!("omp's /compact {mode} mode isn't available for this session"));
        }
        if mode != "handoff" {
            return notice(app, format!("omp's /compact {mode} mode isn't available from omgui; update omp so it advertises /compact"));
        }
        return handoff(app, focus);
    }
    let instructions = (!arg.is_empty()).then(|| arg.to_owned());
    if app.services.harnesses.has(running.harness(), Feature::Compaction) {
        app.notify("Compacting…");
        let application = app.services.application.clone();
        let summarize = app.services.summarizer.as_ref()(Some(super::SMALL_MODEL)).0;
        let id = app.sessions().active.as_ref().expect("the session is active").to_string();
        return fallible(async move {
            application.compact_prepared(&id, SessionConfig::default(), instructions.as_deref(), summarize).await.map(drop)
        });
    }
    if !super::small_model_available() {
        return notice(app, "Compaction needs a small model call through omp, and omp isn't installed".to_owned());
    }
    let Some(writer) = session.writer.clone() else { return Task::none() };
    let source = writer.with_dom(Dom::clone);
    let id = app.sessions().active.as_ref().map(ToString::to_string).unwrap_or_default();
    let small = Arc::clone(&app.services.summarizer);
    spawn(app, &id, Branch::Compact { source, small, instructions })
}

#[cfg(test)]
mod tests;
