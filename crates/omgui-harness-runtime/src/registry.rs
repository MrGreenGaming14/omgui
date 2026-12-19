use crate::Adapter;
use omgui_account_api::ports::{HarnessAccount, LoginStrategy};
use omgui_account_api::{HarnessTraits, LoginControl, LoginUpdate};
use tokio::sync::mpsc;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct HarnessEnv {
    pub node: String,
    pub omp_dir: PathBuf,
    pub agy_rate_dir: PathBuf,
}

pub type Login = dyn LoginStrategy<mpsc::Receiver<LoginControl>, mpsc::Sender<LoginUpdate>>;

type AccountFactory = fn(Option<PathBuf>) -> Option<Arc<dyn HarnessAccount<Login>>>;

pub struct Harness {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub program: &'static str,
    pub executable: &'static str,
    pub traits: HarnessTraits,
    pub build: fn(&HarnessEnv, Option<PathBuf>) -> Arc<dyn Adapter>,
    pub account: AccountFactory,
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
