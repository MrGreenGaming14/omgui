//! The omp RPC commands model settings use (`omp --mode rpc`); omp's settings files are edited directly.
//! A command omp answers `success: false` is [`Errc::Rejected`](loa_util::error::Errc), a lost process `Errc::Closed`.

use loa_util::error::Result;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

/// An entry of `get_login_providers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginProvider {
    pub id: String,
    pub name: String,
    /// Whether omp offers a login for it now.
    pub available: bool,
    /// Whether omp holds a credential for it.
    pub authenticated: bool,
}

/// A model as `get_available_models` and `set_model` return it; the fields the app does not read stay in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl ModelInfo {
    /// The `provider/modelId` selector.
    pub fn selector(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

/// An `extension_ui_request` frame omp sends while a `login` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum LoginUiRequest {
    /// `launch_url`, when present, is a short loopback redirect to `url`.
    #[serde(rename_all = "camelCase")]
    OpenUrl { id: String, url: String, #[serde(default)] launch_url: Option<String>, #[serde(default)] instructions: Option<String> },
    #[serde(rename_all = "camelCase")]
    Notify { id: String, message: String, #[serde(default)] notify_type: Option<String> },
    /// A non-secret value the user must type.
    Input { id: String, title: String, #[serde(default)] placeholder: Option<String>, #[serde(default)] timeout: Option<u64> },
    #[serde(rename_all = "camelCase")]
    Cancel { id: String, target_id: String },
}

/// The host's `extension_ui_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UiResponse {
    Value { id: String, value: String },
    Cancelled { id: String, cancelled: bool },
}

impl UiResponse {
    pub fn id(&self) -> &str {
        let (Self::Value { id, .. } | Self::Cancelled { id, .. }) = self;
        id
    }
}

/// A credential omp stores, as `get_logout_accounts` describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogoutAccount {
    pub credential_id: i64,
    pub provider: String,
    pub label: String,
    pub detail: String,
    /// `oauth` or `api_key`.
    #[serde(rename = "type")]
    pub kind: String,
    pub active: bool,
}

/// The omp RPC commands model settings use.
#[async_trait::async_trait]
pub trait OmpRpc: Send + Sync {
    async fn get_login_providers(&self) -> Result<Vec<LoginProvider>>;
    /// `login`, forwarding every UI frame to `ui`; resolves with the provider id.
    async fn login(&self, provider_id: &str, ui: UnboundedSender<LoginUiRequest>) -> Result<String>;
    async fn respond_ui(&self, response: UiResponse) -> Result<()>;
    async fn get_available_models(&self) -> Result<Vec<ModelInfo>>;
    async fn set_model(&self, provider: &str, model_id: &str) -> Result<ModelInfo>;
    /// The credentials omp stores for `provider_id`, the active one first.
    async fn get_logout_accounts(&self, provider_id: &str) -> Result<Vec<LogoutAccount>>;
    /// Removes a credential; resolves with the source omp still authenticates through, if any.
    async fn logout(&self, provider_id: &str, credential_id: i64) -> Result<Option<String>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_shapes_match_omp() {
        let open: LoginUiRequest = serde_json::from_value(json!({"type":"extension_ui_request","id":"7","method":"open_url","url":"https://a/x","launchUrl":"http://127.0.0.1:5/l"})).unwrap();
        assert_eq!(open, LoginUiRequest::OpenUrl { id: "7".into(), url: "https://a/x".into(), launch_url: Some("http://127.0.0.1:5/l".into()), instructions: None });
        assert_eq!(serde_json::to_value(UiResponse::Cancelled { id: "8".into(), cancelled: true }).unwrap(), json!({"id":"8","cancelled":true}));
        let m: ModelInfo = serde_json::from_value(json!({"id":"m1","name":"M","provider":"gw","maxTokens":4096})).unwrap();
        assert_eq!((m.selector().as_str(), &m.extra["maxTokens"]), ("gw/m1", &json!(4096)));
    }
}
