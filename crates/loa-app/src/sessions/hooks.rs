//! Rules and the advisor for sessions whose harness has neither: the rules go with each prompt, and the small model
//! reviews each finished turn; its note goes with the next prompt.

use std::path::Path;
use std::sync::Arc;

use iced::Task;
use loa_bus::SessionId;
use loa_contracts::harness::{Feature, Prompt, SessionConfig};
use loa_core::NodeId;
use loa_session::hooks::{self, Advisor, TurnHooks};

use super::Msg;
use crate::app::{App, Message};

/// Model or omp role of the app's small-model calls: advisor notes.
const SMALL_MODEL: &str = "@smol";

/// The rules text for a session working in `cwd`.
fn rules(app: &App, cwd: &Path) -> Option<String> { hooks::rules_context(&hooks::discover_rules(cwd, &app.services.home)) }

/// Whether the harness of session `id` lacks its own rules and advisor.
fn hooked(app: &App, id: &SessionId) -> bool {
    let harness = app.sessions.get(id.as_str()).and_then(super::Session::harness_id).unwrap_or_default();
    !app.services.harnesses.adapter(harness).is_some_and(|adapter| adapter.capabilities().has(Feature::AdvisorRules))
}

/// The turn hooks of a session starting on a harness without rules or advisor.
pub(super) fn start(app: &App, config: &mut SessionConfig, advisor: bool) -> Option<TurnHooks> {
    if advisor { return None }
    let rules = rules(app, &config.cwd);
    Some(TurnHooks::start(config, rules))
}

/// The rules and the advisor's note go ahead of the prompt.
pub(super) fn before_send(app: &mut App, id: &SessionId, prompt: &mut Prompt) {
    if !hooked(app, id) { return }
    let cwd = app.sessions.get(id.as_str()).and_then(super::Session::cwd).unwrap_or_else(|| app.shell.workspace.cwd.clone());
    let rules = rules(app, &cwd);
    if let Some(session) = app.sessions.get_mut(id.as_str()) {
        let hooks = session.hooks.get_or_insert_with(|| TurnHooks::resumed(rules.clone()));
        prompt.text = hooks.before_turn(rules, &prompt.text);
    }
}

/// Asks the small model about a finished turn of a session whose harness has no advisor.
pub(super) fn advise(app: &App, id: &SessionId, turn: NodeId) -> Task<Message> {
    // Tests never make model calls; omp runs the small model.
    if cfg!(test) || loa_util::exec::which("omp").is_none() || !hooked(app, id) { return Task::none() }
    let Some(session) = app.sessions.get(id.as_str()) else { return Task::none() };
    let rules = session.hooks.as_ref().and_then(|hooks| hooks.rules().map(str::to_owned));
    let (dom, id, small) = (session.dom.clone(), id.clone(), Arc::clone(&app.services.summarizer));
    Task::perform(async move { Advisor::new(small(Some(SMALL_MODEL)).0).review(&dom, turn, rules.as_deref()).await.map_err(|e| e.msg) }, move |result| {
        Message::Sessions(Msg::Advised { session: id.clone(), turn, result })
    })
}

/// The advisor's note: recorded in the session and kept for its next prompt.
pub(super) fn advised(app: &mut App, id: &SessionId, turn: NodeId, result: Result<Option<String>, String>) -> Task<Message> {
    let Some(note) = app.report("The advisor failed", result).flatten() else { return Task::none() };
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    let recorded = session.writer.as_ref().map(|writer| hooks::record_note(writer.as_ref(), turn, &note));
    if let Some(hooks) = &mut session.hooks { hooks.advise(note) }
    match recorded {
        Some(Err(error)) => Task::done(Message::Notice(format!("Can't record the advisor's note: {error}"))),
        _ => Task::none(),
    }
}
