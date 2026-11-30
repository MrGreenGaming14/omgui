//! Models: the sign in, model and model settings screens, and the composer's model and effort pickers.

use loa_util::LockExt;
use std::collections::HashMap;
use std::sync::Mutex;
use iced::futures::SinkExt;
use iced::widget::container;
use iced::{Element, Fill, Subscription, Task};
use loa_contracts::harness::{HarnessModel, LoginUpdate, ModelSelection, SessionConfig};
use loa_bus::SessionId;
use loa_core::{Dom, Draft, ElementKind, NodeId, Op, PatchSink, attr};
use loa_models::service::{Backend, SettingsLoad};
use loa_settings::models::login::{Credential, ProviderEntry, ProviderKey};
use loa_settings::models::selector::{Catalog, ModelInfo, ModelRef, RoleAssignment, Selector};
use loa_settings::models::settings::{ModelSettings, ValidationError};
use loa_util::error::{Errc, Error, Result};
use crate::area::{Area, AreaCommand, Ctx, Request, Target};
use crate::kit::theme::{SpaceRole, pad_y};
use crate::runtime::session::{Session, SessionEvent};
use crate::session::composer::{ModelOption, PickerAction};
use crate::settings::models::{self as screen, Page, picker, settings, signin};

#[cfg(test)]
mod tests;

/// The composer lists every model of a harness offering at most this many; otherwise the current model and the ones serving a role.
const COMPOSER_MODELS: usize = 12;
/// Rows under the composer's model choices, by [`PickerAction`] id.
const ACTIONS: [(&str, &str, Page); 3] = [("all", "All models…", Page::Model), ("settings", "Model settings…", Page::Settings), ("sign-in", "Sign in…", Page::SignIn)];
/// Effort levels offered for omp before a session runs and lists its own.
const PRE_SESSION_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];

#[derive(Clone, Debug)]
pub enum Message {
    /// Composer picks: a model, an effort, or one of the model actions.
    Model(ModelOption), Effort(String), Action(String),
    /// Shows a page of the models screen, loading it.
    Show(Page),
    Close,
    /// The models a harness lists for its sessions; omp's models and role assignments.
    Listed { harness: String, result: Result<Vec<HarnessModel>> },
    Catalog(Result<Catalog>),
    ModelSet { session: SessionId, model: String, role: Option<String>, result: Result<()> },
    EffortSet { harness: String, effort: String, result: Result<()> },
    Providers(Vec<ProviderEntry>),
    SignIn(signin::Message),
    Login(ProviderKey, LoginUpdate),
    /// The stored sign ins a row's sign out may remove, and what still signs the provider in after one was removed.
    Credentials(ProviderKey, Result<Vec<Credential>>),
    SignedOut(ProviderKey, Result<Option<String>>),
    Picker(picker::Message),
    /// Pick omp model role `0` for the active session, or for the next one when none runs.
    PickRole(String),
    /// The model and thinking level of the role picked with no running session.
    PendingRole { session: Option<String>, harness: String, role: String, result: Result<(String, Option<String>)> },
    SettingsLoaded(Result<SettingsLoad>),
    Settings(settings::Message),
    Saved(Result<ModelSettings, Vec<ValidationError>>),
}

/// A page's content while it is read.
enum Load<T> { Loading, Failed(String), Ready(T) }

/// The open model picker and the harness model id of each row's model.
struct Picker { state: picker::State, ids: HashMap<ModelRef, String> }

/// A model (harness model id and the role it was picked through) or effort chosen while the session's harness
/// wasn't running, passed in the config when it starts or resumes.
#[derive(Clone, Debug, Default)]
struct Pending { harness: String, model: Option<(String, Option<String>)>, effort: Option<String> }

/// The session's model selector and the role it follows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Current { model: Option<String>, role: Option<String> }

/// `picker` is the harness whose models the picker shows, and the picker; `listed` the models each harness listed;
/// `roles` omp's role assignments once read; `pending` the picks keyed by session id (`None`: the next new session).
pub struct State {
    pub(crate) backend: Backend,
    page: Page,
    signin: Load<signin::State>,
    picker: (String, Load<Picker>),
    settings: Load<settings::State>,
    listed: HashMap<String, Vec<HarnessModel>>,
    roles: Option<Vec<RoleAssignment>>,
    pending: Mutex<HashMap<Option<String>, Pending>>,
}

impl State {
    fn read_providers(&self) -> Task<Message> {
        let backend = self.backend.clone();
        Task::perform(async move { backend.providers().await }, Message::Providers)
    }

    /// Reads omp's catalog so the composer offers models before any session runs.
    pub(crate) fn read_catalog(&self) -> Task<Message> {
        let backend = self.backend.clone();
        Task::perform(async move { backend.catalog().await }, Message::Catalog)
    }

    /// Shows `page` and reads what it shows.
    fn show(&mut self, page: Page, ctx: &mut Ctx) -> Task<Message> {
        if page == Page::Workflows {
            // The workflows area draws that page.
            ctx.request(Request::Forward(Box::new(crate::app::Message::area(crate::areas::workflows::Message::Open))));
            return Task::none();
        }
        self.page = page;
        ctx.show_screen(Self::ID);
        match page {
            Page::SignIn => { if !matches!(self.signin, Load::Ready(_)) { self.signin = Load::Loading; } self.read_providers() }
            Page::Model => self.load_picker(ctx),
            Page::Workflows => Task::none(),
            Page::Settings => {
                // Unsaved edits stay when the page is shown again.
                if matches!(&self.settings, Load::Ready(state) if state.is_dirty()) { return Task::none(); }
                self.settings = Load::Loading;
                let backend = self.backend.clone();
                Task::perform(async move { backend.load_settings().await }, Message::SettingsLoaded)
            }
        }
    }

    /// The harness model changes go to: the active session's, else the one new sessions start on.
    fn harness_id(ctx: &Ctx) -> &str {
        ctx.runtime.sessions().active().and_then(Session::harness_id).or(ctx.runtime.sessions().harness.as_deref()).unwrap_or_else(|| ctx.runtime.harnesses().roles_id())
    }

    fn load_picker(&mut self, ctx: &Ctx) -> Task<Message> {
        let harness = Self::harness_id(ctx).to_owned();
        self.picker = (harness.clone(), Load::Loading);
        if roles(ctx, &harness) { return self.read_catalog(); }
        if self.listed.get(&harness).is_some_and(|models| !models.is_empty()) { self.open_picker(ctx); return Task::none(); }
        match ctx.runtime.sessions().active().and_then(Session::harness).cloned() {
            Some(session) => Task::perform(async move { session.models().await }, move |result| Message::Listed { harness: harness.clone(), result }),
            None => {
                let label = ctx.runtime.harnesses().label(&harness);
                self.picker.1 = Load::Failed(format!("{label} lists its models once the session runs"));
                Task::none()
            }
        }
    }

    /// Opens the picker over the harness's models once they are known.
    fn open_picker(&mut self, ctx: &Ctx) {
        let (harness, _) = &self.picker;
        let info = |model: &HarnessModel, reference: ModelRef| ModelInfo { model: reference, name: model.name.clone(), provider_name: String::new() };
        let (catalog, ids) = if roles(ctx, harness) {
            let Some(models) = self.listed.get(ctx.runtime.harnesses().roles_id()) else { return };
            let models: Vec<ModelInfo> = models.iter().map(|model| info(model, ModelRef::parse(&model.id).unwrap_or_else(|| model_ref(model)))).collect();
            let ids = models.iter().map(|info| (info.model.clone(), info.model.selector())).collect();
            (Catalog { models, roles: self.roles.clone().unwrap_or_default() }, ids)
        } else {
            let Some(models) = self.listed.get(harness).filter(|models| !models.is_empty()) else { return };
            let ids: HashMap<ModelRef, String> = models.iter().map(|model| (model_ref(model), model.id.clone())).collect();
            (Catalog { models: models.iter().map(|model| info(model, model_ref(model))).collect(), roles: Vec::new() }, ids)
        };
        let current = self.current(ctx).model.and_then(|id| ids.iter().find(|(_, harness_id)| **harness_id == id).map(|(model, _)| model.clone()).or_else(|| ModelRef::parse(&id)));
        let (state, _focus) = picker::State::open(catalog, current);
        self.picker.1 = Load::Ready(Picker { state, ids });
    }

    /// The active session's model and role, with a pending pick on top.
    fn current(&self, ctx: &Ctx) -> Current {
        let Some(session) = ctx.runtime.sessions().active() else {
            if let Some((model, role)) = self.pending.locked().get(&None).and_then(|pending| pending.model.clone()) { return Current { model: Some(model), role }; }
            // A new omp session runs on the default role's model.
            let default = roles(ctx, Self::harness_id(ctx)).then(|| self.roles.as_deref().unwrap_or_default().iter().find(|role| role.role == "default")).flatten();
            return default.map_or_else(Current::default, |role| Current { model: Some(role.model.selector()), role: None });
        };
        if let Some((model, role)) = self.pending.locked().get(&Some(session.id().to_string())).and_then(|pending| pending.model.clone()) { return Current { model: Some(model), role }; }
        recorded(session.dom()).map(|(_, current)| current).unwrap_or_default()
    }

    /// Records a pick for when the session (or the next one, for `None`) starts or resumes.
    fn defer(&self, session: Option<String>, harness: String, change: impl FnOnce(&mut Pending)) {
        change(self.pending.locked().entry(session).or_insert_with(|| Pending { harness, ..Pending::default() }));
    }

    /// Switches the active session to `model` (a harness model id), picked through `role` when set.
    fn choose(&mut self, model: String, role: Option<String>, ctx: &mut Ctx) -> Task<Message> {
        let harness = Self::harness_id(ctx).to_owned();
        let Some(session) = ctx.runtime.sessions().active() else {
            ctx.notify(format!("The next session starts on {model}"));
            self.pending.locked().insert(None, Pending { harness, model: Some((model, role)), effort: None });
            return Task::none();
        };
        let id = session.id().clone();
        let Some(running) = session.harness().cloned() else {
            ctx.notify(format!("This session continues on {model} when it resumes"));
            self.defer(Some(id.to_string()), harness, |p| p.model = Some((model, role)));
            self.sync(ctx);
            return Task::none();
        };
        let selection = ModelSelection { model: model.clone(), role: None };
        Task::perform(async move { running.set_model(selection).await }, move |result| Message::ModelSet { session: id.clone(), model: model.clone(), role: role.clone(), result })
    }

    fn set_effort(&mut self, effort: String, ctx: &mut Ctx) -> Task<Message> {
        let harness = Self::harness_id(ctx).to_owned();
        let Some(session) = ctx.runtime.sessions().active() else {
            self.defer(None, harness, |p| p.effort = Some(effort));
            self.sync(ctx);
            return Task::none();
        };
        let id = session.id().to_string();
        let Some(running) = session.harness().cloned() else {
            ctx.notify(format!("This session continues with {effort} effort when it resumes"));
            self.defer(Some(id), harness, |p| p.effort = Some(effort));
            self.sync(ctx);
            return Task::none();
        };
        let level = effort.clone();
        Task::perform(async move { running.set_effort(level).await }, move |result| Message::EffortSet { harness: harness.clone(), effort: effort.clone(), result })
    }

    /// Asks the active session's running harness for its models, once per harness.
    fn list_models(&self, ctx: &Ctx) -> Task<Message> {
        let Some(session) = ctx.runtime.sessions().active() else { return Task::none() };
        let (Some(harness), Some(running)) = (session.harness_id(), session.harness().cloned()) else { return Task::none() };
        if self.listed.contains_key(harness) { return Task::none(); }
        let harness = harness.to_owned();
        Task::perform(async move { running.models().await }, move |result| Message::Listed { harness: harness.clone(), result })
    }

    /// Shows the active session's model and effort in the composer pickers, with the harness's models to switch to.
    fn sync(&self, ctx: &mut Ctx) {
        let current = self.current(ctx);
        let session = ctx.runtime.sessions().active();
        let harness = Self::harness_id(ctx);
        let pending_effort = self.pending.locked().get(&session.map(|session| session.id().to_string())).and_then(|p| p.effort.clone());
        let effort = pending_effort.or_else(|| session.and_then(|session| session.dom().root()?.str_attr(attr::EFFORT).map(str::to_owned)));
        let has_roles = roles(ctx, harness);
        let roles = if has_roles { self.roles.as_deref().unwrap_or_default() } else { &[] };
        let role_of = |id: &str| roles.iter().find(|role| role.model.selector() == id).map(|role| role.role.clone());
        let listed = self.listed.get(harness).map_or(&[][..], Vec::as_slice);
        let shown = |model: &&HarnessModel| listed.len() <= COMPOSER_MODELS || current.model.as_deref() == Some(model.id.as_str()) || role_of(&model.id).is_some();
        let mut options: Vec<ModelOption> =
            listed.iter().filter(shown).map(|model| ModelOption { id: model.id.clone(), name: model.name.clone(), provider: model.provider.clone(), role: role_of(&model.id) }).collect();
        if let Some(id) = &current.model {
            match options.iter_mut().find(|option| &option.id == id) {
                Some(option) => option.role = current.role.clone().or(option.role.take()),
                None => {
                    let (provider, name) = id.split_once('/').unwrap_or(("", id));
                    options.push(ModelOption { id: id.clone(), name: name.to_owned(), provider: provider.to_owned(), role: current.role.clone() });
                }
            }
        }
        let mut efforts = current.model.as_ref().and_then(|id| listed.iter().find(|model| &model.id == id)).map(|model| model.efforts.clone()).unwrap_or_default();
        // omp's catalog doesn't say which levels a model takes; before a session runs, offer omp's levels.
        if efforts.is_empty() && session.is_none() && has_roles && current.model.is_some() { efforts = PRE_SESSION_EFFORTS.map(str::to_owned).to_vec(); }
        if let Some(effort) = effort.as_ref().filter(|effort| !efforts.contains(effort)) { efforts.push(effort.clone()); }
        let actions = if session.is_some() { ACTIONS.iter().map(|(id, label, _)| PickerAction { id: (*id).to_owned(), label: (*label).to_owned() }).collect() } else { Vec::new() };
        ctx.composer.set_models(options, current.model.as_deref());
        ctx.composer.set_efforts(efforts, effort);
        ctx.composer.set_model_actions(actions);
    }

    fn signin_intent(&mut self, intent: signin::Message, ctx: &mut Ctx) -> Task<Message> {
        let backend = self.backend.clone();
        match intent {
            signin::Message::SignIn(key) => {
                let login = key.clone();
                let updates = iced::stream::channel(16, async move |mut out| {
                    let mut updates = backend.login(login);
                    while let Some(update) = updates.recv().await { if out.send(update).await.is_err() { break; } }
                });
                Task::run(updates, move |update| Message::Login(key.clone(), update))
            }
            signin::Message::OpenUrl(url) => {
                if let Err(error) = ctx.backends.opener.open_url(&url) { ctx.notify(format!("The browser did not open ({error}); copy the URL instead")); }
                Task::none()
            }
            signin::Message::CopyUrl(url) => iced::clipboard::write(url),
            signin::Message::Cancel(key) => { backend.cancel(&key); Task::none() }
            signin::Message::Input(key, text) => { backend.submit_input(&key, text); Task::none() }
            signin::Message::SignOut(key) => {
                let provider = key.clone();
                Task::perform(async move { backend.credentials(&provider).await }, move |result| Message::Credentials(key.clone(), result))
            }
            signin::Message::Remove(key, credential) => {
                let provider = key.clone();
                Task::perform(async move { backend.sign_out(&provider, credential).await }, move |result| Message::SignedOut(key.clone(), result))
            }
            _ => Task::none(),
        }
    }

    /// Picks omp model role `role` as `/role` does for a running session; with none, the next
    /// session starts on the role's first model and thinking level, read from `config.yml`.
    fn pick_role(&mut self, role: String, ctx: &mut Ctx) -> Task<Message> {
        if ctx.runtime.sessions().active().and_then(Session::harness).is_some() {
            ctx.request(Request::Forward(Box::new(crate::app::Message::RunCommand(format!("sessions.role.{role}")))));
            return Task::none();
        }
        let session = ctx.runtime.sessions().active_id().map(ToString::to_string);
        let harness = Self::harness_id(ctx).to_owned();
        let backend = self.backend.clone();
        let picked = role.clone();
        let read = async move {
            let roles = crate::areas::sessions::model_roles(&backend.files().await?.config())?;
            let (_, candidates) = roles.into_iter().find(|(name, _)| *name == picked).ok_or_else(|| Error::new(Errc::NotFound, format!("omp has no model role {picked}")))?;
            let candidate = candidates.first().ok_or_else(|| Error::new(Errc::NotFound, format!("No model for model role {picked}")))?;
            let selector = Selector::parse(candidate)?;
            let model = selector.model_name().ok_or_else(|| Error::new(Errc::InvalidArgument, format!("The role alias {candidate} can't be used as a model")))?;
            Ok::<_, Error>((model.to_owned(), selector.thinking().map(str::to_owned)))
        };
        Task::perform(read, move |result| Message::PendingRole { session: session.clone(), harness: harness.clone(), role: role.clone(), result })
    }

    /// omp's models or settings changed: lists are read again.
    fn refresh_models(&mut self, ctx: &mut Ctx) -> Task<Message> {
        self.listed.clear();
        self.roles = None;
        self.sync(ctx);
        let listed = self.list_models(ctx);
        if roles(ctx, Self::harness_id(ctx)) { Task::batch([listed, self.read_catalog()]) } else { listed }
    }

    /// One page's body without the page switch and close button, for Settings and Configs.
    pub(crate) fn page_body(&self, page: Page) -> Element<'_, Message> {
        match page {
            Page::SignIn => load_view(&self.signin, "Reading sign in status…", |state| state.view().map(Message::SignIn)),
            Page::Model => load_view(&self.picker.1, "Reading models…", |picker| container(picker.state.view().map(Message::Picker)).center_x(Fill).padding(pad_y(SpaceRole::Xl)).into()),
            Page::Settings => load_view(&self.settings, "Reading omp's model settings…", |state| state.view().map(Message::Settings)),
            Page::Workflows => screen::status("Reading workflows…"),
        }
    }
}

fn load_view<'a, T>(load: &'a Load<T>, loading: &'static str, ready: impl FnOnce(&'a T) -> Element<'a, Message>) -> Element<'a, Message> {
    match load {
        Load::Ready(state) => ready(state),
        Load::Loading => screen::status(loading),
        Load::Failed(error) => screen::status(error),
    }
}

/// Whether `harness` has model roles.
fn roles(ctx: &Ctx, harness: &str) -> bool { ctx.runtime.harnesses().traits(harness).has_roles }
/// The picker's name for a harness model: its `provider/id` selector when the id is one, else the provider and the bare id.
fn model_ref(model: &HarnessModel) -> ModelRef { ModelRef::parse(&model.id).filter(|parsed| parsed.provider == model.provider).unwrap_or_else(|| ModelRef::new(&model.provider, &model.id)) }

/// The root `<session>` of `dom` and the model it records.
fn recorded(dom: &Dom) -> Option<(NodeId, Current)> {
    let root = dom.root().filter(|n| n.kind == ElementKind::Session)?;
    let read = |name| root.str_attr(name).map(str::to_owned);
    Some((root.id, Current { model: read(attr::MODEL), role: read(attr::MODEL_ROLE) }))
}

/// Records on `session` the role its model was picked through, or that it no longer follows one.
fn record_role(session: &Session, role: Option<String>) -> std::result::Result<(), String> {
    let writer = session.writer();
    let draft = writer.with_dom(|dom: &Dom| {
        let (node, current) = recorded(dom)?;
        (current.role != role).then(|| role.as_deref().map_or_else(|| Draft::clear(node, attr::MODEL_ROLE), |role| Draft::set(node, attr::MODEL_ROLE, role)))
    });
    match draft { Some(draft) => writer.commit(draft).map(drop).map_err(|error| error.to_string()), None => Ok(()), }
}

impl Area for State {
    const ID: &'static str = "models";
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("models.model", "Switch model…", "Models", |state, _, ctx| state.show(Page::Model, ctx)),
        AreaCommand::<Self>::new("models.settings", "Model settings", "Models", |state, _, ctx| state.show(Page::Settings, ctx)),
        AreaCommand::<Self>::new("models.sign-in", "Sign in…", "Models", |state, _, ctx| state.show(Page::SignIn, ctx)),
    ];

    type Message = Message;

    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let state = Self { backend: ctx.backends.models.clone(), page: Page::Model, signin: Load::Loading, picker: (String::new(), Load::Loading), settings: Load::Loading, listed: HashMap::new(), roles: None, pending: Mutex::default() };
        (state, Task::none())
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        match message {
            Message::Model(model) => self.choose(model.id, model.role, ctx),
            Message::PickRole(role) => self.pick_role(role, ctx),
            Message::PendingRole { session, harness, role, result } => {
                match result {
                    Ok((model, effort)) => {
                        self.pending.locked().insert(session, Pending { harness, model: Some((model, Some(role))), effort });
                        self.sync(ctx);
                    }
                    Err(error) => ctx.notify(error.msg),
                }
                Task::none()
            }
            Message::Effort(effort) => self.set_effort(effort, ctx),
            Message::Action(id) => match ACTIONS.iter().find(|(action, _, _)| *action == id) {
                Some((_, _, page)) => self.show(*page, ctx),
                None => Task::none(),
            },
            Message::Show(page) => self.show(page, ctx),
            Message::Close => { ctx.close_screen(); Task::none() }
            Message::Listed { harness, result } => {
                let models = result.unwrap_or_default();
                let read_roles = roles(ctx, &harness) && !models.is_empty() && self.roles.is_none();
                // omp's own list (with efforts) replaces the catalog's.
                if !models.is_empty() || !self.listed.contains_key(&harness) { self.listed.insert(harness.clone(), models); }
                if self.picker.0 == harness && matches!(self.picker.1, Load::Loading) {
                    if self.listed.get(&harness).is_some_and(|models| !models.is_empty()) {
                        self.open_picker(ctx);
                    } else {
                        let label = ctx.runtime.harnesses().label(&harness);
                        self.picker.1 = Load::Failed(format!("{label} doesn't list the models it can switch to"));
                    }
                }
                self.sync(ctx);
                if read_roles { self.read_catalog() } else { Task::none() }
            }
            Message::Catalog(result) => {
                let roles_id = ctx.runtime.harnesses().roles_id();
                let picking = self.picker.0 == roles_id && matches!(self.picker.1, Load::Loading);
                match result {
                    Ok(catalog) => {
                        self.roles = Some(catalog.roles);
                        let listed = self.listed.entry(roles_id.to_owned()).or_default();
                        if listed.is_empty() {
                            *listed = catalog.models.iter().map(|info| HarnessModel { id: info.model.selector(), name: info.display_name().to_owned(), provider: info.model.provider.clone(), efforts: Vec::new() }).collect();
                        }
                        if picking { self.open_picker(ctx); }
                    }
                    Err(error) if picking => self.picker.1 = Load::Failed(format!("Can't read omp's models: {error}")),
                    Err(_) => {}
                }
                self.sync(ctx);
                Task::none()
            }
            Message::ModelSet { session, model, role, result } => {
                match result {
                    Ok(()) => {
                        if let Some(session) = ctx.runtime.sessions().get(session.as_str())
                            && let Err(error) = record_role(session, role)
                        { ctx.notify(format!("Switched to {model}, but the role wasn't recorded: {error}")); }
                    }
                    Err(error) if error.code == Errc::Unsupported => {
                        let harness = ctx.runtime.sessions().get(session.as_str()).and_then(Session::harness_id).unwrap_or_else(|| ctx.runtime.harnesses().roles_id()).to_owned();
                        ctx.notify(format!("{error}; new sessions start on {model}"));
                        self.pending.locked().insert(None, Pending { harness, model: Some((model, role)), effort: None });
                    }
                    Err(error) => ctx.notify(format!("Can't switch to {model}: {error}")),
                }
                self.sync(ctx);
                Task::none()
            }
            Message::EffortSet { harness, effort, result } => {
                match result {
                    Ok(()) => {}
                    Err(error) if error.code == Errc::Unsupported => {
                        ctx.notify(format!("{error}; new sessions start with {effort} effort"));
                        self.defer(None, harness, |p| p.effort = Some(effort));
                    }
                    Err(error) => ctx.notify(format!("Can't set {effort} effort: {error}")),
                }
                self.sync(ctx);
                Task::none()
            }
            Message::Providers(providers) => {
                match &mut self.signin {
                    Load::Ready(state) => state.set_providers(providers),
                    load => *load = Load::Ready(signin::State::new(providers)),
                }
                Task::none()
            }
            Message::SignIn(message) => {
                let Load::Ready(state) = &mut self.signin else { return Task::none() };
                state.update(message).map_or_else(Task::none, |intent| self.signin_intent(intent, ctx))
            }
            Message::Login(key, update) => {
                let succeeded = matches!(update, LoginUpdate::Succeeded { .. });
                if let Load::Ready(state) = &mut self.signin { state.login_update(&key, update); }
                if !succeeded { return Task::none(); }
                // The new sign in may bring models and change the rows.
                let providers = self.read_providers();
                Task::batch([providers, self.refresh_models(ctx)])
            }
            Message::Credentials(key, result) => { if let Load::Ready(state) = &mut self.signin { state.credentials(&key, result); } Task::none() }
            Message::SignedOut(key, result) => {
                if let Load::Ready(state) = &mut self.signin { state.signed_out(&key, &result); }
                // The rows show what the harness still signs in with; a removed sign in may take models.
                let providers = self.read_providers();
                if result.is_ok() { Task::batch([providers, self.refresh_models(ctx)]) } else { providers }
            }
            Message::Picker(message) => {
                let Load::Ready(picker) = &mut self.picker.1 else { return Task::none() };
                let event = picker.state.update(message);
                let scroll = picker.state.scroll().map(Message::Picker);
                let picked = match event {
                    None => return scroll,
                    Some(picker::Event::Close) => None,
                    Some(picker::Event::Pick { role: Some(role), .. }) => Some(Err(role)),
                    Some(picker::Event::Pick { model, role: None }) => Some(Ok(picker.ids.get(&model).cloned().unwrap_or_else(|| model.selector()))),
                };
                ctx.close_screen();
                match picked {
                    None => Task::none(),
                    Some(Err(role)) => self.pick_role(role, ctx),
                    Some(Ok(model)) => self.choose(model, None, ctx),
                }
            }
            Message::SettingsLoaded(result) => {
                self.settings = match result {
                    Ok(load) => Load::Ready(settings::State::new(load.settings, load.known_models)),
                    Err(error) => Load::Failed(format!("Can't read omp's model settings: {error}")),
                };
                Task::none()
            }
            Message::Settings(message) => {
                let Load::Ready(state) = &mut self.settings else { return Task::none() };
                let Some(settings) = state.update(message) else { return Task::none() };
                let backend = self.backend.clone();
                Task::perform(async move { backend.save_settings(settings).await }, Message::Saved)
            }
            Message::Saved(result) => {
                let Load::Ready(state) = &mut self.settings else { return Task::none() };
                match result {
                    Ok(settings) => {
                        state.saved(settings);
                        ctx.notify("Model settings saved");
                        self.refresh_models(ctx)
                    }
                    Err(errors) => { state.set_errors(errors); Task::none() }
                }
            }
        }
    }

    fn view_screen<'a>(&'a self, _: &'a Ctx) -> Option<Element<'a, Message>> { Some(screen::frame(self.page, self.page_body(self.page), Message::Show, Message::Close)) }

    fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, _: &Ctx) {
        let key = target.resume.then(|| config.session_id.clone());
        let mut pending = self.pending.locked();
        let Some(chosen) = pending.get(&key).filter(|pending| pending.harness == target.harness).cloned() else { return };
        pending.remove(&key);
        if let Some((model, role)) = chosen.model { config.model = Some(model); config.model_role = role; }
        if chosen.effort.is_some() { config.effort = chosen.effort; }
    }

    fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        let sync = match event {
            SessionEvent::Activated(_) => true,
            SessionEvent::Loaded(id) => ctx.runtime.sessions().is_active(id.as_str()),
            // The model, role and effort are attributes of `<session>`.
            SessionEvent::Patch(id, patch) => {
                ctx.runtime.sessions().is_active(id.as_str())
                    && !matches!(patch.op, Op::Append { .. })
                    && ctx.runtime.sessions().get(id.as_str()).and_then(|session| session.dom().root()).is_some_and(|root| root.id == patch.node)
            }
            _ => false,
        };
        if !sync { return Task::none(); }
        self.sync(ctx);
        self.list_models(ctx)
    }

    fn subscription(&self) -> Subscription<Message> {
        match (&self.page, &self.picker.1) {
            (Page::Model, Load::Ready(picker)) => picker.state.subscription().map(Message::Picker),
            _ => Subscription::none(),
        }
    }
}
