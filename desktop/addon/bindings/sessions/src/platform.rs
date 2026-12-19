use omgui_util::workload::Usage;
use serde::Serialize;

pub(crate) const REPORT_UNAVAILABLE: bool = cfg!(any(windows, target_os = "linux"));
pub(crate) const TERMINAL_SIGNALS: bool = !cfg!(windows);
pub(crate) const EMPTY_GROUP: &str = if cfg!(windows) { "No live processes" } else { "No live tasks" };

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportUsage {
    tasks: u64,
    memory: u64,
    resident: u64,
    cpu_usec: u64,
    task_limit_hits: u64,
    memory_throttles: u64,
    #[cfg(windows)]
    memory_limit_hits: u64,
    oom_kills: u64,
}

impl From<Usage> for ExportUsage {
    fn from(usage: Usage) -> Self {
        Self {
            tasks: usage.tasks,
            memory: usage.memory,
            resident: usage.resident,
            cpu_usec: usage.cpu_usec,
            task_limit_hits: usage.task_limit_hits,
            memory_throttles: usage.memory_throttles,
            #[cfg(windows)]
            memory_limit_hits: usage.memory_limit_hits,
            oom_kills: usage.oom_kills,
        }
    }
}
