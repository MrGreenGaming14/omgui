mod platform;

pub mod broker;
pub mod process;
pub use crate::platform::workload::*;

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
    pub fn largest_workload(&self) -> Option<&Group> {
        self.groups.iter().filter(|group| group.usage.tasks > 0 && group.usage.memory > 0)
            .max_by_key(|group| (group.usage.memory, std::cmp::Reverse(group.id)))
    }

    pub(crate) fn unavailable(reason: impl Into<String>) -> Self {
        Self { protection: Protection::Unavailable(reason.into()), total: Usage::default(), groups: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control { Pause, Resume, Kill }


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

