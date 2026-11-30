//! The active session in the center: transcript and composer, rules and the advisor for harnesses
//! without their own, model roles, delete; the session panes live in the submodules.

pub mod agents;
pub mod branch;
pub mod composer;
pub mod plan;
pub mod subagents;
pub mod transcript;
pub mod transfer;
pub mod tree;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use iced::widget::{column, container, stack};
use iced::{Element, Fill, Padding, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Capabilities, Feature, Prompt, SessionConfig};
use loa_contracts::session::SessionSummary;
use loa_core::{ElementKind, NodeId, Op, TurnStatus, attr};
use loa_session::hooks::{self, Advisor, TurnHooks};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, fail};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::style;
use crate::kit::theme::{LayoutRole, SpaceRole, sp, width};
use crate::live::{self, Change, Target};
use crate::shell::{sidebar, workspace};

/// Model or omp role of the app's small-model calls: advisor notes.
const SMALL_MODEL: &str = "@smol";

/// omp's model roles with their candidate models in order.
type Roles = Vec<(String, Vec<String>)>;

#[derive(Clone, Debug)]
pub enum Msg {
    Composer(composer::Message),
    Transcript(transcript::Message),
    Agents(agents::Msg),
    Subagents(subagents::Msg),
    Tree(tree::Msg),
    Plan(plan::Msg),
    Branch(branch::Msg),
    Transfer(transfer::Msg),
    /// Where omp's `config.yml` is, for `/role` and the palette's roles.
    ConfigLocated(Result<PathBuf, String>),
    RoleSet { session: String, result: Result<(String, loa_session::RoleSelected), String> },
    Advised { session: SessionId, turn: NodeId, result: Result<Option<String>, String> },
}

pub struct State {
    pub composer: composer::State,
    pub chat: transcript::State,
    pub agents: agents::State,
    pub subagents: subagents::State,
    pub tree: tree::State,
    pub plan: plan::State,
    pub branch: branch::State,
    pub transfer: transfer::State,
    /// Rules and advisor state per session whose harness lacks them.
    hooks: Mutex<HashMap<String, TurnHooks>>,
    /// Roles picked while the session ran a turn or switched roles: applied once it is idle.
    pending_roles: HashMap<String, String>,
    switching_roles: HashSet<String>,
    /// Sessions whose queued prompts wait for their role switch.
    held: HashSet<String>,
    /// The role each session's next prompt announces.
    role_notes: HashMap<String, String>,
    config: Option<Result<PathBuf, String>>,
    roles: RefCell<Option<(SystemTime, Roles)>>,
}

impl Default for State {
    fn default() -> Self {
        let mut chat = transcript::State::new(&iced::Theme::Dark);
        chat.set_bottom_inset(width(LayoutRole::ComposerInset));
        Self {
            composer: composer::State::default(),
            chat,
            agents: Default::default(),
            subagents: Default::default(),
            tree: Default::default(),
            plan: Default::default(),
            branch: Default::default(),
            transfer: Default::default(),
            hooks: Mutex::default(),
            pending_roles: HashMap::new(),
            switching_roles: HashSet::new(),
            held: HashSet::new(),
            role_notes: HashMap::new(),
            config: None,
            roles: RefCell::new(None),
        }
    }
}

fn own(msg: Msg) -> Message { Message::Sessions(msg) }

pub fn boot(app: &mut App) -> Task<Message> {
    theme_changed(app);
    composer::refresh_commands(app);
    Task::batch([locate_config(app), agents::boot(app), subagents::boot(app), tree::boot(app), plan::boot(app), branch::boot(app), transfer::boot(app)])
}

/// The active tokens changed: the transcripts rebuild their looks.
pub fn theme_changed(app: &mut App) {
    let theme = app.shell.theme.clone();
    app.sessions.chat.set_theme(&theme);
    app.sessions.chat.set_bottom_inset(width(LayoutRole::ComposerInset));
}

fn locate_config(app: &App) -> Task<Message> {
    let backend = app.services.models.clone();
    Task::perform(async move { backend.files().await.map(|files| files.config()).map_err(|e| e.msg) }, |r| own(Msg::ConfigLocated(r)))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Composer(msg) => composer::update(app, msg),
        Msg::Transcript(msg) => {
            if matches!(msg, transcript::Message::Copy(_)) && (app.shell.palette.is_open() || app.shell.windows.overlay.is_some()) {
                return Task::none();
            }
            let (task, intent) = app.sessions.chat.update(msg);
            let task = task.map(|m| own(Msg::Transcript(m)));
            let follow = match intent {
                Some(transcript::Intent::Rewind(node)) => match app.live.active.clone() {
                    Some(id) => branch::rewind(app, &id, node),
                    None => Task::none(),
                },
                Some(transcript::Intent::OpenLink(link)) => {
                    open_link(app, &link);
                    Task::none()
                }
                None => Task::none(),
            };
            Task::batch([task, follow])
        }
        Msg::Agents(msg) => agents::update(app, msg),
        Msg::Subagents(msg) => subagents::update(app, msg),
        Msg::Tree(msg) => tree::update(app, msg),
        Msg::Plan(msg) => plan::update(app, msg),
        Msg::Branch(msg) => branch::update(app, msg),
        Msg::Transfer(msg) => transfer::update(app, msg),
        Msg::ConfigLocated(result) => {
            app.sessions.config = Some(result);
            Task::none()
        }
        Msg::RoleSet { session, result } => {
            app.sessions.switching_roles.remove(&session);
            if let Some((role, selected)) = app.report("Can't switch the model role", result) {
                app.sessions.role_notes.insert(session.clone(), role.clone());
                app.notify(match selected.effort_error {
                    Some(error) => format!("Model role {role}: {}; {error}", selected.model),
                    None => format!("Model role {role}: {}", selected.model),
                });
            }
            if let Some(role) = app.sessions.pending_roles.remove(&session) {
                return switch_role(app, session, role);
            }
            release_held(app, &session)
        }
        Msg::Advised { session, turn, result } => {
            let Some(note) = app.report("The advisor failed", result).flatten() else { return Task::none() };
            if let Some(open) = app.live.get(session.as_str())
                && let Err(error) = hooks::record_note(open.writer.as_ref(), turn, &note)
            {
                app.notify(format!("Can't record the advisor's note: {error}"));
            }
            if let Some(hooks) = app.sessions.hooks.locked().get_mut(session.as_str()) {
                hooks.advise(note);
            }
            Task::none()
        }
    }
}

/// The center for the active session: the transcript with the composer floating over its bottom edge.
pub fn view(app: &App) -> Element<'_, Message> {
    let Some((id, session)) = app.live.active.as_ref().and_then(|id| Some((id, app.live.get(id.as_str())?))) else { return composer::view(app) };
    let transcript = app.sessions.chat.view(&session.dom, |m| own(Msg::Transcript(m)), move |slot| crate::decisions::card(app, id, slot.node));
    let composer = container(container(composer::view(app)).width(Fill).max_width(width(LayoutRole::ComposerWidth)));
    let composer = composer.center_x(Fill).padding(Padding::from([sp(SpaceRole::M), sp(SpaceRole::Xl)]).top(sp(SpaceRole::Xl))).style(style::composer_fade);
    let parent: Element<'_, Message> = stack![container(transcript).height(Fill), container(composer).align_bottom(Fill)].into();
    match subagents::view_child_center(app) {
        Some((strip, child)) => column![strip, container(child.unwrap_or(parent)).height(Fill)].into(),
        None => parent,
    }
}

/// Shows the active session in the chat, composer and frame.
fn present(app: &mut App) -> Task<Message> {
    let empty = loa_core::Dom::new();
    let active = app.live.active();
    app.sessions.chat.load(active.map_or(&empty, |s| &s.dom));
    let summary = active.and_then(live::Session::summary);
    let cwd = active.and_then(live::Session::cwd).unwrap_or_else(|| app.live.cwd.clone());
    app.shell.sidebar.active = app.live.active.as_ref().map(ToString::to_string);
    composer::follow(app);
    if let Some(summary) = summary {
        sidebar::upsert(app, summary);
    }
    workspace::sync_project_tabs(app);
    crate::terminal::follow(app, cwd)
}

/// Reacts to a change of any open session.
pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let task = match change {
        Change::Activated(_) => {
            let locate = if matches!(app.sessions.config, Some(Ok(_))) { Task::none() } else { locate_config(app) };
            Task::batch([present(app), locate])
        }
        Change::Loaded(id) if app.live.is_active(id.as_str()) => present(app),
        Change::Loaded(id) => {
            if let Some(summary) = app.live.get(id.as_str()).and_then(live::Session::summary) {
                sidebar::upsert(app, summary);
            }
            Task::none()
        }
        Change::Patch(id, patch) => {
            let Some(session) = app.live.get(id.as_str()) else { return Task::none() };
            let active = app.live.is_active(id.as_str());
            if active {
                app.sessions.chat.apply(patch, &session.dom);
            }
            if !matches!(patch.op, Op::Append { .. }) {
                let ext = matches!(patch.op, Op::Insert { kind: ElementKind::Ext, .. }) && session.dom.get(patch.node).and_then(|n| n.str_attr(attr::TYPE)) == Some(composer::COMMANDS_EXT);
                let summary = SessionSummary::from_dom(&session.dom, false);
                if let Some(summary) = summary.filter(|s| app.shell.sidebar.session(&s.id) != Some(s)) {
                    sidebar::upsert(app, summary);
                }
                if active && ext {
                    composer::refresh_commands(app);
                }
            }
            Task::none()
        }
        Change::TurnEnded { session, turn, status } => {
            let switch = app.sessions.pending_roles.remove(session.as_str()).map_or_else(Task::none, |role| switch_role(app, session.to_string(), role));
            let advise = if *status == TurnStatus::Done { advise(app, session, *turn) } else { Task::none() };
            Task::batch([switch, advise])
        }
        Change::Closed(id) => {
            composer::closed(app, id);
            forget(app, id.as_str());
            Task::none()
        }
        _ => Task::none(),
    };
    let parts = [
        agents::changed(app, change),
        subagents::changed(app, change),
        tree::changed(app, change),
        plan::changed(app, change),
        branch::changed(app, change),
        transfer::changed(app, change),
    ];
    Task::batch(std::iter::once(task).chain(parts))
}

/// A started or spawned session runs.
pub fn started(app: &mut App, id: &SessionId) -> Task<Message> {
    composer::started(app, id);
    Task::none()
}

/// A new session's harness failed to start.
pub fn start_failed(app: &mut App) -> Task<Message> {
    composer::start_failed(app);
    Task::none()
}

/// The active session's turn ended: queued prompts go out unless a role switch is due first.
pub fn turn_ended(app: &mut App) -> Task<Message> {
    if let Some(id) = app.live.active.as_ref().map(ToString::to_string) {
        let s = &mut app.sessions;
        if s.pending_roles.contains_key(&id) || s.switching_roles.contains(&id) {
            s.held.insert(id);
            s.composer.sending = false;
            return Task::none();
        }
    }
    composer::release(app)
}

fn release_held(app: &mut App, id: &str) -> Task<Message> {
    if !app.sessions.held.remove(id) || !app.live.is_active(id) || app.live.active().is_some_and(live::Session::busy) {
        return Task::none();
    }
    composer::release(app)
}

/// The rules text for a session working in `cwd`.
fn rules(app: &App, cwd: &Path) -> Option<String> { hooks::rules_context(&hooks::discover_rules(cwd, &app.services.home)) }

fn capabilities(app: &App, harness: &str) -> Capabilities { app.services.harnesses.adapter(harness).map(|adapter| adapter.capabilities()).unwrap_or_default() }

/// Starts the turn hooks of a new session whose harness has no rules or advisor; the plan gate's part.
pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    if !target.capabilities.has(Feature::AdvisorRules) {
        let hooks = TurnHooks::start(config, rules(app, &config.cwd));
        app.sessions.hooks.locked().insert(config.session_id.clone(), hooks);
    }
    plan::contribute(app, config, target);
    branch::contribute(app, config, target);
}

/// Rewrites `prompt` before it goes to `session`: the role note, the rules and advisor note, plan mode.
pub fn before_send(app: &mut App, session: &SessionId, prompt: &mut Prompt) {
    if let Some(role) = app.sessions.role_notes.remove(session.as_str()) {
        prompt.text = format!("{}\n\n{}", loa_contracts::session::role_note(&role), prompt.text);
    }
    if let Some(open) = app.live.get(session.as_str())
        && !capabilities(app, open.harness_id().unwrap_or_default()).has(Feature::AdvisorRules)
    {
        let cwd = open.cwd().unwrap_or_else(|| app.live.cwd.clone());
        let rules = rules(app, &cwd);
        let mut hooks = app.sessions.hooks.locked();
        let hooks = hooks.entry(session.to_string()).or_insert_with(|| TurnHooks::resumed(rules.clone()));
        prompt.text = hooks.before_turn(rules, &prompt.text);
    }
    plan::before_send(app, session, prompt);
}

/// Asks the small model about a finished turn of a session whose harness has no advisor.
fn advise(app: &App, session: &SessionId, turn: NodeId) -> Task<Message> {
    // Tests never make model calls; omp runs the small model.
    if cfg!(test) || loa_util::exec::which("omp").is_none() {
        return Task::none();
    }
    let Some(open) = app.live.get(session.as_str()) else { return Task::none() };
    if capabilities(app, open.harness_id().unwrap_or_default()).has(Feature::AdvisorRules) {
        return Task::none();
    }
    let rules = app.sessions.hooks.locked().get(session.as_str()).and_then(|hooks| hooks.rules().map(str::to_owned));
    let (dom, id, small) = (open.dom.clone(), session.clone(), Arc::clone(&app.services.summarizer));
    Task::perform(async move { Advisor::new(small(Some(SMALL_MODEL)).0).review(&dom, turn, rules.as_deref()).await.map_err(|e| e.msg) }, move |result| {
        own(Msg::Advised { session: id.clone(), turn, result })
    })
}

/// Drops the per-session state of a closed or deleted session.
fn forget(app: &mut App, id: &str) {
    let s = &mut app.sessions;
    s.hooks.locked().remove(id);
    s.pending_roles.remove(id);
    s.switching_roles.remove(id);
    s.held.remove(id);
    s.role_notes.remove(id);
}

/// Deletes session `id` and its journal, its draft and its pin.
pub fn delete(app: &mut App, id: &str) -> Task<Message> {
    forget(app, id);
    app.sessions.composer.drafts.remove(&Some(SessionId::from(id)));
    let task = if app.live.get(id).is_some() {
        live::close(app, id, true)
    } else {
        match app.services.library.delete(id) {
            Ok(()) => sidebar::remove(app, id),
            Err(error) => app.notify(format!("Can't delete session {id}: {error}")),
        }
        Task::none()
    };
    if app.shell.sidebar.pins.remove(id) {
        app.edit_config("pins", |config| config.pinned.remove(id));
        sidebar::reorder(app);
    }
    Task::batch([task, tree::forget(app, id)])
}

/// Opens a web link from a transcript in the browser.
pub fn open_link(app: &mut App, link: &str) {
    if !(link.starts_with("https://") || link.starts_with("http://")) {
        app.notify(format!("Only web links open in the browser: {link}"));
    } else if let Err(error) = app.services.opener.open_url(link) {
        app.notify(format!("Can't open {link}: {error}"));
    }
}

/// omp's model roles, read again when `config.yml` changed; `None` until it is located.
fn roles(app: &App) -> Option<Result<Roles, String>> {
    let path = match app.sessions.config.as_ref()? {
        Ok(path) => path,
        Err(error) => return Some(Err(format!("Can't find omp's config: {error}"))),
    };
    let mtime = std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
    if let (Some(mtime), Some((cached, roles))) = (mtime, app.sessions.roles.borrow().as_ref())
        && *cached == mtime
    {
        return Some(Ok(roles.clone()));
    }
    let roles = model_roles(path).map_err(|e| e.msg);
    if let (Some(mtime), Ok(roles)) = (mtime, &roles) {
        *app.sessions.roles.borrow_mut() = Some((mtime, roles.clone()));
    }
    Some(roles)
}

/// Reads omp's model roles, candidates in order, from `config.yml`.
pub fn model_roles(path: &Path) -> loa_util::error::Result<Roles> {
    let parse = |what: String| move |error: Error| Error::new(Errc::Parse, format!("{what}: {error}"));
    let config = loa_settings::models::config::OmpConfig::load(path).map_err(parse(format!("Can't read {}", path.display())))?;
    let roles = config.model_roles().map_err(parse(format!("Can't read the model roles in {}", path.display())))?;
    Ok(roles.into_iter().map(|role| (role.role, role.candidates.iter().map(ToString::to_string).collect())).collect())
}

/// Switches the active session to one of omp's model roles.
fn role(app: &mut App, role: String) -> Task<Message> {
    let Some((id, running, busy)) = app.live.active.clone().and_then(|id| app.live.get(id.as_str()).map(|s| (id.to_string(), s.harness.is_some(), s.busy()))) else {
        app.notify("Open a session to switch its model role");
        return Task::none();
    };
    if !running {
        app.notify("Model roles switch a running session: send a message to resume it first");
        return Task::none();
    }
    let problem = match roles(app) {
        Some(Err(error)) => Some(error),
        Some(Ok(roles)) if !roles.iter().any(|(name, _)| *name == role) => {
            let names: Vec<&str> = roles.iter().map(|(name, _)| name.as_str()).collect();
            Some(if role.is_empty() { format!("Name a model role: /role <{}>", names.join("|")) } else { format!("omp has no model role {role}; its roles: {}", names.join(", ")) })
        }
        None if role.is_empty() => Some("Name a model role: /role <name>".to_owned()),
        _ => None,
    };
    if let Some(problem) = problem {
        app.notify(problem);
        return Task::none();
    }
    if app.sessions.switching_roles.contains(&id) || busy {
        app.sessions.pending_roles.insert(id, role);
        return Task::none();
    }
    switch_role(app, id, role)
}

fn switch_role(app: &mut App, id: String, role: String) -> Task<Message> {
    let running = app.live.get(&id).and_then(|s| Some((s.harness.clone()?, s.dom.root()?.id, Arc::clone(&s.writer))));
    let Some((harness, root, writer)) = running else {
        app.notify(format!("Can't switch to model role {role}: the session no longer runs"));
        return release_held(app, &id);
    };
    // Prompts sent while the switch runs wait for it, so the first carries the role note.
    if app.live.is_active(&id) && !composer::busy(app) {
        app.sessions.composer.sending = true;
        app.sessions.held.insert(id.clone());
    }
    let capabilities = capabilities(app, harness.harness());
    let backend = app.services.models.clone();
    app.sessions.switching_roles.insert(id.clone());
    let switch = async move {
        let roles = model_roles(&backend.files().await?.config())?;
        let Some((_, candidates)) = roles.iter().find(|(name, _)| *name == role) else {
            let names: Vec<&str> = roles.iter().map(|(name, _)| name.as_str()).collect();
            return fail(Errc::NotFound, format!("omp has no model role {role}; its roles: {}", names.join(", ")));
        };
        loa_session::select_role(harness.as_ref(), &capabilities, writer.as_ref(), root, &role, candidates).await.map(|selected| (role, selected))
    };
    Task::perform(switch, move |result| own(Msg::RoleSet { session: id.clone(), result: result.map_err(|e| e.msg) }))
}

pub fn subscription(app: &App) -> Subscription<Message> {
    Subscription::batch([composer::subscription(app), agents::subscription(app), subagents::subscription(app)])
}

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.model", "", "", |app, model| {
        if model.is_empty() {
            app.notify("Name the model: /model <provider/model>, or pick one in the model picker");
            return Task::none();
        }
        crate::settings::models::set_model(app, model)
    })
    .hidden()
    .slash("model", "Switch this session's model: /model <provider/model>"),
    Command::new("sessions.role", "", "", |app, name| role(app, name.to_owned())).hidden().slash("role", "Switch to one of omp's model roles: /role <name>"),
    Command::new("sessions.delete", "Delete session", "Session", |app, _| match app.live.active.as_ref().map(ToString::to_string) {
        Some(id) => delete(app, &id),
        None => Task::none(),
    })
    .session(),
    Command::new("sessions.role.", "", "Model roles", |app, name| role(app, name.to_owned())).each(|app| {
        if app.live.active.is_none() {
            return Vec::new();
        }
        let roles = roles(app).and_then(Result::ok).unwrap_or_default();
        roles.into_iter().map(|(role, models)| {
            let title = format!("Model role: {role} ({})", models.first().map_or("no model", String::as_str));
            (role, title)
        }).collect()
    }),
];

