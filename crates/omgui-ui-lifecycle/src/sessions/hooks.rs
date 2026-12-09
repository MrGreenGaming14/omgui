use omgui_ui_session::sessions::StateAccess as _;
use std::path::Path;
use std::sync::Arc;

use iced::Task;
use omgui_bus::SessionId;
use omgui_contracts_harness::{ContextDelivery, Feature, Prompt, SessionConfig};
use omgui_core::NodeId;
use omgui_session::hooks::{self, Advisor, TurnHooks};
use omgui_settings::app::{InteropSettings, SessionHook};

use super::Msg;
use omgui_ui_core::app::{App, Message};

fn rules(app: &App, cwd: &Path) -> Option<String> { hooks::rules_context(&hooks::discover_rules(cwd, &app.services.home)) }

fn settings(app: &App, harness: &str) -> Option<InteropSettings> {
    if app.services.harnesses.has(harness, Feature::AdvisorRules) { return None }
    app.services.config.load().ok().map(|config| config.interop)
}

fn enabled(app: &App, session: &super::Session) -> (bool, bool) {
    let Some(harness) = session.harness_id().filter(|_| session.is_local() && !session.is_delegated()) else { return (false, false) };
    settings(app, harness).map_or((false, false), |config| {
        (config.hook(harness, SessionHook::Rules), config.hook(harness, SessionHook::Advisor))
    })
}

pub(super) fn start(app: &App, config: &mut SessionConfig, harness: &str) -> Option<TurnHooks> {
    // ACP does not send startup context; OpenCode repeats its startup context on every turn.
    if config.delegated_access.is_some() || harness == "opencode"
        || !app.services.harnesses.adapter(harness)?.capabilities().context_delivery.contains(&ContextDelivery::SystemPrompt)
        || !settings(app, harness)?.hook(harness, SessionHook::Rules)
    { return None }
    let rules = rules(app, &config.cwd)?;
    Some(TurnHooks::start(config, rules))
}

pub(super) fn before_send(app: &mut App, id: &SessionId, prompt: &mut Prompt) {
    let Some(session) = app.sessions().get(id.as_str()) else { return };
    let (inject, advisor) = enabled(app, session);
    if !inject && !advisor && session.hooks.is_none() { return }
    let rules = inject.then(|| rules(app, &super::folder(app, Some(id.as_str()))));
    if let Some(session) = app.sessions_mut().get_mut(id.as_str()) {
        session.hooks.get_or_insert_with(TurnHooks::default).before_turn(rules, advisor, &mut prompt.text);
    }
}

pub(super) fn advise(app: &App, id: &SessionId, turn: NodeId) -> Task<Message> {
    let Some(session) = app.sessions().get(id.as_str()) else { return Task::none() };
    let (inject, advisor) = enabled(app, session);
    if !advisor { return Task::none() }
    let rules = if inject { session.hooks.as_ref().and_then(|hooks| hooks.rules().map(str::to_owned)) } else { None };
    let (dom, id, small) = (session.dom.clone(), id.clone(), Arc::clone(&app.services.summarizer));
    let generation = (session.feed_generation, session.advisor_revision);
    Task::perform(async move { Advisor::new(small(Some(super::SMALL_MODEL)).0).review(&dom, turn, rules.as_deref()).await.map_err(|e| e.msg) }, move |result| {
        Message::from(Msg::Advised { session: id.clone(), generation, turn, result })
    })
}

pub(super) fn advised(app: &mut App, id: &SessionId, generation: (u64, u64), turn: NodeId, result: Result<Option<String>, String>) -> Task<Message> {
    let Some(session) = app.sessions().get(id.as_str()) else { return Task::none() };
    if (session.feed_generation, session.advisor_revision) != generation || session.dom.get(turn).is_none() || !enabled(app, session).1 { return Task::none() }
    let latest = super::turns(&session.dom).last().is_some_and(|last| last.id == turn);
    let Some(session) = app.sessions_mut().get_mut(id.as_str()) else { return Task::none() };
    let note = match result {
        Ok(Some(note)) => note,
        Ok(None) => return Task::none(),
        Err(error) => {
            if !std::mem::replace(&mut session.advisor_failure_notified, true) { app.notify(format!("The advisor failed: {error}")); }
            return Task::none();
        }
    };
    let recorded = session.writer.as_ref().map(|writer| hooks::record_note(writer.as_ref(), turn, &note));
    if latest { session.hooks.get_or_insert_with(TurnHooks::default).advise(note); }
    match recorded {
        Some(Err(error)) => Task::done(Message::Notice(format!("Can't record the advisor's note: {error}"))),
        _ => Task::none(),
    }
}
