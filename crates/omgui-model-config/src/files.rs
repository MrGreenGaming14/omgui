use omgui_settings_api::OmpFiles;
use std::path::Path;

use omgui_util_api::error::{Context, Errc, Result};

#[async_trait::async_trait]
pub trait OmpFilesResolver: Send + Sync {
    async fn resolve(&self) -> Result<OmpFiles>;
}

#[async_trait::async_trait]
pub trait SettingsValidator: Send + Sync {
    async fn check_config(&self, text: &str, expected: &[(String, serde_json::Value)]) -> Result<()>;
    async fn check_models(&self, text: &str) -> Result<()>;
}

fn utf8(path: &Path, bytes: Option<&[u8]>) -> Result<Option<String>> {
    let decode = |b: &[u8]| String::from_utf8(b.to_vec()).map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("{}: {e}", path.display())));
    bytes.map(decode).transpose()
}

pub fn read_optional(path: &Path) -> Result<Option<String>> {
    utf8(path, omgui_fs::read_optional(path).with_context(|| path.display())?.as_deref())
}

