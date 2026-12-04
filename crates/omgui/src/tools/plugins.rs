use crate::tools::StateAccess as _;
use std::path::PathBuf;

use iced::Task;
use omgui_harness::plugins as catalog;

use super::{Msg, Section};
use crate::app::{App, Message};

/// Harnesses #611 lists read-only plugin inventories for.
pub(crate) const HARNESSES: [&str; 3] = ["codex", "claude", "omp"];

#[derive(Clone, Debug, Default)]
pub(crate) struct Slot {
    pub(crate) generation: u64,
    pub(crate) loading: bool,
    pub(crate) inventory: Option<catalog::Inventory>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Plugins {
    pub(crate) cwd: PathBuf,
    slots: [Slot; 3],
}

impl Plugins {
    pub(crate) fn slot(&self, id: &str) -> Option<&Slot> { index(id).map(|index| &self.slots[index]) }
}

fn index(id: &str) -> Option<usize> { HARNESSES.iter().position(|harness| *harness == id) }

/// Starts one independent listing per harness. Every refresh invalidates the
/// harness's previous result and stamps its completion, so an older success or
/// failure can never overwrite a newer one.
pub(crate) fn refresh(app: &mut App) -> Task<Message> {
    let cwd = app.shell.workspace.cwd.clone();
    let programs: [PathBuf; 3] = HARNESSES.map(|id| app.services.harnesses.program(id));
    let plugins = &mut app.tools_mut().plugins;
    plugins.cwd.clone_from(&cwd);
    let tasks = plugins.slots.iter_mut().zip(programs).zip(HARNESSES).map(|((slot, program), id)| {
        slot.generation += 1;
        slot.loading = true;
        slot.inventory = None;
        let (generation, cwd) = (slot.generation, cwd.clone());
        Task::perform(async move { catalog::list(id, &program, &cwd).await }, move |inventory| Message::from(Msg::PluginsListed(id, generation, inventory)))
    });
    Task::batch(tasks)
}

pub(crate) fn listed(app: &mut App, id: &str, generation: u64, inventory: catalog::Inventory) {
    let Some(slot) = index(id).and_then(|index| app.tools_mut().plugins.slots.get_mut(index)) else { return };
    if slot.generation != generation { return }
    slot.loading = false;
    slot.inventory = Some(inventory);
}

pub(crate) fn cwd_changed(app: &mut App) -> Task<Message> {
    if app.tools().section != Section::Plugins { return Task::none() }
    refresh(app)
}

