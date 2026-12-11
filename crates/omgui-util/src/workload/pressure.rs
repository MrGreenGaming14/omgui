use serde::Serialize;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PressureState {
    #[default]
    Normal,
    Watch,
    Hold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PressureScope {
    Host,
    Omgui,
    CurrentCgroup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PressureReason {
    SustainedMemoryStalls,
    LowMemoryHeadroom,
    SustainedMemoryPressure,
    OomKill,
    Recovered,
    ScopeChanged,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct PressureReadings {
    pub memory_some_avg10_pct: Option<f64>,
    pub memory_full_avg10_pct: Option<f64>,
    pub memory_headroom_pct: Option<f64>,
    pub oom_kill_count: Option<u64>,
    pub oom_kill_delta: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct PressureSignals {
    pub host: PressureReadings,
    pub cgroup: PressureReadings,
    pub cgroup_scope: Option<PressureScope>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct PressureThresholds {
    pub watch_some_avg10_pct: f64,
    pub watch_headroom_below_pct: f64,
    pub hold_full_avg10_pct: f64,
    pub hold_headroom_below_pct: f64,
    pub recover_full_avg10_below_pct: f64,
    pub recover_hold_headroom_above_pct: f64,
    pub entry_seconds: u64,
    pub recovery_seconds: u64,
}

const THRESHOLDS: PressureThresholds = PressureThresholds {
    watch_some_avg10_pct: 5.0,
    watch_headroom_below_pct: 10.0,
    hold_full_avg10_pct: 2.0,
    hold_headroom_below_pct: 5.0,
    recover_full_avg10_below_pct: 1.0,
    recover_hold_headroom_above_pct: 8.0,
    entry_seconds: 10,
    recovery_seconds: 30,
};

#[derive(Clone, Copy, Debug, Serialize)]
pub struct PressureTransition {
    pub from: PressureState,
    pub to: PressureState,
    pub scope: Option<PressureScope>,
    pub reason: PressureReason,
    pub condition_duration_s: u64,
    pub sample_seq: u64,
    pub at_unix_ms: u64,
    pub observed: PressureSignals,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct PressureStatus {
    pub state: PressureState,
    pub enforce: bool,
    pub available: bool,
    pub sample_seq: u64,
    pub sampled_at_unix_ms: Option<u64>,
    pub signals: PressureSignals,
    pub thresholds: PressureThresholds,
    pub last_transition: Option<PressureTransition>,
}

impl PressureStatus {
    fn new(enforce: bool) -> Self {
        Self {
            state: PressureState::Normal,
            enforce,
            available: false,
            sample_seq: 0,
            sampled_at_unix_ms: None,
            signals: PressureSignals::default(),
            thresholds: THRESHOLDS,
            last_transition: None,
        }
    }
}

/// Start the sampler on first use and return the latest pressure decision. In shadow
/// mode the state is still evaluated, but callers must not use it to queue launches.
pub fn pressure_status() -> PressureStatus {
    #[cfg(target_os = "linux")]
    {
        use crate::LockExt;
        static STATUS: LazyLock<std::sync::Mutex<PressureStatus>> = LazyLock::new(|| linux::start(&STATUS));
        *STATUS.locked()
    }
    #[cfg(not(target_os = "linux"))]
    {
        static STATUS: LazyLock<PressureStatus> = LazyLock::new(|| PressureStatus::new(enforce()));
        *STATUS
    }
}

fn enforce() -> bool {
    std::env::var_os("OMGUI_PRESSURE_MODE").is_some_and(|mode| mode == "enforce")
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::LockExt;
    use std::{
        fs,
        path::{Component, Path, PathBuf},
        sync::Mutex,
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
    const MAX_SAMPLE_GAP: Duration = Duration::from_secs(2);
    const CGROUP_MOUNT: &str = "/sys/fs/cgroup";

    pub(super) fn start(shared: &'static LazyLock<Mutex<PressureStatus>>) -> Mutex<PressureStatus> {
        let mut machine = Machine::new(enforce());
        let start = Instant::now();
        let current = current_cgroup();
        machine.update(Duration::ZERO, unix_ms(), read_signals(current.as_deref()));
        let initial = machine.status;
        // A thread creation failure leaves admission permissive and marks the sampler unavailable.
        match thread::Builder::new().name("omgui-pressure".into()).spawn(move || {
            let mut last = start;
            loop {
                thread::sleep(SAMPLE_INTERVAL.saturating_sub(last.elapsed()));
                last = Instant::now();
                machine.update(last.duration_since(start), unix_ms(), read_signals(current.as_deref()));
                *shared.locked() = machine.status;
            }
        }) {
            Ok(_) => Mutex::new(initial),
            Err(_) => Mutex::new(PressureStatus::new(initial.enforce)),
        }
    }

    fn unix_ms() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64)
    }

    fn current_cgroup() -> Option<PathBuf> {
        let text = fs::read_to_string("/proc/self/cgroup").ok()?;
        unified_cgroup(&text)
    }

    fn unified_cgroup(text: &str) -> Option<PathBuf> {
        let relative = Path::new(text.lines().find_map(|line| line.strip_prefix("0::/"))?);
        relative.components().all(|component| matches!(component, Component::Normal(_)))
            .then(|| Path::new(CGROUP_MOUNT).join(relative))
    }

    fn read_signals(current: Option<&Path>) -> PressureSignals {
        let mut signals = PressureSignals::default();
        if let Ok(text) = fs::read_to_string("/proc/pressure/memory") {
            read_psi(&text, &mut signals.host);
        }
        if let Ok(text) = fs::read_to_string("/proc/meminfo") {
            signals.host.memory_headroom_pct = meminfo_headroom(&text);
        }
        let scope = super::super::platform::pressure_root().map(|root| (root, PressureScope::Omgui))
            .or_else(|| current.map(|root| (root, PressureScope::CurrentCgroup)));
        if let Some((root, kind)) = scope {
            signals.cgroup_scope = Some(kind);
            if let Ok(text) = fs::read_to_string(root.join("memory.pressure")) {
                read_psi(&text, &mut signals.cgroup);
            }
            signals.cgroup.memory_headroom_pct =
                fs::read_to_string(root.join("memory.max")).ok().and_then(|max| {
                    let max = max.trim().parse::<u64>().ok()?;
                    let current = fs::read_to_string(root.join("memory.current")).ok()?.trim().parse().ok()?;
                    percent(max.saturating_sub(current), max)
                });
            if let Ok(text) = fs::read_to_string(root.join("memory.events")) {
                signals.cgroup.oom_kill_count = field(&text, "oom_kill");
            }
        }
        signals
    }

    fn read_psi(text: &str, signals: &mut PressureReadings) {
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let output = match words.next() {
                Some("some") => &mut signals.memory_some_avg10_pct,
                Some("full") => &mut signals.memory_full_avg10_pct,
                _ => continue,
            };
            *output = words.find_map(|word| word.strip_prefix("avg10="))
                .and_then(|number| number.parse::<f64>().ok()).filter(|number| (0.0..=100.0).contains(number));
        }
    }

    fn field(text: &str, key: &str) -> Option<u64> {
        text.lines().find_map(|line| {
            let mut words = line.split_ascii_whitespace();
            (words.next()? == key).then(|| words.next()?.parse().ok()).flatten()
        })
    }

    fn meminfo_headroom(text: &str) -> Option<f64> {
        let total = field(text, "MemTotal:")?;
        let available = field(text, "MemAvailable:")?;
        percent(available.min(total), total)
    }

    fn percent(headroom: u64, total: u64) -> Option<f64> {
        (total != 0).then(|| 100.0 * (headroom as f64 / total as f64))
    }

    #[derive(Default)]
    struct Timer(Option<Duration>);

    impl Timer {
        fn observe(&mut self, now: Duration, condition: bool, threshold_s: u64) -> Option<u64> {
            if !condition {
                self.0 = None;
                return None;
            }
            let seconds = (now - *self.0.get_or_insert(now)).as_secs();
            (seconds >= threshold_s).then_some(seconds)
        }
    }

    #[derive(Default)]
    struct ScopeTiming {
        some: Timer,
        low: Timer,
        severe: Timer,
        recovery: Timer,
        held: bool,
    }

    struct Trigger {
        reason: PressureReason,
        duration_s: u64,
    }

    struct ScopeDecision {
        watch: Option<Trigger>,
        hold: Option<Trigger>,
        recovered: Option<u64>,
    }

    impl ScopeTiming {
        fn reset_timers(&mut self) {
            *self = Self { held: self.held, ..Self::default() };
        }

        fn observe(&mut self, now: Duration, values: &PressureReadings, managed: bool, oom_counter_known: bool) -> ScopeDecision {
            let t = THRESHOLDS;
            let stalls = self.some.observe(now,
                values.memory_some_avg10_pct.is_some_and(|value| value >= t.watch_some_avg10_pct), t.entry_seconds);
            let low = self.low.observe(now,
                values.memory_headroom_pct.is_some_and(|value| value < t.watch_headroom_below_pct), t.entry_seconds);
            let severe = self.severe.observe(now,
                values.memory_full_avg10_pct.is_some_and(|value| value >= t.hold_full_avg10_pct)
                && values.memory_headroom_pct.is_some_and(|value| value < t.hold_headroom_below_pct), t.entry_seconds);
            let oom = managed && values.oom_kill_delta.is_some_and(|count| count > 0);
            let hold = if oom {
                Some(Trigger { reason: PressureReason::OomKill, duration_s: 0 })
            } else {
                severe.map(|duration_s| Trigger { reason: PressureReason::SustainedMemoryPressure, duration_s })
            };
            let watch = stalls.map(|duration_s| Trigger { reason: PressureReason::SustainedMemoryStalls, duration_s })
                .or_else(|| low.map(|duration_s| Trigger { reason: PressureReason::LowMemoryHeadroom, duration_s }));
            self.held |= hold.is_some();
            let no_oom = !oom && (!oom_counter_known || values.oom_kill_delta == Some(0));
            let recovered = self.recovery.observe(now, self.held && no_oom
                && values.memory_full_avg10_pct.is_some_and(|value| value < t.recover_full_avg10_below_pct)
                && values.memory_headroom_pct.is_some_and(|value| value > t.recover_hold_headroom_above_pct), t.recovery_seconds);
            if recovered.is_some() {
                self.held = false;
                self.recovery = Timer::default();
            }
            ScopeDecision { watch, hold, recovered }
        }
    }

    fn has_pressure_data(readings: &PressureReadings) -> bool {
        readings.memory_some_avg10_pct.is_some() || readings.memory_full_avg10_pct.is_some()
            || readings.memory_headroom_pct.is_some()
    }

    fn watch_healthy(readings: &PressureReadings) -> bool {
        let t = THRESHOLDS;
        readings.memory_some_avg10_pct.is_none_or(|value| value < t.watch_some_avg10_pct)
            && readings.memory_full_avg10_pct.is_none_or(|value| value < t.recover_full_avg10_below_pct)
            && readings.memory_headroom_pct.is_none_or(|value| value >= t.watch_headroom_below_pct)
    }

    struct Machine {
        status: PressureStatus,
        host: ScopeTiming,
        cgroup: ScopeTiming,
        watch_recovery: Timer,
        last_sample: Option<Duration>,
        last_oom_count: Option<u64>,
    }

    impl Machine {
        fn new(enforce: bool) -> Self {
            Self {
                status: PressureStatus::new(enforce), host: ScopeTiming::default(), cgroup: ScopeTiming::default(),
                watch_recovery: Timer::default(), last_sample: None, last_oom_count: None,
            }
        }

        fn update(&mut self, now: Duration, wall_ms: u64, mut signals: PressureSignals) {
            if self.last_sample.replace(now).is_some_and(|last| now - last > MAX_SAMPLE_GAP) {
                self.host.reset_timers();
                self.cgroup.reset_timers();
                self.watch_recovery = Timer::default();
            }
            let previous_scope = self.status.signals.cgroup_scope;
            let changed_scope = previous_scope != signals.cgroup_scope;
            let lost_hold = changed_scope && self.cgroup.held;
            if changed_scope {
                self.cgroup = ScopeTiming::default();
                self.last_oom_count = None;
                self.watch_recovery = Timer::default();
            }
            let cgroup_scope = signals.cgroup_scope;
            let managed = cgroup_scope == Some(PressureScope::Omgui);
            if let Some(count) = signals.cgroup.oom_kill_count {
                signals.cgroup.oom_kill_delta = self.last_oom_count.replace(count).and_then(|last| count.checked_sub(last));
            }
            self.status.sample_seq += 1;
            self.status.sampled_at_unix_ms = Some(wall_ms);
            self.status.available = has_pressure_data(&signals.host) || has_pressure_data(&signals.cgroup)
                || (managed && signals.cgroup.oom_kill_count.is_some());
            self.status.signals = signals;

            let host = self.host.observe(now, &signals.host, false, false);
            let group = self.cgroup.observe(now, &signals.cgroup, managed, managed && self.last_oom_count.is_some());
            use PressureState::{Hold, Normal, Watch};
            let from = self.status.state;
            let next = if from == Hold {
                if self.host.held || self.cgroup.held {
                    None
                } else if let Some(seconds) = host.recovered {
                    Some((Watch, Some(PressureScope::Host), PressureReason::Recovered, seconds))
                } else if let Some(seconds) = group.recovered {
                    Some((Watch, cgroup_scope, PressureReason::Recovered, seconds))
                } else if lost_hold {
                    Some((Watch, previous_scope, PressureReason::ScopeChanged, 0))
                } else {
                    None
                }
            } else if let Some((scope, trigger)) = if group.hold.as_ref().is_some_and(|trigger| trigger.reason == PressureReason::OomKill) {
                group.hold.map(|trigger| (cgroup_scope, trigger))
            } else {
                host.hold.map(|trigger| (Some(PressureScope::Host), trigger)).or_else(|| group.hold.map(|trigger| (cgroup_scope, trigger)))
            } {
                Some((Hold, scope, trigger.reason, trigger.duration_s))
            } else if from == Normal {
                host.watch.map(|trigger| (Some(PressureScope::Host), trigger)).or_else(|| group.watch.map(|trigger| (cgroup_scope, trigger)))
                    .map(|(scope, trigger)| (Watch, scope, trigger.reason, trigger.duration_s))
            } else {
                let pressure_data = has_pressure_data(&signals.host) || has_pressure_data(&signals.cgroup);
                self.watch_recovery.observe(now,
                    pressure_data && watch_healthy(&signals.host) && watch_healthy(&signals.cgroup), THRESHOLDS.recovery_seconds)
                    .map(|seconds| (Normal, None, PressureReason::Recovered, seconds))
            };
            if let Some((to, scope, reason, condition_duration_s)) = next {
                self.status.state = to;
                self.watch_recovery = Timer::default();
                self.status.last_transition = Some(PressureTransition {
                    from, to, scope, reason, condition_duration_s, sample_seq: self.status.sample_seq,
                    at_unix_ms: wall_ms, observed: signals,
                });
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use PressureState::{Hold, Normal, Watch};

        fn readings(some: f64, full: f64, headroom: f64) -> PressureReadings {
            PressureReadings {
                memory_some_avg10_pct: Some(some), memory_full_avg10_pct: Some(full),
                memory_headroom_pct: Some(headroom), ..PressureReadings::default()
            }
        }

        fn at(machine: &mut Machine, second: u64, signals: PressureSignals) -> PressureState {
            machine.update(Duration::from_secs(second), 1_000 * second, signals);
            machine.status.state
        }

        #[test]
        fn watch_requires_one_continuous_condition_and_resets_after_missing_readings() {
            let mut machine = Machine::new(false);
            let stall = PressureSignals { host: readings(5.0, 0.0, 30.0), ..PressureSignals::default() };
            for t in 0..=9 {
                assert_eq!(at(&mut machine, t, stall), Normal);
            }
            assert_eq!(at(&mut machine, 10, PressureSignals::default()), Normal);
            let low = PressureSignals { host: readings(0.0, 0.0, 9.0), ..PressureSignals::default() };
            for t in 11..=20 {
                assert_eq!(at(&mut machine, t, low), Normal);
            }
            assert_eq!(at(&mut machine, 21, low), Watch);
            let change = machine.status.last_transition.unwrap();
            assert_eq!(change.scope, Some(PressureScope::Host));
            assert_eq!(change.reason, PressureReason::LowMemoryHeadroom);
            assert_eq!(change.condition_duration_s, 10);
            assert_eq!(at(&mut machine, 22, low), Watch);
            assert_eq!(machine.status.last_transition.unwrap().sample_seq, 22);
        }

        #[test]
        fn cannot_combine_host_headroom_with_cgroup_stalls() {
            let mut machine = Machine::new(true);
            let signals = PressureSignals {
                host: readings(0.0, 0.0, 3.0),
                cgroup: readings(5.0, 2.0, 30.0),
                cgroup_scope: Some(PressureScope::Omgui),
            };
            for t in 0..=40 {
                assert_eq!(at(&mut machine, t, signals), if t < 10 { Normal } else { Watch });
            }
        }

        #[test]
        fn hold_recovery_is_continuous_at_its_triggering_scope() {
            let mut machine = Machine::new(true);
            let severe = PressureSignals {
                cgroup: readings(5.0, 2.0, 4.99),
                cgroup_scope: Some(PressureScope::CurrentCgroup),
                host: readings(0.0, 0.0, 50.0),
            };
            for t in 0..10 {
                assert_eq!(at(&mut machine, t, severe), Normal);
            }
            assert_eq!(at(&mut machine, 10, severe), Hold);
            let status = serde_json::to_value(machine.status).unwrap();
            assert_eq!(status["state"], "hold");
            assert_eq!(status["last_transition"]["reason"], "sustained_memory_pressure");
            assert_eq!(status["last_transition"]["scope"], "current_cgroup");
            assert_eq!(status["last_transition"]["at_unix_ms"], 10_000);
            assert_eq!(status["last_transition"]["observed"]["cgroup"]["memory_headroom_pct"], 4.99);
            assert_eq!(status["thresholds"]["recover_hold_headroom_above_pct"], 8.0);

            let healthy = PressureSignals { cgroup: readings(0.0, 0.0, 30.0), ..severe };
            for t in 11..=40 {
                assert_eq!(at(&mut machine, t, healthy), Hold);
            }
            let boundary = PressureSignals { cgroup: readings(0.0, 0.0, 8.0), ..severe };
            assert_eq!(at(&mut machine, 41, boundary), Hold);
            for t in 42..=71 {
                assert_eq!(at(&mut machine, t, healthy), Hold);
            }
            assert_eq!(at(&mut machine, 72, healthy), Watch);
            let change = machine.status.last_transition.unwrap();
            assert_eq!(change.scope, Some(PressureScope::CurrentCgroup));
            assert_eq!(change.condition_duration_s, 30);
            for t in 73..=102 {
                assert_eq!(at(&mut machine, t, healthy), Watch);
            }
            assert_eq!(at(&mut machine, 103, healthy), Normal);
        }

        #[test]
        fn each_scope_with_hold_evidence_must_recover() {
            let mut machine = Machine::new(true);
            let bad = readings(2.0, 2.0, 3.0);
            let good = readings(0.0, 0.0, 30.0);
            let mut signals = PressureSignals { host: bad, cgroup: bad, cgroup_scope: Some(PressureScope::Omgui) };
            for t in 0..=10 {
                at(&mut machine, t, signals);
            }
            assert_eq!(machine.status.state, Hold);
            signals.host = good;
            for t in 11..=45 {
                assert_eq!(at(&mut machine, t, signals), Hold);
            }
            signals.cgroup = good;
            for t in 46..=75 {
                assert_eq!(at(&mut machine, t, signals), Hold);
            }
            assert_eq!(at(&mut machine, 76, signals), Watch);
            assert_eq!(machine.status.last_transition.unwrap().scope, Some(PressureScope::Omgui));
        }

        #[test]
        fn managed_oom_is_immediate_but_never_inferred_across_cgroups_or_counter_resets() {
            let mut machine = Machine::new(false);
            let signals = |kind, count| PressureSignals {
                cgroup_scope: Some(kind),
                cgroup: PressureReadings { oom_kill_count: count, ..readings(0.0, 0.0, 40.0) },
                ..PressureSignals::default()
            };
            assert_eq!(at(&mut machine, 0, signals(PressureScope::CurrentCgroup, Some(81))), Normal);
            assert_eq!(at(&mut machine, 1, signals(PressureScope::CurrentCgroup, Some(82))), Normal);
            let managed = |count| signals(PressureScope::Omgui, count);
            assert_eq!(at(&mut machine, 2, managed(Some(150))), Normal);
            assert_eq!(at(&mut machine, 3, managed(Some(1))), Normal);
            assert_eq!(at(&mut machine, 4, managed(None)), Normal);
            assert_eq!(at(&mut machine, 5, managed(Some(2))), Hold);
            let change = machine.status.last_transition.unwrap();
            assert_eq!(change.reason, PressureReason::OomKill);
            assert_eq!(change.observed.cgroup.oom_kill_delta, Some(1));
            for t in 6..=40 {
                assert_eq!(at(&mut machine, t, managed(None)), Hold);
            }
            for t in 41..=70 {
                assert_eq!(at(&mut machine, t, managed(Some(2))), Hold);
            }
            assert_eq!(at(&mut machine, 71, managed(Some(3))), Hold);
            for t in 72..=101 {
                assert_eq!(at(&mut machine, t, managed(Some(3))), Hold);
            }
            assert_eq!(at(&mut machine, 102, managed(Some(3))), Watch);
        }

        #[test]
        fn unavailable_samples_cannot_manufacture_pressure_or_bridge_a_suspend() {
            let mut machine = Machine::new(true);
            assert_eq!(at(&mut machine, 0, PressureSignals::default()), Normal);
            let unavailable = serde_json::to_value(machine.status).unwrap();
            assert_eq!(unavailable["available"], false);
            assert!(unavailable["signals"]["host"]["memory_headroom_pct"].is_null());
            assert_eq!(unavailable["sample_seq"], 1);
            let hot = PressureSignals { host: readings(5.0, 2.0, 4.0), ..PressureSignals::default() };
            assert_eq!(at(&mut machine, 1, hot), Normal);
            assert_eq!(at(&mut machine, 20, hot), Normal);
            for t in 21..=29 {
                assert_eq!(at(&mut machine, t, hot), Normal);
            }
            assert_eq!(at(&mut machine, 30, hot), Hold);
        }

        #[test]
        fn parses_kernel_units_and_keeps_absent_fields_unavailable() {
            let mut values = PressureReadings::default();
            read_psi("some avg10=5.00 avg60=4.00 total=100\nfull avg10=NaN avg60=0.00 total=0\n", &mut values);
            assert_eq!(values.memory_some_avg10_pct, Some(5.0));
            assert_eq!(values.memory_full_avg10_pct, None);
            assert_eq!(meminfo_headroom("MemTotal: 1000 kB\nMemFree: 9 kB\nMemAvailable: 80 kB\n"), Some(8.0));
            assert_eq!(meminfo_headroom("MemTotal: 1000 kB\nMemFree: 9 kB\n"), None);
            assert_eq!(field("oom 3\noom_kill 2\noom_group_kill 1\n", "oom_kill"), Some(2));
            assert_eq!(unified_cgroup("2:cpu:/legacy\n0::/workloads/tasks\n"), Some(Path::new(CGROUP_MOUNT).join("workloads/tasks")));
            assert_eq!(unified_cgroup("0::/\n"), Some(PathBuf::from(CGROUP_MOUNT)));
            assert_eq!(unified_cgroup("0::/../../outside\n"), None);
        }
    }
}
