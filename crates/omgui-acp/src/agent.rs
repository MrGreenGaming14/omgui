use omgui_contracts_harness::SessionConfig;
use omgui_harness::kit::RpcError;
use omgui_util_api::error::{Error, Result};
use serde_json::Value as Json;
use std::path::Path;

pub struct PolicyRequest<'a> {
    pub name: Option<&'a str>,
    pub args: Option<&'a Json>,
    pub locations: Option<&'a Json>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Approve { rule: &'static str, reason: String },
    Deny { rule: &'static str, reason: &'static str },
    AskUser,
}

pub struct Profile {
    pub harness: &'static str,
    pub label: &'static str,
    pub approval_modes: &'static [&'static str],
    pub policy_name: &'static str,
    pub startup_error: fn(&str, RpcError) -> Error,
    pub check_read_only: fn(&Path) -> Result<()>,
}

pub trait Agent: Send + Sync {
    fn profile(&self) -> &'static Profile;
    fn initialize(&mut self, config: &SessionConfig, version: Option<&str>) -> Result<Option<String>>;
    fn ready(&mut self, config: &SessionConfig, default_mode: bool) -> Result<()>;
    fn permission(&self, root: &Path, request: Option<&PolicyRequest<'_>>) -> Decision;
    fn turn_end(&mut self, conversation: Option<&str>, model: Option<&str>);
}
