//! The harnesses the runtime can route sessions to.

use std::path::PathBuf;
use std::sync::Arc;

use loa_contracts::harness::{Adapter, Availability, AvailabilityStatus, HarnessTraits};

/// One harness as the picker and the Harnesses tab list it.
pub struct Harness {
    /// Harness id, e.g. `omp`; its adapter's [`Adapter::harness`].
    pub id: String,
    pub label: String,
    pub adapter: Arc<dyn Adapter>,
    /// Its probe found it ready.
    pub available: bool,
    /// Why it can't run, or what the probe found.
    pub detail: Option<String>,
    /// Executable passed in `SessionConfig::executable`; `None` runs the adapter's default.
    pub executable: Option<PathBuf>,
    /// The executable `[harness.executables]` names instead of the default.
    pub configured: Option<PathBuf>,
    /// What the last probe found; `None` until it answers.
    pub availability: Option<Availability>,
    pub traits: HarnessTraits,
    /// What runs when nothing is configured (the server URL of a server harness).
    pub program: &'static str,
}

/// Every harness the runtime knows, in display order.
#[derive(Default)]
pub struct Harnesses {
    pub list: Vec<Harness>,
}

impl Harnesses {
    /// Lists `harness`, replacing the entry with its id.
    pub fn add(&mut self, harness: Harness) {
        match self.list.iter_mut().find(|listed| listed.id == harness.id) {
            Some(listed) => *listed = harness,
            None => self.list.push(harness),
        }
    }

    /// Records what harness `id`'s probe found.
    pub fn set_availability(&mut self, id: &str, availability: Availability) {
        let Some(harness) = self.list.iter_mut().find(|harness| harness.id == id) else { return };
        if availability.status != AvailabilityStatus::Unknown {
            harness.available = availability.is_ready();
            harness.executable.clone_from(&availability.executable);
        }
        harness.detail.clone_from(&availability.detail);
        harness.availability = Some(availability);
    }

    /// The adapter of harness `id`, runnable or not.
    pub fn adapter(&self, id: &str) -> Option<Arc<dyn Adapter>> {
        self.get(id).map(|harness| Arc::clone(&harness.adapter))
    }

    /// The adapter of harness `id` when it can start sessions here.
    pub fn runnable(&self, id: &str) -> Option<Arc<dyn Adapter>> {
        self.get(id).filter(|harness| harness.available).map(|harness| Arc::clone(&harness.adapter))
    }

    pub fn get(&self, id: &str) -> Option<&Harness> {
        self.list.iter().find(|harness| harness.id == id)
    }

    /// What the app asks of harness `id`; the defaults for one it doesn't know.
    pub fn traits(&self, id: &str) -> HarnessTraits {
        self.get(id).map(|harness| harness.traits).unwrap_or_default()
    }

    /// Label of the harness with this id, or the id itself.
    pub fn label<'a>(&'a self, id: &'a str) -> &'a str {
        self.get(id).map_or(id, |harness| harness.label.as_str())
    }

    /// The harness with model roles (omp); empty when none is compiled in.
    pub fn roles_id(&self) -> &str {
        self.list.iter().find(|harness| harness.traits.has_roles).map_or("", |harness| harness.id.as_str())
    }

    /// The first harness with model roles when it can run, else the first that can.
    pub fn default_id(&self) -> Option<String> {
        let available = || self.list.iter().filter(|harness| harness.available);
        available().find(|harness| harness.traits.has_roles).or_else(|| available().next()).map(|harness| harness.id.clone())
    }
}
