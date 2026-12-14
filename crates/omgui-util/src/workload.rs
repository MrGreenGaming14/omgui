use std::io;
#[cfg(not(any(windows, target_os = "linux")))]
use std::process::Command;

#[cfg(any(windows, target_os = "linux"))]
fn configured_pids(name: &str, fallback: u64) -> u64 {
    match std::env::var(name) {
        Ok(value) => value.parse::<u32>().ok().filter(|n| *n > 0).map(u64::from).unwrap_or_else(|| {
            eprintln!("Ignoring invalid {name}; using {fallback}");
            fallback
        }),
        Err(_) => fallback,
    }
}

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
    #[cfg(windows)]
    pub memory_limit_hits: u64,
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
    /// Largest active memory charge (cgroup usage or Windows private commit).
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
    #[cfg(any(windows, target_os = "linux"))]
    platform::analyzer_admission()?;
    Ok(())
}

/// Keep the startup allocation until the private daemon exits, including failed handshakes.
pub struct AnalyzerReservation {
    #[cfg(target_os = "linux")]
    _reservation: platform::Reservation,
}

pub fn track_analyzer(mut command: tokio::process::Command) -> io::Result<(Tracked, AnalyzerReservation)> {
    let owner = Owner::Job("OMP LSP mux".into());
    #[cfg(target_os = "linux")]
    {
        let reservation = platform::reserve_analyzer(command.as_std_mut(), owner)?;
        Ok((command.into(), AnalyzerReservation { _reservation: reservation }))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let launch = launch::prepare(command.as_std_mut(), owner, true)?;
        Ok((Tracked { command, launch }, AnalyzerReservation {}))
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
    #[cfg(any(windows, target_os = "linux"))]
    { platform::recent_memory() }
    #[cfg(not(any(windows, target_os = "linux")))]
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

#[path = "workload/launch.rs"]
mod launch;
pub use launch::{Tracked, track, track_tokio};

#[cfg(target_os = "linux")]
#[path = "workload/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "workload/windows.rs"]
mod platform;

#[cfg(not(any(windows, target_os = "linux")))]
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
