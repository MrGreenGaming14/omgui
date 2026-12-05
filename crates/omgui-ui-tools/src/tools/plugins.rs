use crate::tools::StateAccess as _;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use iced::Task;
use omgui_harness::plugins as harness;
use omgui_harness::plugins::{Listing, Plugin};

use super::{Msg, Section};
use omgui_ui_core::app::{App, Message};

/// Harnesses #611 lists read-only plugin inventories for.
pub const HARNESSES: [&str; 3] = ["codex", "claude", "omp"];
/// Rows one expanded catalog shows before offering more.
pub const PAGE: usize = 50;
/// Catalog groups that hold plugins without a catalog name.
const OTHER: &str = "Other";

#[derive(Clone, Debug, Default)]
pub struct Slot {
    pub generation: u64,
    pub loading: bool,
    pub installed: Option<Listing>,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub name: String,
    pub rows: Vec<Plugin>,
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
            rows.sort_by(|a, b| a.name.cmp(&b.name));
            Group { name, rows }
        }).collect();
        Self { groups, notices: listing.notices }
    }

    pub fn total(&self) -> usize { self.groups.iter().map(|group| group.rows.len()).sum() }
}

/// A harness and the workspace its catalogs were read for.
type Key = (&'static str, PathBuf);

#[derive(Clone, Debug, Default)]
pub struct Plugins {
    pub cwd: PathBuf,
    slots: [Slot; 3],
    /// Last catalog fetch stamp handed out; each running fetch keeps its own.
    stamp: u64,
    fetches: HashMap<Key, u64>,
    catalogs: HashMap<Key, Catalogs>,
    open: HashMap<(Key, String), usize>,
}

impl Plugins {
    pub fn slot(&self, id: &str) -> Option<&Slot> { index(id).map(|index| &self.slots[index]) }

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
}

pub fn index(id: &str) -> Option<usize> { HARNESSES.iter().position(|harness| *harness == id) }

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
    let programs: [PathBuf; 3] = HARNESSES.map(|id| app.services.harnesses.program(id));
    let plugins = &mut app.tools_mut().plugins;
    let tasks = plugins.slots.iter_mut().zip(programs).zip(HARNESSES).map(|((slot, program), id)| {
        slot.generation += 1;
        slot.loading = true;
        slot.installed = None;
        let (generation, cwd) = (slot.generation, cwd.clone());
        Task::perform(async move { harness::installed(id, &program, &cwd).await }, move |listing| Message::from(Msg::PluginsListed(id, generation, listing)))
    });
    Task::batch(tasks)
}

pub fn listed(app: &mut App, id: &str, generation: u64, listing: Listing) {
    let Some(slot) = index(id).and_then(|index| app.tools_mut().plugins.slots.get_mut(index)) else { return };
    if slot.generation != generation { return }
    slot.loading = false;
    slot.installed = Some(listing);
}

/// Downloads one harness's available catalog for the current workspace.
pub fn load(app: &mut App, id: &'static str) -> Task<Message> {
    if index(id).is_none() { return Task::none() }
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
    plugins.catalogs.insert(key, Catalogs::read(listing));
}

pub fn toggle(app: &mut App, id: &'static str, catalog: &str) {
    let plugins = &mut app.tools_mut().plugins;
    let key = ((id, plugins.cwd.clone()), catalog.to_owned());
    if plugins.open.remove(&key).is_none() { plugins.open.insert(key, PAGE); }
}

pub fn more(app: &mut App, id: &'static str, catalog: &str) {
    let plugins = &mut app.tools_mut().plugins;
    if let Some(shown) = plugins.open.get_mut(&((id, plugins.cwd.clone()), catalog.to_owned())) { *shown += PAGE }
}

pub fn cwd_changed(app: &mut App) -> Task<Message> {
    if app.tools().section != Section::Plugins { return Task::none() }
    refresh(app)
}
