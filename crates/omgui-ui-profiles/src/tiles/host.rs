//! Per-tab instances of profile tile scripts: lifecycle, trust, effects and subscriptions.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use iced::widget::{column, container, row, sensor};
use iced::{Alignment, Element, Fill, Subscription, Task};
use omgui_settings::app::{Origin, ParamType, TileDef, TileInstance, parse_tile_tab};
use omgui_tile_api::{Capability, Ctx, Effect, Event, Node, Size, Sub, Tile};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use omgui_ui_kit::widgets::{check, errors, field, label, labeled, status, text_button};
use omgui_ui_session::sessions::StateAccess as _;
use serde_json::{Map, Value, json};

use super::{io, render};
use crate::profiles::StateAccess as _;
use crate::script::{self, Action};

#[derive(Clone, Debug)]
pub enum Msg {
    Input { tab: String, input: render::Input },
    Resized { tab: String, size: Size },
    /// A `task`/`read_file` result for the instance of `generation`; `job` names its abort handle.
    EffectDone { tab: String, generation: u64, job: u64, req: String, value: Value },
    SubEvent { tab: String, generation: u64, event: Event },
    /// Lets an imported tile run: for this app run, or by trusting its digest.
    Enable { tab: String, trust: bool },
    /// Answers the confirmation numbered `seq`; answers to an older one are ignored.
    Confirm { tab: String, seq: u64, choice: Choice },
    /// Edits one field of the params form.
    Param { tab: String, key: String, value: String },
    /// Submits the params form and starts the tile.
    Params { tab: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice { Once, Trust, Deny }

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut App) -> Task<Message> { update(app, self) }
}

#[derive(Default)]
pub struct State {
    slug: String,
    defs: BTreeMap<String, Def>,
    instances: HashMap<String, Instance>,
    /// Digests enabled with "Run once" for this app run.
    once: BTreeSet<String>,
    /// The profile dir, for `image` nodes.
    dir: PathBuf,
    context_changed: bool,
    /// The last `{session, busy, status}` sent to `session_events` subscribers.
    session: Value,
    /// The last generation given to an instance.
    generation: u64,
}

/// Reaches this feature's state in [`App`].
pub trait StateAccess {
    fn tile_host(&self) -> &State;
    fn tile_host_mut(&mut self) -> &mut State;
}

impl StateAccess for App {
    fn tile_host(&self) -> &State { self.state() }
    fn tile_host_mut(&mut self) -> &mut State { self.state_mut() }
}

struct Def {
    tile: Result<Tile, String>,
    /// Over the definition and source; `None` when the source couldn't be read.
    digest: Option<String>,
}

struct Instance {
    def: String,
    phase: Phase,
    state: Value,
    node: Option<Node>,
    local: render::Local,
    error: Option<String>,
    size: Size,
    subs: Vec<Sub>,
    params: Map<String, Value>,
    saved: Option<Value>,
    confirm: Option<Confirm>,
    /// Numbers confirmations; [`Msg::Confirm`] carries it so a stale answer can't approve a newer one.
    confirm_seq: u64,
    /// Stream commands answered for this instance, by stream id then command: `true` runs, `false` was denied.
    streams: BTreeMap<String, BTreeMap<String, bool>>,
    /// Unique per created instance; keys its subscriptions and tags its messages.
    generation: u64,
    /// Running `task`/`read_file` effects, aborted when the instance is dropped.
    jobs: BTreeMap<u64, iced::task::Handle>,
    next_job: u64,
    /// `session_events` ids that have been sent the current session value.
    session_sent: BTreeSet<String>,
}

enum Phase {
    /// An imported tile waiting for "Run once" / "Trust this code"; nothing has run.
    Gate,
    Params { drafts: BTreeMap<String, String>, error: Option<String> },
    Running,
    /// Never started (missing script, compile or `init` error); `error` says why.
    Failed,
}

enum Confirm {
    Effects(Vec<Effect>),
    Stream { id: String, cmd: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access { Free, Trusted, Once, Gated }

impl Access {
    fn trusted(self) -> bool { matches!(self, Self::Free | Self::Trusted) }
}

fn def<'a>(app: &'a App, id: &str) -> Option<&'a TileDef> {
    app.profiles().profile.tiles.iter().find(|def| def.id == id)
}

fn profile_dir(app: &App) -> PathBuf {
    let profiles = app.profiles();
    profiles.store.dir(&profiles.slug)
}

fn access(app: &App, def: &str) -> Access {
    if app.profiles().profile.origin != Origin::Imported { return Access::Free }
    let Some(digest) = app.tile_host().defs.get(def).and_then(|def| def.digest.as_deref()) else { return Access::Gated };
    if script::approved(app, digest) { Access::Trusted }
    else if app.tile_host().once.contains(digest) { Access::Once }
    else { Access::Gated }
}

fn compile(def: &TileDef, dir: &Path) -> Def {
    let source = script::resolve_script_file(&def.file, dir)
        .and_then(|path| std::fs::read(&path).map_err(|e| format!("can't read {}: {e}", path.display())));
    let bytes = match source {
        Ok(bytes) => bytes,
        Err(error) => return Def { tile: Err(format!("Missing script: {error}")), digest: None },
    };
    let digest = script::tile_digest(def, &bytes);
    let caps = def.capabilities.iter()
        .map(|cap| serde_json::from_value::<Capability>(Value::String(cap.clone())).map_err(|_| format!("Unknown capability `{cap}`")))
        .collect::<Result<BTreeSet<_>, _>>();
    let tile = caps.and_then(|caps| {
        let source = String::from_utf8(bytes).map_err(|_| "The script is not UTF-8".to_owned())?;
        Tile::compile(def.api, &source, &caps)
    });
    Def { tile, digest: Some(digest) }
}

/// Recompiles the profile's tile definitions after a profile load (`all`) or a change to the listed
/// defs' script files. Broken instances and ones whose code now needs approval start over.
pub(crate) fn recompile(app: &mut App, all: bool, changed: &[String], notices: &mut Vec<String>) {
    let slug = app.profiles().slug.clone();
    if app.tile_host().slug != slug {
        let host = app.tile_host_mut();
        host.slug = slug;
        host.instances.clear();
        host.defs.clear();
    }
    let dir = profile_dir(app);
    app.tile_host_mut().dir.clone_from(&dir);
    let mut recompiled = Vec::new();
    for def in &app.profiles().profile.tiles {
        if !all && !changed.contains(&def.id) { continue }
        let compiled = compile(def, &dir);
        if let Err(error) = &compiled.tile { notices.push(format!("Tile `{}`: {error}", def.title)); }
        recompiled.push((def.id.clone(), compiled));
    }
    let ids: BTreeSet<String> = app.profiles().profile.tiles.iter().map(|def| def.id.clone()).collect();
    let host = app.tile_host_mut();
    if all { host.defs.clear() }
    let recompiled: BTreeSet<String> = recompiled.into_iter().map(|(id, compiled)| { host.defs.insert(id.clone(), compiled); id }).collect();
    host.instances.retain(|_, instance| ids.contains(&instance.def));
    let affected: Vec<(String, bool)> = host.instances.iter()
        .filter(|(_, instance)| recompiled.contains(&instance.def))
        .map(|(tab, instance)| (tab.clone(), instance.error.is_some() || !matches!(instance.phase, Phase::Running)))
        .collect();
    for (tab, broken) in affected {
        let def = app.tile_host().instances[&tab].def.clone();
        if broken || access(app, &def) == Access::Gated {
            app.tile_host_mut().instances.remove(&tab);
            create(app, &tab);
        } else {
            refresh(app, &tab);
        }
    }
}

pub(crate) fn context_changed(app: &mut App) {
    app.tile_host_mut().context_changed = true;
}

/// Keeps instances in step with the layout and the session; runs after every message.
/// Shown tile tabs get an instance; tabs gone from the layout drop theirs (and a closed multi
/// instance its stored params and data).
pub fn observe(app: &mut App) -> Task<Message> {
    if app.tile_host().slug != app.profiles().slug { return Task::none() }
    let gone: Vec<String> = app.tile_host().instances.keys()
        .filter(|tab| !app.shell.tiles.holds(tab) && !app.shell.windows.is_detached(tab)).cloned().collect();
    for tab in gone {
        app.tile_host_mut().instances.remove(&tab);
        if parse_tile_tab(&tab).is_some_and(|(_, n)| n.is_some()) {
            let profiles = app.profiles();
            if let Err(error) = profiles.store.remove_tile_instance(&profiles.slug, &tab) {
                app.notify(format!("Can't remove the data of tile `{tab}`: {error}"));
            }
        }
    }
    let host = app.tile_host_mut();
    if std::mem::take(&mut host.context_changed) {
        let running: Vec<_> = host.instances.iter().filter_map(|(tab, instance)| {
            matches!(instance.phase, Phase::Running).then(|| tab.clone())
        }).collect();
        for tab in running { refresh(app, &tab) }
    }
    for tab in omgui_ui_core::shell::tiles::shown_ids(app) {
        if !app.tile_host().instances.contains_key(&tab) && parse_tile_tab(&tab).is_some_and(|(id, _)| app.tile_host().defs.contains_key(id)) {
            create(app, &tab);
        }
    }
    let session = session_value(app);
    let host = app.tile_host_mut();
    if session != host.session {
        host.session = session.clone();
        for instance in host.instances.values_mut() { instance.session_sent.clear() }
    }
    // Every subscriber gets the current value once: on subscribing, and again after each change.
    let mut listeners = Vec::new();
    for (tab, instance) in host.instances.iter_mut().filter(|(_, instance)| matches!(instance.phase, Phase::Running)) {
        let ids: Vec<&String> = instance.subs.iter().filter_map(|sub| match sub {
            Sub::SessionEvents { id } => Some(id),
            _ => None,
        }).collect();
        instance.session_sent.retain(|id| ids.contains(&id));
        for id in ids {
            if instance.session_sent.insert(id.clone()) { listeners.push((tab.clone(), id.clone())) }
        }
    }
    Task::batch(listeners.into_iter().map(|(tab, id)| {
        handle(app, &tab, Event { kind: "session".into(), id, value: session.clone() })
    }))
}

fn session_value(app: &App) -> Value {
    let sessions = app.sessions();
    let active = sessions.active.as_ref();
    let status = match active.and_then(|id| sessions.get(id.as_str())) {
        None => "none",
        Some(session) => match session.live_harness().map(|harness| harness.state()) {
            Some(omgui_contracts::harness::SessionState::Idle) => "idle",
            Some(omgui_contracts::harness::SessionState::Running) => "running",
            Some(omgui_contracts::harness::SessionState::Waiting) => "waiting",
            Some(omgui_contracts::harness::SessionState::Closed) | None => "closed",
        },
    };
    json!({"session": active.map(ToString::to_string), "busy": omgui_ui_session::sessions::busy(app, active), "status": status})
}

fn create(app: &mut App, tab: &str) {
    let Some((id, _)) = parse_tile_tab(tab) else { return };
    let profiles = app.profiles();
    let stored = profiles.store.load_tile_instance(&profiles.slug, tab).unwrap_or_default();
    let host = app.tile_host_mut();
    host.generation += 1;
    let instance = Instance {
        def: id.to_owned(), phase: Phase::Failed, state: Value::Null, node: None, local: render::Local::default(),
        error: None, size: Size::default(), subs: Vec::new(), params: stored.params, saved: stored.saved,
        confirm: None, confirm_seq: 0, streams: BTreeMap::new(), generation: host.generation,
        jobs: BTreeMap::new(), next_job: 0, session_sent: BTreeSet::new(),
    };
    host.instances.insert(tab.to_owned(), instance);
    start(app, tab);
}

/// Moves a fresh instance to its first phase: error, approval gate, params form, or running.
fn start(app: &mut App, tab: &str) {
    let id = app.tile_host().instances[tab].def.clone();
    let Some(def) = def(app, &id).cloned() else { return };
    let tile = match app.tile_host().defs.get(&id).map(|def| def.tile.clone()) {
        Some(Ok(tile)) => tile,
        Some(Err(error)) => return fail(app, tab, error),
        None => return fail(app, tab, "Not compiled".into()),
    };
    if access(app, &id) == Access::Gated {
        app.tile_host_mut().instances.get_mut(tab).expect("instance").phase = Phase::Gate;
        return;
    }
    let instance = app.tile_host_mut().instances.get_mut(tab).expect("instance");
    if !def.params.is_empty() && instance.params.is_empty() {
        let drafts = def.params.iter().map(|(key, spec)| (key.clone(), spec.default.as_ref().map_or_else(String::new, draft))).collect();
        instance.phase = Phase::Params { drafts, error: None };
        return;
    }
    let mut params = instance.params.clone();
    for (key, spec) in &def.params {
        if let (false, Some(default)) = (params.contains_key(key), &spec.default) { params.insert(key.clone(), default.clone()); }
    }
    match tile.init(&Value::Object(params), instance.saved.as_ref()) {
        Ok(state) => {
            instance.state = state;
            instance.phase = Phase::Running;
            refresh(app, tab);
        }
        Err(error) => fail(app, tab, error),
    }
}

fn fail(app: &mut App, tab: &str, error: String) {
    let instance = app.tile_host_mut().instances.get_mut(tab).expect("instance");
    instance.phase = Phase::Failed;
    instance.error = Some(error);
}

fn draft(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn typed(kind: &ParamType, text: &str) -> Result<Value, String> {
    match kind {
        ParamType::String => Ok(Value::String(text.to_owned())),
        ParamType::Bool => Ok(Value::Bool(text == "true")),
        ParamType::Number => {
            let text = text.trim();
            if let Ok(int) = text.parse::<i64>() { return Ok(json!(int)) }
            text.parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| json!(n)).ok_or_else(|| format!("`{text}` is not a number"))
        }
    }
}

fn ctx(app: &App, tab: &str) -> Ctx {
    let context = script::context(app);
    Ctx {
        session: context.session, busy: context.busy, project: context.project, cwd: context.cwd,
        profile: context.profile, theme: context.theme, tiles: context.tiles, draft: context.draft,
        instance: tab.to_owned(),
        size: app.tile_host().instances.get(tab).map_or_else(Size::default, |instance| instance.size),
    }
}

fn running_tile(app: &App, tab: &str) -> Option<Tile> {
    let instance = app.tile_host().instances.get(tab).filter(|instance| matches!(instance.phase, Phase::Running))?;
    app.tile_host().defs.get(&instance.def)?.tile.as_ref().ok().cloned()
}

/// Re-runs `view` and `subscriptions` for the current state. An error keeps the last good view.
fn refresh(app: &mut App, tab: &str) {
    let Some(tile) = running_tile(app, tab) else { return };
    let ctx = ctx(app, tab);
    let trusted = access(app, &app.tile_host().instances[tab].def).trusted();
    let (project, profile) = (app.shell.workspace.cwd.clone(), profile_dir(app));
    let instance = app.tile_host_mut().instances.get_mut(tab).expect("instance");
    match tile.view(&instance.state, &ctx) {
        Ok(node) => {
            instance.local.sync(&node);
            instance.node = Some(node);
        }
        Err(error) => { instance.error = Some(error); return }
    }
    match tile.subscriptions(&instance.state, &ctx) {
        Ok(subs) => {
            if let Some(error) = subs.iter().find_map(|sub| match sub {
                Sub::Watch { path, .. } => io::resolve(path, &project, &profile).err(),
                _ => None,
            }) {
                instance.error = Some(error);
                return;
            }
            instance.subs = subs;
        }
        Err(error) => { instance.error = Some(error); return }
    }
    if !trusted && instance.confirm.is_none()
        && let Some((id, cmd)) = instance.subs.iter().find_map(|sub| match sub {
            Sub::Stream { id, cmd } if instance.streams.get(id).is_none_or(|cmds| !cmds.contains_key(cmd)) => Some((id.clone(), cmd.clone())),
            _ => None,
        })
    {
        ask(instance, Confirm::Stream { id, cmd });
    }
}

fn ask(instance: &mut Instance, confirm: Confirm) {
    instance.confirm_seq += 1;
    instance.confirm = Some(confirm);
}

/// Sends `event` to `update`, then refreshes the view and performs the effects.
fn handle(app: &mut App, tab: &str, event: Event) -> Task<Message> {
    let Some(tile) = running_tile(app, tab) else { return Task::none() };
    let ctx = ctx(app, tab);
    let instance = app.tile_host_mut().instances.get_mut(tab).expect("instance");
    let update = match tile.update(&instance.state, &event, &ctx) {
        Ok(update) => update,
        Err(error) => { instance.error = Some(error); return Task::none() }
    };
    instance.state = update.state;
    instance.error = None;
    refresh(app, tab);
    if update.effects.is_empty() { return Task::none() }
    let def = app.tile_host().instances[tab].def.clone();
    if !access(app, &def).trusted() && update.effects.iter().any(privileged) {
        let instance = app.tile_host_mut().instances.get_mut(tab).expect("instance");
        if instance.confirm.is_some() {
            instance.error = Some("effects dropped: a confirmation is already pending".into());
        } else {
            ask(instance, Confirm::Effects(update.effects));
        }
        return Task::none();
    }
    perform(app, tab, update.effects)
}

fn privileged(effect: &Effect) -> bool {
    matches!(effect, Effect::Shell { .. } | Effect::Prompt { .. } | Effect::Task { .. })
}

fn title(app: &App, tab: &str) -> String {
    parse_tile_tab(tab).and_then(|(id, _)| def(app, id)).map_or_else(|| tab.to_owned(), |def| def.title.clone())
}

/// Performs effects in order; the first failure stops the rest and shows in the tile.
fn perform(app: &mut App, tab: &str, effects: Vec<Effect>) -> Task<Message> {
    let def = app.tile_host().instances[tab].def.clone();
    let unapproved = !access(app, &def).trusted();
    let mut tasks = Vec::new();
    for effect in effects {
        if let Err(error) = perform_one(app, tab, effect, unapproved, &mut tasks) {
            if let Some(instance) = app.tile_host_mut().instances.get_mut(tab) { instance.error = Some(error) }
            break;
        }
    }
    Task::batch(tasks)
}

fn perform_one(app: &mut App, tab: &str, effect: Effect, unapproved: bool, tasks: &mut Vec<Task<Message>>) -> Result<(), String> {
    let cwd = app.shell.workspace.cwd.clone();
    let action = match effect {
        Effect::Persist { value } => {
            let instance = app.tile_host().instances.get(tab).ok_or("The tile closed")?;
            let record = TileInstance { params: instance.params.clone(), saved: Some(value.clone()) };
            let profiles = app.profiles();
            profiles.store.save_tile_instance(&profiles.slug, tab, &record).map_err(|e| format!("Can't save tile data: {e}"))?;
            app.tile_host_mut().instances.get_mut(tab).expect("instance").saved = Some(value);
            return Ok(());
        }
        Effect::Task { req, cmd } => {
            tasks.push(effect_task(app, tab, req, io::task(cwd, cmd))?);
            return Ok(());
        }
        Effect::ReadFile { req, path } => {
            let task = match io::resolve(&path, &cwd, &profile_dir(app)) {
                Ok((root, path)) => effect_task(app, tab, req, io::read(root, path))?,
                Err(error) => effect_task(app, tab, req, async move { json!({"ok": false, "text": null, "error": error}) })?,
            };
            tasks.push(task);
            return Ok(());
        }
        Effect::Shell { cmd } => {
            let title = title(app, tab);
            tasks.push(Task::perform(script::process::run(cwd, cmd), move |result| match result {
                Ok(Some(line)) => Message::Notice(line),
                Ok(None) => Message::Tick,
                Err(error) => Message::Notice(format!("Tile `{title}`: {error}")),
            }));
            return Ok(());
        }
        Effect::Command { id } => Action::Command(id),
        Effect::Prompt { text } => Action::Prompt(text),
        Effect::Insert { text } => Action::Insert(text),
        Effect::Open { tile } => Action::Open(tile),
        Effect::Close { tile } => Action::Close(tile),
        Effect::Focus { tile } => Action::Focus(tile),
        Effect::Theme { name } => Action::Theme(name),
        Effect::Profile { name } => Action::Profile(name),
        Effect::Set { key, value } => Action::Set(key, value),
        Effect::Notify { text } => Action::Notify(text),
        Effect::Copy { text } => Action::Copy(text),
    };
    script::check_command(app, &action, || unapproved)?;
    tasks.push(script::dispatch(app, action)?);
    Ok(())
}

/// Runs a result-returning effect as an abortable task owned by the instance.
fn effect_task(app: &mut App, tab: &str, req: String, work: impl Future<Output = Value> + Send + 'static) -> Result<Task<Message>, String> {
    let instance = app.tile_host_mut().instances.get_mut(tab).ok_or("The tile closed")?;
    instance.next_job += 1;
    let (tab, generation, job) = (tab.to_owned(), instance.generation, instance.next_job);
    let (task, handle) = Task::perform(work, move |value| Message::from(Msg::EffectDone { tab, generation, job, req, value })).abortable();
    instance.jobs.insert(job, handle.abort_on_drop());
    Ok(task)
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Input { tab, input } => {
            let Some(instance) = app.tile_host_mut().instances.get_mut(&tab) else { return Task::none() };
            match render::apply(&mut instance.local, input) {
                Some(event) => handle(app, &tab, event),
                None => Task::none(),
            }
        }
        Msg::Resized { tab, size } => {
            let Some(instance) = app.tile_host_mut().instances.get_mut(&tab).filter(|instance| instance.size != size) else { return Task::none() };
            instance.size = size;
            refresh(app, &tab);
            Task::none()
        }
        Msg::EffectDone { tab, generation, job, req, value } => {
            let Some(instance) = app.tile_host_mut().instances.get_mut(&tab).filter(|instance| instance.generation == generation) else { return Task::none() };
            instance.jobs.remove(&job);
            handle(app, &tab, Event { kind: "effect_result".into(), id: req, value })
        }
        Msg::SubEvent { tab, generation, event } => {
            let subscribed = app.tile_host().instances.get(&tab)
                .is_some_and(|instance| instance.generation == generation && instance.subs.iter().any(|sub| sub_id(sub) == event.id));
            if subscribed { handle(app, &tab, event) } else { Task::none() }
        }
        Msg::Enable { tab, trust } => {
            let Some(id) = app.tile_host().instances.get(&tab).map(|instance| instance.def.clone()) else { return Task::none() };
            let Some(digest) = app.tile_host().defs.get(&id).and_then(|def| def.digest.clone()) else { return Task::none() };
            if trust {
                if app.edit_config("tile approval", |config| config.approved_scripts.insert(digest)).is_none() { return Task::none() }
            } else {
                app.tile_host_mut().once.insert(digest);
            }
            let gated: Vec<String> = app.tile_host().instances.iter()
                .filter(|(_, instance)| instance.def == id && matches!(instance.phase, Phase::Gate)).map(|(tab, _)| tab.clone()).collect();
            for tab in gated { start(app, &tab) }
            Task::none()
        }
        Msg::Confirm { tab, seq, choice } => {
            let Some(confirm) = app.tile_host_mut().instances.get_mut(&tab).filter(|instance| instance.confirm_seq == seq).and_then(|instance| instance.confirm.take()) else { return Task::none() };
            if choice == Choice::Trust {
                let id = app.tile_host().instances[&tab].def.clone();
                let Some(digest) = app.tile_host().defs.get(&id).and_then(|def| def.digest.clone()) else { return Task::none() };
                if app.edit_config("tile approval", |config| config.approved_scripts.insert(digest)).is_none() { return Task::none() }
            }
            match confirm {
                Confirm::Effects(effects) if choice != Choice::Deny => perform(app, &tab, effects),
                Confirm::Effects(_) => Task::none(),
                Confirm::Stream { id, cmd } => {
                    app.tile_host_mut().instances.get_mut(&tab).expect("instance").streams.entry(id).or_default().insert(cmd, choice != Choice::Deny);
                    refresh(app, &tab);
                    Task::none()
                }
            }
        }
        Msg::Param { tab, key, value } => {
            if let Some(Phase::Params { drafts, .. }) = app.tile_host_mut().instances.get_mut(&tab).map(|instance| &mut instance.phase)
                && let Some(draft) = drafts.get_mut(&key)
            {
                *draft = value;
            }
            Task::none()
        }
        Msg::Params { tab } => {
            let Some(id) = app.tile_host().instances.get(&tab).map(|instance| instance.def.clone()) else { return Task::none() };
            let Some(def) = def(app, &id).cloned() else { return Task::none() };
            let instance = app.tile_host_mut().instances.get_mut(&tab).expect("instance");
            let Phase::Params { drafts, error } = &mut instance.phase else { return Task::none() };
            let params: Result<Map<String, Value>, String> = def.params.iter()
                .map(|(key, spec)| typed(&spec.r#type, drafts.get(key).map_or("", String::as_str)).map(|value| (key.clone(), value)).map_err(|e| format!("{}: {e}", spec.label)))
                .collect();
            let params = match params {
                Ok(params) => params,
                Err(message) => { *error = Some(message); return Task::none() }
            };
            let record = TileInstance { params: params.clone(), saved: instance.saved.clone() };
            instance.params = params;
            let profiles = app.profiles();
            if let Err(error) = profiles.store.save_tile_instance(&profiles.slug, &tab, &record) {
                app.notify(format!("Can't save tile settings: {error}"));
            }
            start(app, &tab);
            Task::none()
        }
    }
}

fn sub_id(sub: &Sub) -> &str {
    match sub {
        Sub::Timer { id, .. } | Sub::SessionEvents { id } | Sub::Watch { id, .. } | Sub::Stream { id, .. } => id,
    }
}

/// Every running instance's subscriptions; `session_events` is fed by [`observe`] instead.
pub fn subscription(app: &App) -> Subscription<Message> {
    let host = app.tile_host();
    let (project, profile) = (&app.shell.workspace.cwd, profile_dir(app));
    let subs = host.instances.iter().filter(|(_, instance)| matches!(instance.phase, Phase::Running)).flat_map(|(tab, instance)| {
        let trusted = access(app, &instance.def).trusted();
        let profile = profile.clone();
        instance.subs.iter().filter_map(move |sub| match sub {
            Sub::Timer { id, ms } => Some(io::timer(tab, instance.generation, id, *ms)),
            Sub::SessionEvents { .. } => None,
            Sub::Watch { id, path } => io::resolve(path, project, &profile).ok().map(|(root, path)| io::watch(tab, instance.generation, id, root, path)),
            Sub::Stream { id, cmd } => (trusted || instance.streams.get(id).and_then(|cmds| cmds.get(cmd)) == Some(&true))
                .then(|| io::lines(tab, instance.generation, id, cmd, project.clone())),
        })
    });
    Subscription::batch(subs).map(|(tab, generation, event)| Message::from(Msg::SubEvent { tab, generation, event }))
}

fn capability_text(cap: &str) -> String {
    match cap {
        "shell" => "Run shell commands".into(),
        "prompt" => "Send prompts and edit the composer".into(),
        "fs.read" => "Read files in the project and profile".into(),
        "session.read" => "Follow the active session".into(),
        "timer" => "Run on a timer".into(),
        "app" => "Run app commands".into(),
        other => format!("`{other}`"),
    }
}

fn effect_text(effect: &Effect) -> Option<String> {
    match effect {
        Effect::Shell { cmd } | Effect::Task { cmd, .. } => Some(format!("Shell command: {cmd}")),
        Effect::Prompt { text } => Some(format!("Prompt: {text}")),
        _ => None,
    }
}

/// The error a tile tab shows, if any.
#[doc(hidden)]
pub fn error<'a>(app: &'a App, tab: &str) -> Option<&'a str> {
    app.tile_host().instances.get(tab)?.error.as_deref()
}

/// The body of a tile tab, or `None` when the profile defines no such tile.
pub fn view<'a>(app: &'a App, tab: &str) -> Option<Element<'a, Message>> {
    let (id, _) = parse_tile_tab(tab)?;
    let def = def(app, id)?;
    let Some((tab, instance)) = app.tile_host().instances.get_key_value(tab) else {
        return Some(status("Starting…"));
    };
    let send = move |msg: Msg| Message::from(msg);
    let body: Element<'a, Message> = match &instance.phase {
        Phase::Failed => centered(column![label(def.title.as_str(), T::Heading, Tone::Normal), errors(instance.error.clone())].spacing(sp(Sp::S))),
        Phase::Gate => {
            let caps = column(def.capabilities.iter().map(|cap| label(capability_text(cap), T::Body, Tone::Normal).into())).spacing(sp(Sp::Xs));
            let buttons = row![
                text_button("Run once", ButtonKind::Primary, Some(send(Msg::Enable { tab: tab.clone(), trust: false }))),
                text_button("Trust this code", ButtonKind::Secondary, Some(send(Msg::Enable { tab: tab.clone(), trust: true }))),
            ].spacing(sp(Sp::S));
            centered(column![
                label(format!("Imported tile `{}`", def.title), T::Heading, Tone::Normal),
                label(if def.capabilities.is_empty() { "It asks for no capabilities." } else { "It asks to:" }, T::Body, Tone::Muted),
                caps,
                buttons,
            ].spacing(sp(Sp::M)))
        }
        Phase::Params { drafts, error } => {
            let fields = def.params.iter().map(|(key, spec)| {
                let value = drafts.get(key).map_or("", String::as_str);
                let (tab, key, submit) = (tab.clone(), key.clone(), send(Msg::Params { tab: tab.clone() }));
                let input: Element<'a, Message> = match spec.r#type {
                    ParamType::Bool => check(value == "true", "", move |on| send(Msg::Param { tab: tab.clone(), key: key.clone(), value: on.to_string() })),
                    _ => field("", value, move |value| send(Msg::Param { tab: tab.clone(), key: key.clone(), value }))
                        .on_submit(submit).into(),
                };
                labeled(spec.label.as_str(), input)
            });
            let mut form = column![label(def.title.as_str(), T::Heading, Tone::Normal)].spacing(sp(Sp::M));
            for field in fields { form = form.push(field) }
            if let Some(error) = error { form = form.push(errors([error.clone()])) }
            form = form.push(text_button("Start", ButtonKind::Primary, Some(send(Msg::Params { tab: tab.clone() }))));
            container(form).padding(sp(Sp::M)).width(Fill).into()
        }
        Phase::Running => {
            let mut body = column![].spacing(sp(Sp::S)).width(Fill).height(Fill);
            if let Some(confirm) = &instance.confirm { body = body.push(confirm_view(tab, instance, confirm)) }
            if let Some(error) = &instance.error { body = body.push(errors([error.clone()])) }
            if let Some(node) = &instance.node {
                let dir = app.tile_host().dir.as_path();
                let tab_owned = tab.clone();
                body = body.push(render::view(tab, node, &instance.local, dir).map(move |input| Message::from(Msg::Input { tab: tab_owned.clone(), input })));
            }
            body.into()
        }
    };
    let (on_show, on_resize) = (tab.clone(), tab.clone());
    Some(sensor(body)
        .on_show(move |size| Message::from(Msg::Resized { tab: on_show.clone(), size: Size { width: size.width, height: size.height } }))
        .on_resize(move |size| Message::from(Msg::Resized { tab: on_resize.clone(), size: Size { width: size.width, height: size.height } }))
        .into())
}


fn centered<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content).padding(sp(Sp::M)).center(Fill).into()
}

fn confirm_view<'a>(tab: &'a str, instance: &'a Instance, confirm: &'a Confirm) -> Element<'a, Message> {
    let lines: Vec<String> = match confirm {
        Confirm::Effects(effects) => effects.iter().filter_map(effect_text).collect(),
        Confirm::Stream { cmd, .. } => vec![format!("Long-running command: {cmd}")],
    };
    let seq = instance.confirm_seq;
    let choose = |choice| Some(Message::from(Msg::Confirm { tab: tab.to_owned(), seq, choice }));
    let mut list = column![label("This imported tile wants to run:", T::Label, Tone::Warn)].spacing(sp(Sp::Xs));
    for line in lines { list = list.push(label(line, T::Mono, Tone::Normal)) }
    let buttons = row![
        text_button("Run once", ButtonKind::Primary, choose(Choice::Once)),
        text_button("Trust this code", ButtonKind::Secondary, choose(Choice::Trust)),
        text_button("Deny", ButtonKind::Ghost, choose(Choice::Deny)),
    ].spacing(sp(Sp::S)).align_y(Alignment::Center);
    column![list, buttons].spacing(sp(Sp::S)).into()
}
