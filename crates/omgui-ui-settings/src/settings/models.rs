#[doc(hidden)]
pub mod settings;
#[doc(hidden)]
pub mod signin;

use omgui_ui_session::sessions::StateAccess as _;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iced::event::{self, Event};
use iced::keyboard::{self, key::Named};
use iced::widget::operation::{self, RelativeOffset};
use iced::widget::{Column, Space, button, column, container, row, rule, slider, space, stack};
use iced::{Alignment, Background, Border, Element, Fill, Subscription, Task, Theme};
use omgui_bus::SessionId;
use omgui_contracts_harness::{HarnessModel, HarnessSession, ModelSelection, SessionConfig};
use omgui_contracts_account::LoginUpdate;
use omgui_core::{Dom, Draft, ElementKind, NodeId, Op, attr};
use omgui_models::service::{SettingsLoad, SettingsStamp};
use omgui_settings::models::login::{Credential, ProviderEntry, ProviderKey};
use omgui_settings::models::selector::{Catalog, ModelInfo, ModelRef, RoleAssignment, THINKING_LEVELS};
use omgui_settings::models::settings::{ModelSettings, ValidationError};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::unknown;
use omgui_ui_kit::text::{capitalized, has_terms};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{ColorRole, LayoutRole, SpaceRole, TextRole, for_theme, pad_x, pad_y, sp, text_size, width};
use omgui_ui_kit::widgets::{Tab, field, icon_button, label, scrollable, status, tab_strip, two_line_row};
use omgui_ui_session::sessions::{Change, Target};
use omgui_ui_core::shell::{self, picker::{Choice, picker}, picker_with};

const COMPOSER_MODELS: usize = 12;
const PRE_SESSION_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
const SEARCH_ID: &str = "omgui-model-picker-search";
const LIST_ID: &str = "omgui-model-picker-list";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page { SignIn, #[default] Model, Settings, Workflows }

impl Page {
    const ALL: [(Page, &'static str); 4] = [(Page::SignIn, "Sign in"), (Page::Model, "Model"), (Page::Settings, "Settings"), (Page::Workflows, "Workflows")];
}

const ACTIONS: [(&str, Page); 3] = [("All models…", Page::Model), ("Model settings…", Page::Settings), ("Sign in…", Page::SignIn)];

#[derive(Clone, Debug)]
pub enum Msg {
    Show(Page),
    Close,
    Listed { harness: String, request: u64, result: Result<Vec<HarnessModel>> },
    Catalog(u64, Result<Catalog>),
    /// `Ok(Some((level, error)))`: the model switched but the requested thinking level did not apply.
    ModelSet { session: SessionId, model: String, role: Option<String>, result: Result<Option<(String, Error)>> },
    EffortSet { harness: String, effort: String, result: Result<()> },
    PendingRole { session: Option<String>, harness: String, role: String, model: String, effort: Option<String> },
    EffortSlid(u8),
    EffortReleased,
    Providers(u64, Vec<ProviderEntry>),
    SignIn(signin::Msg),
    Login(ProviderKey, LoginUpdate),
    Credentials(ProviderKey, u64, Result<Vec<Credential>>),
    SignedOut(ProviderKey, u64, Result<Option<String>>),
    Query(String),
    Up,
    Down,
    Submit,
    Pick(usize),
    SettingsLoaded(u64, Option<SettingsStamp>, Result<SettingsLoad>),
    Settings(settings::Msg),
    Saved(Result<(ModelSettings, SettingsStamp), Vec<ValidationError>>),
    Stamped(u64, Option<SettingsStamp>),
    Poll,
    Complete(Vec<Option<settings::Focus>>),
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[doc(hidden)]
pub fn own(msg: Msg) -> Message { Message::from(msg) }

#[derive(Default)]
#[doc(hidden)]
pub enum Load<T> {
    #[default]
    Loading,
    Failed(String),
    Ready(T),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Row { Role(usize), Model(usize) }

struct Picker { catalog: Catalog, ids: HashMap<ModelRef, String>, current: Option<ModelRef>, hay: Vec<String>, rank: Vec<usize>, query: String, rows: Vec<Row>, selected: usize }

use omgui_ui_session::sessions::ModelPick as Pending;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Current { pub model: Option<String>, pub role: Option<String> }

#[derive(Default)]
pub struct State {
    page: Page,
    #[doc(hidden)]
    pub signin: Load<signin::State>,
    provider_request: u64,
    picker: (String, Load<Picker>),
    settings: Load<settings::State>,
    listed: HashMap<String, Vec<HarnessModel>>,
    #[doc(hidden)]
    pub listing: HashMap<String, u64>,
    next_request: u64,
    catalog_request: u64,
    roles: Option<Vec<RoleAssignment>>,
    next: Mutex<Option<Pending>>,
    effort_drag: Option<u8>,
    /// The file stamp of the settings currently shown, and the load request that produced it.
    settings_stamp: Option<SettingsStamp>,
    settings_request: u64,
    settings_loading: bool,
}

impl State {
    #[doc(hidden)]
    pub fn settings_request(&self) -> u64 { self.settings_request }
    #[doc(hidden)]
    pub fn settings_state(&self) -> &Load<settings::State> { &self.settings }
    #[doc(hidden)]
    pub fn catalog_request(&self) -> u64 { self.catalog_request }
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn models(&self) -> &State;
    fn models_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn models(&self) -> &State { self.state() }
    fn models_mut(&mut self) -> &mut State { self.state_mut() }
}


pub const COMMANDS: &[Command] = &[
    Command::new("models.model", "Switch model…", "Models", |app, _| show(app, Page::Model)),
    Command::new("models.settings", "Model settings", "Models", |app, _| show(app, Page::Settings)),
    Command::new("models.sign-in", "Sign in…", "Models", |app, _| show(app, Page::SignIn)),
    Command::new("composer.effort.", "", "Composer", |app, effort| {
        if !efforts(app).iter().any(|each| each == effort) {
            return unknown(app, "composer.effort.", effort);
        }
        pick_effort(app, effort)
    })
    .each(|app| match app.sessions().active {
        Some(_) => efforts(app).into_iter().map(|effort| (effort.clone(), format!("Effort: {effort}"))).collect(),
        None => Vec::new(),
    }),
    Command::new("composer.model.", "", "Composer", |app, index| match index.parse::<usize>() {
        Ok(i) if i < models(app).len() => pick_model(app, i),
        _ => unknown(app, "composer.model.", index),
    })
    .each(|app| match app.sessions().active {
        Some(_) => models(app).into_iter().enumerate().map(|(i, model)| (i.to_string(), format!("Model: {model}"))).collect(),
        None => Vec::new(),
    }),
];

pub fn boot(app: &mut App) -> Task<Message> { read_catalog(app) }

fn read_catalog(app: &mut App) -> Task<Message> {
    let state = app.models_mut();
    state.catalog_request += 1;
    let request = state.catalog_request;
    let backend = app.services.models.clone();
    Task::perform(async move { backend.catalog().await }, move |r| own(Msg::Catalog(request, r)))
}

pub fn read_catalog_if_missing(app: &mut App) -> Task<Message> { if app.models().roles.is_some() { Task::none() } else { read_catalog(app) } }

pub fn omp_selectors(app: &App) -> Vec<String> {
    let mut roles: Vec<String> = app.models().roles.iter().flatten().map(|assignment| format!("@{}", assignment.role)).collect();
    let mut ids: Vec<String> = app.models().listed.get(app.services.harnesses.roles_id()).into_iter().flatten().map(|model| model.id.clone()).collect();
    for list in [&mut roles, &mut ids] {
        list.sort();
        list.dedup();
    }
    roles.into_iter().chain(ids).collect()
}

fn read_providers(app: &mut App) -> Task<Message> {
    app.models_mut().provider_request += 1;
    let request = app.models().provider_request;
    let backend = app.services.models.clone();
    Task::perform(async move { backend.providers().await }, move |r| own(Msg::Providers(request, r)))
}

fn harness_id(app: &App) -> &str {
    omgui_ui_session::harness::current(app).unwrap_or_else(|| app.services.harnesses.roles_id())
}

fn has_roles(app: &App, harness: &str) -> bool { app.services.harnesses.traits(harness).has_roles }
fn active_key(app: &App) -> Option<&str> { app.sessions().active().and(app.sessions().active.as_ref()).map(SessionId::as_str) }

fn pending<R>(app: &App, session: Option<&str>, f: impl FnOnce(&mut Option<Pending>) -> R) -> Option<R> {
    match session {
        None => Some(f(&mut app.models().next.locked())),
        Some(id) => app.sessions().get(id).map(|s| f(&mut s.model_pick.borrow_mut())),
    }
}

fn selected<R>(app: &App, f: impl FnOnce(&Pending) -> Option<R>) -> Option<R> {
    let harness = harness_id(app);
    pending(app, active_key(app), |p| p.as_ref().filter(|p| p.harness == harness).and_then(f)).flatten()
}

fn model_ref(model: &HarnessModel) -> ModelRef { ModelRef::parse(&model.id).filter(|parsed| parsed.provider == model.provider).unwrap_or_else(|| ModelRef::new(&model.provider, &model.id)) }
fn short_model_name(name: &str) -> String { name.strip_prefix("Claude ").filter(|rest| !rest.trim().is_empty()).unwrap_or(name).to_owned() }

pub fn recorded(dom: &Dom) -> Option<(NodeId, Current)> {
    let root = dom.root().filter(|n| n.kind == ElementKind::Session)?;
    let read = |name| root.str_attr(name).map(str::to_owned);
    Some((root.id, Current { model: read(attr::MODEL), role: read(attr::MODEL_ROLE) }))
}

pub fn current(app: &App) -> Current {
    if let Some((model, role)) = selected(app, |p| p.model.clone()) {
        return Current { model: Some(model), role };
    }
    match app.sessions().active() {
        Some(session) => recorded(&session.dom).map(|(_, current)| current).unwrap_or_default(),
        None if has_roles(app, harness_id(app)) => {
            let default = app.models().roles.as_deref().unwrap_or_default().iter().find(|role| role.role == "default");
            default.map_or_else(Current::default, |role| Current { model: Some(role.model.selector()), role: None })
        }
        None => Current::default(),
    }
}

struct ModelChoice { id: String, name: String, provider: String, role: Option<String> }

fn model_state(app: &App) -> (Vec<ModelChoice>, Option<String>) {
    let current = current(app);
    let harness = harness_id(app);
    let has_roles = has_roles(app, harness);
    let roles = if has_roles { app.models().roles.as_deref().unwrap_or_default() } else { &[] };
    let role_of = |id: &str| roles.iter().find(|role| role.model.selector() == id).map(|role| role.role.clone());
    let listed = app.models().listed.get(harness).map_or(&[][..], Vec::as_slice);
    let shown = |model: &&HarnessModel| listed.len() <= COMPOSER_MODELS || current.model.as_deref() == Some(model.id.as_str()) || role_of(&model.id).is_some();
    let mut options: Vec<ModelChoice> = listed.iter().filter(shown).map(|m| ModelChoice { id: m.id.clone(), name: m.name.clone(), provider: m.provider.clone(), role: role_of(&m.id) }).collect();
    if let Some(id) = &current.model {
        match options.iter_mut().find(|option| &option.id == id) {
            Some(option) => option.role = current.role.clone().or(option.role.take()),
            None => {
                let (provider, name) = ModelRef::split(id).unwrap_or(("", id));
                options.push(ModelChoice { id: id.clone(), name: name.to_owned(), provider: provider.to_owned(), role: current.role.clone() });
            }
        }
    }
    (options, current.model)
}

fn effort_state(app: &App) -> (Vec<String>, Option<String>) {
    let current = current(app).model;
    let session = app.sessions().active();
    let harness = harness_id(app);
    let listed = app.models().listed.get(harness).map_or(&[][..], Vec::as_slice);
    let effort = selected(app, |p| p.effort.clone()).or_else(|| session.and_then(|s| s.dom.root()?.str_attr(attr::EFFORT).map(str::to_owned)));
    let mut efforts = current.as_ref().and_then(|id| listed.iter().find(|model| &model.id == id)).map(|model| model.efforts.clone()).unwrap_or_default();
    if efforts.is_empty() && session.is_none() && has_roles(app, harness) && current.is_some() {
        efforts = PRE_SESSION_EFFORTS.map(str::to_owned).to_vec();
    }
    if let Some(effort) = effort.as_ref().filter(|effort| !efforts.contains(effort)) {
        efforts.push(effort.clone());
    }
    (efforts, effort)
}

pub fn delegation_models(app: &App, harness: &str) -> Vec<String> {
    if let Some(models) = app.models().listed.get(harness).filter(|models| !models.is_empty()) {
        return models.iter().map(|model| model.id.clone()).collect();
    }
    if has_roles(app, harness) {
        return app.models().roles.iter().flatten().map(|role| role.model.selector()).collect();
    }
    Vec::new()
}

pub fn models(app: &App) -> Vec<String> { model_state(app).0.into_iter().map(|o| o.name).collect() }

/// The strings the composer's `/model` argument completes from: the harness's known models and roles,
/// each with its thinking levels.
pub fn completions(app: &App) -> Vec<String> {
    let harness = harness_id(app);
    let listed = app.models().listed.get(harness).filter(|models| !models.is_empty())
        .or_else(|| app.models().listed.get(app.services.harnesses.roles_id()).filter(|models| !models.is_empty()));
    let levels = || THINKING_LEVELS.iter().map(|level| (*level).to_owned()).collect::<Vec<_>>();
    let mut seen = HashSet::new();
    let mut names: Vec<(String, Vec<String>)> = Vec::new();
    for role in app.models().roles.iter().flatten() {
        let name = format!("@{}", role.role);
        if seen.insert(name.clone()) { names.push((name, levels())) }
    }
    for model in listed.into_iter().flatten() {
        if seen.insert(model.id.clone()) {
            let supported = if model.efforts.is_empty() { levels() } else { model.efforts.clone() };
            names.push((model.id.clone(), supported));
        }
    }
    let mut out = Vec::with_capacity(names.iter().map(|(_, levels)| levels.len() + 1).sum());
    for (name, supported) in names {
        for level in supported { out.push(format!("{name}:{level}")) }
        out.push(name);
    }
    out
}

pub fn efforts(app: &App) -> Vec<String> { effort_state(app).0 }

pub fn model_label(app: &App) -> String {
    let (options, current) = model_state(app);
    options.into_iter().find(|o| current.as_ref() == Some(&o.id)).map_or_else(|| "Model".to_owned(), |o| short_model_name(&o.name))
}

pub fn has_model_choices(app: &App) -> bool {
    // An existing session can always open the catalog, settings or sign-in.
    if app.sessions().active().is_some() || current(app).model.is_some() { return true; }
    let harness = harness_id(app);
    let Some(listed) = app.models().listed.get(harness).filter(|listed| !listed.is_empty()) else { return false };
    listed.len() <= COMPOSER_MODELS || (has_roles(app, harness) && app.models().roles.iter().flatten().any(|role| {
        let id = role.model.selector();
        listed.iter().any(|model| model.id == id)
    }))
}

pub fn model_choices(app: &App) -> Option<(String, Vec<Choice>)> {
    let (options, current) = model_state(app);
    let actions = if app.sessions().active().is_some() { &ACTIONS[..] } else { &[] };
    if options.is_empty() && actions.is_empty() {
        return None;
    }
    let shown = options.iter().find(|o| current.as_ref() == Some(&o.id)).map_or_else(|| "Model".to_owned(), |o| short_model_name(&o.name));
    let choices = options.into_iter().enumerate().map(|(i, o)| {
        let detail = o.role.as_ref().map_or_else(|| o.provider.clone(), |role| format!("{} · {role}", o.provider));
        Choice { label: o.name, detail: Some(detail), current: current.as_ref() == Some(&o.id), on: Some(Message::Run(format!("composer.model.{i}"))) }
    });
    let actions = actions.iter().map(|(name, page)| Choice { label: (*name).to_owned(), detail: None, current: false, on: Some(own(Msg::Show(*page))) });
    Some((shown, choices.chain(actions).collect()))
}

pub fn model_chip(app: &App) -> Option<Element<'_, Message>> {
    let (shown, choices) = model_choices(app)?;
    Some(picker(app, "model", Icon::Sparkles, shown, false, false, choices))
}

pub fn effort_dropdown(app: &App) -> Option<Element<'_, Message>> {
    let (levels, effort) = effort_state(app);
    if levels.is_empty() { return None }
    let shown = capitalized(effort.as_deref().unwrap_or("Effort"));
    let choices = levels.into_iter().map(|level| Choice {
        label: capitalized(&level), detail: None, current: effort.as_ref() == Some(&level),
        on: Some(Message::Run(format!("composer.effort.{level}"))),
    }).collect();
    Some(picker(app, "effort", Icon::Brain, shown, true, false, choices))
}

pub fn effort_chip(app: &App) -> Option<Element<'_, Message>> {
    let (levels, effort) = effort_state(app);
    if levels.is_empty() {
        return None;
    }
    let selected = effort.as_ref().and_then(|e| levels.iter().position(|l| l == e));
    let shown = app.models().effort_drag.map(usize::from).or(selected);
    let title = shown.and_then(|i| levels.get(i)).map_or_else(|| "Effort".to_owned(), |level| capitalized(level));
    let track = text_size(TextRole::Heading) + sp(SpaceRole::S);
    let knob = track / 2.0 + sp(SpaceRole::Xs) / 2.0;
    let dot = sp(SpaceRole::Xs) + 2.0;
    let mut heading = column![label(title, TextRole::Heading, Tone::Accent)].spacing(sp(SpaceRole::Xs) / 2.0).align_x(Alignment::Center).width(Fill);
    let name = row![label(model_label(app), TextRole::Caption, Tone::Muted), omgui_ui_kit::icons::muted(Icon::ChevronRight, text_size(TextRole::Caption))].spacing(sp(SpaceRole::Xs) / 2.0).align_y(Alignment::Center);
    let toggle = shell::picker::toggle_message("model");
    heading = heading.push(button(name).padding(style::button_padding(ButtonKind::Ghost, pad_x(SpaceRole::Xs))).style(style::button(ButtonKind::Ghost)).on_press(toggle));
    let header = row![omgui_ui_kit::icons::muted(Icon::Brain, text_size(TextRole::Body)), heading, Space::new().width(text_size(TextRole::Body))].align_y(Alignment::Center);
    let value = u8::try_from(shown.unwrap_or(0)).unwrap_or(u8::MAX);
    let last = u8::try_from(levels.len().saturating_sub(1)).unwrap_or(u8::MAX);
    let bar = slider(0..=last, value, |v| own(Msg::EffortSlid(v))).step(1u8).on_release(own(Msg::EffortReleased)).height(track + 6.0).style(style::effort_slider(track, knob));
    let mut dots = row![].align_y(Alignment::Center);
    for index in 0..levels.len() {
        if index > 0 {
            dots = dots.push(space::horizontal());
        }
        let filled = index < usize::from(value);
        let mark = container(Space::new()).width(dot).height(dot).style(move |theme: &Theme| {
            let t = for_theme(theme);
            let color = if filled { style::effort_handle(&t).scale_alpha(0.6) } else { t.color(ColorRole::Text3) };
            container::Style { background: Some(Background::Color(color)), border: Border { radius: dot.into(), ..Border::default() }, ..container::Style::default() }
        });
        dots = dots.push(if index == usize::from(value) { Element::from(Space::new().width(dot)) } else { mark.into() });
    }
    let dots = container(dots).padding(iced::Padding { left: knob - dot / 2.0, right: knob - dot / 2.0, ..iced::Padding::ZERO }).height(track + 6.0).center_y(track + 6.0).width(Fill);
    let card = container(column![header, stack![bar, dots]].spacing(sp(SpaceRole::M))).padding(style::surface_padding(Surface::Popup, sp(SpaceRole::M))).width(width(LayoutRole::NavWidth) * 1.2).style(style::container(Surface::Popup));
    let chip_label = capitalized(effort.as_deref().unwrap_or("Effort"));
    Some(picker_with(app, "effort", Icon::Brain, chip_label, false, card.into()))
}

fn defer(app: &App, session: Option<String>, harness: String, change: impl FnOnce(&mut Pending)) {
    pending(app, session.as_deref(), |p| {
        p.take_if(|p| p.harness != harness);
        change(p.get_or_insert_with(|| Pending { harness, ..Pending::default() }));
    });
}

pub fn pick_model(app: &mut App, index: usize) -> Task<Message> {
    match model_state(app).0.into_iter().nth(index) {
        Some(option) => choose(app, option.id, option.role, None),
        None => Task::none(),
    }
}

/// Switches the session to `model`, then applies `thinking` to that destination model. The level is
/// checked against the destination's known efforts and sent only after the model switch succeeds.
pub fn set_model(app: &mut App, model: &str, thinking: Option<&str>) -> Task<Message> {
    choose(app, model.to_owned(), None, thinking.map(str::to_owned))
}

fn unsupported_level(app: &App, harness: &str, model: &str, level: &str) -> Option<String> {
    let known = app.models().listed.get(harness)?.iter().find(|known| known.id == model || known.id.rsplit('/').next() == Some(model))?;
    if known.efforts.is_empty() || known.efforts.iter().any(|effort| effort == level) {
        return None;
    }
    Some(format!("{model} doesn't support the {level} thinking level; it supports {}", known.efforts.join(", ")))
}

fn choose(app: &mut App, model: String, role: Option<String>, thinking: Option<String>) -> Task<Message> {
    let harness = harness_id(app).to_owned();
    if let Some(level) = thinking.as_deref()
        && let Some(problem) = unsupported_level(app, &harness, &model, level)
    {
        app.notify(problem);
        return Task::none();
    }
    let (Some(id), Some(session)) = (app.sessions().active.clone(), app.sessions().active()) else {
        app.notify(format!("The next session starts on {model}"));
        *app.models().next.locked() = Some(Pending { harness, model: Some((model, role)), effort: thinking });
        return Task::none();
    };
    let Some(running) = session.harness.clone() else {
        app.notify(format!("This session continues on {model} when it resumes"));
        defer(app, Some(id.to_string()), harness, |p| {
            p.model = Some((model, role));
            p.effort = thinking;
        });
        return Task::none();
    };
    let selection = ModelSelection { model: model.clone(), role: None };
    let level = thinking.clone();
    Task::perform(async move {
        running.set_model(selection).await?;
        Ok(match level {
            Some(level) => running.set_effort(level.clone()).await.err().map(|error| (level, error)),
            None => None,
        })
    }, move |result| own(Msg::ModelSet { session: id.clone(), model: model.clone(), role: role.clone(), result }))
}

pub fn pick_effort(app: &mut App, effort: &str) -> Task<Message> {
    let (harness, effort) = (harness_id(app).to_owned(), effort.to_owned());
    let (Some(id), Some(session)) = (app.sessions().active.clone(), app.sessions().active()) else {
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

pub fn pick_role(app: &mut App, role: String) -> Task<Message> {
    if app.sessions().active().is_some_and(|s| s.harness.is_some()) {
        return omgui_ui_core::commands::run(app, &format!("sessions.role.{role}"));
    }
    let candidates = match omgui_ui_session::sessions::roles_candidates(app, &role) {
        None => return Task::batch([omgui_ui_session::sessions::locate_roles(app), Task::done(Message::Notice("omp's config.yml isn't located yet".to_owned()))]),
        Some(Err(error)) => return Task::batch([omgui_ui_session::sessions::locate_roles(app), Task::done(Message::Notice(error))]),
        Some(Ok(candidates)) => candidates,
    };
    let Some(candidate) = candidates.first() else { return Task::done(Message::Notice(format!("No model for model role {role}"))) };
    let model = match omgui_session::model_of(candidate) {
        Ok(model) => model.to_owned(),
        Err(error) => return Task::done(Message::Notice(error.to_string())),
    };
    let effort = candidate.thinking().map(str::to_owned);
    Task::done(own(Msg::PendingRole { session: active_key(app).map(str::to_owned), harness: harness_id(app).to_owned(), role, model, effort }))
}

#[doc(hidden)]
pub fn request_models(app: &mut App, session: Arc<dyn HarnessSession>) -> Task<Message> {
    let harness = session.harness().to_owned();
    if app.models().listing.contains_key(&harness) { return Task::none(); }
    app.models_mut().next_request += 1;
    let request = app.models().next_request;
    app.models_mut().listing.insert(harness.clone(), request);
    Task::perform(async move { session.models().await }, move |result| own(Msg::Listed { harness: harness.clone(), request, result }))
}

fn list_models(app: &mut App) -> Task<Message> {
    let Some(session) = app.sessions().active().and_then(|session| session.harness.clone()) else { return Task::none() };
    if app.models().listed.contains_key(session.harness()) { return Task::none(); }
    request_models(app, session)
}

#[doc(hidden)]
pub fn refresh_models(app: &mut App) -> Task<Message> {
    app.models_mut().listed.clear();
    app.models_mut().listing.clear();
    app.models_mut().roles = None;
    let listed = list_models(app);
    if has_roles(app, harness_id(app)) { Task::batch([listed, read_catalog(app)]) } else { listed }
}

pub(super) fn omp_changed(app: &mut App) -> Task<Message> {
    let omp = app.services.harnesses.roles_id().to_owned();
    let state = app.models_mut();
    state.listed.remove(&omp);
    state.listing.remove(&omp);
    state.roles = None;
    if state.picker.0 == omp && !omp.is_empty() {
        state.picker.1 = Load::Loading;
    }
    let settings = if settings_shown(app) { load(app, Page::Settings) } else { Task::none() };
    Task::batch([read_catalog(app), settings])
}

fn show(app: &mut App, page: Page) -> Task<Message> {
    if page == Page::Workflows {
        return if shell::screen_is(app, "workflows") { Task::none() } else { super::workflows::open(app) };
    }
    app.models_mut().page = page;
    Task::batch([shell::show_screen(app, "models"), load(app, page)])
}

fn load(app: &mut App, page: Page) -> Task<Message> {
    let backend = app.services.models.clone();
    match page {
        Page::SignIn => {
            if !matches!(app.models().signin, Load::Ready(_)) {
                app.models_mut().signin = Load::Loading;
            }
            read_providers(app)
        }
        Page::Model => load_picker(app),
        Page::Workflows => Task::none(),
        Page::Settings if settings_busy(app) => Task::none(),
        Page::Settings if matches!(&app.models().settings, Load::Ready(s) if s.has_pending()) => check_stamp(app),
        Page::Settings => {
            app.models_mut().settings_loading = true;
            app.models_mut().settings = Load::Loading;
            app.models_mut().settings_request += 1;
            let request = app.models().settings_request;
            read_settings(backend, request)
        }
    }
}

fn read_settings(backend: omgui_models::service::Backend, request: u64) -> Task<Message> {
    Task::perform(async move {
        let stamp = backend.settings_stamp().await;
        (stamp, backend.load_settings().await)
    }, move |(stamp, result)| own(Msg::SettingsLoaded(request, stamp, result)))
}

/// Whether a settings read or save is in flight, so a poll can't swap the baseline underneath it.
fn settings_busy(app: &App) -> bool {
    app.models().settings_loading || matches!(&app.models().settings, Load::Ready(s) if s.saving())
}

fn check_stamp(app: &App) -> Task<Message> {
    if settings_busy(app) { return Task::none() }
    let backend = app.services.models.clone();
    let request = app.models().settings_request;
    Task::perform(async move { backend.settings_stamp().await }, move |stamp| own(Msg::Stamped(request, stamp)))
}

/// Discards the draft and reads omp's files again, for a conflict the user chose to resolve.
fn reload_settings(app: &mut App) -> Task<Message> {
    if settings_busy(app) { return Task::none() }
    app.models_mut().settings_loading = true;
    app.models_mut().settings = Load::Loading;
    app.models_mut().settings_request += 1;
    let request = app.models().settings_request;
    read_settings(app.services.models.clone(), request)
}

pub fn open_configs(app: &mut App) -> Task<Message> { load(app, Page::Settings) }

pub fn view_configs(app: &App) -> Element<'_, Message> { page_body(app, Page::Settings) }

pub fn open_signin(app: &mut App) -> Task<Message> { load(app, Page::SignIn) }

pub fn view_signin(app: &App) -> Element<'_, Message> { page_body(app, Page::SignIn) }

fn load_picker(app: &mut App) -> Task<Message> {
    let harness = harness_id(app).to_owned();
    app.models_mut().picker = (harness.clone(), Load::Loading);
    if has_roles(app, &harness) {
        return read_catalog(app);
    }
    if app.models().listed.get(&harness).is_some_and(|models| !models.is_empty()) {
        open_picker(app);
        return Task::none();
    }
    match app.sessions().active().and_then(|s| s.harness.clone()) {
        Some(session) => request_models(app, session),
        None => {
            let label = app.services.harnesses.label(&harness).to_owned();
            app.models_mut().picker.1 = Load::Failed(format!("{label} lists its models once the session runs"));
            Task::none()
        }
    }
}

fn open_picker(app: &mut App) {
    let harness = app.models().picker.0.clone();
    let info = |model: &HarnessModel, reference: ModelRef| ModelInfo { model: reference, name: model.name.clone(), provider_name: String::new() };
    let (catalog, ids) = if has_roles(app, &harness) {
        let Some(models) = app.models().listed.get(app.services.harnesses.roles_id()) else { return };
        let models: Vec<ModelInfo> = models.iter().map(|model| info(model, ModelRef::parse(&model.id).unwrap_or_else(|| model_ref(model)))).collect();
        let ids = models.iter().map(|info| (info.model.clone(), info.model.selector())).collect();
        (Catalog { models, roles: app.models().roles.clone().unwrap_or_default() }, ids)
    } else {
        let Some(models) = app.models().listed.get(&harness).filter(|models| !models.is_empty()) else { return };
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
    app.models_mut().picker.1 = Load::Ready(picker);
}

impl Picker {
    fn refilter(&mut self) {
        let query = self.query.to_lowercase();
        let roles = self.catalog.roles.iter().enumerate().filter(|(_, r)| has_terms(&format!("{} {}", r.role, r.model).to_lowercase(), &query));
        let mut models: Vec<usize> = (0..self.hay.len()).filter(|&i| has_terms(&self.hay[i], &query)).collect();
        models.sort_by_key(|&i| self.rank[i]);
        self.rows = roles.map(|(i, _)| Row::Role(i)).chain(models.into_iter().map(Row::Model)).collect();
    }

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
        let list = scrollable(Column::with_children(groups).push(empty).spacing(sp(SpaceRole::S))).id(LIST_ID).height(width(LayoutRole::ListWidth));
        let head = row![label("Model for this session", TextRole::Body, Tone::Normal), Space::new().width(Fill), icon_button(Icon::X, "Close", Some(own(Msg::Close)))].align_y(Alignment::Center);
        let body = container(column![head, search, list].spacing(sp(SpaceRole::S))).padding(style::surface_padding(Surface::Popup, sp(SpaceRole::S))).width(width(LayoutRole::PopupWidth)).style(style::container(Surface::Popup));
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
        Msg::Close => shell::close_screen(app, "models"),
        Msg::PendingRole { session, harness, role, model, effort } => {
            pending(app, session.as_deref(), |p| *p = Some(Pending { harness, model: Some((model, Some(role))), effort }));
            Task::none()
        }
        Msg::EffortSlid(level) => {
            app.models_mut().effort_drag = Some(level);
            Task::none()
        }
        Msg::EffortReleased => match app.models_mut().effort_drag.take().and_then(|level| efforts(app).into_iter().nth(usize::from(level))) {
            Some(effort) => pick_effort(app, &effort),
            None => Task::none(),
        },
        Msg::Listed { harness, request, result } => {
            if app.models().listing.get(&harness) != Some(&request) { return Task::none(); }
            app.models_mut().listing.remove(&harness);
            let models = result.unwrap_or_default();
            let read_roles = has_roles(app, &harness) && !models.is_empty() && app.models().roles.is_none();
            if !models.is_empty() || !app.models().listed.contains_key(&harness) {
                app.models_mut().listed.insert(harness.clone(), models);
            }
            if app.models().picker.0 == harness && matches!(app.models().picker.1, Load::Loading) {
                if app.models().listed.get(&harness).is_some_and(|models| !models.is_empty()) {
                    open_picker(app);
                } else {
                    let label = app.services.harnesses.label(&harness).to_owned();
                    app.models_mut().picker.1 = Load::Failed(format!("{label} doesn't list the models it can switch to"));
                }
            }
            if read_roles { read_catalog(app) } else { Task::none() }
        }
        Msg::Catalog(request, result) => {
            if request != app.models().catalog_request {
                return Task::none();
            }
            let roles_id = app.services.harnesses.roles_id().to_owned();
            let picking = app.models().picker.0 == roles_id && matches!(app.models().picker.1, Load::Loading);
            match result {
                Ok(catalog) => {
                    app.models_mut().roles = Some(catalog.roles);
                    let listed = app.models_mut().listed.entry(roles_id).or_default();
                    if listed.is_empty() {
                        *listed = catalog.models.iter().map(|info| HarnessModel { id: info.model.selector(), name: info.display_name().to_owned(), provider: info.model.provider.clone(), efforts: Vec::new() }).collect();
                    }
                    if picking {
                        open_picker(app);
                    }
                }
                Err(error) if picking => app.models_mut().picker.1 = Load::Failed(format!("Can't read omp's models: {error}")),
                Err(_) => {}
            }
            Task::none()
        }
        Msg::ModelSet { session, model, role, result } => {
            match result {
                Ok(effort) => {
                    if let Some(s) = app.sessions().get(session.as_str()) {
                        let draft = recorded(&s.dom).and_then(|(node, current)| (current.role != role).then(|| role.as_deref().map_or_else(|| Draft::clear(node, attr::MODEL_ROLE), |r| Draft::set(node, attr::MODEL_ROLE, r))));
                        if let Some(Err(error)) = draft.map(|draft| s.commit(draft)) {
                            app.notify(format!("Switched to {model}, but the role wasn't recorded: {error}"));
                        }
                    }
                    if let Some((level, error)) = effort {
                        app.notify(format!("Switched to {model}, but {level} thinking wasn't applied: {error}"));
                    }
                }
                Err(error) if error.code == Errc::Unsupported => {
                    let harness = app.sessions().get(session.as_str()).and_then(|s| s.harness_id()).unwrap_or_else(|| app.services.harnesses.roles_id()).to_owned();
                    app.notify(format!("{error}; new sessions start on {model}"));
                    *app.models().next.locked() = Some(Pending { harness, model: Some((model, role)), effort: None });
                }
                Err(error) => {
                    app.notify(format!("Can't switch to {model}: {error}"));
                }
            };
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
        Msg::Providers(request, providers) => {
            if request != app.models().provider_request { return Task::none() }
            match &mut app.models_mut().signin {
                Load::Ready(state) => state.set_providers(providers),
                load => *load = Load::Ready(signin::State::new(providers)),
            }
            Task::none()
        }
        Msg::SignIn(msg) => signin::update(app, msg),
        Msg::Login(key, update) => {
            let succeeded = matches!(update, LoginUpdate::Succeeded { .. });
            if let Load::Ready(state) = &mut app.models_mut().signin {
                state.login_update(&key, update);
            }
            if succeeded { Task::batch([read_providers(app), refresh_models(app)]) } else { Task::none() }
        }
        Msg::Credentials(key, request, result) => {
            if let Load::Ready(state) = &mut app.models_mut().signin {
                state.credentials(&key, request, result);
            }
            Task::none()
        }
        Msg::SignedOut(key, request, result) => {
            if let Load::Ready(state) = &mut app.models_mut().signin {
                state.signed_out(&key, request, &result);
            }
            let providers = read_providers(app);
            if result.is_ok() { Task::batch([providers, refresh_models(app)]) } else { providers }
        }
        Msg::Query(query) => {
            if let Load::Ready(p) = &mut app.models_mut().picker.1 {
                p.query = query;
                p.refilter();
                p.selected = 0;
            }
            Task::none()
        }
        Msg::Up | Msg::Down => {
            let Load::Ready(p) = &mut app.models_mut().picker.1 else { return Task::none() };
            p.selected = if matches!(msg, Msg::Up) { p.selected.saturating_sub(1) } else { (p.selected + 1).min(p.rows.len().saturating_sub(1)) };
            let y = if p.rows.len() < 2 { 0.0 } else { p.selected as f32 / (p.rows.len() - 1) as f32 };
            operation::snap_to(LIST_ID, RelativeOffset { x: None, y: Some(y) })
        }
        Msg::Submit | Msg::Pick(_) => {
            let Load::Ready(p) = &app.models().picker.1 else { return Task::none() };
            let Some(picked) = p.pick(if let Msg::Pick(i) = msg { i } else { p.selected }) else { return Task::none() };
            Task::batch([shell::close_screen(app, "models"), match picked {
                Err(role) => pick_role(app, role),
                Ok(model) => choose(app, model, None, None),
            }])
        }
        Msg::SettingsLoaded(request, stamp, result) => {
            if request != app.models().settings_request { return Task::none() }
            app.models_mut().settings_loading = false;
            let stamp = result.as_ref().ok().map(|load| load.stamp).or(stamp);
            app.models_mut().settings_stamp = stamp;
            match result {
                Ok(load) => {
                    let mut state = settings::State::new(load.settings, load.known_models);
                    state.model_efforts = load.model_efforts;
                    app.models_mut().settings = Load::Ready(state);
                }
                Err(error) => app.models_mut().settings = Load::Failed(format!("Can't read omp's model settings: {error}")),
            }
            Task::none()
        }
        Msg::Settings(msg) => {
            if matches!(msg, settings::Msg::Reload) { return reload_settings(app) }
            let Load::Ready(state) = &mut app.models_mut().settings else { return Task::none() };
            let Some(settings) = state.update(msg) else { return Task::none() };
            app.models_mut().settings_request += 1;
            let backend = app.services.models.clone();
            Task::perform(async move { backend.save_settings(settings).await }, |r| own(Msg::Saved(r)))
        }
        Msg::Saved(result) => {
            match result {
                Ok((settings, stamp)) => {
                    if let Load::Ready(state) = &mut app.models_mut().settings { state.saved(settings); }
                    app.models_mut().settings_stamp = Some(stamp);
                    app.notify("Model settings saved");
                    refresh_models(app)
                }
                Err(errors) => {
                    if let Load::Ready(state) = &mut app.models_mut().settings { state.fail_save(errors); }
                    // A failed checked write usually means the file moved under us; feel for a stamp change.
                    check_stamp(app)
                }
            }
        }
        Msg::Poll => check_stamp(app),
        Msg::Stamped(request, Some(stamp)) => {
            if request != app.models().settings_request || settings_busy(app) || app.models().settings_stamp == Some(stamp) { return Task::none() }
            enum Reaction { Ignore, Conflict, Reload }
            let reaction = match &app.models().settings {
                Load::Ready(state) if state.has_pending() => {
                    if state.conflict() { Reaction::Ignore } else { Reaction::Conflict }
                }
                Load::Ready(_) | Load::Failed(_) if !app.models().settings_loading => Reaction::Reload,
                _ => Reaction::Ignore,
            };
            match reaction {
                Reaction::Ignore => {}
                Reaction::Conflict => {
                    if let Load::Ready(state) = &mut app.models_mut().settings { state.set_conflict(); }
                    app.notify("omp's config changed on disk; your edits are kept. Reload from disk to use the file.");
                }
                Reaction::Reload => return reload_settings(app),
            }
            Task::none()
        }
        Msg::Stamped(_, None) => Task::none(),
        Msg::Complete(focuses) => {
            if settings_shown(app)
                && let Load::Ready(state) = &mut app.models_mut().settings
                && let Some(focus) = focuses.into_iter().flatten().next()
                && state.complete(focus)
            { return Task::none() }
            operation::focus_next()
        }
    }
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    if let Change::Loaded(id) = change
        && let Some(child) = app.sessions().get(id.as_str())
        && child.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()))
        && let Some(session) = child.harness.clone()
        && app.models().listed.get(session.harness()).is_none_or(Vec::is_empty)
    {
        return request_models(app, session);
    }
    let root_of = |id: &SessionId| app.sessions().get(id.as_str()).and_then(|s| s.dom.root()).map(|root| root.id);
    let list = match change {
        Change::Activated(_) => true,
        Change::Loaded(id) => app.sessions().is_active(id.as_str()),
        Change::Patch(id, patch) => app.sessions().is_active(id.as_str()) && !matches!(patch.op, Op::Append { .. }) && root_of(id) == Some(patch.node),
        _ => false,
    };
    let stale = match change { Change::Patch(_, patch) => matches!(&patch.op, Op::Set { name, .. } if name == attr::MODEL), _ => true };
    if list && stale && !has_roles(app, harness_id(app)) {
        let harness = harness_id(app).to_owned();
        app.models_mut().listed.remove(&harness);
    }
    if list { list_models(app) } else { Task::none() }
}

/// Consume the matching composer selection; persisted launch policy is applied by the host.
pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    let key = target.resume.then_some(target.session.as_str());
    let chosen = pending(app, key, |p| p.take_if(|p| p.harness == target.harness)).flatten();
    let Some(chosen) = chosen else { return };
    if let Some((model, role)) = chosen.model {
        config.model = Some(model);
        config.model_role = role;
    }
    if chosen.effort.is_some() {
        config.effort = chosen.effort;
    }
}

fn settings_shown(app: &App) -> bool {
    matches!(app.shell.windows.overlay, Some(omgui_ui_core::shell::windows::Overlay::Configs(omgui_ui_core::shell::windows::ConfigsTab::Models)))
        || (app.models().page == Page::Settings && shell::screen_is(app, "models"))
}

pub fn focus_next(app: &App) -> Task<Message> {
    if !settings_shown(app) { return operation::focus_next() }
    let Load::Ready(state) = &app.models().settings else { return operation::focus_next() };
    if state.saving() { return operation::focus_next() }
    Task::batch(state.focuses().into_iter().map(|focus| operation::is_focused(settings::focus_id(focus)).map(move |yes| yes.then_some(focus))))
        .collect().map(|focused| own(Msg::Complete(focused)))
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let picking = shell::screen_is(app, "models") && app.models().page == Page::Model && matches!(app.models().picker.1, Load::Ready(_));
    let mut subscriptions = Vec::new();
    if picking {
        subscriptions.push(event::listen_with(|event, _, _| match event {
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::ArrowUp), .. }) => Some(own(Msg::Up)),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::ArrowDown), .. }) => Some(own(Msg::Down)),
            _ => None,
        }));
    }
    if settings_shown(app) {
        subscriptions.push(iced::time::every(Duration::from_millis(1500)).map(|_| own(Msg::Poll)));
    }
    Subscription::batch(subscriptions)
}

pub fn view_screen(app: &App) -> Element<'_, Message> { frame(app.models().page, page_body(app, app.models().page)) }

pub fn frame(page: Page, body: Element<'_, Message>) -> Element<'_, Message> {
    let tabs = tab_strip(Page::ALL.iter().map(|&(p, name)| Tab { label: name, icon: None, active: p == page, on: own(Msg::Show(p)), id: None, trailing: None }));
    let head = row![label("Models", TextRole::Heading, Tone::Normal), tabs, Space::new().width(Fill), icon_button(Icon::X, "Close", Some(own(Msg::Close)))];
    let head = container(head.spacing(sp(SpaceRole::M)).align_y(Alignment::Center)).padding([sp(SpaceRole::S), sp(SpaceRole::M)]);
    column![head, rule::horizontal(1).style(style::rule), container(body).width(Fill).height(Fill)].into()
}

fn page_body(app: &App, page: Page) -> Element<'_, Message> {
    fn load_view<'a, T>(load: &'a Load<T>, loading: &'static str, ready: impl FnOnce(&'a T) -> Element<'a, Message>) -> Element<'a, Message> {
        match load {
            Load::Ready(state) => ready(state),
            Load::Loading => status(loading),
            Load::Failed(error) => status(error),
        }
    }
    let m = &app.models();
    match page {
        Page::SignIn => load_view(&m.signin, "Reading sign in status…", signin::State::view),
        Page::Model => load_view(&m.picker.1, "Reading models…", Picker::view),
        Page::Settings => load_view(&m.settings, "Reading omp's model settings…", |s| s.view().map(|msg| own(Msg::Settings(msg)))),
        Page::Workflows => status("Reading workflows…"),
    }
}
