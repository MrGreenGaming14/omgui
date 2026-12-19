pub use omgui_account_api::{LoginControl, LoginUpdate, UrlOpener};
pub use omgui_harness_runtime::account::LoginStrategy;
use omgui_harness_runtime::account::HarnessAccount;
use omgui_util_api::error::Result;

use super::rpc::LoginProvider;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProviderKey { pub harness: String, pub provider: String }

impl ProviderKey {
    pub fn new(harness: impl Into<String>, provider: impl Into<String>) -> Self { Self { harness: harness.into(), provider: provider.into() } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Auth {
    Login { signed_in: bool, account: Option<String> },
    ApiKey { configured_via: Option<String>, instructions: String },
    Unavailable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal { Listed, Command(omgui_account_api::SignInMethod), Unsupported }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderEntry {
    pub removal: Removal,
    pub key: ProviderKey,
    pub name: String,
    pub harness_name: String,
    pub auth: Auth,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credential {
    pub id: Option<i64>,
    pub label: String,
    pub detail: String,
    pub active: bool,
}

pub trait OmpProviderAccount: HarnessAccount {
    fn login_provider(&self, provider: LoginProvider) -> Result<Box<dyn LoginStrategy>>;
}
