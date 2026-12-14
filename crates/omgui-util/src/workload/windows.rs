//! Instance budget → workload → optional process-wrap lifetime job. Assignment happens
//! before the first user instruction; the desktop never joins the budget itself.
use super::{Control, Group, Limits, MemorySample, Owner, PressureSignals, PressureState, Protection, Snapshot, TaskBudget, Usage, pressure_status};
use crate::LockExt;
use std::{collections::BTreeMap, io, os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle}, sync::{Arc, Mutex, OnceLock}, time::Instant};
use windows::{Win32::{Foundation::*, System::{Diagnostics::ToolHelp::*, IO::*, JobObjects::*, Memory::*, ProcessStatus::*, SystemInformation::*, SystemServices::{JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT, JOB_OBJECT_MSG_JOB_MEMORY_LIMIT}, Threading::*}}, core::{BOOL, PWSTR}};

#[path = "history.rs"]
pub(crate) mod history;
pub(super) use history::recent_memory;

const MIB: u64 = 1024 * 1024;
pub(super) const SUSPENDED: u32 = CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0;
static MANAGER: OnceLock<Result<Manager, String>> = OnceLock::new();

fn handle(h: &OwnedHandle) -> HANDLE { HANDLE(h.as_raw_handle()) }
// Only pass fresh, successful handle-returning calls which transfer ownership.
fn own(h: HANDLE) -> OwnedHandle { unsafe { OwnedHandle::from_raw_handle(h.0) } }

#[derive(Debug)]
struct Job(OwnedHandle);

impl Job {
    fn new(tasks: u64, memory: u64, port: HANDLE, id: u64) -> io::Result<Self> {
        let job = Self(own(unsafe { CreateJobObjectW(None, None)? }));
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_JOB_MEMORY;
        limits.BasicLimitInformation.ActiveProcessLimit = tasks as u32;
        limits.JobMemoryLimit = memory as usize;
        job.set(JobObjectExtendedLimitInformation, &limits)?;
        // Keys are never dereferenced or reused, even for late packets after exit.
        job.set(JobObjectAssociateCompletionPortInformation, &JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: id as usize as _, CompletionPort: port,
        })?;
        Ok(job)
    }

    fn set<T>(&self, class: JOBOBJECTINFOCLASS, value: &T) -> io::Result<()> {
        unsafe { SetInformationJobObject(handle(&self.0), class, std::ptr::from_ref(value).cast(), size_of::<T>() as u32)?; }
        Ok(())
    }

    fn accounting(&self) -> io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
        let mut data = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe { QueryInformationJobObject(Some(handle(&self.0)), JobObjectBasicAccountingInformation,
            std::ptr::from_mut(&mut data).cast(), size_of_val(&data) as u32, None)?; }
        Ok(data)
    }

    fn usage(&self, hits: Hits) -> io::Result<Usage> {
        let data = self.accounting()?;
        Ok(Usage { tasks: data.ActiveProcesses.into(), cpu_usec: (data.TotalKernelTime + data.TotalUserTime) as u64 / 10,
            task_limit_hits: hits.process, memory_limit_hits: hits.memory, ..Usage::default() })
    }

    fn memory(&self, usage: &mut Usage, now: u64) -> io::Result<MemorySample> {
        // Two DWORDs followed by a variable-length array of pointer-sized process IDs.
        let header = 8 / size_of::<usize>();
        let mut ids = vec![0usize; header + usage.tasks as usize + 8];
        let count = loop {
            let result = unsafe { QueryInformationJobObject(Some(handle(&self.0)), JobObjectBasicProcessIdList,
                ids.as_mut_ptr().cast(), size_of_val(ids.as_slice()) as u32, None) };
            match result {
                Ok(()) => break unsafe { (*ids.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()).NumberOfProcessIdsInList as usize },
                Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => ids.resize(ids.len() * 2, 0),
                Err(e) => return Err(e.into()),
            }
        };
        let mut sample = MemorySample { sampled_at_unix_ms: now, ..Default::default() };
        for &pid in &ids[header..header + count] {
            // Opening a PID can race exit/reuse. Check the pinned handle against this job.
            unsafe {
                let Ok(raw) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32) else { continue };
                let process = own(raw);
                let mut member = BOOL::default();
                if IsProcessInJob(handle(&process), Some(handle(&self.0)), &mut member).is_err() || !member.as_bool() { continue; }
                let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
                let size = size_of_val(&counters) as u32;
                if GetProcessMemoryInfo(raw, std::ptr::from_mut(&mut counters).cast(), size).is_err() { continue; }
                usage.memory += counters.PrivateUsage as u64;
                let mut path = [0u16; 1024];
                let mut len = path.len() as u32;
                let name = if QueryFullProcessImageNameW(raw, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len).is_ok() {
                    let file = path[..len as usize].rsplit(|&ch| ch == b'\\' as u16).next().unwrap_or_default();
                    String::from_utf16_lossy(file).to_ascii_lowercase()
                } else { String::new() };
                history::account(&mut sample, name.trim_end_matches(".exe"), counters.WorkingSetSize as u64);
            }
        }
        usage.resident = sample.peak_bytes;
        Ok(sample)
    }

    fn kill(&self) -> io::Result<()> { unsafe { TerminateJobObject(handle(&self.0), 1)?; } Ok(()) }
}

#[derive(Default, Clone, Copy)]
struct Hits { process: u64, memory: u64 }
struct Leaf { charged: u64, job: Arc<Job>, owner: Owner, created: Instant, analyzer: bool, hits: Hits }
#[derive(Default)]
struct Groups { next: u64, rows: BTreeMap<u64, Leaf>, hits: Hits, closed: bool }
struct Manager { sampling: Mutex<()>, root: Job, port: OwnedHandle, low: OwnedHandle, limits: Limits, per_job: u64, groups: Mutex<Groups> }

fn memory_status() -> io::Result<MEMORYSTATUSEX> {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut status)?; }
    Ok(status)
}

fn estimate(owner: &Owner, analyzer: bool, total: u64) -> u64 {
    if analyzer { return (total / 5).clamp(512 * MIB, 6144 * MIB); }
    match owner {
        Owner::Session(_) => 256 * MIB,
        Owner::Job(label) if label.starts_with("Jam: ") => 256 * MIB,
        _ => 32 * MIB,
    }
}

impl Manager {
    fn new() -> io::Result<Self> {
        let total = memory_status()?.ullTotalPhys;
        let cores = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as u64;
        // The kernel stores JobMemoryLimit in whole pages.
        let mut info = SYSTEM_INFO::default();
        unsafe { GetSystemInfo(&mut info); }
        let page = u64::from(info.dwPageSize);
        let memory_max = total / 8 * 7 / page * page;
        let cpu_percent = ((cores * 3 / 4).min((memory_max >> 30).max(1)) * 100).max(50);
        let tasks = super::configured_pids("OMGUI_INSTANCE_PIDS_MAX", 8192);
        let per_job = super::configured_pids("OMGUI_WORKLOAD_PIDS_MAX", 1024).min((tasks / 2).max(1));
        let mut limits = Limits { tasks, memory_high: 0, memory_max, cpu_percent };
        let port = own(unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1)? });
        let low = own(unsafe { CreateMemoryResourceNotification(LowMemoryResourceNotification)? });
        let root = Job::new(tasks, memory_max, handle(&port), 0)?;
        // Windows rates are hundredths of machine capacity; the UI uses 100% per core.
        if let Err(error) = root.set(JobObjectCpuRateControlInformation, &JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
            ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 { CpuRate: (cpu_percent * 100 / cores.max(1)).max(1) as u32 },
        }) {
            // Remote Desktop's Dynamic Fair Share Scheduling can disable CPU rate control.
            if !matches!(error.raw_os_error(), Some(1 | 50)) { return Err(error); }
            limits.cpu_percent = 0;
        }
        // An inherited job with UI restrictions may allow job creation but refuse nesting.
        // Probe with a suspended system executable, never a PATH lookup or user command.
        use std::os::windows::{ffi::OsStringExt, process::CommandExt};
        let mut buf = [0u16; 32768];
        let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        if len == 0 || len >= buf.len() { return Err(io::Error::last_os_error()); }
        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])).join("cmd.exe");
        let mut probe = std::process::Command::new(path).creation_flags(SUSPENDED).spawn()?;
        let result = unsafe { AssignProcessToJobObject(handle(&root.0), HANDLE(probe.as_raw_handle())) };
        let _ = probe.kill();
        probe.wait()?;
        result?;
        Ok(Self { sampling: Mutex::default(), root, port, low, limits, per_job, groups: Mutex::default() })
    }

    fn drain(&self, groups: &mut Groups) {
        let (mut message, mut key, mut value) = (0, 0, std::ptr::null_mut());
        while unsafe { GetQueuedCompletionStatus(handle(&self.port), &mut message, &mut key, &mut value, 0) }.is_ok() {
            let hits = if key == 0 { &mut groups.hits }
                else if let Some(leaf) = groups.rows.get_mut(&(key as u64)) { &mut leaf.hits } else { continue };
            match message {
                JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT => hits.process += 1,
                JOB_OBJECT_MSG_JOB_MEMORY_LIMIT => hits.memory += 1,
                _ => {}
            }
        }
    }

    fn room(&self, groups: &Groups, status: &MEMORYSTATUSEX) -> io::Result<u64> {
        let mut low = BOOL::default();
        unsafe { QueryMemoryResourceNotification(handle(&self.low), &mut low)?; }
        if low.as_bool() { return Ok(0); }
        let mut free = status.ullAvailPhys.saturating_sub(status.ullTotalPhys / 10).min(status.ullAvailPageFile);
        let mut remaining = self.limits.memory_max;
        for leaf in groups.rows.values() {
            // The sampler measures private commit. Reserve unsampled growth under the
            // same lock as enrollment, without opening every process on every launch.
            remaining = remaining.saturating_sub(leaf.charged);
            if leaf.analyzer || leaf.created.elapsed().as_secs() < 15 {
                let pending = estimate(&leaf.owner, leaf.analyzer, status.ullTotalPhys).saturating_sub(leaf.charged);
                free = free.saturating_sub(pending);
                remaining = remaining.saturating_sub(pending);
            }
        }
        Ok(free.min(remaining))
    }

    fn admit(&self, groups: &mut Groups, owner: &Owner, analyzer: bool, enforce: bool) -> io::Result<()> {
        if groups.closed { return Err(io::Error::other("Workload manager has shut down")); }
        if !enforce { return Ok(()); }
        let status = memory_status()?;
        if self.room(groups, &status)? < estimate(owner, analyzer, status.ullTotalPhys) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "memory_headroom: insufficient memory after reserves; retry after memory recovers"));
        }
        Ok(())
    }

    fn snapshot(&self, now: u64) -> io::Result<Snapshot> {
        // Serialize samples, but never hold the launch/stop lock across a PID walk.
        let _sampling = self.sampling.locked();
        let (mut total, jobs) = {
            let mut state = self.groups.locked();
            self.drain(&mut state);
            let mut jobs = Vec::new();
            state.rows.retain(|_, leaf| Arc::strong_count(&leaf.job) > 1 || !leaf.job.accounting().is_ok_and(|a| a.ActiveProcesses == 0));
            for (&id, leaf) in &state.rows {
                let usage = leaf.job.usage(leaf.hits)?;
                if usage.tasks > 0 { jobs.push((id, leaf.owner.clone(), leaf.job.clone(), usage)); }
            }
            (self.root.usage(state.hits)?, jobs)
        };
        let mut groups = Vec::with_capacity(jobs.len());
        let mut samples = Vec::with_capacity(jobs.len());
        for (id, owner, job, mut usage) in jobs {
            let sample = job.memory(&mut usage, now)?;
            total.memory += usage.memory;
            total.resident += usage.resident;
            samples.push((id, (sample.peak_bytes > 0).then_some(sample)));
            groups.push(Group { id, owner, usage, paused: false });
        }
        let mut state = self.groups.locked();
        for group in &groups {
            if let Some(leaf) = state.rows.get_mut(&group.id) { leaf.charged = group.usage.memory; }
        }
        drop(state);
        history::record(samples);
        Ok(Snapshot { protection: Protection::Active(self.limits), total, groups })
    }
}

fn manager() -> Option<&'static Manager> { MANAGER.get()?.as_ref().ok() }

pub(super) fn init() -> Protection {
    match MANAGER.get_or_init(|| Manager::new().map_err(|e| format!("Windows Job Object protection unavailable: {e}"))) {
        Ok(m) => { pressure_status(); Protection::Active(m.limits) }
        Err(reason) => Protection::Unavailable(reason.clone()),
    }
}

pub(super) fn shutdown() {
    if let Some(m) = manager() {
        let mut state = m.groups.locked();
        state.closed = true;
        let _ = m.root.kill();
        state.rows.clear();
    }
}

pub(super) fn snapshot() -> Snapshot {
    match MANAGER.get() {
        Some(Ok(m)) => m.snapshot(crate::time::now_ms() as u64).unwrap_or_else(|e| Snapshot::unavailable(format!("Windows workload accounting unavailable: {e}"))),
        Some(Err(reason)) => Snapshot::unavailable(reason),
        None => Snapshot::default(),
    }
}

pub(super) fn task_budget() -> Option<TaskBudget> {
    let m = manager()?;
    Some(TaskBudget { current: m.root.accounting().ok()?.ActiveProcesses.into(), limit: m.limits.tasks })
}

pub(super) fn control(id: u64, action: Control) -> io::Result<()> {
    if action != Control::Kill { return Err(io::Error::new(io::ErrorKind::Unsupported, "Windows workloads cannot be paused or resumed")); }
    let m = manager().ok_or_else(|| io::Error::other("Windows protection is not active"))?;
    let state = m.groups.locked();
    let leaf = state.rows.get(&id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Workload exited"))?;
    leaf.job.kill()
}

pub(super) fn pressure() -> (PressureSignals, bool) {
    let mut signals = PressureSignals::default();
    let Ok(status) = memory_status() else { return (signals, false) };
    signals.host.memory_headroom_pct = Some(100. * status.ullAvailPhys as f64 / status.ullTotalPhys as f64);
    let short = manager().and_then(|m| m.room(&m.groups.locked(), &status).ok()).is_some_and(|free| free < 256 * MIB);
    (signals, short)
}

pub(super) fn analyzer_admission() -> io::Result<()> {
    if let Some(m) = manager() {
        let status = pressure_status();
        m.admit(&mut m.groups.locked(), &Owner::Job(String::new()), true, status.enforce)?;
    }
    Ok(())
}

pub(super) fn enroll(owner: Owner) -> io::Result<Option<Enrollment>> { reserve(owner, false) }

pub(super) fn reserve(owner: Owner, analyzer: bool) -> io::Result<Option<Enrollment>> {
    let Some(m) = manager() else { return Ok(None) };
    let status = pressure_status();
    if status.enforce && status.state == PressureState::Hold {
        return Err(io::Error::new(io::ErrorKind::WouldBlock, "memory_pressure: launches on hold; retry after memory recovers"));
    }
    let mut state = m.groups.locked();
    if state.rows.len() >= 128 {
        state.rows.retain(|_, leaf| Arc::strong_count(&leaf.job) > 1 || !leaf.job.accounting().is_ok_and(|a| a.ActiveProcesses == 0));
        if state.rows.len() >= 128 { return Err(io::Error::new(io::ErrorKind::WouldBlock, "workload_group_limit: 128 groups occupied")); }
    }
    m.admit(&mut state, &owner, analyzer, status.enforce)?;
    state.next += 1;
    let id = state.next;
    let job = Arc::new(Job::new(m.per_job, m.limits.memory_max, handle(&m.port), id)?);
    state.rows.insert(id, Leaf { owner, charged: 0, job: job.clone(), hits: Hits::default(), analyzer, created: Instant::now() });
    Ok(Some(Enrollment(job)))
}

#[derive(Debug)]
pub struct Enrollment(Arc<Job>);

impl Enrollment {
    pub(super) fn assign(&self, raw: RawHandle, resume: bool) -> io::Result<()> {
        let m = manager().ok_or_else(|| io::Error::other("Windows protection is not active"))?;
        let state = m.groups.locked();
        if state.closed { return Err(io::Error::other("Workload manager has shut down")); }
        let process = HANDLE(raw);
        unsafe {
            AssignProcessToJobObject(handle(&m.root.0), process)?;
            AssignProcessToJobObject(handle(&self.0.0), process)?;
        }
        if resume { resume_primary(process)?; }
        Ok(())
    }

    pub(super) fn start(&self, child: &tokio::process::Child, resume: bool) -> io::Result<()> {
        self.assign(child.raw_handle().ok_or_else(|| io::Error::other("Missing workload process handle"))?, resume)
    }
}

impl process_wrap::tokio::CommandWrapper for Enrollment {
    fn pre_spawn(&mut self, command: &mut tokio::process::Command, core: &process_wrap::tokio::CommandWrap) -> io::Result<()> {
        if !core.has_wrap::<process_wrap::tokio::JobObject>() { command.creation_flags(SUSPENDED); }
        Ok(())
    }

    fn post_spawn(&mut self, _: &mut tokio::process::Command, child: &mut tokio::process::Child,
        core: &process_wrap::tokio::CommandWrap) -> io::Result<()> {
        // JobObject creates suspended and resumes in wrap_child, after post_spawn.
        if let Err(e) = self.start(child, !core.has_wrap::<process_wrap::tokio::JobObject>()) {
            let _ = child.start_kill();
            return Err(e);
        }
        Ok(())
    }
}

// std/Tokio close the primary thread handle. Only resume the suspended child's own thread.
fn resume_primary(process: HANDLE) -> io::Result<()> {
    unsafe {
        let pid = GetProcessId(process);
        let snapshot = own(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?);
        let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        Thread32First(handle(&snapshot), &mut entry)?;
        loop {
            if entry.th32OwnerProcessID == pid {
                let thread = own(OpenThread(THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION, false, entry.th32ThreadID)?);
                if GetProcessIdOfThread(handle(&thread)) == pid && ResumeThread(handle(&thread)) == 1 { return Ok(()); }
                return Err(io::Error::other("Could not resume workload thread"));
            }
            Thread32Next(handle(&snapshot), &mut entry)?;
        }
    }
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
