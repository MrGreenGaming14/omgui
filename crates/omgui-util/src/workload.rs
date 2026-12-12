use std::{io, process::Command};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    Session(String),
    Terminal { id: u64, label: String },
    Job(String),
}

#[derive(Clone, Debug)]
pub enum Protection {
    Active(Limits),
    Unavailable(String),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    pub tasks: u64,
    pub memory_high: u64,
    pub memory_max: u64,
    pub cpu_percent: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskBudget {
    pub current: u64,
    pub limit: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    pub tasks: u64,
    pub memory: u64,
    pub resident: u64,
    pub cpu_usec: u64,
    pub task_limit_hits: u64,
    pub memory_throttles: u64,
    pub oom_kills: u64,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub id: u64,
    pub owner: Owner,
    pub usage: Usage,
    pub paused: bool,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub protection: Protection,
    pub total: Usage,
    pub groups: Vec<Group>,
}

impl Default for Snapshot {
    fn default() -> Self { Self::unavailable("Local process protection is not initialized") }
}

impl Snapshot {
    /// The active group with the largest cgroup memory charge, not an RSS sum.
    pub fn largest_workload(&self) -> Option<&Group> {
        self.groups.iter().filter(|group| group.usage.tasks > 0 && group.usage.memory > 0)
            .max_by_key(|group| (group.usage.memory, std::cmp::Reverse(group.id)))
    }

    fn unavailable(reason: impl Into<String>) -> Self {
        Self { protection: Protection::Unavailable(reason.into()), total: Usage::default(), groups: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control { Pause, Resume, Kill }

pub fn init() -> Protection { platform::init() }

pub fn shutdown() { platform::shutdown() }

pub fn snapshot() -> Snapshot { platform::snapshot() }

pub fn task_budget() -> Option<TaskBudget> { platform::task_budget() }

/// Linux OMP extensions can observe the same admission decision as the host.
#[cfg(target_os = "linux")]
pub fn launch_marker() -> Option<std::path::PathBuf> {
    platform::budget::marker()
}

/// Check without reserving so the pool can evict an idle server before retrying.
pub fn analyzer_admission() -> io::Result<()> {
    #[cfg(target_os = "linux")]
    platform::analyzer_admission()?;
    Ok(())
}

/// Keep the startup allocation until the private daemon exits, including failed handshakes.
pub struct AnalyzerReservation {
    #[cfg(target_os = "linux")]
    _reservation: platform::Reservation,
}

pub fn track_analyzer(command: &mut tokio::process::Command) -> io::Result<AnalyzerReservation> {
    let owner = Owner::Job("OMP LSP mux".into());
    #[cfg(target_os = "linux")]
    {
        let reservation = platform::reserve_analyzer(command.as_std_mut(), owner)?;
        Ok(AnalyzerReservation { _reservation: reservation })
    }
    #[cfg(not(target_os = "linux"))]
    {
        track_tokio(command, owner)?;
        Ok(AnalyzerReservation {})
    }
}

/// Highest observed simultaneous process RSS per workload; no commands, paths or PIDs.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySample {
    pub group_id: String,
    pub sampled_at_unix_ms: u64,
    pub peak_bytes: u64,
    pub analyzer_bytes: u64,
    pub compiler_bytes: u64,
    pub agent_bytes: u64,
    pub other_bytes: u64,
    pub exited: bool,
}

pub fn recent_memory() -> Vec<MemorySample> {
    #[cfg(target_os = "linux")]
    { platform::recent_memory() }
    #[cfg(not(target_os = "linux"))]
    { Vec::new() }
}

pub mod broker;

#[path = "workload/pressure.rs"]
mod pressure;

pub use pressure::{
    PressureReadings, PressureReason, PressureScope, PressureSignals, PressureState, PressureStatus, PressureThresholds,
    PressureTransition, pressure_status,
};

pub fn control(id: u64, action: Control) -> io::Result<()> { platform::control(id, action) }

pub use platform::Enrollment;
#[cfg(target_os = "linux")]
pub use platform::{join_terminal, tracked_child};

pub fn enroll(owner: Owner) -> io::Result<Option<Enrollment>> { platform::enroll(owner) }

pub fn track(command: &mut Command, owner: Owner) -> io::Result<()> {
    if let Some(group) = enroll(owner)? { group.attach(command)?; }
    Ok(())
}

pub fn track_tokio(command: &mut tokio::process::Command, owner: Owner) -> io::Result<()> {
    track(command.as_std_mut(), owner)
}

#[cfg(target_os = "linux")]
#[path = "workload/linux.rs"]
mod platform;

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::*;

    const REASON: &str = "Local process limits are available only on Linux with a delegated systemd user session";

    pub struct Enrollment { _private: () }
    impl Enrollment {
        pub(super) fn attach(self, _: &mut Command) -> io::Result<()> { Ok(()) }
    }

    pub(super) fn init() -> Protection { Protection::Unavailable(REASON.into()) }
    pub(super) fn shutdown() {}
    pub(super) fn snapshot() -> Snapshot { Snapshot::unavailable(REASON) }
    pub(super) fn task_budget() -> Option<TaskBudget> { None }
    pub(super) fn control(_: u64, _: Control) -> io::Result<()> { Err(io::Error::new(io::ErrorKind::Unsupported, REASON)) }
    pub(super) fn enroll(_: Owner) -> io::Result<Option<Enrollment>> { Ok(None) }
}
