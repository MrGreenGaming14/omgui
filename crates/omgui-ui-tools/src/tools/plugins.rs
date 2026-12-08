use crate::tools::StateAccess as _;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use iced::Task;
use omgui_harness::plugins as harness;
use omgui_harness::plugins::{Action, ActionKind, ComponentKind, Details, Installed, Listing, Outcome, Plugin, Preview};

use super::{Msg, Section};
use omgui_ui_core::app::{App, Message};

pub const HARNESSES: [&str; 4] = [CODEX, CLAUDE, OMP, AGY];
pub const AGY: &str = "antigravity";
/// Rows one expanded catalog shows before offering more.
pub const PAGE: usize = 50;
/// Catalog groups that hold plugins without a catalog name.
const OTHER: &str = "Other";
const OMP: &str = "omp";
/// The harness with no plugin scopes: every Codex action is user-wide.
pub const CODEX: &str = "codex";
/// The harness whose project scope writes a committed `.claude/settings.json`.
pub const CLAUDE: &str = "claude";
/// omp's available listing notice when no marketplace is registered.
pub const NO_MARKETPLACES: &str = "No omp plugin marketplaces are configured.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StateFilter { #[default] Any, Installed, Missing }

impl StateFilter {
    pub fn label(self) -> &'static str {
        match self { Self::Any => "Any", Self::Installed => "Installed", Self::Missing => "Not installed" }
    }
}

/// The gallery filters. None means every value.
#[derive(Clone, Debug, Default)]
pub struct Filters {
    pub harness: Option<String>,
    pub state: StateFilter,
    pub catalog: Option<String>,
    pub component: Option<ComponentKind>,
}

impl Filters {
    /// Whether any filter (not the search) narrows the gallery.
    pub fn any(&self) -> bool { self.harness.is_some() || self.state != StateFilter::Any || self.catalog.is_some() || self.component.is_some() }

    /// State and catalog filters, which every row answers from its own fields.
    pub fn row(&self, plugin: &Plugin) -> bool {
        let state = match self.state {
            StateFilter::Any => true,
            StateFilter::Installed => matches!(plugin.installed, Installed::Yes { .. }),
            StateFilter::Missing => !matches!(plugin.installed, Installed::Yes { .. }),
        };
        state && self.catalog.as_ref().is_none_or(|catalog| plugin.catalog.as_ref() == Some(catalog))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Slot {
    pub generation: u64,
    pub loading: bool,
    pub installed: Option<Listing>,
    /// One lowercase search haystack per installed row, built once when the listing arrives.
    pub search: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub name: String,
    pub rows: Vec<Plugin>,
    pub search: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Catalogs {
    pub groups: Vec<Group>,
    pub notices: Vec<String>,
}

impl Catalogs {
    /// Groups a listing once, by catalog, sorted so the view only renders.
    fn read(listing: Listing) -> Self {
        let mut groups: BTreeMap<String, Vec<Plugin>> = BTreeMap::new();
        for plugin in listing.rows {
            groups.entry(plugin.catalog.clone().unwrap_or_else(|| OTHER.to_owned())).or_default().push(plugin);
        }
        let groups = groups.into_iter().map(|(name, mut rows)| {
            rows.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
            let search = rows.iter().map(hay).collect();
            Group { name, rows, search }
        }).collect();
        Self { groups, notices: listing.notices }
    }

    pub fn total(&self) -> usize { self.groups.iter().map(|group| group.rows.len()).sum() }
}

/// The lowercase haystack search matches against.
fn hay(plugin: &Plugin) -> String {
    let mut text = String::new();
    for value in [Some(plugin.name.as_str()), Some(plugin.id.as_str()), plugin.publisher.as_deref(), plugin.description.as_deref(), plugin.catalog.as_deref()].into_iter().flatten() {
        if !text.is_empty() { text.push(' '); }
        text.push_str(value);
    }
    text.to_lowercase()
}

/// A harness and the workspace its catalogs were read for.
type Key = (&'static str, PathBuf);

/// The identity a details panel belongs to, and the workspace that read it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DetailKey {
    pub harness: &'static str,
    pub id: String,
    pub scope: Option<String>,
    pub cwd: PathBuf,
}

#[derive(Clone, Debug)]
pub enum DetailState { Loading(u64), Ready(Details) }

/// Details of one row id, keyed by scope, at one workspace and harness.
type DetailsByRow = HashMap<String, Vec<(Option<String>, DetailState)>>;

/// The shared preview/run surface: at most one action is planned or running.
#[derive(Default)]
pub struct ActionState {
    /// The id of the planned or running action; results from another id are ignored.
    pub id: u64,
    pub error: Option<String>,
    pub preview: Option<Preview>,
    /// The command shown while it runs.
    pub running: Option<String>,
    pub outcome: Option<Outcome>,
    /// The row whose cached details the preview discloses; only that entry's warnings show.
    pub origin: Option<DetailKey>,
}

/// Native catalog action form: omp marketplace source or an exact Antigravity plugin ID.
#[derive(Clone, Debug, Default)]
pub struct Marketplace {
    pub open: Option<&'static str>,
    pub source: String,
    pub error: Option<String>,
}

/// The scope an Install asks for before anything is previewed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope { #[default] Project, User }

impl Scope {
    pub const ALL: [Self; 2] = [Self::Project, Self::User];
    pub fn label(self) -> &'static str {
        match self { Self::Project => "Project (this workspace)", Self::User => "User (every project)" }
    }
    pub fn value(self) -> &'static str {
        match self { Self::Project => "project", Self::User => "user" }
    }
}

/// An Install waiting for its scope choice; nothing is planned until it is submitted.
#[derive(Clone, Debug)]
pub struct Pending {
    pub action: Action,
    pub scope: Scope,
}

#[derive(Default)]
pub struct Plugins {
    pub cwd: PathBuf,
    slots: [Slot; HARNESSES.len()],
    /// Last catalog fetch stamp handed out; each running fetch keeps its own.
    stamp: u64,
    fetches: HashMap<Key, u64>,
    catalogs: HashMap<Key, Catalogs>,
    open: HashMap<(Key, String), usize>,
    pub filters: Filters,
    /// Per harness and workspace: row id -> (scope, details).
    details: HashMap<&'static str, Vec<(PathBuf, DetailsByRow)>>,
    /// Last action id handed out.
    next_action: u64,
    /// Last details request stamp handed out; a completion must carry the current one.
    detail_stamp: u64,
    /// Workspace the running action was confirmed in.
    running_cwd: Option<PathBuf>,
    /// The row whose details are open.
    pub opened: Option<DetailKey>,
    pub action: ActionState,
    pub marketplace: Marketplace,
    /// An Install choosing its scope before it is previewed.
    pub pending: Option<Pending>,
}

impl Plugins {
    pub fn slot(&self, id: &str) -> Option<&Slot> { index(id).map(|index| &self.slots[index]) }

    pub fn agy_ready(&self) -> bool {
        self.slot(AGY).and_then(|slot| slot.installed.as_ref()).is_some_and(|listing| listing.notices.is_empty())
    }

    fn key(&self, id: &str, cwd: &Path) -> Option<Key> { Some((*HARNESSES.get(index(id)?)?, cwd.to_path_buf())) }

    pub fn catalogs(&self, id: &str, cwd: &Path) -> Option<&Catalogs> { self.catalogs.get(&self.key(id, cwd)?) }

    /// The stamp of the catalog fetch running for a harness and workspace.
    pub fn fetch(&self, id: &str, cwd: &Path) -> Option<u64> { self.fetches.get(&self.key(id, cwd)?).copied() }

    /// Whether a catalog fetch for the shown workspace is still running.
    pub fn fetching(&self, id: &str) -> bool { self.fetch(id, &self.cwd).is_some() }

    /// The cached catalogs for a harness at the workspace the page shows.
    pub fn shown_catalogs(&self, id: &str) -> Option<&Catalogs> { self.catalogs(id, &self.cwd) }

    /// How many rows an expanded catalog shows in this workspace, or `None` while collapsed.
    pub fn shown(&self, id: &str, catalog: &str) -> Option<usize> { self.open.get(&(self.key(id, &self.cwd)?, catalog.to_owned())).copied() }

    /// A current installed listing with its search haystacks, if it was read.
    pub fn installed_search(&self, id: &str) -> Option<(&Listing, &[String])> {
        let slot = self.slot(id)?;
        Some((slot.installed.as_ref()?, &slot.search))
    }

    /// A catalog group at the shown workspace and its search haystacks.
    pub fn catalog_search(&self, id: &str, catalog: &str) -> Option<(&Group, &[String])> {
        self.shown_catalogs(id)?.groups.iter().find(|group| group.name == catalog).map(|group| (group, group.search.as_slice()))
    }

    /// Every catalog name the installed or loaded rows mention in this workspace.
    pub fn catalog_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for id in HARNESSES {
            if let Some((listing, _)) = self.installed_search(id) {
                names.extend(listing.rows.iter().filter_map(|plugin| plugin.catalog.clone()));
            }
            if let Some(catalogs) = self.shown_catalogs(id) {
                names.extend(catalogs.groups.iter().map(|group| group.name.clone()));
            }
        }
        names.into_iter().collect()
    }

    /// The details key of a row at the shown workspace.
    pub fn detail_key(&self, id: &str, plugin: &Plugin) -> DetailKey {
        let harness = HARNESSES.get(index(id).unwrap_or(0)).copied().unwrap_or("");
        DetailKey { harness, id: plugin.id.clone(), scope: plugin.scope.clone(), cwd: self.cwd.clone() }
    }

    fn details_at(&self, harness: &'static str, cwd: &Path) -> Option<&DetailsByRow> {
        self.details.get(harness)?.iter().find(|(at, _)| at == cwd).map(|(_, rows)| rows)
    }

    fn details_rows(&mut self, harness: &'static str, cwd: &Path) -> &mut DetailsByRow {
        let entries = self.details.entry(harness).or_default();
        let index = match entries.iter().position(|(at, _)| at == cwd) {
            Some(index) => index,
            None => { entries.push((cwd.to_path_buf(), DetailsByRow::new())); entries.len() - 1 }
        };
        &mut entries[index].1
    }

    fn action_id(&mut self) -> u64 { self.next_action += 1; self.next_action }

    pub fn detail(&self, key: &DetailKey) -> Option<&DetailState> {
        let rows = self.details_at(key.harness, &key.cwd)?;
        rows.get(key.id.as_str())?.iter().find(|(scope, _)| scope == &key.scope).map(|(_, state)| state)
    }

    /// The cached details of an action's plugin at the shown workspace first, so a
    /// preview can disclose the bundle's warnings before anything runs.
    pub fn details_of(&self, action: &Action) -> Option<&Details> {
        let harness = *HARNESSES.get(index(&action.harness)?)?;
        let entries = self.details.get(harness)?;
        entries.iter().find(|(entry, _)| entry.as_path() == self.cwd.as_path()).map(|(_, rows)| rows)
            .and_then(|rows| cached(rows, action))
            .or_else(|| entries.iter().find_map(|(_, rows)| cached(rows, action)))
    }

    /// Whether a row was inspected and its bundle lists a component of this kind.
    pub fn has_component(&self, id: &str, plugin: &Plugin, kind: ComponentKind) -> Option<bool> {
        if let Some(details) = &plugin.native_details {
            return details.components.as_ref().ok().map(|components| components.iter().any(|component| component.kind == kind));
        }
        let harness = HARNESSES.get(index(id)?)?;
        let rows = self.details_at(harness, &self.cwd)?;
        let entries = rows.get(plugin.id.as_str())?;
        let (_, state) = entries.iter().find(|(scope, _)| scope.as_deref() == plugin.scope.as_deref())?;
        match state {
            DetailState::Ready(details) => match &details.components {
                Ok(components) => Some(components.iter().any(|component| component.kind == kind)),
                Err(_) => None,
            },
            DetailState::Loading(_) => None,
        }
    }

    /// The stamp of the details request still loading for a row, if any.
    pub fn detail_stamp(&self, key: &DetailKey) -> Option<u64> {
        match self.detail(key)? {
            DetailState::Loading(stamp) => Some(*stamp),
            DetailState::Ready(_) => None,
        }
    }

    /// The cached details of the exact row a preview was planned from.
    pub fn origin_details(&self, origin: &DetailKey) -> Option<&Details> {
        match self.detail(origin)? {
            DetailState::Ready(details) => Some(details),
            DetailState::Loading(_) => None,
        }
    }

    /// Finds a plugin in this workspace's installed or loaded catalog rows.
    pub fn find(&self, id: &str, plugin_id: &str, scope: Option<&str>) -> Option<Plugin> {
        let same = |plugin: &&Plugin| plugin.id == plugin_id && plugin.scope.as_deref() == scope;
        if let Some((listing, _)) = self.installed_search(id) {
            if let Some(plugin) = listing.rows.iter().find(same) { return Some(plugin.clone()); }
        }
        self.shown_catalogs(id)?.groups.iter().flat_map(|group| group.rows.iter()).find(same).cloned()
    }

    /// Whether a row passes the state, catalog, component and search filters.
    pub fn visible(&self, id: &str, plugin: &Plugin, haystack: &str, query: &str) -> bool {
        if !self.filters.row(plugin) || !haystack.contains(query) { return false; }
        self.filters.component.is_none_or(|kind| self.has_component(id, plugin, kind) == Some(true))
    }

    /// Whether any filter or the search narrows the gallery.
    pub fn narrowing(&self, query: &str) -> bool { !query.is_empty() || self.filters.any() }
}

pub fn index(id: &str) -> Option<usize> { HARNESSES.iter().position(|harness| *harness == id) }

/// The cached details of one row in a workspace's cache.
fn cached<'a>(rows: &'a DetailsByRow, action: &Action) -> Option<&'a Details> {
    let row = rows.get(action.target.as_str())?;
    let (_, state) = row.iter().find(|(scope, _)| scope.as_deref() == action.scope.as_deref()).or_else(|| row.first())?;
    match state {
        DetailState::Ready(details) => Some(details),
        DetailState::Loading(_) => None,
    }
}

/// Whether a harness's plugin actions ask for a scope instead of acting user-wide.
pub fn scoped(harness: &str) -> bool { !matches!(harness, CODEX | AGY) }

/// The action a plugin's native capability plans. Install leaves the scope to the
/// chooser where the harness has scopes; Codex actions are always user-wide.
pub fn action_for(harness: &str, plugin: &Plugin, kind: ActionKind) -> Action {
    let scope = match (kind, scoped(harness)) {
        (ActionKind::Install, true) => None,
        (_, false) => Some("user".to_owned()),
        (_, true) => plugin.scope.clone(),
    };
    Action { harness: harness.to_owned(), kind, target: plugin.id.clone(), scope }
}

/// Restarts the local installed listing per harness. Every refresh invalidates
/// the harness's previous result and stamps its completion, so an older success
/// or failure can never overwrite a newer one. Available catalogs are never
/// fetched here; a cached catalog for the workspace is shown as it is.
pub fn refresh(app: &mut App) -> Task<Message> {
    let cwd = app.shell.workspace.cwd.clone();
    let plugins = &mut app.tools_mut().plugins;
    plugins.cwd.clone_from(&cwd);
    restart(app, cwd)
}

/// The Refresh button reloads installed listings and this workspace's catalogs,
/// but only for harnesses whose catalogs were loaded or loading here. A new
/// fetch replaces a running one, so the older result is dropped.
pub fn refetch(app: &mut App) -> Task<Message> {
    let cwd = app.shell.workspace.cwd.clone();
    let plugins = &mut app.tools_mut().plugins;
    plugins.cwd.clone_from(&cwd);
    let loaded: Vec<&'static str> = HARNESSES.into_iter().filter(|id| {
        let key = (*id, cwd.clone());
        plugins.catalogs.remove(&key).is_some() | plugins.fetches.contains_key(&key)
    }).collect();
    plugins.open.retain(|((id, at), _), _| *at != cwd || !loaded.contains(id));
    let installed = restart(app, cwd);
    Task::batch([installed, Task::batch(loaded.into_iter().map(|id| load(app, id)))])
}

fn restart(app: &mut App, cwd: PathBuf) -> Task<Message> {
    let programs = HARNESSES.map(|id| (id != AGY || app.services.harnesses.get(id).is_some()).then(|| app.services.harnesses.program(id)));
    let plugins = &mut app.tools_mut().plugins;
    let tasks = plugins.slots.iter_mut().zip(programs).zip(HARNESSES).map(|((slot, program), id)| {
        slot.generation += 1;
        slot.loading = true;
        slot.installed = None;
        slot.search.clear();
        let (generation, cwd) = (slot.generation, cwd.clone());
        Task::perform(async move {
            match program {
                Some(program) => harness::installed(id, &program, &cwd).await,
                None => Listing { notices: vec!["Antigravity is unavailable on this machine.".into()], ..Listing::default() },
            }
        }, move |listing| Message::from(Msg::PluginsListed(id, generation, listing)))
    });
    Task::batch(tasks)
}

pub fn listed(app: &mut App, id: &str, generation: u64, listing: Listing) -> Task<Message> {
    let Some(index) = index(id) else { return Task::none() };
    {
        let slot = &mut app.tools_mut().plugins.slots[index];
        if slot.generation != generation { return Task::none() }
        slot.loading = false;
        slot.search = listing.rows.iter().map(hay).collect();
        slot.installed = Some(listing);
    }
    let harness = HARNESSES[index];
    settle_opened(app, harness);
    reread_opened(app, harness)
}

/// Drops an opened panel whose row the loaded data no longer contains, once nothing else is still loading.
fn settle_opened(app: &mut App, harness: &'static str) {
    let plugins = &mut app.tools_mut().plugins;
    let fetching = plugins.fetching(harness);
    let Some(opened) = plugins.opened.clone() else { return };
    if opened.harness != harness || opened.cwd != plugins.cwd || plugins.detail(&opened).is_some() { return }
    if !fetching && plugins.find(harness, &opened.id, opened.scope.as_deref()).is_none() { plugins.opened = None; }
}

/// Reads the opened row's details again after a refresh dropped its cache.
fn reread_opened(app: &mut App, harness: &'static str) -> Task<Message> {
    let plugins = &app.tools().plugins;
    let Some(opened) = plugins.opened.clone() else { return Task::none() };
    if opened.harness != harness || opened.cwd != plugins.cwd || plugins.detail(&opened).is_some() { return Task::none() }
    let Some(plugin) = plugins.find(harness, &opened.id, opened.scope.as_deref()) else { return Task::none() };
    request_details(app, harness, plugin)
}

/// Stamps and starts one details read, replacing a loading entry for that row.
fn request_details(app: &mut App, id: &'static str, plugin: Plugin) -> Task<Message> {
    if plugin.native_details.is_some() { return Task::none() }
    let key = app.tools().plugins.detail_key(id, &plugin);
    let stamp = {
        let plugins = &mut app.tools_mut().plugins;
        plugins.detail_stamp += 1;
        let stamp = plugins.detail_stamp;
        let (cwd, row, scope) = (key.cwd.clone(), key.id.clone(), key.scope.clone());
        let entries = plugins.details_rows(key.harness, &cwd).entry(row).or_default();
        match entries.iter_mut().find(|(at, _)| at == &scope) {
            Some((_, state)) => *state = DetailState::Loading(stamp),
            None => entries.push((scope, DetailState::Loading(stamp))),
        }
        stamp
    };
    let fetched = key.clone();
    Task::perform(async move { harness::details(id, &plugin).await }, move |details| Message::from(Msg::PluginsDetailsLoaded(fetched, stamp, details)))
}

/// Downloads one harness's available catalog for the current workspace.
pub fn load(app: &mut App, id: &'static str) -> Task<Message> {
    if id == AGY || index(id).is_none() { return Task::none() }
    let program = app.services.harnesses.program(id);
    let plugins = &mut app.tools_mut().plugins;
    let cwd = plugins.cwd.clone();
    plugins.stamp += 1;
    let stamp = plugins.stamp;
    plugins.fetches.insert((id, cwd.clone()), stamp);
    let fetched = cwd.clone();
    Task::perform(async move { harness::available(id, &program, &fetched).await }, move |listing| Message::from(Msg::PluginsCatalogs(id, stamp, cwd, listing)))
}

/// Caches a catalog result unless a newer fetch for its harness and workspace replaced it.
pub fn catalogs(app: &mut App, id: &'static str, stamp: u64, cwd: PathBuf, listing: Listing) {
    let plugins = &mut app.tools_mut().plugins;
    let key = (id, cwd);
    if plugins.fetches.get(&key) != Some(&stamp) { return }
    plugins.fetches.remove(&key);
    plugins.catalogs.insert(key.clone(), Catalogs::read(listing));
    if plugins.opened.as_ref().is_some_and(|opened| opened.harness == id && opened.cwd == key.1 && plugins.detail(opened).is_none() && plugins.find(id, &opened.id, opened.scope.as_deref()).is_none()) {
        plugins.opened = None;
    }
}

pub fn toggle(app: &mut App, id: &'static str, catalog: &str) {
    let plugins = &mut app.tools_mut().plugins;
    let key = ((id, plugins.cwd.clone()), catalog.to_owned());
    if plugins.open.remove(&key).is_none() { plugins.open.insert(key, PAGE); }
}

pub fn more(app: &mut App, id: &'static str, catalog: &str) {
    let plugins = &mut app.tools_mut().plugins;
    let key = ((id, plugins.cwd.clone()), catalog.to_owned());
    *plugins.open.entry(key).or_insert(PAGE) += PAGE;
}

pub fn filter_harness(app: &mut App, harness: Option<String>) { app.tools_mut().plugins.filters.harness = harness; }
pub fn filter_state(app: &mut App, state: StateFilter) { app.tools_mut().plugins.filters.state = state; }
pub fn filter_catalog(app: &mut App, catalog: Option<String>) { app.tools_mut().plugins.filters.catalog = catalog; }
pub fn filter_component(app: &mut App, kind: Option<ComponentKind>) { app.tools_mut().plugins.filters.component = kind; }

/// Opens or closes a row's details. The first open reads `details()` once per
/// (harness, id, scope, workspace); later opens reuse the cached result.
pub fn toggle_details(app: &mut App, id: &'static str, plugin_id: String, scope: Option<String>) -> Task<Message> {
    let Some(plugin) = app.tools().plugins.find(id, &plugin_id, scope.as_deref()) else { return Task::none() };
    let key = app.tools().plugins.detail_key(id, &plugin);
    let plugins = &mut app.tools_mut().plugins;
    if plugins.opened.as_ref() == Some(&key) {
        plugins.opened = None;
        return Task::none();
    }
    plugins.opened = Some(key.clone());
    if plugins.detail(&key).is_some() { return Task::none(); }
    request_details(app, id, plugin)
}

/// Accepts a details read only while its stamped request is still the loading entry.
pub fn details_loaded(app: &mut App, key: DetailKey, stamp: u64, details: Details) {
    let cwd = key.cwd.clone();
    let plugins = &mut app.tools_mut().plugins;
    let Some(entries) = plugins.details_rows(key.harness, &cwd).get_mut(key.id.as_str()) else { return };
    let Some((_, state)) = entries.iter_mut().find(|(scope, _)| scope == &key.scope) else { return };
    if matches!(state, DetailState::Loading(current) if *current == stamp) { *state = DetailState::Ready(details); }
}

/// The program an action for a harness runs: omp's updater-managed binary, or the adapter's.
fn program(app: &App, harness: &str) -> PathBuf {
    if harness == OMP { app.services.omp_program.path().to_path_buf() } else { app.services.harnesses.program(harness) }
}

pub fn marketplace_open(app: &mut App, id: &'static str) {
    let state = &app.tools().plugins;
    if !matches!(id, OMP | AGY) || state.action.running.is_some() || (id == AGY && !state.agy_ready()) { return }
    let plugins = &mut app.tools_mut().plugins;
    plugins.marketplace = Marketplace { open: Some(id), ..Marketplace::default() };
    plugins.pending = None;
    plugins.action = ActionState::default();
}

pub fn marketplace_source(app: &mut App, source: String) {
    let plugins = &mut app.tools_mut().plugins;
    plugins.marketplace.source = source;
    plugins.marketplace.error = None;
}

/// Previews the typed catalog action without running it.
pub fn marketplace_submit(app: &mut App) -> Task<Message> {
    if app.tools().plugins.action.running.is_some() { return Task::none() }
    let form = &app.tools().plugins.marketplace;
    let Some(id) = form.open else { return Task::none() };
    let target = form.source.trim().to_owned();
    let cwd = app.tools().plugins.cwd.clone();
    let (kind, scope) = if id == AGY { (ActionKind::Install, Some("user".into())) } else { (ActionKind::AddMarketplace, None) };
    let action = Action { harness: id.to_owned(), kind, target, scope };
    let preview = harness::preview(action, &program(app, id), &cwd);
    let plugins = &mut app.tools_mut().plugins;
    match preview {
        Ok(preview) => {
            let id = plugins.action_id();
            plugins.marketplace = Marketplace::default();
            plugins.action = ActionState { id, preview: Some(preview), ..ActionState::default() };
        }
        Err(error) => plugins.marketplace.error = Some(error),
    }
    Task::none()
}

/// Opens the scope choice for an Install; nothing is previewed until it is submitted.
pub fn scope_open(app: &mut App, action: Action) {
    if app.tools().plugins.action.running.is_some() { return }
    let plugins = &mut app.tools_mut().plugins;
    plugins.marketplace = Marketplace::default();
    plugins.action = ActionState::default();
    plugins.pending = Some(Pending { action, scope: Scope::Project });
}

pub fn scope_pick(app: &mut App, scope: Scope) {
    if let Some(pending) = &mut app.tools_mut().plugins.pending { pending.scope = scope }
}

/// Previews the Install with the chosen scope.
pub fn scope_submit(app: &mut App) {
    let Some(mut pending) = app.tools_mut().plugins.pending.take() else { return };
    pending.action.scope = Some(pending.scope.value().to_owned());
    preview(app, pending.action);
}

/// Plans a native action from a capability and shows its preview. A preview
/// that cannot be planned replaces any earlier preview or result with its error.
pub fn preview(app: &mut App, action: Action) {
    if app.tools().plugins.action.running.is_some() { return }
    let cwd = app.tools().plugins.cwd.clone();
    let origin = origin_of(&app.tools().plugins, &action);
    let row = if action.harness == AGY && action.kind != ActionKind::Install {
        app.tools().plugins.find(AGY, &action.target, action.scope.as_deref())
    } else { None };
    let planned = harness::preview_with_row(action.clone(), &program(app, &action.harness), &cwd, row);
    let plugins = &mut app.tools_mut().plugins;
    plugins.marketplace = Marketplace::default();
    plugins.pending = None;
    match planned {
        Ok(preview) => {
            let id = plugins.action_id();
            plugins.action = ActionState { id, preview: Some(preview), origin, ..ActionState::default() };
        }
        Err(error) => plugins.action = ActionState { error: Some(error), ..ActionState::default() },
    }
}

/// The open details panel a planned action was issued from, so only its cached warnings show.
fn origin_of(plugins: &Plugins, action: &Action) -> Option<DetailKey> {
    plugins.opened.as_ref().filter(|key| {
        key.harness == action.harness && key.cwd == plugins.cwd && key.id == action.target
            && action.scope.as_ref().is_none_or(|scope| key.scope.as_ref() == Some(scope))
    }).cloned()
}

/// Cancels the form, scope choice or preview without running anything.
pub fn cancel(app: &mut App) {
    let plugins = &mut app.tools_mut().plugins;
    plugins.marketplace = Marketplace::default();
    plugins.pending = None;
    if plugins.action.running.is_none() {
        plugins.action.preview = None;
        plugins.action.error = None;
    }
}

/// Runs the planned action (no shell) and keeps its result.
pub fn confirm(app: &mut App, id: u64) -> Task<Message> {
    let live = app.shell.workspace.cwd.clone();
    let agy_program = app.tools().plugins.action.preview.as_ref().filter(|preview| preview.action().harness == AGY)
        .map(|_| harness::agy_executable(&program(app, AGY)));
    let plugins = &mut app.tools_mut().plugins;
    if plugins.action.running.is_some() || plugins.action.id != id { return Task::none() }
    let Some(preview) = plugins.action.preview.take() else { return Task::none() };
    if preview.cwd() != live.as_path() {
        plugins.action.error = Some("The workspace changed while the action was planned. Plan it again.".to_owned());
        return Task::none();
    }
    if agy_program.is_some_and(|program| program.as_deref() != Ok(preview.program())) {
        plugins.action.error = Some("The Antigravity executable changed. Plan the action again.".into());
        return Task::none();
    }
    plugins.action.running = Some(preview.command());
    plugins.running_cwd = Some(live);
    Task::perform(harness::run(preview), move |outcome| Message::from(Msg::PluginsRan(id, outcome)))
}

/// Shows the result, then reloads the installed listings and the acting harness's
/// catalogs from native state so the CTA never leaves the gallery claiming stale
/// state. A harness without scopes (Codex) reloads its catalogs only where this
/// workspace had already loaded or was loading them, so a run never starts the
/// remote catalog download. The acted plugin's cached details are dropped, so its
/// components and state are read again on the next open.
pub fn ran(app: &mut App, id: u64, outcome: Outcome) -> Task<Message> {
    let live = app.shell.workspace.cwd.clone();
    let acting = index(&outcome.action.harness).and_then(|index| HARNESSES.get(index).copied());
    let target = outcome.action.target.clone();
    let mut reload = true;
    {
        let plugins = &mut app.tools_mut().plugins;
        if plugins.action.running.is_none() || plugins.action.id != id { return Task::none() }
        plugins.action.running = None;
        plugins.action.outcome = Some(outcome);
        plugins.marketplace = Marketplace::default();
        plugins.pending = None;
        let old = plugins.running_cwd.take().unwrap_or_else(|| live.clone());
        if let Some(harness) = acting {
            reload = scoped(harness)
                || plugins.catalogs.contains_key(&(harness, live.clone()))
                || plugins.fetches.contains_key(&(harness, live.clone()));
            if let Some(entries) = plugins.details.get_mut(harness) {
                for (at, rows) in entries.iter_mut() {
                    if at.as_path() == live.as_path() || at.as_path() == old.as_path() { rows.remove(&target); }
                }
            }
            if let Some(key) = plugins.opened.as_mut() {
                // Kept open: the refreshed listing re-reads the row's details.
                if key.harness == harness && key.id == target && (key.cwd == live || key.cwd == old) { key.cwd = live.clone(); }
            }
            for cwd in [live.clone(), old] {
                plugins.catalogs.remove(&(harness, cwd.clone()));
                plugins.fetches.remove(&(harness, cwd.clone()));
                plugins.open.retain(|((id, at), _), _| *id != harness || *at != cwd);
            }
        }
        plugins.cwd = live.clone();
    }
    let installed = restart(app, live);
    match acting {
        Some(harness) if reload => Task::batch([installed, load(app, harness)]),
        _ => installed,
    }
}

pub fn done(app: &mut App) {
    let plugins = &mut app.tools_mut().plugins;
    plugins.action = ActionState::default();
    plugins.marketplace = Marketplace::default();
    plugins.pending = None;
}

pub fn cwd_changed(app: &mut App) -> Task<Message> {
    {
        let plugins = &mut app.tools_mut().plugins;
        plugins.action.preview = None;
        plugins.action.error = None;
        plugins.pending = None;
    }
    if app.tools().section != Section::Plugins { return Task::none() }
    refresh(app)
}
