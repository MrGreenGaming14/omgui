use super::{Control, Group, Limits, Owner, Protection, Snapshot, TaskBudget, Usage};
use crate::LockExt;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::{fs::{FileExt, MetadataExt}, process::CommandExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[path = "budget.rs"]
pub(crate) mod budget;
#[path = "history.rs"]
pub(crate) mod history;
pub(super) use budget::{Reservation, analyzer_admission, reserve_analyzer};
pub(super) use history::recent_memory;

const CGROUP: &str = "/sys/fs/cgroup";
const SCOPE_PREFIX: &str = "omgui-work-";
const MAX_GROUPS: usize = 128;
// Emergency backstops for process storms, not estimates of healthy parallelism.
const INSTANCE_PIDS: u64 = 8192;
const WORKLOAD_PIDS: u64 = 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(4);

const KEEPER: &str = r#"
IFS=: read -r id controllers rel </proc/self/cgroup
[ "$id" = 0 ] && [ -z "$controllers" ] || exit 1
scope=/sys/fs/cgroup$rel
work=$scope/work
mkdir "$scope/keeper" "$work"
printf 0 > "$scope/keeper/cgroup.procs"
printf '+cpu +memory +pids' > "$scope/cgroup.subtree_control"
trap 'printf 1 > "$work/cgroup.kill"' EXIT
[ -w "$work/cgroup.kill" ]
printf '%s' "$1" > "$work/pids.max"
printf '%s 100000' "$2" > "$work/cpu.max"
printf '%s' "$3" > "$work/memory.high"
printf '%s' "$4" > "$work/memory.max"
if [ -e "$work/memory.swap.max" ]; then printf '%s' "$5" > "$work/memory.swap.max"; fi
printf '+cpu +memory +pids' > "$work/cgroup.subtree_control"
printf '%s\n' "$work"
read -r shutdown || :
"#;

static MANAGER: OnceLock<Result<Manager, String>> = OnceLock::new();

pub(super) fn pressure_root() -> Option<&'static Path> {
    MANAGER.get()?.as_ref().ok().map(|manager| manager.root.as_path())
}

fn configured_pids(name: &str, fallback: u64) -> u64 {
    match std::env::var(name) {
        Ok(value) => value.parse::<u32>().ok().filter(|n| *n > 0).map(u64::from).unwrap_or_else(|| {
            eprintln!("Ignoring invalid {name}; using {fallback}");
            fallback
        }),
        Err(_) => fallback,
    }
}

pub(super) fn init() -> Protection {
    match MANAGER.get_or_init(|| host_limits().and_then(Manager::start).map_err(|e| format!("Linux cgroup protection unavailable: {e}"))) {
        Ok(manager) => {
            // Sampling and admission must be active even with Process Manager closed.
            super::pressure_status();
            Protection::Active(manager.live_limits())
        }
        Err(reason) => Protection::Unavailable(reason.clone()),
    }
}

pub(super) fn shutdown() {
    if let Some(Ok(manager)) = MANAGER.get() { manager.shutdown(); }
}

pub(super) fn snapshot() -> Snapshot {
    match MANAGER.get() {
        Some(Ok(manager)) => manager.snapshot().unwrap_or_else(|e| Snapshot::unavailable(format!("Can't read Linux workload accounting: {e}"))),
        Some(Err(reason)) => Snapshot::unavailable(reason),
        None => Snapshot::default(),
    }
}

pub(super) fn task_budget() -> Option<TaskBudget> {
    let Some(Ok(manager)) = MANAGER.get() else { return None; };
    let current = number(&manager.root, "pids.current").ok()?;
    Some(TaskBudget { current, limit: manager.limits.tasks })
}

pub(super) fn control(id: u64, action: Control) -> io::Result<()> {
    match MANAGER.get() {
        Some(Ok(manager)) => manager.control(id, action),
        _ => Err(io::Error::new(io::ErrorKind::Unsupported, "Linux process protection is not active")),
    }
}

pub(super) fn enroll(owner: Owner) -> io::Result<Option<Enrollment>> {
    match MANAGER.get() {
        Some(Ok(manager)) => manager.enroll_as(owner, false).map(Some),
        _ => Ok(None),
    }
}

/// Pin the actual leaf while this child is still owned and unreaped. A PID is
/// only a way to read membership at launch, never an exit-time lookup key.
pub fn tracked_child(pid: u32) -> Option<Enrollment> {
    let manager = MANAGER.get()?.as_ref().ok()?;
    let membership = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let group = manager.groups.locked().member(&membership)?;
    // Retaining the enrollment must not count an already running task as pending.
    group.entered();
    Some(group)
}

struct Manager {
    root: PathBuf,
    limits: Limits,
    workload_pids: u64,
    keeper: Mutex<Option<ChildStdin>>,
    stopped: Arc<AtomicBool>,
    groups: Mutex<Groups>,
}

#[derive(Default)]
struct Groups {
    last_id: u64,
    rows: BTreeMap<u64, Arc<Leaf>>,
    applied: Option<(u64, u64)>,
}

struct Leaf {
    owner: Owner,
    path: PathBuf,
    procs: PathBuf,
    stopped: Arc<AtomicBool>,
    entered: AtomicBool,
    closing: Mutex<bool>,
    kill_requested: Mutex<bool>,
    analyzer: bool,
    created: std::time::Instant,
}

pub struct Enrollment(Arc<Leaf>);

impl Enrollment {
    pub fn cgroup_procs(&self) -> &Path { &self.0.procs }

    pub fn entered(&self) { self.0.entered.store(true, Ordering::Relaxed); }

    /// Exact cgroup v2 name, as reported by the kernel and systemd-oomd.
    pub fn cgroup_name(&self) -> Option<&str> {
        self.0.path.to_str()?.strip_prefix(CGROUP).filter(|path| path.starts_with('/'))
    }

    pub fn kill_requested(&self) -> bool {
        self.0.stopped.load(Ordering::Acquire) || *self.0.kill_requested.locked()
    }

    pub fn kernel_oom_kills(&self) -> Option<u64> {
        let events = fs::read_to_string(self.0.path.join("memory.events.local")).ok()?;
        events.lines().find_map(|line| line.strip_prefix("oom_kill ")?.parse().ok())
    }

    pub fn terminal_closed(&self) -> io::Result<()> {
        let mut closing = self.0.closing.locked();
        *closing = true;
        fs::write(self.0.path.join("cgroup.freeze"), "0")
    }

    pub(super) fn attach(self, command: &mut Command) -> io::Result<()> {
        let procs = OpenOptions::new().write(true).open(self.cgroup_procs())?;
        unsafe {
            command.pre_exec(move || {
                if self.0.stopped.load(Ordering::Relaxed) {
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                join_after_fork(&procs)
            });
        }
        Ok(())
    }
}

impl Manager {
    fn start(limits: Limits) -> io::Result<Self> {
        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
        let scope = format!("{SCOPE_PREFIX}{}-{:016x}.scope", std::process::id(), u64::from_ne_bytes(nonce));
        let child = Command::new("systemd-run")
            .args(["--user", "--scope", "--quiet", "--collect", "--unit", &scope,
                "-p", "Delegate=cpu memory pids", "-p", "TasksMax=infinity", "--", "/bin/sh", "-euc", KEEPER, "omgui-keeper"])
            .args([limits.tasks, limits.cpu_percent * 1000, limits.memory_high, limits.memory_max, limits.memory_max / 8].map(|n| n.to_string()))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let (root, stdin) = start_keeper(child, scope, STARTUP_TIMEOUT)?;
        let manager = Self {
            root, limits, workload_pids: configured_pids("OMGUI_WORKLOAD_PIDS_MAX", WORKLOAD_PIDS).min((limits.tasks / 2).max(1)),
            keeper: Mutex::new(Some(stdin)), stopped: Arc::default(), groups: Mutex::default(),
        };

        // The enrollment probe must work even when all ordinary launches are held.
        let group = manager.create(&mut manager.groups.locked(), Owner::Job("Process protection probe".into()), false)?;
        let mut probe = Command::new("/bin/true");
        group.attach(&mut probe)?;
        if !probe.status()?.success() { return Err(io::Error::other("could not enter the delegated workload scope")); }
        Ok(manager)
    }

    fn shutdown(&self) {
        self.stopped.store(true, Ordering::Release);
        drop(self.keeper.locked().take());
    }

    fn live_limits(&self) -> Limits {
        Limits {
            memory_high: number(&self.root, "memory.high").unwrap_or(self.limits.memory_high),
            memory_max: number(&self.root, "memory.max").unwrap_or(self.limits.memory_max),
            ..self.limits
        }
    }

    fn enroll_as(&self, owner: Owner, analyzer: bool) -> io::Result<Enrollment> {
        let status = super::pressure_status();
        let mut groups = self.groups.locked();
        self.admit(&mut groups, &owner, analyzer, status)?;
        self.create(&mut groups, owner, analyzer)
    }

    fn create(&self, groups: &mut Groups, owner: Owner, analyzer: bool) -> io::Result<Enrollment> {
        if self.stopped.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "OMGUI process manager is shutting down"));
        }
        let max_groups = MAX_GROUPS.min(self.limits.tasks as usize);
        if groups.rows.len() >= max_groups { groups.reap(); }
        if groups.rows.len() >= max_groups {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, format!("workload_group_limit: {} of {max_groups} workload groups occupied", groups.rows.len())));
        }
        let pending = groups.rows.values().filter(|leaf| !leaf.entered.load(Ordering::Relaxed) && Arc::strong_count(leaf) > 1).count() as u64;
        let current = number(&self.root, "pids.current")?;
        if current.saturating_add(pending) >= self.limits.tasks {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, format!("aggregate_pid_limit: {current} tasks plus {pending} pending of {}", self.limits.tasks)));
        }
        let id = groups.last_id + 1;
        let path = self.root.join(id.to_string());
        let procs = path.join("cgroup.procs");
        fs::create_dir(&path)?;
        if let Err(error) = fs::write(path.join("pids.max"), self.workload_pids.to_string()) {
            let _ = fs::remove_dir(&path);
            return Err(error);
        }
        let leaf = Arc::new(Leaf {
            owner, path, procs, stopped: Arc::clone(&self.stopped), entered: AtomicBool::new(false), closing: Mutex::new(false),
            kill_requested: Mutex::new(false),
            analyzer, created: std::time::Instant::now(),
        });
        groups.last_id = id;
        groups.rows.insert(id, Arc::clone(&leaf));
        Ok(Enrollment(leaf))
    }

    fn snapshot(&self) -> io::Result<Snapshot> {
        let total = usage(&self.root)?;
        let groups: Vec<_> = {
            let mut groups = self.groups.locked();
            groups.reap();
            groups.rows.iter().map(|(&id, leaf)| (id, leaf.owner.clone(), leaf.path.clone())).collect()
        };
        let groups = groups.into_iter().filter_map(|(id, owner, path)| {
            let state = fs::read_to_string(path.join("cgroup.events")).ok()?;
            if field(&state, "populated") == 0 { return None; }
            let paused = matches!(owner, Owner::Terminal { .. })
                && (field(&state, "frozen") == 1 || number(&path, "cgroup.freeze").ok() == Some(1));
            Some(Group {
                id, owner, usage: usage(&path).ok()?, paused,
            })
        }).collect();
        Ok(Snapshot { protection: Protection::Active(self.live_limits()), total, groups })
    }

    fn control(&self, id: u64, action: Control) -> io::Result<()> {
        let leaf = self.groups.locked().rows.get(&id).cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "This workload has already exited"))?;
        match action {
            Control::Kill => {
                // Serialize exit attribution with the kernel write. A failed
                // request must not mask a later unrelated kill.
                let mut requested = leaf.kill_requested.locked();
                fs::write(leaf.path.join("cgroup.kill"), "1")?;
                *requested = true;
                Ok(())
            }
            Control::Pause | Control::Resume if matches!(leaf.owner, Owner::Terminal { .. }) => {
                let closing = leaf.closing.locked();
                if *closing {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "This terminal is closing"));
                }
                if !leaf.entered.load(Ordering::Relaxed) {
                    return Err(io::Error::new(io::ErrorKind::WouldBlock, "This terminal is still starting"));
                }
                fs::write(leaf.path.join("cgroup.freeze"), if action == Control::Pause { "1" } else { "0" })
            }
            _ => Err(io::Error::new(io::ErrorKind::Unsupported, "Only terminals can be paused without timing out their app protocol")),
        }
    }
}

impl Drop for Manager {
    fn drop(&mut self) { self.shutdown(); }
}

impl Groups {
    fn member(&self, membership: &str) -> Option<Enrollment> {
        let path = membership.lines().find_map(|line| line.strip_prefix("0::/"))?;
        let id = path.rsplit('/').next()?.parse::<u64>().ok()?;
        let group = Enrollment(self.rows.get(&id)?.clone());
        (group.cgroup_name()?.strip_prefix('/')? == path).then_some(group)
    }

    fn reap(&mut self) {
        self.rows.retain(|_, leaf| Arc::strong_count(leaf) > 1 || match fs::remove_dir(&leaf.path) {
            Ok(()) => false,
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        });
    }
}

fn host_limits() -> io::Result<Limits> {
    let mem = fs::read_to_string("/proc/meminfo")?;
    let mut memory = field(&mem, "MemTotal:") * 1024;
    let mut tasks = u64::MAX;
    let relative = fs::read_to_string("/proc/self/cgroup")?;
    let relative = relative.lines().find_map(|line| line.strip_prefix("0::/"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "cgroup v2 is not active"))?;
    let current = Path::new(CGROUP).join(relative);
    for ancestor in current.ancestors().take_while(|path| path.starts_with(CGROUP)) {
        if let Ok(value) = number(ancestor, "memory.max") { memory = memory.min(value); }
        if let Ok(value) = number(ancestor, "pids.max") { tasks = tasks.min(value); }
    }
    let cores = std::thread::available_parallelism()?.get() as u64;
    let tasks = (tasks / 4 * 3).min(configured_pids("OMGUI_INSTANCE_PIDS_MAX", INSTANCE_PIDS));
    if tasks == 0 || memory < 64 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "not enough resources for a separate workload budget"));
    }
    let memory_max = memory / 8 * 7;
    let budget_cores = (cores * 3 / 4).min((memory_max / (1024 * 1024 * 1024)).max(1));
    Ok(Limits { tasks, memory_high: memory / 5 * 3, memory_max, cpu_percent: (budget_cores * 100).max(50) })
}

fn usage(path: &Path) -> io::Result<Usage> {
    let memory_events = fs::read_to_string(path.join("memory.events"))?;
    Ok(Usage {
        tasks: number(path, "pids.current")?,
        memory: number(path, "memory.current")?,
        resident: field(&fs::read_to_string(path.join("memory.stat"))?, "anon"),
        cpu_usec: field(&fs::read_to_string(path.join("cpu.stat"))?, "usage_usec"),
        task_limit_hits: field(&fs::read_to_string(path.join("pids.events"))?, "max"),
        memory_throttles: field(&memory_events, "high"),
        oom_kills: field(&memory_events, "oom_kill"),
    })
}

fn number(path: &Path, file: &str) -> io::Result<u64> {
    let text = fs::read_to_string(path.join(file))?;
    text.trim().parse().map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn field(text: &str, key: &str) -> u64 {
    text.lines().find_map(|line| {
        let mut words = line.split_ascii_whitespace();
        if words.next()? == key { words.next()?.parse().ok() } else { None }
    }).unwrap_or_default()
}

pub fn join_terminal(procs: &Path) -> io::Result<()> {
    let (scope, owner) = terminal_scope(procs)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid OMGUI workload cgroup"))?;
    let status = fs::read_to_string("/proc/self/status")?;
    let parent = field(&status, "PPid:");
    let uid = status.lines().find_map(|line| {
        let mut words = line.split_ascii_whitespace();
        if words.next()? != "Uid:" { return None; }
        words.next()?;
        words.next()?.parse::<u32>().ok()
    }).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing effective UID in /proc/self/status"))?;
    if u64::from(owner) != parent || fs::metadata(scope)?.uid() != uid {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "PTY cgroup is not owned by the launching desktop"));
    }
    OpenOptions::new().write(true).open(procs)?.write_all(b"0")
}

fn terminal_scope(procs: &Path) -> Option<(&Path, u32)> {
    if !procs.starts_with(CGROUP) || procs.components().any(|c| c == Component::ParentDir) || procs.file_name()? != "cgroup.procs" {
        return None;
    }
    let leaf = procs.parent()?;
    leaf.file_name()?.to_str()?.parse::<u64>().ok()?;
    let work = leaf.parent()?;
    if work.file_name()? != "work" { return None; }
    let scope = work.parent()?;
    let name = scope.file_name()?.to_str()?;
    let (pid, nonce) = name.strip_prefix(SCOPE_PREFIX)?.strip_suffix(".scope")?.split_once('-')?;
    if nonce.len() != 16 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    Some((scope, pid.parse().ok()?))
}

fn join_after_fork(procs: &File) -> io::Result<()> {
    loop {
        match procs.write_at(b"0", 0) {
            Ok(1) => return Ok(()),
            Ok(_) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn start_keeper(mut child: Child, scope: String, timeout: Duration) -> io::Result<(PathBuf, ChildStdin)> {
    let stdin = child.stdin.take().expect("keeper stdin piped");
    let stdout = child.stdout.take().expect("keeper stdout piped");
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (child_tx, child_rx) = mpsc::sync_channel::<Child>(1);
    let reaper = std::thread::Builder::new().name("omgui-workload-keeper".into()).spawn(move || {
        let root = (|| {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line)?;
            let root = PathBuf::from(line.trim_end_matches('\n'));
            if !root.starts_with(CGROUP) || root.file_name().is_none_or(|name| name != "work")
                || root.parent().and_then(Path::file_name).is_none_or(|name| name != scope.as_str()) {
                return Err(io::Error::other("systemd did not initialize the delegated workload scope"));
            }
            Ok(root)
        })();
        let _ = ready_tx.send(root);
        if let Ok(mut child) = child_rx.recv() { let _ = child.wait(); }
    });
    let root = reaper.and_then(|_| ready_rx.recv_timeout(timeout).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => io::Error::new(io::ErrorKind::TimedOut, "systemd workload scope did not become ready"),
        mpsc::RecvTimeoutError::Disconnected => io::Error::other("systemd workload keeper stopped before becoming ready"),
    })).and_then(|root| root);
    match root {
        Ok(root) => match child_tx.send(child) {
            Ok(()) => Ok((root, stdin)),
            Err(error) => {
                drop(stdin);
                let mut child = error.0;
                let _ = child.kill();
                let _ = child.wait();
                Err(io::Error::other("systemd workload keeper reaper stopped"))
            }
        },
        Err(error) => {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
