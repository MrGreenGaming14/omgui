use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AvailabilityStatus {
    Ready,
    NotInstalled,
    Unreachable,
    Incompatible,
    Failed,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Availability {
    pub status: AvailabilityStatus,
    pub detail: Option<String>,
    pub executable: Option<PathBuf>,
    pub version: Option<String>,
}

impl Availability {
    pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

    pub fn ready(executable: Option<PathBuf>, version: Option<String>) -> Self {
        Self { status: AvailabilityStatus::Ready, detail: version.clone(), executable, version }
    }

    pub fn unavailable(status: AvailabilityStatus, reason: impl Into<String>) -> Self {
        Self { status, detail: Some(reason.into()), executable: None, version: None }
    }

    pub fn is_ready(&self) -> bool { self.status == AvailabilityStatus::Ready }

    pub async fn probe(program: &Path, version_args: &[&str]) -> Self {
        use omgui_util::exec;
        let Some(exe) = exec::which(program) else {
            return Self::unavailable(AvailabilityStatus::NotInstalled, format!("`{}` not found", program.display()));
        };
        match exec::probe_cli(&exe, version_args, Self::PROBE_TIMEOUT).await {
            Ok(stdout) => Self::ready(Some(exe), exec::parse_version(&stdout)),
            Err(err) => Self { executable: Some(exe), ..Self::unavailable(AvailabilityStatus::Failed, err.to_string()) },
        }
    }
}

#[cfg(test)]
mod tests;
