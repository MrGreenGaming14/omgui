use crate::ports::AccountFuture;
use omgui_util_api::error::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginProvider {
    pub id: String,
    pub name: String,
    pub available: bool,
    pub authenticated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo<Extra> {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl<Extra> ModelInfo<Extra> {
    pub fn selector(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogoutAccount {
    pub credential_id: i64,
    pub provider: String,
    pub label: String,
    pub detail: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub active: bool,
}

pub trait OmpRpc<Extra>: Send + Sync {
    fn invalidate_catalog(&self) -> AccountFuture<'_, ()>;
    fn get_login_providers(&self) -> AccountFuture<'_, Result<Vec<LoginProvider>>>;
    fn get_available_models(&self) -> AccountFuture<'_, Result<Vec<ModelInfo<Extra>>>>;
    fn model_efforts(&self) -> AccountFuture<'_, Result<std::collections::BTreeMap<String, Vec<String>>>>;
    fn get_logout_accounts<'a>(&'a self, provider_id: &'a str) -> AccountFuture<'a, Result<Vec<LogoutAccount>>>;
    fn logout<'a>(&'a self, provider_id: &'a str, credential_id: i64) -> AccountFuture<'a, Result<Option<String>>>;
}
