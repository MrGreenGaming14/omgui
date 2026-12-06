use super::{Control, Group, Limits, Owner, Protection, Snapshot, Usage};
use crate::LockExt;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt};
use std::path::{Component, Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CGROUP: &str = "/sys/fs/cgroup";
const SCOPE_PREFIX: &str = "omgui-work-";
const MAX_GROUPS: usize = 128;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(4);

// Keep the scope alive on a close-on-exec pipe owned by the desktop. Move the
// keeper out of the workload budget so it can clean up even if that budget is
// exhausted. EOF also runs cleanup if the desktop is killed.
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

// Deliberately not lazy: linking the utilities into a CLI, test or child stub
// must not start a systemd scope on its first process launch.
static MANAGER: OnceLock<Result<Manager, String>> = OnceLock::new();

pub(super) fn init() -> Protection {
    match MANAGER.get_or_init(|| host_limits().and_then(Manager::start).map_err(|e| format!("Linux cgroup protection unavailable: {e}"))) {
        Ok(_) => Protection::Active,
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

pub(super) fn control(id: u64, action: Control) -> io::Result<()> {
    match MANAGER.get() {
        Some(Ok(manager)) => manager.control(id, action),
        _ => Err(io::Error::new(io::ErrorKind::Unsupported, "Linux process protection is not active")),
    }
}

pub(super) fn enroll(owner: Owner) -> io::Result<Option<Enrollment>> {
    match MANAGER.get() {
        Some(Ok(manager)) => manager.enroll(owner).map(Some),
        _ => Ok(None),
    }
}

struct Manager {
    root: PathBuf,
    limits: Limits,
    keeper: Mutex<Option<ChildStdin>>,
    stopped: Arc<AtomicBool>,
    groups: Mutex<Groups>,
}

#[derive(Default)]
struct Groups {
    last_id: u64,
    rows: BTreeMap<u64, Arc<Leaf>>,
}

struct Leaf {
    owner: Owner,
    path: PathBuf,
    procs: PathBuf,
    stopped: Arc<AtomicBool>,
}

/// Holds a fresh cgroup open until its command can enter it, even when empty.
pub struct Enrollment(Arc<Leaf>);

impl Enrollment {
    pub fn cgroup_procs(&self) -> &Path { &self.0.procs }

    pub(super) fn attach(self, command: &mut Command) -> io::Result<()> {
        let procs = CString::new(self.cgroup_procs().as_os_str().as_bytes())?;
        // SAFETY: The closure only uses async-signal-safe Linux I/O and constructs
        // an errno-backed io::Error. Holding the leaf prevents it being reaped
        // between construction of the command and its fork.
        unsafe {
            command.pre_exec(move || {
                if self.0.stopped.load(Ordering::Relaxed) {
                    return Err(io::Error::from_raw_os_error(libc::ECANCELED));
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
        let mut child = Command::new("systemd-run")
            .args(["--user", "--scope", "--quiet", "--collect", "--unit", &scope,
                "-p", "Delegate=cpu memory pids", "-p", "TasksMax=infinity", "--", "/bin/sh", "-euc", KEEPER, "omgui-keeper"])
            .args([limits.tasks, limits.cpu_percent * 1000, limits.memory_high, limits.memory_max, limits.memory_max / 8].map(|n| n.to_string()))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let stdin = child.stdin.take().expect("keeper stdin piped");
        let stdout = child.stdout.take().expect("keeper stdout piped");
        let root = (|| {
            readable(stdout.as_fd(), STARTUP_TIMEOUT)?;
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line)?;
            let root = PathBuf::from(line.trim_end_matches('\n'));
            if !root.starts_with(CGROUP) || root.file_name().is_none_or(|name| name != "work")
                || root.parent().and_then(Path::file_name).is_none_or(|name| name != scope.as_str()) {
                return Err(io::Error::other("systemd did not initialize the delegated workload scope"));
            }
            Ok(root)
        })();
        if root.is_err() { let _ = child.kill(); }
        std::thread::Builder::new().name("omgui-workload-keeper".into()).spawn(move || { let _ = child.wait(); })?;
        let manager = Self {
            root: root?, limits, keeper: Mutex::new(Some(stdin)), stopped: Arc::default(), groups: Mutex::default(),
        };

        // A desktop started outside the user manager's delegation (e.g. certain
        // SSH logins) may be able to create the scope but not migrate children.
        let group = manager.enroll(Owner::Job("Process protection probe".into()))?;
        let mut probe = Command::new("/bin/true");
        group.attach(&mut probe)?;
        if !probe.status()?.success() { return Err(io::Error::other("could not enter the delegated workload scope")); }
        Ok(manager)
    }

    fn shutdown(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        drop(self.keeper.locked().take());
    }

    fn enroll(&self, owner: Owner) -> io::Result<Enrollment> {
        let mut groups = self.groups.locked();
        if self.stopped.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "OMGUI process manager is shutting down"));
        }
        let max_groups = MAX_GROUPS.min(self.limits.tasks as usize);
        if groups.rows.len() >= max_groups { groups.reap(); }
        // pids.max restricts fork/clone *inside* a cgroup, not migration of a
        // just-spawned root. Bound root admissions too. Concurrent forks can
        // still fill the remaining slots before a root enters.
        let pending = groups.rows.values().filter(|leaf| Arc::strong_count(leaf) > 1).count() as u64;
        if groups.rows.len() >= max_groups || number(&self.root, "pids.current")?.saturating_add(pending) >= self.limits.tasks {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "OMGUI workload task budget is full; stop or wait for a workload"));
        }
        let id = groups.last_id + 1;
        let path = self.root.join(id.to_string());
        let procs = path.join("cgroup.procs");
        fs::create_dir(&path)?;
        let leaf = Arc::new(Leaf { owner, path, procs, stopped: Arc::clone(&self.stopped) });
        groups.last_id = id;
        groups.rows.insert(id, Arc::clone(&leaf));
        Ok(Enrollment(leaf))
    }

    fn snapshot(&self) -> io::Result<Snapshot> {
        let total = usage(&self.root)?;
        let groups: Vec<_> = {
            let mut groups = self.groups.locked();
            groups.reap();
            groups.rows.iter().map(|(&id, leaf)| (id, Arc::clone(leaf))).collect()
        };
        let groups = groups.into_iter().filter_map(|(id, leaf)| {
            let state = fs::read_to_string(leaf.path.join("cgroup.events")).ok()?;
            if field(&state, "populated") == 0 { return None; }
            let paused = matches!(leaf.owner, Owner::Terminal { .. })
                && (field(&state, "frozen") == 1 || number(&leaf.path, "cgroup.freeze").ok() == Some(1));
            Some(Group {
                id, owner: leaf.owner.clone(), usage: usage(&leaf.path).ok()?, paused,
            })
        }).collect();
        Ok(Snapshot { protection: Protection::Active, limits: Some(self.limits), total, groups })
    }

    fn control(&self, id: u64, action: Control) -> io::Result<()> {
        let leaf = self.groups.locked().rows.get(&id).cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "This workload has already exited"))?;
        match action {
            Control::Kill => fs::write(leaf.path.join("cgroup.kill"), "1"),
            Control::Pause | Control::Resume if matches!(leaf.owner, Owner::Terminal { .. }) => {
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
    fn reap(&mut self) {
        // Cgroupfs allows rmdir on empty groups even though they expose files;
        // the kernel refuses populated ones, including those with detached jobs.
        self.rows.retain(|_, leaf| Arc::strong_count(leaf) > 1 || match fs::remove_dir(&leaf.path) {
            Ok(()) => false,
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        });
    }
}

fn host_limits() -> io::Result<Limits> {
    let mem = fs::read_to_string("/proc/meminfo")?;
    let mut memory = field(&mem, "MemTotal:") * 1024;
    let available = field(&mem, "MemAvailable:") * 1024;
    if available != 0 { memory = memory.min(available.max(64 * 1024 * 1024)); }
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
    let tasks = (tasks / 4 * 3).min((cores * 48).clamp(128, 2048));
    if tasks < 8 || memory < 64 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "not enough resources for a separate workload budget"));
    }
    let memory_max = memory / 4 * 3;
    // Cargo's implicit parallelism comes from Rust's available_parallelism,
    // which reads the enclosing cgroup's quota. Don't override user job settings.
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

/// PTY bootstrap: portable-pty does not expose the native pre-exec hook.
/// Only accept a workload leaf under a scope of the shape created above.
pub fn join_terminal(procs: &Path) -> io::Result<()> {
    let (scope, owner) = terminal_scope(procs)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid OMGUI workload cgroup"))?;
    // SAFETY: getppid/geteuid only query the bootstrap process's credentials.
    let (parent, uid) = unsafe { (libc::getppid() as u32, libc::geteuid()) };
    if owner != parent || fs::metadata(scope)?.uid() != uid {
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

fn join_after_fork(path: &CStr) -> io::Result<()> {
    // SAFETY: path is a NUL-terminated preallocated string, and write reads one
    // byte from static storage. close follows every successful open.
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if fd < 0 { return Err(io::Error::last_os_error()); }
        let result = loop {
            if libc::write(fd, b"0".as_ptr().cast(), 1) == 1 { break Ok(()); }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted { break Err(error); }
        };
        libc::close(fd);
        result
    }
}

fn readable(fd: std::os::fd::BorrowedFd<'_>, timeout: Duration) -> io::Result<()> {
    let start = Instant::now();
    let mut event = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    while let Some(remaining) = timeout.checked_sub(start.elapsed()) {
        // SAFETY: poll receives a valid mutable pollfd and never retains it.
        match unsafe { libc::poll(&mut event, 1, remaining.as_millis() as i32) } {
            ready if ready > 0 => return Ok(()),
            0 => break,
            _ => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted { return Err(error); }
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "systemd workload scope did not become ready"))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
