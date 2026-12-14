//! Bounded in-process evidence for workloads that disappear between UI refreshes.
#[cfg(target_os = "linux")]
use super::{CGROUP, MANAGER};
use crate::{LockExt, workload::MemorySample};
use std::{collections::BTreeMap, sync::Mutex};
#[cfg(target_os = "linux")]
use std::{fs, path::Path};

const KEEP: usize = 32;
static HISTORY: Mutex<BTreeMap<u64, MemorySample>> = Mutex::new(BTreeMap::new());

pub(crate) fn recent_memory() -> Vec<MemorySample> {
    let mut peaks: Vec<_> = HISTORY.locked().values().cloned().collect();
    peaks.sort_unstable_by_key(|peak| std::cmp::Reverse(peak.sampled_at_unix_ms));
    peaks
}

pub(super) fn account(sample: &mut MemorySample, name: &str, rss: u64) {
    let category = match name {
        "rust-analyzer" | "rust-analyzer-p" | "rust-analyzer-proc-macro-srv" => &mut sample.analyzer_bytes,
        "rustc" | "cargo" | "rustdoc" | "clang" | "clang++" | "cc1" | "cc1plus" | "ld.lld" | "rust-lld" => &mut sample.compiler_bytes,
        "omp" | "omp daemon" | "codex" | "claude" | "gemini" | "opencode" => &mut sample.agent_bytes,
        _ => &mut sample.other_bytes,
    };
    *category += rss;
    sample.peak_bytes += rss;
}

#[cfg(target_os = "linux")]
fn read_group(dir: &Path, now: u64) -> Option<MemorySample> {
    let group = dir.to_str()?.strip_prefix(CGROUP)?;
    let members = fs::read_to_string(dir.join("cgroup.procs")).ok()?;
    let mut sample = MemorySample { sampled_at_unix_ms: now, ..Default::default() };
    for pid in members.lines().filter_map(|line| line.parse::<u32>().ok()) {
        let path = format!("/proc/{pid}");
        let path = Path::new(&path);
        let Ok(status) = fs::read_to_string(path.join("status")) else { continue; };
        let Some(rss) = status.lines().find_map(|line| line.strip_prefix("VmRSS:")?.split_whitespace().next()?.parse::<u64>().ok()) else { continue; };
        let Some(name) = status.lines().next().and_then(|s| s.strip_prefix("Name:")) else { continue; };
        // A pinned /proc/.../fd/N executable can have a numeric comm. Never retain the path.
        let name = name.trim();
        let executable = name.parse::<u32>().ok().and_then(|_| fs::read_link(path.join("exe")).ok());
        let name = executable.as_deref().and_then(Path::file_name).and_then(|s| s.to_str()).unwrap_or(name);
        // Exits and PID reuse during the sample must not import unrelated process data.
        if fs::read_to_string(path.join("cgroup")).is_ok_and(|text| text.lines().any(|line| line.strip_prefix("0::") == Some(group))) {
            account(&mut sample, name, rss * 1024);
        }
    }
    (sample.peak_bytes != 0).then_some(sample)
}

fn update(history: &mut BTreeMap<u64, MemorySample>, readings: Vec<(u64, Option<MemorySample>)>) {
    for peak in history.values_mut() { peak.exited = true; }
    for (id, sample) in readings {
        if let Some(peak) = history.get_mut(&id) {
            peak.exited = false;
            if sample.as_ref().is_none_or(|sample| sample.peak_bytes <= peak.peak_bytes) { continue; }
        }
        if let Some(mut sample) = sample {
            sample.group_id = id.to_string();
            history.insert(id, sample);
        }
    }
    while history.len() > KEEP {
        let (&id, _) = history.iter().min_by_key(|(_, peak)| (!peak.exited, peak.sampled_at_unix_ms)).unwrap();
        history.remove(&id);
    }
}

pub(super) fn record(readings: Vec<(u64, Option<MemorySample>)>) {
    update(&mut HISTORY.locked(), readings);
}

#[cfg(target_os = "linux")]
pub(crate) fn sample(now: u64) {
    let Some(Ok(manager)) = MANAGER.get() else { return; };
    // Don't hold the launch/stop lock over procfs reads or hold a leaf alive for accounting.
    let ids: Vec<_> = manager.groups.locked().rows.keys().copied().collect();
    let readings = ids.into_iter().filter_map(|id| {
        let dir = manager.root.join(id.to_string());
        if super::number(&dir, "pids.current").ok()? == 0 { return None; }
        Some((id, read_group(&dir, now)))
    }).collect();
    record(readings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_one_simultaneous_peak_after_exit_without_executable_names() {
        let mut peaks = BTreeMap::new();
        let mut busy = MemorySample { sampled_at_unix_ms: 123, ..Default::default() };
        for (name, rss) in [("rust-analyzer", 128), ("rust-analyzer-p", 16), ("rustc", 32), ("omp", 8), ("private-command", 4)] {
            account(&mut busy, name, rss);
        }
        update(&mut peaks, vec![(25, Some(busy))]);
        let mut later = MemorySample::default();
        account(&mut later, "rustc", 40);
        update(&mut peaks, vec![(25, Some(later))]);
        update(&mut peaks, vec![]);
        let json = serde_json::to_value(&peaks[&25]).unwrap();
        assert_eq!(json, serde_json::json!({"groupId":"25", "peakBytes":188, "sampledAtUnixMs":123,
            "analyzerBytes":144, "compilerBytes":32, "agentBytes":8, "otherBytes":4, "exited":true}));
        for id in 26..26 + KEEP as u64 {
            update(&mut peaks, vec![(id, Some(MemorySample { sampled_at_unix_ms: 1000 + id, ..Default::default() }))]);
        }
        assert_eq!(peaks.len(), KEEP);
        assert!(!peaks.contains_key(&25));
    }
}
