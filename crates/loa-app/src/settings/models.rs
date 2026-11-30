//! Models: the sign in, model and model settings pages, the composer's model and effort chips, and the
//! model a session starts on. The chips pull from the active session's DOM, the listed models and the pending picks.

mod settings;
mod signin;

use std::collections::HashMap;
use std::sync::Mutex;

use iced::event::{self, Event};
use iced::keyboard::{self, key::Named};
use iced::widget::operation::{self, RelativeOffset};
use iced::widget::{Column, Space, button, column, container, row, rule, scrollable, slider, space, stack, text};
use iced::{Alignment, Background, Border, Color, Element, Fill, Subscription, Task, Theme};
use loa_bus::SessionId;
use loa_contracts::harness::{HarnessModel, LoginUpdate, ModelSelection, SessionConfig};
use loa_core::{Dom, Draft, ElementKind, NodeId, Op, attr};
use loa_models::service::SettingsLoad;
use loa_settings::models::login::{Credential, ProviderEntry, ProviderKey};
use loa_settings::models::selector::{Catalog, ModelInfo, ModelRef, RoleAssignment, Selector};
use loa_settings::models::settings::{ModelSettings, ValidationError};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result};

use crate::app::{App, Message, notice, task};
use crate::commands::Command;
use crate::kit::icons::Icon;
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{ColorRole, LayoutRole, SpaceRole, TextRole, for_theme, pad_x, pad_y, sp, text_size, width};
use crate::kit::widgets::{Tab, field, icon_button, label, status, tab_strip, two_line_row};
use crate::sessions::{Change, Target};
use crate::chat::composer::{self, Choice, capitalized, picker, picker_with};
use crate::shell;

/// The composer lists every model of a harness offering at most this many; otherwise the current model and the ones serving a role.
const COMPOSER_MODELS: usize = 12;
/// Effort levels offered for omp before a session runs and lists its own.
const PRE_SESSION_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
const SEARCH_ID: &str = "loa-model-picker-search";
const LIST_ID: &str = "loa-model-picker-list";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page { SignIn, #[default] Model, Settings, Workflows }

impl Page {
    const ALL: [(Page, &'static str); 4] = [(Page::SignIn, "Sign in"), (Page::Model, "Model"), (Page::Settings, "Settings"), (Page::Workflows, "Workflows")];
}

/// Rows under the composer's model choices.
const ACTIONS: [(&str, Page); 3] = [("All models…", Page::Model), ("Model settings…", Page::Settings), ("Sign in…", Page::SignIn)];

#[derive(Clone, Debug)]
pub enum Msg {
    Show(Page),
    Close,
    Listed { harness: String, result: Result<Vec<HarnessModel>> },
    Catalog(Result<Catalog>),
    ModelSet { session: SessionId, model: String, role: Option<String>, result: Result<()> },
    EffortSet { harness: String, effort: String, result: Result<()> },
    PendingRole { session: Option<String>, harness: String, role: String, model: String, effort: Option<String> },
    EffortSlid(u8),
    EffortReleased,
    Providers(Vec<ProviderEntry>),
    SignIn(signin::Msg),
    Login(ProviderKey, LoginUpdate),
    Credentials(ProviderKey, Result<Vec<Credential>>),
    SignedOut(ProviderKey, Result<Option<String>>),
    Query(String),
    Up,
    Down,
    Submit,
    Pick(usize),
    SettingsLoaded(Result<SettingsLoad>),
    Settings(settings::Msg),
    Saved(Result<ModelSettings, Vec<ValidationError>>),
}

fn own(msg: Msg) -> Message { Message::Models(msg) }

#[derive(Default)]
enum Load<T> {
    #[default]
    Loading,
    Failed(String),
    Ready(T),
}

/// One line of the model picker's filtered list: an index into the catalog's roles or models.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Row { Role(usize), Model(usize) }

/// The model page's picker: `ids` maps each row's model to the harness model id; `hay` is each model's lowercase search text.
struct Picker { catalog: Catalog, ids: HashMap<ModelRef, String>, current: Option<ModelRef>, hay: Vec<String>, rank: Vec<usize>, query: String, rows: Vec<Row>, selected: usize }

/// A model (harness model id and the role it was picked through) or effort chosen while the session's harness wasn't running.
#[derive(Clone, Debug, Default)]
pub struct Pending { harness: String, model: Option<(String, Option<String>)>, effort: Option<String> }

/// The session's model selector and the role it follows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Current { pub model: Option<String>, pub role: Option<String> }

/// `picker` is the harness whose models the picker shows; `listed` the models each harness listed; `roles` omp's
/// role assignments once read; `next` the pick for the next new session (a session's own is a field of it).
#[derive(Default)]
pub struct State {
    page: Page,
    signin: Load<signin::State>,
    picker: (String, Load<Picker>),
    settings: Load<settings::State>,
    listed: HashMap<String, Vec<HarnessModel>>,
    roles: Option<Vec<RoleAssignment>>,
    next: Mutex<Option<Pending>>,
    effort_drag: Option<u8>,
}

pub const COMMANDS: &[Command] = &[
    Command::new("models.model", "Switch model…", "Models", |app, _| show(app, Page::Model)),
    Command::new("models.settings", "Model settings", "Models", |app, _| show(app, Page::Settings)),
    Command::new("models.sign-in", "Sign in…", "Models", |app, _| show(app, Page::SignIn)),
];

pub fn boot(app: &mut App) -> Task<Message> { read_catalog(app) }

fn read_catalog(app: &App) -> Task<Message> {
    let backend = app.services.models.clone();
    Task::perform(async move { backend.catalog().await }, |r| own(Msg::Catalog(r)))
}

fn read_providers(app: &App) -> Task<Message> {
    let backend = app.services.models.clone();
    Task::perform(async move { backend.providers().await }, |r| own(Msg::Providers(r)))
}

/// The harness model changes go to: the active session's, else the one new sessions start on.
fn harness_id(app: &App) -> &str {
    super::harness::current(app).unwrap_or_else(|| app.services.harnesses.roles_id())
}

fn has_roles(app: &App, harness: &str) -> bool { app.services.harnesses.traits(harness).has_roles }
fn active_key(app: &App) -> Option<String> { app.sessions.active().and(app.sessions.active.as_ref()).map(ToString::to_string) }

/// Runs `f` on the pick waiting for session `session` (`None`: the next new session); `None` when it isn't open.
fn pending<R>(app: &App, session: Option<&str>, f: impl FnOnce(&mut Option<Pending>) -> R) -> Option<R> {
    match session {
        None => Some(f(&mut app.models.next.locked())),
        Some(id) => app.sessions.get(id).map(|s| f(&mut s.model_pick.borrow_mut())),
    }
}
/// The picker's name for a harness model: its `provider/id` selector when the id is one, else the provider and the bare id.
fn model_ref(model: &HarnessModel) -> ModelRef { ModelRef::parse(&model.id).filter(|parsed| parsed.provider == model.provider).unwrap_or_else(|| ModelRef::new(&model.provider, &model.id)) }
fn short_model_name(name: &str) -> String { name.strip_prefix("Claude ").filter(|rest| !rest.trim().is_empty()).unwrap_or(name).to_owned() }

/// The root `<session>` of `dom` and the model it records.
fn recorded(dom: &Dom) -> Option<(NodeId, Current)> {
    let root = dom.root().filter(|n| n.kind == ElementKind::Session)?;
    let read = |name| root.str_attr(name).map(str::to_owned);
    Some((root.id, Current { model: read(attr::MODEL), role: read(attr::MODEL_ROLE) }))
}

/// The active session's model and role, with a pending pick on top; with no session, the next one's.
pub fn current(app: &App) -> Current {
    if let Some((model, role)) = pending(app, active_key(app).as_deref(), |p| p.as_ref().and_then(|p| p.model.clone())).flatten() {
        return Current { model: Some(model), role };
    }
    match app.sessions.active() {
        Some(session) => recorded(&session.dom).map(|(_, current)| current).unwrap_or_default(),
        // A new omp session runs on the default role's model.
        None if has_roles(app, harness_id(app)) => {
            let default = app.models.roles.as_deref().unwrap_or_default().iter().find(|role| role.role == "default");
            default.map_or_else(Current::default, |role| Current { model: Some(role.model.selector()), role: None })
        }
        None => Current::default(),
    }
}

/// A composer model choice: harness model id, name, provider and the role it serves.
struct ModelChoice { id: String, name: String, provider: String, role: Option<String> }

/// The composer's model choices, the current model id, the effort levels and the current effort.
fn composer_state(app: &App) -> (Vec<ModelChoice>, Option<String>, Vec<String>, Option<String>) {
    let current = current(app);
    let session = app.sessions.active();
    let harness = harness_id(app);
    let pending_effort = pending(app, active_key(app).as_deref(), |p| p.as_ref().and_then(|p| p.effort.clone())).flatten();
    let effort = pending_effort.or_else(|| session.and_then(|s| s.dom.root()?.str_attr(attr::EFFORT).map(str::to_owned)));
    let has_roles = has_roles(app, harness);
    let roles = if has_roles { app.models.roles.as_deref().unwrap_or_default() } else { &[] };
    let role_of = |id: &str| roles.iter().find(|role| role.model.selector() == id).map(|role| role.role.clone());
    let listed = app.models.listed.get(harness).map_or(&[][..], Vec::as_slice);
    let shown = |model: &&HarnessModel| listed.len() <= COMPOSER_MODELS || current.model.as_deref() == Some(model.id.as_str()) || role_of(&model.id).is_some();
    let mut options: Vec<ModelChoice> = listed.iter().filter(shown).map(|m| ModelChoice { id: m.id.clone(), name: m.name.clone(), provider: m.provider.clone(), role: role_of(&m.id) }).collect();
    if let Some(id) = &current.model {
        match options.iter_mut().find(|option| &option.id == id) {
            Some(option) => option.role = current.role.clone().or(option.role.take()),
            None => {
                let (provider, name) = id.split_once('/').unwrap_or(("", id));
                options.push(ModelChoice { id: id.clone(), name: name.to_owned(), provider: provider.to_owned(), role: current.role.clone() });
            }
        }
    }
    let mut efforts = current.model.as_ref().and_then(|id| listed.iter().find(|model| &model.id == id)).map(|model| model.efforts.clone()).unwrap_or_default();
    // omp's catalog doesn't say which levels a model takes; before a session runs, offer omp's levels.
    if efforts.is_empty() && session.is_none() && has_roles && current.model.is_some() {
        efforts = PRE_SESSION_EFFORTS.map(str::to_owned).to_vec();
    }
    if let Some(effort) = effort.as_ref().filter(|effort| !efforts.contains(effort)) {
        efforts.push(effort.clone());
    }
    (options, current.model, efforts, effort)
}

pub fn models(app: &App) -> Vec<String> { composer_state(app).0.into_iter().map(|o| o.name).collect() }

pub fn efforts(app: &App) -> Vec<String> { composer_state(app).2 }

pub fn model_label(app: &App) -> String {
    let (options, current, ..) = composer_state(app);
    options.into_iter().find(|o| current.as_ref() == Some(&o.id)).map_or_else(|| "Model".to_owned(), |o| short_model_name(&o.name))
}

pub fn model_chip(app: &App) -> Option<Element<'_, Message>> {
    let (options, current, ..) = composer_state(app);
    let actions = if app.sessions.active().is_some() { &ACTIONS[..] } else { &[] };
    if options.is_empty() && actions.is_empty() {
        return None;
    }
    let choices = options.into_iter().enumerate().map(|(i, o)| {
        let detail = o.role.as_ref().map_or_else(|| o.provider.clone(), |role| format!("{} · {role}", o.provider));
        Choice { label: o.name, detail: Some(detail), current: current.as_ref() == Some(&o.id), on: Some(Message::Run(format!("composer.model.{i}"))) }
    });
    let actions = actions.iter().map(|(name, page)| Choice { label: (*name).to_owned(), detail: None, current: false, on: Some(own(Msg::Show(*page))) });
    Some(picker(app, "model", Icon::Sparkles, model_label(app), false, false, choices.chain(actions).collect()))
}

/// The effort chip: its card shows the level in large type over the model, and a slider with a mark per level.
pub fn effort_chip(app: &App) -> Option<Element<'_, Message>> {
    let (_, _, levels, effort) = composer_state(app);
    if levels.is_empty() {
        return None;
    }
    let selected = effort.as_ref().and_then(|e| levels.iter().position(|l| l == e));
    let shown = app.models.effort_drag.map(usize::from).or(selected);
    let title = shown.and_then(|i| levels.get(i)).map_or_else(|| "Effort".to_owned(), |level| capitalized(level));
    let track = text_size(TextRole::Heading) + sp(SpaceRole::S);
    let knob = track / 2.0 + sp(SpaceRole::Xs) / 2.0;
    let dot = sp(SpaceRole::Xs) + 2.0;
    let mut heading = column![text(title).size(text_size(TextRole::Heading)).style(style::text(Tone::Accent))].spacing(sp(SpaceRole::Xs) / 2.0).align_x(Alignment::Center).width(Fill);
    let name = row![label(model_label(app), TextRole::Caption, Tone::Muted), crate::kit::icons::muted(Icon::ChevronRight, text_size(TextRole::Caption))].spacing(sp(SpaceRole::Xs) / 2.0).align_y(Alignment::Center);
    let toggle = Message::Chat(crate::chat::Msg::Composer(composer::Message::Toggle("model")));
    heading = heading.push(button(name).padding(pad_x(SpaceRole::Xs)).style(style::button(ButtonKind::Ghost)).on_press(toggle));
    let header = row![crate::kit::icons::muted(Icon::Brain, text_size(TextRole::Body)), heading, Space::new().width(text_size(TextRole::Body))].align_y(Alignment::Center);
    let value = u8::try_from(shown.unwrap_or(0)).unwrap_or(u8::MAX);
    let last = u8::try_from(levels.len().saturating_sub(1)).unwrap_or(u8::MAX);
    let bar = slider(0..=last, value, |v| own(Msg::EffortSlid(v))).step(1u8).on_release(own(Msg::EffortReleased)).height(track + 6.0).style(move |theme: &Theme, _| {
        let t = for_theme(theme);
        let rail = slider::Rail { backgrounds: (Background::Color(t.color(ColorRole::Accent)), Background::Color(t.color(ColorRole::Raised))), width: track, border: Border { color: t.color(ColorRole::Line), width: 1.0, radius: (track / 2.0).into() } };
        slider::Style { rail, handle: slider::Handle { shape: slider::HandleShape::Circle { radius: knob }, background: Background::Color(Color::WHITE), border_width: 0.0, border_color: Color::TRANSPARENT } }
    });
    // A mark at each level, centered where the knob stops; the knob's own level has none.
    let mut dots = row![].align_y(Alignment::Center);
    for index in 0..levels.len() {
        if index > 0 {
            dots = dots.push(space::horizontal());
        }
        let filled = index < usize::from(value);
        let mark = container(Space::new()).width(dot).height(dot).style(move |theme: &Theme| {
            let color = if filled { Color::WHITE.scale_alpha(0.6) } else { for_theme(theme).color(ColorRole::Text3) };
            container::Style { background: Some(Background::Color(color)), border: Border { radius: dot.into(), ..Border::default() }, ..container::Style::default() }
        });
        dots = dots.push(if index == usize::from(value) { Element::from(Space::new().width(dot)) } else { mark.into() });
    }
    let dots = container(dots).padding(iced::Padding { left: knob - dot / 2.0, right: knob - dot / 2.0, ..iced::Padding::ZERO }).height(track + 6.0).center_y(track + 6.0).width(Fill);
    let card = container(column![header, stack![bar, dots]].spacing(sp(SpaceRole::M))).padding(sp(SpaceRole::M)).width(width(LayoutRole::NavWidth) * 1.2).style(style::container(Surface::Popup));
    let chip_label = capitalized(effort.as_deref().unwrap_or("Effort"));
    Some(picker_with(app, "effort", Icon::Brain, chip_label, false, card.into()))
}

/// Records a pick for when the session (or the next one, for `None`) starts or resumes.
fn defer(app: &App, session: Option<String>, harness: String, change: impl FnOnce(&mut Pending)) {
    pending(app, session.as_deref(), |p| change(p.get_or_insert_with(|| Pending { harness, ..Pending::default() })));
}

pub fn pick_model(app: &mut App, index: usize) -> Task<Message> {
    match composer_state(app).0.into_iter().nth(index) {
        Some(option) => choose(app, option.id, option.role),
        None => Task::none(),
    }
}

pub fn set_model(app: &mut App, model: &str) -> Task<Message> { choose(app, model.to_owned(), None) }

/// Switches the active session to `model` (a harness model id), picked through `role` when set.
fn choose(app: &mut App, model: String, role: Option<String>) -> Task<Message> {
    let harness = harness_id(app).to_owned();
    let (Some(id), Some(session)) = (app.sessions.active.clone(), app.sessions.active()) else {
        app.notify(format!("The next session starts on {model}"));
        *app.models.next.locked() = Some(Pending { harness, model: Some((model, role)), effort: None });
        return Task::none();
    };
    let Some(running) = session.harness.clone() else {
        app.notify(format!("This session continues on {model} when it resumes"));
        defer(app, Some(id.to_string()), harness, |p| p.model = Some((model, role)));
        return Task::none();
    };
    let selection = ModelSelection { model: model.clone(), role: None };
    Task::perform(async move { running.set_model(selection).await }, move |result| own(Msg::ModelSet { session: id.clone(), model: model.clone(), role: role.clone(), result }))
}

pub fn pick_effort(app: &mut App, effort: &str) -> Task<Message> {
    let (harness, effort) = (harness_id(app).to_owned(), effort.to_owned());
    let (Some(id), Some(session)) = (app.sessions.active.clone(), app.sessions.active()) else {
        defer(app, None, harness, |p| p.effort = Some(effort));
        return Task::none();
    };
    let Some(running) = session.harness.clone() else {
        app.notify(format!("This session continues with {effort} effort when it resumes"));
        defer(app, Some(id.to_string()), harness, |p| p.effort = Some(effort));
        return Task::none();
    };
    let level = effort.clone();
    Task::perform(async move { running.set_effort(level).await }, move |result| own(Msg::EffortSet { harness: harness.clone(), effort: effort.clone(), result }))
}

/// Picks omp model role `role` as `/role` does for a running session; with none, the next session starts on the
/// role's first model and thinking level, read from `config.yml`.
pub fn pick_role(app: &mut App, role: String) -> Task<Message> {
    if app.sessions.active().is_some_and(|s| s.harness.is_some()) {
        return crate::commands::run(app, &format!("sessions.role.{role}"));
    }
    let (session, harness, backend, picked) = (active_key(app), harness_id(app).to_owned(), app.services.models.clone(), role.clone());
    let read = async move {
        let roles = crate::sessions::model_roles(&backend.files().await?.config())?;
        let (_, candidates) = roles.into_iter().find(|(name, _)| *name == picked).ok_or_else(|| Error::new(Errc::NotFound, format!("omp has no model role {picked}")))?;
        let candidate = candidates.first().ok_or_else(|| Error::new(Errc::NotFound, format!("No model for model role {picked}")))?;
        let selector = Selector::parse(candidate)?;
        let model = selector.model_name().ok_or_else(|| Error::new(Errc::InvalidArgument, format!("The role alias {candidate} can't be used as a model")))?;
        Ok::<_, Error>((model.to_owned(), selector.thinking().map(str::to_owned)))
    };
    task(read, move |(model, effort)| own(Msg::PendingRole { session: session.clone(), harness: harness.clone(), role: role.clone(), model, effort }), notice)
}

/// Asks the active session's running harness for its models, once per harness.
fn list_models(app: &App) -> Task<Message> {
    let Some(session) = app.sessions.active() else { return Task::none() };
    let (Some(harness), Some(running)) = (session.harness_id(), session.harness.clone()) else { return Task::none() };
    if app.models.listed.contains_key(harness) {
        return Task::none();
    }
    let harness = harness.to_owned();
    Task::perform(async move { running.models().await }, move |result| own(Msg::Listed { harness: harness.clone(), result }))
}

/// omp's models or settings changed: lists are read again.
fn refresh_models(app: &mut App) -> Task<Message> {
    app.models.listed.clear();
    app.models.roles = None;
    let listed = list_models(app);
    if has_roles(app, harness_id(app)) { Task::batch([listed, read_catalog(app)]) } else { listed }
}

fn show(app: &mut App, page: Page) -> Task<Message> {
    // The Workflows tab while it shows does nothing: no re-read, unsaved edits stay.
    if page == Page::Workflows {
        return if app.shell.screen == Some("workflows") { Task::none() } else { super::workflows::open(app) };
    }
    app.models.page = page;
    shell::show_screen(app, "models");
    load(app, page)
}

fn load(app: &mut App, page: Page) -> Task<Message> {
    let backend = app.services.models.clone();
    match page {
        Page::SignIn => {
            if !matches!(app.models.signin, Load::Ready(_)) {
                app.models.signin = Load::Loading;
            }
            read_providers(app)
        }
        Page::Model => load_picker(app),
        Page::Workflows => Task::none(),
        // Unsaved edits stay when the page is shown again.
        Page::Settings if matches!(&app.models.settings, Load::Ready(s) if s.is_dirty()) => Task::none(),
        Page::Settings => {
            app.models.settings = Load::Loading;
            Task::perform(async move { backend.load_settings().await }, |r| own(Msg::SettingsLoaded(r)))
        }
    }
}

pub fn open_configs(app: &mut App) -> Task<Message> { load(app, Page::Settings) }

pub fn view_configs(app: &App) -> Element<'_, Message> { page_body(app, Page::Settings) }

pub fn open_signin(app: &mut App) -> Task<Message> { load(app, Page::SignIn) }

pub fn view_signin(app: &App) -> Element<'_, Message> { page_body(app, Page::SignIn) }

fn load_picker(app: &mut App) -> Task<Message> {
    let harness = harness_id(app).to_owned();
    app.models.picker = (harness.clone(), Load::Loading);
    if has_roles(app, &harness) {
        return read_catalog(app);
    }
    if app.models.listed.get(&harness).is_some_and(|models| !models.is_empty()) {
        open_picker(app);
        return Task::none();
    }
    match app.sessions.active().and_then(|s| s.harness.clone()) {
        Some(session) => Task::perform(async move { session.models().await }, move |result| own(Msg::Listed { harness: harness.clone(), result })),
        None => {
            let label = app.services.harnesses.label(&harness).to_owned();
            app.models.picker.1 = Load::Failed(format!("{label} lists its models once the session runs"));
            Task::none()
        }
    }
}

/// Opens the picker over the harness's models once they are known.
fn open_picker(app: &mut App) {
    let harness = app.models.picker.0.clone();
    let info = |model: &HarnessModel, reference: ModelRef| ModelInfo { model: reference, name: model.name.clone(), provider_name: String::new() };
    let (catalog, ids) = if has_roles(app, &harness) {
        let Some(models) = app.models.listed.get(app.services.harnesses.roles_id()) else { return };
        let models: Vec<ModelInfo> = models.iter().map(|model| info(model, ModelRef::parse(&model.id).unwrap_or_else(|| model_ref(model)))).collect();
        let ids = models.iter().map(|info| (info.model.clone(), info.model.selector())).collect();
        (Catalog { models, roles: app.models.roles.clone().unwrap_or_default() }, ids)
    } else {
        let Some(models) = app.models.listed.get(&harness).filter(|models| !models.is_empty()) else { return };
        let ids: HashMap<ModelRef, String> = models.iter().map(|model| (model_ref(model), model.id.clone())).collect();
        (Catalog { models: models.iter().map(|model| info(model, model_ref(model))).collect(), roles: Vec::new() }, ids)
    };
    let current = current(app).model.and_then(|id| ids.iter().find(|(_, harness_id)| **harness_id == id).map(|(model, _)| model.clone()).or_else(|| ModelRef::parse(&id)));
    let mut providers: Vec<&str> = Vec::new();
    let rank = catalog.models.iter().map(|m| providers.iter().position(|p| *p == m.model.provider).unwrap_or_else(|| {
        providers.push(&m.model.provider);
        providers.len() - 1
    })).collect();
    let hay = catalog.models.iter().map(|m| {
        let roles = catalog.roles.iter().filter(|r| r.model == m.model).map(|r| r.role.as_str());
        [m.model.provider.as_str(), m.provider_name.as_str(), m.model.id.as_str(), m.name.as_str()].into_iter().chain(roles).collect::<Vec<_>>().join(" ").to_lowercase()
    }).collect();
    let mut picker = Picker { catalog, ids, current, hay, rank, query: String::new(), rows: Vec::new(), selected: 0 };
    picker.refilter();
    picker.selected = picker.current.as_ref().and_then(|c| picker.rows.iter().position(|r| matches!(r, Row::Model(m) if picker.catalog.models[*m].model == *c))).unwrap_or(0);
    app.models.picker.1 = Load::Ready(picker);
}

impl Picker {
    /// The rows every whitespace separated query term appears in (case-insensitively), roles first, models by provider.
    fn refilter(&mut self) {
        let query = self.query.to_lowercase();
        let matches = |hay: &str| query.split_whitespace().all(|t| hay.contains(t));
        let roles = self.catalog.roles.iter().enumerate().filter(|(_, r)| matches(&format!("{} {}", r.role, r.model).to_lowercase()));
        let mut models: Vec<usize> = (0..self.hay.len()).filter(|&i| matches(&self.hay[i])).collect();
        models.sort_by_key(|&i| self.rank[i]);
        self.rows = roles.map(|(i, _)| Row::Role(i)).chain(models.into_iter().map(Row::Model)).collect();
    }

    /// The rows under their headings, "Roles" first, as (title, first row index, rows).
    fn groups(&self) -> Vec<(&str, usize, &[Row])> {
        let mut groups: Vec<(&str, usize, &[Row])> = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let title = match *row { Row::Role(_) => "Roles", Row::Model(m) => self.catalog.models[m].provider_display_name() };
            match groups.last_mut() {
                Some(g) if g.0 == title => g.2 = &self.rows[g.1..=i],
                _ => groups.push((title, i, &self.rows[i..=i])),
            }
        }
        groups
    }

    fn view(&self) -> Element<'_, Message> {
        let search = field("Search models", &self.query, |q| own(Msg::Query(q))).id(SEARCH_ID).on_submit(own(Msg::Submit));
        let groups = self.groups().into_iter().map(|(title, start, rows)| {
            let rows = rows.iter().enumerate().map(|(offset, row)| self.row_view(start + offset, *row));
            column![label(title, TextRole::Caption, Tone::Muted)].extend(rows).spacing(sp(SpaceRole::Xs) / 2.0).into()
        });
        let empty = self.rows.is_empty().then(|| label("No models match", TextRole::Label, Tone::Muted));
        let list = scrollable(Column::with_children(groups).push(empty).spacing(sp(SpaceRole::S))).id(LIST_ID).height(width(LayoutRole::ListWidth)).style(style::scrollbar(false));
        // The picker's own close button does nothing: Esc and the screen's close are the app's.
        let head = row![label("Model for this session", TextRole::Body, Tone::Normal), Space::new().width(Fill), icon_button(Icon::X, "Close", None)].align_y(Alignment::Center);
        let body = container(column![head, search, list].spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).width(width(LayoutRole::PopupWidth)).style(style::container(Surface::Popup));
        container(body).center_x(Fill).padding(pad_y(SpaceRole::Xl)).into()
    }

    fn row_view(&self, index: usize, row: Row) -> Element<'_, Message> {
        let (title, detail) = match row {
            Row::Role(r) => (self.catalog.roles[r].role.as_str(), self.catalog.roles[r].model.selector()),
            Row::Model(m) => {
                let info = &self.catalog.models[m];
                let roles = self.catalog.roles.iter().filter(|r| r.model == info.model).map(|r| r.role.as_str()).collect::<Vec<_>>().join(", ");
                let current = if self.current.as_ref() == Some(&info.model) { " · current" } else { "" };
                (info.display_name(), if roles.is_empty() { format!("{}{current}", info.model.id) } else { format!("{} · {roles}{current}", info.model.id) })
            }
        };
        two_line_row(title, detail, index == self.selected, own(Msg::Pick(index)))
    }

    fn pick(&self, index: usize) -> Option<std::result::Result<String, String>> {
        Some(match *self.rows.get(index)? {
            Row::Role(r) => Err(self.catalog.roles[r].role.clone()),
            Row::Model(m) => {
                let model = &self.catalog.models[m].model;
                Ok(self.ids.get(model).cloned().unwrap_or_else(|| model.selector()))
            }
        })
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Show(page) => show(app, page),
        Msg::Close => {
            app.shell.screen = None;
            Task::none()
        }
        Msg::PendingRole { session, harness, role, model, effort } => {
            pending(app, session.as_deref(), |p| *p = Some(Pending { harness, model: Some((model, Some(role))), effort }));
            Task::none()
        }
        Msg::EffortSlid(level) => {
            app.models.effort_drag = Some(level);
            Task::none()
        }
        Msg::EffortReleased => match app.models.effort_drag.take().and_then(|level| efforts(app).into_iter().nth(usize::from(level))) {
            Some(effort) => pick_effort(app, &effort),
            None => Task::none(),
        },
        Msg::Listed { harness, result } => {
            let models = result.unwrap_or_default();
            let read_roles = has_roles(app, &harness) && !models.is_empty() && app.models.roles.is_none();
            // omp's own list (with efforts) replaces the catalog's.
            if !models.is_empty() || !app.models.listed.contains_key(&harness) {
                app.models.listed.insert(harness.clone(), models);
            }
            if app.models.picker.0 == harness && matches!(app.models.picker.1, Load::Loading) {
                if app.models.listed.get(&harness).is_some_and(|models| !models.is_empty()) {
                    open_picker(app);
                } else {
                    let label = app.services.harnesses.label(&harness).to_owned();
                    app.models.picker.1 = Load::Failed(format!("{label} doesn't list the models it can switch to"));
                }
            }
            if read_roles { read_catalog(app) } else { Task::none() }
        }
        Msg::Catalog(result) => {
            let roles_id = app.services.harnesses.roles_id().to_owned();
            let picking = app.models.picker.0 == roles_id && matches!(app.models.picker.1, Load::Loading);
            match result {
                Ok(catalog) => {
                    app.models.roles = Some(catalog.roles);
                    let listed = app.models.listed.entry(roles_id).or_default();
                    if listed.is_empty() {
                        *listed = catalog.models.iter().map(|info| HarnessModel { id: info.model.selector(), name: info.display_name().to_owned(), provider: info.model.provider.clone(), efforts: Vec::new() }).collect();
                    }
                    if picking {
                        open_picker(app);
                    }
                }
                Err(error) if picking => app.models.picker.1 = Load::Failed(format!("Can't read omp's models: {error}")),
                Err(_) => {}
            }
            Task::none()
        }
        Msg::ModelSet { session, model, role, result } => {
            match result {
                Ok(()) => {
                    if let Some(s) = app.sessions.get(session.as_str()) {
                        let draft = recorded(&s.dom).and_then(|(node, current)| (current.role != role).then(|| role.as_deref().map_or_else(|| Draft::clear(node, attr::MODEL_ROLE), |r| Draft::set(node, attr::MODEL_ROLE, r))));
                        if let Some(Err(error)) = draft.map(|draft| s.commit(draft)) {
                            app.notify(format!("Switched to {model}, but the role wasn't recorded: {error}"));
                        }
                    }
                }
                Err(error) if error.code == Errc::Unsupported => {
                    let harness = app.sessions.get(session.as_str()).and_then(|s| s.harness_id()).unwrap_or_else(|| app.services.harnesses.roles_id()).to_owned();
                    app.notify(format!("{error}; new sessions start on {model}"));
                    *app.models.next.locked() = Some(Pending { harness, model: Some((model, role)), effort: None });
                }
                Err(error) => app.notify(format!("Can't switch to {model}: {error}")),
            }
            Task::none()
        }
        Msg::EffortSet { harness, effort, result } => {
            match result {
                Ok(()) => {}
                Err(error) if error.code == Errc::Unsupported => {
                    app.notify(format!("{error}; new sessions start with {effort} effort"));
                    defer(app, None, harness, |p| p.effort = Some(effort));
                }
                Err(error) => app.notify(format!("Can't set {effort} effort: {error}")),
            }
            Task::none()
        }
        Msg::Providers(providers) => {
            match &mut app.models.signin {
                Load::Ready(state) => state.set_providers(providers),
                load => *load = Load::Ready(signin::State::new(providers)),
            }
            Task::none()
        }
        Msg::SignIn(msg) => signin::update(app, msg),
        Msg::Login(key, update) => {
            let succeeded = matches!(update, LoginUpdate::Succeeded { .. });
            if let Load::Ready(state) = &mut app.models.signin {
                state.login_update(&key, update);
            }
            // The new sign in may bring models and change the rows.
            if succeeded { Task::batch([read_providers(app), refresh_models(app)]) } else { Task::none() }
        }
        Msg::Credentials(key, result) => {
            if let Load::Ready(state) = &mut app.models.signin {
                state.credentials(&key, result);
            }
            Task::none()
        }
        Msg::SignedOut(key, result) => {
            if let Load::Ready(state) = &mut app.models.signin {
                state.signed_out(&key, &result);
            }
            // The rows show what the harness still signs in with; a removed sign in may take models.
            let providers = read_providers(app);
            if result.is_ok() { Task::batch([providers, refresh_models(app)]) } else { providers }
        }
        Msg::Query(query) => {
            if let Load::Ready(p) = &mut app.models.picker.1 {
                p.query = query;
                p.refilter();
                p.selected = 0;
            }
            Task::none()
        }
        Msg::Up | Msg::Down => {
            let Load::Ready(p) = &mut app.models.picker.1 else { return Task::none() };
            p.selected = if matches!(msg, Msg::Up) { p.selected.saturating_sub(1) } else { (p.selected + 1).min(p.rows.len().saturating_sub(1)) };
            let y = if p.rows.len() < 2 { 0.0 } else { p.selected as f32 / (p.rows.len() - 1) as f32 };
            operation::snap_to(LIST_ID, RelativeOffset { x: None, y: Some(y) })
        }
        Msg::Submit | Msg::Pick(_) => {
            let Load::Ready(p) = &app.models.picker.1 else { return Task::none() };
            let Some(picked) = p.pick(if let Msg::Pick(i) = msg { i } else { p.selected }) else { return Task::none() };
            app.shell.screen = None;
            match picked {
                Err(role) => pick_role(app, role),
                Ok(model) => choose(app, model, None),
            }
        }
        Msg::SettingsLoaded(result) => {
            app.models.settings = match result {
                Ok(load) => Load::Ready(settings::State::new(load.settings, load.known_models)),
                Err(error) => Load::Failed(format!("Can't read omp's model settings: {error}")),
            };
            Task::none()
        }
        Msg::Settings(msg) => {
            let Load::Ready(state) = &mut app.models.settings else { return Task::none() };
            let Some(settings) = state.update(msg) else { return Task::none() };
            let backend = app.services.models.clone();
            Task::perform(async move { backend.save_settings(settings).await }, |r| own(Msg::Saved(r)))
        }
        Msg::Saved(result) => {
            let Load::Ready(state) = &mut app.models.settings else { return Task::none() };
            match result {
                Ok(settings) => {
                    state.saved(settings);
                    app.notify("Model settings saved");
                    refresh_models(app)
                }
                Err(errors) => {
                    state.set_errors(errors);
                    Task::none()
                }
            }
        }
    }
}

/// The active session's model, role and effort are attributes of its `<session>`: its models are listed once per harness.
pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let root_of = |id: &SessionId| app.sessions.get(id.as_str()).and_then(|s| s.dom.root()).map(|root| root.id);
    let list = match change {
        Change::Activated(_) => true,
        Change::Loaded(id) => app.sessions.is_active(id.as_str()),
        Change::Patch(id, patch) => app.sessions.is_active(id.as_str()) && !matches!(patch.op, Op::Append { .. }) && root_of(id) == Some(patch.node),
        _ => false,
    };
    if list { list_models(app) } else { Task::none() }
}

/// The pending pick for this harness (keyed by session on resume): model, role and effort.
pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    let key = target.resume.then(|| config.session_id.clone());
    let chosen = pending(app, key.as_deref(), |p| p.take_if(|p| p.harness == target.harness)).flatten();
    let Some(chosen) = chosen else { return };
    if let Some((model, role)) = chosen.model {
        config.model = Some(model);
        config.model_role = role;
    }
    if chosen.effort.is_some() {
        config.effort = chosen.effort;
    }
}

/// Arrow keys move the model picker's selection, also while the search field has focus; Esc is the app's.
pub fn subscription(app: &App) -> Subscription<Message> {
    let picking = app.shell.screen == Some("models") && app.models.page == Page::Model && matches!(app.models.picker.1, Load::Ready(_));
    if !picking {
        return Subscription::none();
    }
    event::listen_with(|event, _, _| match event {
        Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::ArrowUp), .. }) => Some(own(Msg::Up)),
        Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::ArrowDown), .. }) => Some(own(Msg::Down)),
        _ => None,
    })
}

pub fn view_screen(app: &App) -> Element<'_, Message> { frame(app.models.page, page_body(app, app.models.page)) }

/// The models screen: the page switch and close button, then `body`.
pub(crate) fn frame(page: Page, body: Element<'_, Message>) -> Element<'_, Message> {
    let tabs = tab_strip(Page::ALL.iter().map(|&(p, name)| Tab { label: name, icon: None, active: p == page, on: own(Msg::Show(p)), id: None, trailing: None }));
    let head = row![label("Models", TextRole::Heading, Tone::Normal), tabs, Space::new().width(Fill), icon_button(Icon::X, "Close", Some(own(Msg::Close)))];
    let head = container(head.spacing(sp(SpaceRole::M)).align_y(Alignment::Center)).padding([sp(SpaceRole::S), sp(SpaceRole::M)]);
    column![head, rule::horizontal(1).style(style::rule), container(body).width(Fill).height(Fill)].into()
}

/// One page's body without the page switch and close button, for Settings and Configs.
fn page_body(app: &App, page: Page) -> Element<'_, Message> {
    fn load_view<'a, T>(load: &'a Load<T>, loading: &'static str, ready: impl FnOnce(&'a T) -> Element<'a, Message>) -> Element<'a, Message> {
        match load {
            Load::Ready(state) => ready(state),
            Load::Loading => status(loading),
            Load::Failed(error) => status(error),
        }
    }
    let m = &app.models;
    match page {
        Page::SignIn => load_view(&m.signin, "Reading sign in status…", signin::State::view),
        Page::Model => load_view(&m.picker.1, "Reading models…", Picker::view),
        Page::Settings => load_view(&m.settings, "Reading omp's model settings…", |s| s.view().map(|msg| own(Msg::Settings(msg)))),
        Page::Workflows => status("Reading workflows…"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pull views: the composer's model chip reads the models state directly, with no sync message.
    #[test]
    fn the_model_chip_reads_the_new_default_model() {
        let mut test = App::test("omp");
        let role = |id: &str| RoleAssignment { role: "default".into(), model: ModelRef::new("anthropic", id) };
        let info = |id: &str, name: &str| ModelInfo { model: ModelRef::new("anthropic", id), name: name.into(), provider_name: String::new() };
        let models = vec![info("sonnet", "Claude Sonnet"), info("opus", "Claude Opus")];
        // (default role's model, chip label, effort levels before a session)
        let cases = [("sonnet", "Sonnet", 4), ("opus", "Opus", 4)];
        for (default, chip, levels) in cases {
            drop(test.app.update(Message::Models(Msg::Catalog(Ok(Catalog { models: models.clone(), roles: vec![role(default)] })))));
            assert_eq!((model_label(&test.app), efforts(&test.app).len()), (chip.to_owned(), levels), "{default}");
        }
        // A pick with no session is the next session's model.
        drop(pick_model(&mut test.app, 0));
        assert_eq!((model_label(&test.app), test.app.shell.notice.as_deref()), ("Sonnet".to_owned(), Some("The next session starts on anthropic/sonnet")));
    }
}
