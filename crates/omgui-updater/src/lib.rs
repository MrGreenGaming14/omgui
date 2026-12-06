pub mod attest;
mod feeds;
pub mod gates;
mod handoff;
pub mod model;
pub mod omp;
pub mod peers;
mod service;
mod stage;
mod unpack;

pub use handoff::{APP, HANDOFF_ENV, app_handoff};
pub use service::{LaunchLease, TurnGate, Updater, UpdaterConfig, default_products};
pub use stage::parse_public_key;

use crate::model::{GateReport, HeldUpdate, HoldChoice, ProductKind};
use omgui_util::error::Result;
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
    /// Workflows whose build attestations vouch for this product's artifacts.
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

    /// Verdicts depend on the gate code of the build that produced them: once the app is a
    /// different build, its reports and the holds they caused are dropped so the gate runs again.
    fn forget_stale_gates(&mut self, app: Option<&Version>) {
        let current = |r: &GateReport| r.gated_by.as_ref() == app;
        self.reports.retain(|_, r| current(r));
        self.held.retain(|_, h| current(&h.report));
    }

    /// A hold is about one version; once a newer one is offered it no longer applies.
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
mod tests {
    use super::*;
    use crate::model::{CheckResult, GateCheck};

    fn v(s: &str) -> Version { Version::parse(s).unwrap() }

    fn harmful(to: &str, gated_by: Option<&str>) -> GateReport {
        GateReport { product: "omp".into(), from: v("18.0.0"), to: v(to), checks: vec![CheckResult::harmful(GateCheck::ToolSchemas, vec!["x".into()])], gated_by: gated_by.map(v) }
    }

    #[test]
    fn verdicts_from_another_app_build_are_forgotten() {
        let mut state = UpdaterState::default();
        state.record(&harmful("19.0.0", Some("0.1.1-nightly.11")), 0);
        state.reports.insert("omp".into(), harmful("19.0.0", Some("0.1.1-nightly.11")));
        state.pending_swap.insert("codex".into(), v("1.0.0"));
        let mut same = state.clone();
        same.forget_stale_gates(Some(&v("0.1.1-nightly.11")));
        assert_eq!(same, state, "the build that made them keeps them");
        state.forget_stale_gates(Some(&v("0.1.1-nightly.13")));
        assert!(state.held.is_empty() && state.reports.is_empty(), "a new build gates again");
        assert_eq!(state.pending_swap.get("codex"), Some(&v("1.0.0")), "a chosen swap stays");
    }

    #[test]
    fn a_newer_offer_replaces_a_hold_and_skipping_can_be_undone() {
        let mut state = UpdaterState::default();
        state.record(&harmful("19.0.0", None), 0);
        state.supersede_hold("omp", &v("19.0.0"));
        assert!(state.held.contains_key("omp"), "the same version stays held");
        state.supersede_hold("omp", &v("19.1.0"));
        assert!(state.held.is_empty());

        state.record(&harmful("19.1.0", None), 0);
        assert_eq!(state.apply_choice("omp", &v("18.0.0"), HoldChoice::Wait), None);
        assert!(!state.offer_allowed("omp", &v("19.1.0")) && state.offer_allowed("omp", &v("19.2.0")));
        state.waits.remove("omp");
        assert!(state.offer_allowed("omp", &v("19.1.0")), "stop skipping offers it again");
    }
}
