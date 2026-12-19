use crate::workload::{Control, MemorySample, Owner, Protection, Snapshot, TaskBudget};
#[cfg(any(windows, target_os = "linux"))]
use crate::workload::{Group, Limits};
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

pub fn init() -> Protection { backend::init() }

pub fn shutdown() { backend::shutdown() }

pub fn snapshot() -> Snapshot { backend::snapshot() }

pub fn task_budget() -> Option<TaskBudget> { backend::task_budget() }

#[cfg(target_os = "linux")]
pub fn launch_marker() -> Option<std::path::PathBuf> {
    backend::budget::marker()
}

pub fn analyzer_admission() -> io::Result<()> {
    #[cfg(any(windows, target_os = "linux"))]
    backend::analyzer_admission()?;
    Ok(())
}

pub struct AnalyzerReservation {
    #[cfg(target_os = "linux")]
    _reservation: backend::Reservation,
}

pub fn track_analyzer(mut command: tokio::process::Command) -> io::Result<(Tracked, AnalyzerReservation)> {
    let owner = Owner::Job("OMP LSP mux".into());
    #[cfg(target_os = "linux")]
    {
        let reservation = backend::reserve_analyzer(command.as_std_mut(), owner)?;
        Ok((command.into(), AnalyzerReservation { _reservation: reservation }))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let launch = launch::prepare(command.as_std_mut(), owner, true)?;
        Ok((Tracked { command, launch }, AnalyzerReservation {}))
    }
}

pub fn recent_memory() -> Vec<MemorySample> {
    #[cfg(any(windows, target_os = "linux"))]
    { backend::recent_memory() }
    #[cfg(not(any(windows, target_os = "linux")))]
    { Vec::new() }
}

mod pressure;

pub use pressure::{
    PressureReadings, PressureReason, PressureScope, PressureSignals, PressureState, PressureStatus, PressureThresholds,
    PressureTransition, pressure_status,
};

pub fn control(id: u64, action: Control) -> io::Result<()> { backend::control(id, action) }

pub use backend::Enrollment;
#[cfg(target_os = "linux")]
pub use backend::{join_terminal, tracked_child};

pub fn enroll(owner: Owner) -> io::Result<Option<Enrollment>> { backend::enroll(owner) }

mod launch;
pub use launch::{Tracked, track, track_tokio};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod backend;
#[cfg(windows)]
#[path = "windows.rs"]
mod backend;

#[cfg(not(any(windows, target_os = "linux")))]
mod backend {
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
