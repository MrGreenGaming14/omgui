//! Sign in rows and omp's provider login port.

pub use loa_contracts::harness::{LoginControl, LoginStrategy, LoginUpdate, UrlOpener};
use loa_contracts::harness::HarnessAccount;
use loa_util::error::Result;

use super::rpc::LoginProvider;

/// One sign in row: the harness that owns the login and its provider id.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProviderKey { pub harness: String, pub provider: String }

impl ProviderKey {
    pub fn new(harness: impl Into<String>, provider: impl Into<String>) -> Self { Self { harness: harness.into(), provider: provider.into() } }
}

/// How a provider authenticates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Auth {
    /// A login (OAuth) the harness runs.
    Login { signed_in: bool, account: Option<String> },
    /// An API key the harness reads itself; `configured_via` names where it was found.
    ApiKey { configured_via: Option<String>, instructions: String },
    /// No sign in can be offered now.
    Unavailable { reason: String },
}

/// One provider row, grouped under `harness_name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderEntry {
    pub key: ProviderKey,
    pub name: String,
    pub harness_name: String,
    pub auth: Auth,
}

/// A stored sign in signing out removes, described only; `id` is omp's credential id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credential {
    pub id: Option<i64>,
    pub label: String,
    pub detail: String,
    pub active: bool,
}

/// omp's account, which also logs in to the OAuth providers omp lists.
pub trait OmpProviderAccount: HarnessAccount {
    fn login_provider(&self, provider: LoginProvider) -> Result<Box<dyn LoginStrategy>>;
}
