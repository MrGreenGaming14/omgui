use std::fmt::Display;
use std::path::{Path, PathBuf};

use omgui_util::error::Context;
use omgui_util_api::error::{Errc, Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmpFiles { pub agent_dir: PathBuf }

impl OmpFiles {
    pub fn new(agent_dir: impl Into<PathBuf>) -> Self { Self { agent_dir: agent_dir.into() } }
    pub fn config(&self) -> PathBuf { self.agent_dir.join("config.yml") }
    pub fn models(&self) -> PathBuf { self.agent_dir.join("models.yml") }
}

#[async_trait::async_trait]
pub trait OmpFilesResolver: Send + Sync {
    async fn resolve(&self) -> Result<OmpFiles>;
}

#[async_trait::async_trait]
pub trait SettingsValidator: Send + Sync {
    async fn check_config(&self, text: &str, expected: &[(String, serde_json::Value)]) -> Result<()>;
    async fn check_models(&self, text: &str) -> Result<()>;
}

pub fn invalid(field: &str, reason: impl Display) -> Error {
    omgui_util::error::err(Errc::InvalidArgument, format!("invalid value for {field}: {reason}"))
}

fn utf8(path: &Path, bytes: Option<&[u8]>) -> Result<Option<String>> {
    let decode = |b: &[u8]| String::from_utf8(b.to_vec()).map_err(|e| omgui_util::error::err(Errc::Parse, format!("{}: {e}", path.display())));
    bytes.map(decode).transpose()
}

pub fn read_optional(path: &Path) -> Result<Option<String>> {
    utf8(path, omgui_util::fs::read_optional(path).with_context(|| path.display())?.as_deref())
}

