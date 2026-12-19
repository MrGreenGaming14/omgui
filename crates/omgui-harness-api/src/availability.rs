use std::path::PathBuf;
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
}
