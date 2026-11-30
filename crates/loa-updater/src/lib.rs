//! Release watching, staging, gate checks, swap and rollback.

mod feeds;
pub mod gates;
pub mod omp;
pub mod peers;
mod service;
mod stage;
mod unpack;

pub use service::{TurnGate, Updater, UpdaterConfig, default_products};
pub use stage::parse_public_key;

use loa_settings::updates::{GateReport, HeldUpdate, HoldChoice, ProductKind};
use loa_util::error::{Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Where a product's releases are published.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Feed {
    GitHub { owner: String, repo: String },
    Npm { package: String },
}

/// Where the version in use comes from when the updater hasn't installed one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installed {
    Running(Version),
    /// A bare name looked up on `PATH`, or a path.
    Executable(PathBuf),
}

/// Which gate checks a product's updates go through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gates {
    /// None: the app relies on its signature.
    None,
    Changelog,
    /// Every omp probe check plus the changelog.
    Omp,
}

/// One watched product; `id` is a single path component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Product {
    pub id: String,
    pub label: String,
    pub kind: ProductKind,
    pub feed: Feed,
    /// Whether prereleases (`1.2.0-beta.1`) are offered.
    pub prereleases: bool,
    /// GitHub asset name with `{version}` placeholders; npm always installs the tarball.
    pub asset: Option<String>,
    pub installed: Installed,
    /// Executable inside a staged payload (`{version}` replaced); `None` derives it.
    pub executable: Option<String>,
    pub gates: Gates,
}

/// Result of a swap or rollback attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwapOutcome {
    /// A turn runs; nothing changed.
    Deferred,
    AlreadyActive,
    Swapped { from: Option<Version>, to: Version },
}

/// Everything the updater remembers between runs in `<root>/state.json`, keyed by product id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct UpdaterState {
    /// Versions the user pinned; no other version is offered.
    pins: BTreeMap<String, Version>,
    held: BTreeMap<String, HeldUpdate>,
    /// Waited-on versions: neither they nor anything older is offered again.
    waits: BTreeMap<String, Version>,
    last_check_unix: BTreeMap<String, u64>,
    /// Versions cleared for swapping at the next point between sessions.
    pending_swap: BTreeMap<String, Version>,
    reports: BTreeMap<String, GateReport>,
}

impl UpdaterState {
    fn load(root: &Path) -> Result<Self> {
        Ok(read_json(&root.join("state.json"))?.unwrap_or_default())
    }

    fn save(&self, root: &Path) -> Result<()> {
        write_json(&root.join("state.json"), self)
    }

    /// Records `report`: a clean one becomes a pending swap, a harmful one a hold.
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

    /// Applies `choice` to the update held for `product`; returns the version to swap to now.
    fn apply_choice(&mut self, product: &str, current: &Version, choice: HoldChoice) -> Option<Version> {
        if choice == HoldChoice::PinCurrent {
            self.held.remove(product);
            self.pending_swap.remove(product);
            self.pins.insert(product.to_owned(), current.clone());
            return None;
        }
        let held = self.held.remove(product)?;
        if choice == HoldChoice::UpdateAnyway {
            // An earlier pin would otherwise keep offering only the old version.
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

    /// Whether `version` may be offered: not against another pinned version, nor at or below a wait.
    fn offer_allowed(&self, product: &str, version: &Version) -> bool {
        self.pins.get(product).is_none_or(|pin| pin == version) && self.waits.get(product).is_none_or(|waited| version > waited)
    }
}

/// Reads JSON at `path`; a missing file is `None`.
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let Some(bytes) = loa_util::fs::read_optional(path).context(path.display())? else { return Ok(None) };
    serde_json::from_slice(&bytes).map(Some).with_context(|| format!("{} is not valid", path.display()))
}

/// Replaces `path` with `value` as JSON, atomically.
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    loa_util::fs::write_json_atomic(path, value).context(path.display())
}
