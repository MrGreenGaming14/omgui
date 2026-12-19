use crate::Adapter;
use omgui_models::account::HarnessAccount;
use omgui_account_api::HarnessTraits;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct HarnessEnv {
    pub node: String,
    pub omp_dir: PathBuf,
    pub agy_rate_dir: PathBuf,
}

pub struct Harness {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub program: &'static str,
    pub executable: &'static str,
    pub traits: HarnessTraits,
    pub build: fn(&HarnessEnv, Option<PathBuf>) -> Arc<dyn Adapter>,
    pub account: fn(Option<PathBuf>) -> Option<Arc<dyn HarnessAccount>>,
}

pub struct Registry {
    pub entries: &'static [Harness],
}

impl Registry {
    pub const fn new(entries: &'static [Harness]) -> Self { Self { entries } }

    pub fn find(&self, id: &str) -> Option<&'static Harness> {
        self.entries.iter().find(|entry| entry.id == id)
    }
}

pub const PLAIN: HarnessTraits = HarnessTraits { approval_modes: &[], has_roles: false, server_url: false };
