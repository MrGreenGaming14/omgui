use omgui_util::error::Result;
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
pub struct ModelInfo {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl ModelInfo {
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

#[async_trait::async_trait]
pub trait OmpRpc: Send + Sync {
    async fn get_login_providers(&self) -> Result<Vec<LoginProvider>>;
    async fn get_available_models(&self) -> Result<Vec<ModelInfo>>;
    async fn model_efforts(&self) -> Result<std::collections::BTreeMap<String, Vec<String>>>;
    async fn get_logout_accounts(&self, provider_id: &str) -> Result<Vec<LogoutAccount>>;
    async fn logout(&self, provider_id: &str, credential_id: i64) -> Result<Option<String>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_shapes_match_omp() {
        let m: ModelInfo = serde_json::from_value(json!({"id":"m1","name":"M","provider":"gw","maxTokens":4096})).unwrap();
        assert_eq!((m.selector().as_str(), &m.extra["maxTokens"]), ("gw/m1", &json!(4096)));
    }
}
