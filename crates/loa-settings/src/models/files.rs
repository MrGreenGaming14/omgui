//! omp's settings files, the helpers that read and write them, and the ports that find and check them.

use std::fmt::Display;
use std::path::{Path, PathBuf};

use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::fs::Snapshot;

/// omp's settings files in its active agent directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmpFiles { pub agent_dir: PathBuf }

impl OmpFiles {
    pub fn new(agent_dir: impl Into<PathBuf>) -> Self { Self { agent_dir: agent_dir.into() } }
    /// `config.yml`: roles, fallback chains, enabled models and providers.
    pub fn config(&self) -> PathBuf { self.agent_dir.join("config.yml") }
    /// `models.yml`: custom providers and model overrides.
    pub fn models(&self) -> PathBuf { self.agent_dir.join("models.yml") }
}

/// Finds omp's active agent directory the way omp itself does (profiles, `PI_CODING_AGENT_DIR`).
#[async_trait::async_trait]
pub trait OmpFilesResolver: Send + Sync {
    async fn resolve(&self) -> Result<OmpFiles>;
}

/// Checks candidate omp files before they are saved; a refusal is [`Errc::Rejected`].
#[async_trait::async_trait]
pub trait SettingsValidator: Send + Sync {
    async fn check_config(&self, text: &str, expected: &[(String, serde_json::Value)]) -> Result<()>;
    async fn check_models(&self, text: &str) -> Result<()>;
}

/// An [`Errc::InvalidArgument`] error naming `field`.
pub fn invalid(field: &str, reason: impl Display) -> Error {
    Error::new(Errc::InvalidArgument, format!("invalid value for {field}: {reason}"))
}

fn utf8(path: &Path, bytes: Option<&[u8]>) -> Result<Option<String>> {
    let decode = |b: &[u8]| String::from_utf8(b.to_vec()).map_err(|e| Error::new(Errc::Parse, format!("{}: {e}", path.display())));
    bytes.map(decode).transpose()
}

/// Reads `path` as text, `None` when it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<String>> {
    utf8(path, loa_util::fs::read_optional(path).with_context(|| path.display())?.as_deref())
}

/// Loads `path` and its text, remembering what was seen for [`save_snapshot`].
pub fn load_snapshot(path: &Path) -> Result<(Snapshot, Option<String>)> {
    let snapshot = Snapshot::load(path).with_context(|| path.display())?;
    let text = utf8(path, snapshot.contents())?;
    Ok((snapshot, text))
}

/// Writes `text` atomically; a file changed since it was loaded is refused with [`Errc::Conflict`].
pub fn save_snapshot(snapshot: &mut Snapshot, text: &str) -> Result<()> {
    let path = snapshot.path().to_path_buf();
    if snapshot.save(text.as_bytes()).with_context(|| path.display())? {
        Ok(())
    } else {
        fail(Errc::Conflict, format!("{} changed on disk since it was loaded", path.display()))
    }
}
