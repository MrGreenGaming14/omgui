use super::ExitCause;
use omgui_exec::workload::{Enrollment, tracked_child};
use serde::Deserialize;
use std::borrow::Cow;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub(super) fn now() -> Option<u64> {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 { return None; }
    Some(time.tv_sec as u64 * 1_000_000 + time.tv_nsec as u64 / 1_000)
}

pub(super) struct Workload {
    group: Enrollment,
    launched: Option<u64>,
    initial_kills: Option<u64>,
    exit: Option<Observation>,
}

impl Workload {
    pub(super) fn capture(pid: u32, launched: Option<u64>) -> Option<Self> {
        let group = tracked_child(pid)?;
        let initial_kills = group.kernel_oom_kills();
        Some(Self { group, launched, initial_kills, exit: None })
    }

    pub(super) fn killed(&mut self) {
        self.exit.get_or_insert_with(|| Observation {
            exited: now(),
            app_requested: self.group.kill_requested(),
            kernel_kills: self.initial_kills.zip(self.group.kernel_oom_kills()),
        });
    }

    pub(super) async fn cause(&self, stop: Option<ExitCause>) -> ExitCause {
        let Some(exit) = &self.exit else { return stop.unwrap_or(ExitCause::UnknownKill) };
        exit.resolve(self.group.cgroup_name(), self.launched, stop, recent_kills()).await
    }
}

struct Observation {
    exited: Option<u64>,
    app_requested: bool,
    kernel_kills: Option<(u64, u64)>,
}

impl Observation {
    async fn resolve(&self, group: Option<&str>, launched: Option<u64>, stop: Option<ExitCause>, journal: impl Future<Output = Option<Vec<u8>>>) -> ExitCause {
        if self.app_requested { return ExitCause::AppShutdown; }
        if let Some(stop) = stop { return stop; }
        if let (Some(group), Some(start), Some(end)) = (group, launched, self.exited)
            && start <= end
            && let Some(records) = journal.await
            && corroborated(&records, group, start, end) {
            return ExitCause::SystemdOomd;
        }
        if self.kernel_kills.is_some_and(|(before, after)| after > before) {
            return ExitCause::KernelOomInGroup;
        }
        ExitCause::UnknownKill
    }
}

const MAX_BYTES: u64 = 64 * 1024;

async fn recent_kills() -> Option<Vec<u8>> {
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut command = Command::new("/usr/bin/journalctl");
    command.env_clear().current_dir("/").args([
        "--system", "--boot=0", "--no-pager", "--quiet", "--lines=32", "--output=json",
        "--output-fields=MESSAGE,_SYSTEMD_UNIT,_COMM", "_SYSTEMD_UNIT=systemd-oomd.service", "_COMM=systemd-oomd",
    ]);
    read_journal(command).await
}

async fn read_journal(mut command: Command) -> Option<Vec<u8>> {
    tokio::time::timeout(Duration::from_millis(500), async {
        let mut journal = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn().ok()?;
        let mut bytes = Vec::new();
        let count = journal.stdout.take()?.take(MAX_BYTES + 1).read_to_end(&mut bytes).await.ok()?;
        if count as u64 > MAX_BYTES || !journal.wait().await.ok()?.success() { return None; }
        Some(bytes)
    }).await.ok().flatten()
}

#[derive(Deserialize)]
struct Record<'a> {
    #[serde(rename = "_SYSTEMD_UNIT")]
    unit: &'a str,
    #[serde(rename = "_COMM")]
    comm: &'a str,
    #[serde(rename = "__MONOTONIC_TIMESTAMP")]
    timestamp: &'a str,
    #[serde(rename = "MESSAGE", borrow)]
    message: Cow<'a, str>,
}

fn corroborated(records: &[u8], group: &str, launched: u64, exited: u64) -> bool {
    let window = launched.max(exited.saturating_sub(2_000_000))..=exited.saturating_add(500_000);
    records.split(|&byte| byte == b'\n').any(|line| {
        let Ok(row) = serde_json::from_slice::<Record<'_>>(line) else { return false };
        row.unit == "systemd-oomd.service" && row.comm == "systemd-oomd"
            && row.timestamp.parse::<u64>().is_ok_and(|time| window.contains(&time))
            && row.message.strip_prefix("Killed ").and_then(|rest| rest.strip_prefix(group))
                .is_some_and(|reason| reason.starts_with(" due to memory pressure for /") || reason.starts_with(" due to memory used ("))
    })
}

#[cfg(test)]
#[path = "../kit/oomd_tests.rs"]
mod tests;
