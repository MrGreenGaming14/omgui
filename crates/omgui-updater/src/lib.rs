pub mod attest;
mod electron;
mod platform;
mod feeds;
pub mod gates;
mod handoff;
pub mod model;
pub mod omp;
pub mod peers;
mod service;
mod stage;
mod unpack;

pub use platform::ELECTRON_RELEASE_SUPPORTED;
pub use handoff::{APP, HANDOFF_ENV, app_handoff};
pub use service::{LaunchLease, TurnGate, Updater, UpdaterConfig, default_products};
pub use stage::parse_public_key;

use crate::model::{GateReport, HeldUpdate, HoldChoice, ProductKind};
use omgui_util_api::error::Result;
use omgui_util::fs::{read_json, write_json_atomic};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Feed {
    GitHub { owner: String, repo: String },
    Npm { package: String },
    Manifest { url: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installed {
    Running(Version),
    Executable(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gates {
    None,
    Changelog,
    Omp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Product {
    pub id: String,
    pub label: String,
    pub kind: ProductKind,
    pub feed: Feed,
    pub prereleases: bool,
    pub asset: Option<String>,
    pub installed: Installed,
    pub executable: Option<String>,
    pub gates: Gates,
    pub attesters: Vec<attest::Attester>,
}

impl Product {
    pub fn harness_id(&self) -> Option<&str> {
        match &self.kind {
            ProductKind::App => None,
            ProductKind::Omp => Some("omp"),
            ProductKind::Harness(id) => Some(id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwapOutcome {
    Deferred,
    AlreadyActive,
    Swapped { from: Option<Version>, to: Version },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct UpdaterState {
    pins: BTreeMap<String, Version>,
    held: BTreeMap<String, HeldUpdate>,
    waits: BTreeMap<String, Version>,
    last_check_unix: BTreeMap<String, u64>,
    pending_swap: BTreeMap<String, Version>,
    reports: BTreeMap<String, GateReport>,
}

impl UpdaterState {
    fn load(root: &Path, app: Option<&Version>) -> Result<Self> {
        let mut state: Self = read_json(&root.join("state.json"))?.unwrap_or_default();
        state.forget_stale_gates(app);
        Ok(state)
    }

    fn forget_stale_gates(&mut self, app: Option<&Version>) {
        let current = |r: &GateReport| r.gated_by.as_ref() == app;
        self.reports.retain(|_, r| current(r));
        self.held.retain(|_, h| current(&h.report));
    }

    fn supersede_hold(&mut self, product: &str, offered: &Version) {
        if self.held.get(product).is_some_and(|h| h.version < *offered) {
            self.held.remove(product);
        }
    }

    fn save(&self, root: &Path) -> Result<()> {
        write_json_atomic(&root.join("state.json"), self)
    }

    fn record(&mut self, report: &GateReport, now_unix: u64) {
        let product = report.product.clone();
        if report.is_clean() {
            self.held.remove(&product);
            self.pending_swap.insert(product, report.to.clone());
            return;
        }
        if self.pending_swap.get(&product) == Some(&report.to) {
            self.pending_swap.remove(&product);
        }
        self.held.insert(product, HeldUpdate { version: report.to.clone(), report: report.clone(), held_at_unix: now_unix });
    }

    fn apply_choice(&mut self, product: &str, current: &Version, choice: HoldChoice) -> Option<Version> {
        if choice == HoldChoice::PinCurrent {
            self.held.remove(product);
            self.pending_swap.remove(product);
            self.pins.insert(product.to_owned(), current.clone());
            return None;
        }
        let held = self.held.remove(product)?;
        if choice == HoldChoice::UpdateAnyway {
            self.pins.remove(product);
            self.pending_swap.insert(product.to_owned(), held.version.clone());
            return Some(held.version);
        }
        if self.pending_swap.get(product) == Some(&held.version) {
            self.pending_swap.remove(product);
        }
        if self.waits.get(product).is_none_or(|waited| held.version > *waited) {
            self.waits.insert(product.to_owned(), held.version);
        }
        None
    }

    fn offer_allowed(&self, product: &str, version: &Version) -> bool {
        self.pins.get(product).is_none_or(|pin| pin == version) && self.waits.get(product).is_none_or(|waited| version > waited)
    }
}

#[cfg(test)]
mod tests;

pub async fn launch_session<T, F: Future<Output = Result<T>>>(installation: Option<(Updater, String)>, mut config: omgui_contracts_harness::SessionConfig, start: impl FnOnce(omgui_contracts_harness::SessionConfig) -> F) -> Result<T> {
    let Some((updater, product)) = installation else { return start(config).await };
    let lease = updater.launch(&product).await?;
    if let Some(executable) = lease.executable() { config.executable = Some(executable.to_owned()); }
    start(config).await
}
