//! The runtime's harnesses, built from the [`loa_harness::registry::HARNESSES`] table, and the
//! composer's picker over them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use loa_contracts::harness::Adapter;
use loa_harness::registry::{self, HARNESSES, HarnessEnv};
use loa_util::exec::which as find_executable;

use crate::runtime::harnesses::{Harness, Harnesses};
use crate::session::composer::HarnessOption;

/// Picker note while a harness's probe hasn't answered.
pub const CHECKING: &str = "checking…";

fn env(node: &str, omp_dir: &Path) -> HarnessEnv { HarnessEnv { node: node.to_owned(), omp_dir: omp_dir.to_owned() } }

/// Every harness of the table on its default executable.
pub fn detect(node: &str, omp_dir: &Path) -> Harnesses {
    let mut harnesses = Harnesses::default();
    for row in HARNESSES {
        register(&mut harnesses, row, &env(node, omp_dir), None);
    }
    harnesses
}

/// Lists `adapter` as `label`, `available` (or not, for `detail`) until a probe reports; a
/// harness of the table gets its traits and default program.
pub fn add(harnesses: &mut Harnesses, adapter: Arc<dyn Adapter>, label: &str, available: bool, detail: Option<String>, executable: Option<PathBuf>) {
    let id = adapter.harness().to_owned();
    let known = registry::find(&id);
    let traits = known.map(|row| row.traits).unwrap_or_default();
    let program = known.map_or("", |row| row.program);
    harnesses.add(Harness { id, label: label.to_owned(), adapter, available, detail, executable, configured: None, availability: None, traits, program });
}

/// (Re)registers the known harness `id` running `executable`, or its default when `None`; it
/// waits for a new probe. `false` for an unknown id.
pub fn set_executable(harnesses: &mut Harnesses, id: &str, executable: Option<PathBuf>, node: &str, omp_dir: &Path) -> bool {
    let Some(row) = registry::find(id) else { return false };
    register(harnesses, row, &env(node, omp_dir), executable);
    true
}

/// Registers each known harness of `executables` (`[harness] executables`) on its executable; the ids it registered.
pub fn set_executables<'a>(harnesses: &mut Harnesses, executables: &'a BTreeMap<String, PathBuf>, node: &str, omp_dir: &Path) -> Vec<&'a str> {
    executables.iter().filter(|(id, executable)| set_executable(harnesses, id, Some((*executable).clone()), node, omp_dir)).map(|(id, _)| id.as_str()).collect()
}

fn register(harnesses: &mut Harnesses, row: &registry::Harness, env: &HarnessEnv, executable: Option<PathBuf>) {
    let default = row.program.split_whitespace().next().map(PathBuf::from);
    let program = executable.clone().or(default).filter(|_| !row.traits.server_url);
    let found = program.as_deref().and_then(find_executable);
    add(harnesses, (row.build)(env, executable.clone()), row.label, found.is_some(), Some(CHECKING.to_owned()), found);
    if let Some(harness) = harnesses.list.iter_mut().find(|harness| harness.id == row.id) {
        harness.configured = executable;
    }
}

/// The picker options, in display order.
pub fn options(harnesses: &Harnesses) -> Vec<HarnessOption> {
    let option = |h: &Harness| HarnessOption { id: h.id.clone(), label: h.label.clone(), available: h.available, detail: h.detail.clone() };
    harnesses.list.iter().map(option).collect()
}
