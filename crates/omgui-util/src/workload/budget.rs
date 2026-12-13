//! Charge growth against remaining RAM, not the RAM that was free when the desktop started.
use super::{CGROUP, Groups, MANAGER, Manager, Owner, field, number};
use crate::{LockExt, workload::{PressureState, PressureStatus, pressure_status}};
use std::{fs, io, os::unix::{fs::FileExt, io::AsRawFd}, path::{Path, PathBuf}, process::Command, sync::{Arc, Mutex, LazyLock}, time::Duration};

const MIB: u64 = 1024 * 1024;
const SESSION: u64 = 256 * MIB;
const JOB: u64 = 32 * MIB;
const QUANTUM: u64 = 64 * MIB;

#[derive(Clone, Copy)]
struct Room {
    total: u64,
    free: u64,
}

impl Room {
    fn host() -> io::Result<Self> {
        let text = fs::read_to_string("/proc/meminfo")?;
        let total = field(&text, "MemTotal:") * 1024;
        if total == 0 || !text.lines().any(|line| line.starts_with("MemAvailable:")) {
            return Err(io::Error::other("memory headroom unavailable"));
        }
        Ok(Self::new(total, field(&text, "MemAvailable:") * 1024))
    }

    fn new(total: u64, available: u64) -> Self {
        // MemAvailable already includes reclaimable cache. Never add inactive_file a second time.
        Self { total, free: available.saturating_sub(total / 10) }
    }

    fn constrain(&mut self, limit: u64, used: u64) {
        self.total = self.total.min(limit);
        self.free = self.free.min(limit.saturating_sub(used).saturating_sub(limit / 10));
    }

    fn ancestors(&mut self, root: &Path) {
        for dir in root.ancestors().take_while(|path| path.starts_with(CGROUP)) {
            if let Some(limit) = ["memory.max", "memory.high"].into_iter().filter_map(|file| number(dir, file).ok()).min()
                && let Ok(used) = number(dir, "memory.current")
            {
                self.constrain(limit, working_set(dir, used));
            }
        }
    }

    fn analyzer(&self) -> u64 { (self.total / 5).clamp(512 * MIB, 6144 * MIB) }

    fn require(self, need: u64) -> io::Result<()> {
        if self.free < need {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, format!(
                "memory_headroom: new workload needs {} MiB, {} MiB available after reserves; retry after memory recovers",
                need / MIB, self.free / MIB)));
        }
        Ok(())
    }

    fn targets(self, current: u64, ceiling: u64) -> (u64, u64) {
        let ceiling = ceiling.min(self.total / 8 * 7);
        let cushion = (self.total / 16).min(2048 * MIB);
        let high = current.saturating_add(self.free).min(ceiling.saturating_sub(cushion));
        (high, high.saturating_add(cushion).min(ceiling))
    }
}

// Don't permanently hold launches just because a build left cold file cache
// behind. This credit applies only to cgroup charge, never to MemAvailable.
fn working_set(root: &Path, current: u64) -> u64 {
    let inactive = fs::read_to_string(root.join("memory.stat")).map_or(0, |stat| field(&stat, "inactive_file"));
    current.saturating_sub(inactive)
}

impl Manager {
    // A tighter externally imposed limit must not be undone by the sampler. Do not
    // lower memory.max on a populated group: the write itself can trigger an OOM.
    fn adapt(&self, groups: &mut Groups, room: &mut Room, current: u64, enforce: bool) -> io::Result<()> {
        let mut high = number(&self.root, "memory.high")?;
        let mut max = number(&self.root, "memory.max")?;
        let (target, emergency) = room.targets(current, self.limits.memory_max);
        let previous = groups.applied.get_or_insert((high, max));
        if enforce && *previous == (high, max) {
            let idle = current < QUANTUM && groups.rows.is_empty();
            // Round writes, not the admission decision. Keep a running workload out of
            // synchronous reclaim when an unrelated app consumes the last free RAM.
            let desired_max = emergency.div_ceil(QUANTUM).saturating_mul(QUANTUM).min(self.limits.memory_max);
            if (desired_max > max || (idle && desired_max < max && desired_max > current + QUANTUM))
                && fs::write(self.root.join("memory.max"), desired_max.to_string()).is_ok()
            {
                max = number(&self.root, "memory.max")?;
            }
            let desired_high = if target <= current { high.min(current.saturating_add(QUANTUM)) } else { target };
            let desired_high = desired_high.div_ceil(QUANTUM).saturating_mul(QUANTUM).min(max);
            if desired_high != high && desired_high > current && fs::write(self.root.join("memory.high"), desired_high.to_string()).is_ok() {
                high = number(&self.root, "memory.high")?;
            }
            *previous = (high, max);
        }
        let limit = target.min(high).min(max);
        let used = if limit.saturating_sub(current) < room.analyzer() { working_set(&self.root, current) } else { current };
        room.free = room.free.min(limit.saturating_sub(used));
        Ok(())
    }

    fn room(&self, groups: &mut Groups, enforce: bool) -> io::Result<Room> {
        let mut room = Room::host()?;
        // The desktop itself may have been launched in a smaller user scope
        // than the delegated sibling. Size cold indexes for the smaller budget.
        room.total = room.total.min(self.limits.memory_max / 7 * 8);
        if let Some(parent) = self.root.parent() { room.ancestors(parent); }
        let current = number(&self.root, "memory.current")?;
        self.adapt(groups, &mut room, current, enforce)?;
        for leaf in groups.rows.values() {
            // Keep the index reservation while it is live, not just through initialize.
            // Only charge growth not yet reflected in memory.current.
            if !leaf.analyzer && leaf.created.elapsed() > Duration::from_secs(15) { continue; }
            if Arc::strong_count(leaf) == 1 && number(&leaf.path, "pids.current").unwrap_or_default() == 0 { continue; }
            let reserved = if leaf.analyzer { room.analyzer() } else { estimate(&leaf.owner) };
            let charged = number(&leaf.path, "memory.current").unwrap_or_default();
            room.free = room.free.saturating_sub(reserved.saturating_sub(charged));
        }
        Ok(room)
    }

    pub(super) fn admit(&self, groups: &mut Groups, owner: &Owner, analyzer: bool, status: PressureStatus) -> io::Result<()> {
        if !status.enforce { return Ok(()); }
        if status.state == PressureState::Hold { return Err(held()); }
        let room = self.room(groups, true)?;
        room.require(if analyzer { room.analyzer() } else { estimate(owner) })
    }
}

fn held() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "memory_pressure: launches on hold; retry after memory recovers")
}

fn estimate(owner: &Owner) -> u64 {
    match owner {
        Owner::Session(_) => SESSION,
        Owner::Job(name) if name.starts_with("Jam: ") => SESSION,
        Owner::Terminal { .. } | Owner::Job(_) => JOB,
    }
}

// When delegation is unavailable there is no per-leaf accounting. Conservatively
// keep the whole estimate until the daemon exits instead of racing the next start.
static UNTRACKED: Mutex<u64> = Mutex::new(0);
pub(crate) struct Reservation(u64);
impl Drop for Reservation {
    fn drop(&mut self) { if self.0 != 0 { *UNTRACKED.locked() -= self.0; } }
}

fn unmanaged(current: Option<&Path>, reserved: u64) -> io::Result<Room> {
    let mut room = Room::host()?;
    if let Some(root) = current { room.ancestors(root); }
    room.free = room.free.saturating_sub(reserved);
    Ok(room)
}

fn untracked(reserve: bool) -> io::Result<Reservation> {
    let status = pressure_status();
    if status.enforce && status.state == PressureState::Hold { return Err(held()); }
    let mut reserved = UNTRACKED.locked();
    let current = crate::workload::pressure::sampler::current_cgroup();
    let room = unmanaged(current.as_deref(), *reserved)?;
    let need = room.analyzer();
    if status.enforce { room.require(need)?; }
    if !reserve { return Ok(Reservation(0)); }
    *reserved += need;
    Ok(Reservation(need))
}

pub(crate) fn analyzer_admission() -> io::Result<()> {
    if let Some(Ok(manager)) = MANAGER.get() {
        let status = pressure_status();
        manager.admit(&mut manager.groups.locked(), &Owner::Job(String::new()), true, status)
    } else {
        untracked(false).map(drop)
    }
}

pub(crate) fn reserve_analyzer(command: &mut Command, owner: Owner) -> io::Result<Reservation> {
    if let Some(Ok(manager)) = MANAGER.get() {
        manager.enroll_as(owner, true)?.attach(command)?;
        Ok(Reservation(0))
    } else {
        untracked(true)
    }
}

// The anonymous file is removed automatically even on an unclean desktop exit.
// No session identifiers, paths or process metadata cross this boundary.
static MARKER: LazyLock<Option<fs::File>> = LazyLock::new(|| tempfile::tempfile().ok());

pub(crate) fn marker() -> Option<PathBuf> {
    MANAGER.get()?.as_ref().ok()?;
    let file = MARKER.as_ref()?;
    Some(PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd())))
}

pub(crate) fn publish(status: PressureStatus, index_short: bool) {
    if MANAGER.get().is_some_and(Result::is_ok) && let Some(file) = MARKER.as_ref() {
        let decision = if !status.enforce { b'Y' } else if status.state == PressureState::Hold { b'H' }
            else if index_short { b'L' } else { b'Y' };
        let _ = file.write_at(&[decision], 0);
    }
}

pub(crate) fn sample(enforce: bool, current: Option<&Path>) -> (bool, bool) {
    let available = if let Some(Ok(manager)) = MANAGER.get() {
        if manager.stopped.load(std::sync::atomic::Ordering::Relaxed) { return (false, false); }
        let mut groups = manager.groups.locked();
        groups.reap();
        manager.room(&mut groups, enforce)
    } else {
        unmanaged(current, *UNTRACKED.locked())
    };
    available.map_or((false, false), |room| (room.free < SESSION, room.free < room.analyzer()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_pressure_reduces_growth_then_releases_it_with_no_psi_required() {
        let total = 30 * 1024 * MIB;
        let current = 11 * 1024 * MIB;
        let healthy = Room::new(total, 13 * 1024 * MIB);
        let low = Room::new(total, 3 * 1024 * MIB);
        assert_eq!(healthy.targets(current, total).0, 21 * 1024 * MIB);
        assert_eq!(low.targets(current, total).0, current);
        assert_eq!(low.require(JOB).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(healthy.require(healthy.analyzer()).is_ok());
    }

    #[test]
    fn live_budget_does_not_shrink_a_running_hard_limit_or_overwrite_an_external_cap() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let gb = 1024 * MIB;
        fs::write(root.join("memory.max"), (12 * gb).to_string()).unwrap();
        fs::write(root.join("memory.high"), (10 * gb).to_string()).unwrap();
        let manager = Manager {
            root: root.to_owned(), limits: super::super::Limits { tasks: 64, memory_max: 28 * gb, ..Default::default() },
            keeper: Mutex::default(), stopped: Arc::default(), groups: Mutex::default(), workload_pids: 16,
        };
        let mut groups = Groups::default();
        let mut low = Room::new(32 * gb, 3 * gb);
        manager.adapt(&mut groups, &mut low, 8 * gb, true).unwrap();
        let limits = manager.live_limits();
        assert_eq!(limits.memory_max, 12 * gb);
        assert!(limits.memory_high > 8 * gb && limits.memory_high < 10 * gb);
        assert!(low.require(SESSION).is_err());
        let mut ample = Room::new(32 * gb, 16 * gb);
        manager.adapt(&mut groups, &mut ample, 8 * gb, true).unwrap();
        assert!(manager.live_limits().memory_max > 12 * gb);
        ample.require(ample.analyzer()).unwrap();
        fs::write(root.join("memory.max"), (9 * gb).to_string()).unwrap();
        manager.adapt(&mut groups, &mut ample, 8 * gb, true).unwrap();
        assert_eq!(manager.live_limits().memory_max, 9 * gb);
        assert!(ample.require(ample.analyzer()).is_err());
        fs::write(root.join("memory.stat"), format!("inactive_file {}\n", 3 * gb)).unwrap();
        let mut cached = Room::new(32 * gb, 16 * gb);
        manager.adapt(&mut groups, &mut cached, 9 * gb, true).unwrap();
        assert_eq!(cached.free, 3 * gb);
        let mut busy = Room::new(32 * gb, 3 * gb);
        manager.adapt(&mut groups, &mut busy, 9 * gb, true).unwrap();
        assert_eq!(busy.free, 0, "file cache must not bypass the host reserve");
    }

    #[test]
    fn a_busy_ancestor_and_cold_starts_share_the_same_capacity() {
        let mut room = Room::new(32 * 1024 * MIB, 20 * 1024 * MIB);
        room.constrain(10 * 1024 * MIB, 6 * 1024 * MIB);
        let need = room.analyzer();
        room.require(need).unwrap();
        room.free -= need;
        assert!(room.require(need).unwrap_err().to_string().contains("memory_headroom"));
        room.require(SESSION).unwrap();
        room.constrain(8 * 1024 * MIB, 8 * 1024 * MIB);
        assert!(room.require(JOB).is_err());
    }
}
