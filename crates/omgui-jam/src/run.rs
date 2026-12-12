//! Pure scheduler for saved agent graphs.

use crate::graph::{AgentNode, Execution, Graph, Loaded, NodeKind, ProgramNode};
use omgui_settings::app::JamSettings;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

mod incident;
mod program;
pub use program::{Exec, JAM_DIR, PendingExec, ResolvedInvocation, Status};
mod reconfigure;
mod store;
pub use store::RunStore;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control { Pause, Resume, Cancel }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeState { Waiting, Running, Asked, Held, Done, Failed, Faulted, Cancelled }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind { Exited, NoOutcome, LaunchRefused, LaunchFailed, Disconnected, ProgramDidNotStart }

impl FaultKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Exited => "exited",
            Self::NoOutcome => "did not report an outcome",
            Self::LaunchRefused => "launch refused",
            Self::LaunchFailed => "launch failed",
            Self::Disconnected => "disconnected",
            Self::ProgramDidNotStart => "program did not start",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Graph,
    Retried { by: String, at: i64 },
    Skipped { by: String, at: i64, outcome: String },
    Failed { by: String, at: i64 },
    Cancelled { by: String, at: i64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incident {
    pub id: u32,
    pub path: String,
    pub visit: u32,
    pub kind: FaultKind,
    pub detail: String,
    pub session: Option<String>,
    pub at: i64,
    pub resolution: Option<Resolution>,
    #[serde(default)]
    pub card: Option<u64>,
}

pub enum Resolve { Retry, Skip { outcome: String }, Fail }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunStatus { Running, Paused, Finished { outcome: Option<String> }, Failed, Cancelled }

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Finished { .. } => "finished",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub at: i64,
    pub path: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visit {
    pub n: u32,
    pub started: i64,
    pub ended: Option<i64>,
    pub outcome: Option<String>,
    pub exit: Option<i32>,
    pub output: Option<String>,
}

/// The selected transport for a visit, recorded independently of its board identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionBinding {
    Session { fallback_reason: Option<String> },
    /// A missing worker ID means the intent is durable but launch has not been acknowledged.
    Native { owner_session: String, attempt_id: String, worker_id: Option<String> },
    Refused { reason: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeRun {
    pub path: String,
    pub node: String,
    pub instance: String,
    pub item: Option<String>,
    pub visit: u32,
    pub state: NodeState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    pub items: Vec<String>,
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<ExecutionBinding>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    launch_settings_recorded: bool,
    #[serde(default)]
    pub visits: Vec<Visit>,
    #[serde(default)]
    pub added_by: Option<String>,
    #[serde(default)]
    pub added_at: Option<i64>,
    #[serde(default)]
    pub pending: Option<PendingExec>,
    #[serde(default)]
    pub invocation: Option<PendingExec>,
    #[serde(default)]
    pub approval: Option<String>,
    #[serde(default)]
    pub approval_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Start {
    pub path: String,
    pub label: String,
    pub agent: Option<String>,
    pub prompt: String,
    pub harness: String,
    #[serde(default = "Execution::legacy")]
    pub execution: Execution,
    #[serde(default)]
    pub independent: bool,
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    pub access: String,
    pub isolation: String,
    /// Rendered agent-node `cwd`; `None` starts in the lead's directory (or its isolated checkout).
    #[serde(default)]
    pub cwd: Option<String>,
    pub main: String,
    pub channel: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Start(Start),
    Exec(Exec),
    Ask { path: String, session: String },
    Stop { path: String, session: String },
    StopNative { path: String, owner_session: String, attempt_id: String, worker_id: Option<String> },
    RecoverNative {
        path: String, owner_session: String, attempt_id: String, worker_id: Option<String>,
        main: String, channel: Option<String>,
    },
    Kill { path: String },
    Incident { id: u32 },
    Finished(RunStatus),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source { Node, Agent, Jam, Launched }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSettings {
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// Execution defaults captured when a run starts, including for future visits after restart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Defaults {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub concurrency: Option<u32>,
    pub program_timeout_ms: u64,
}

impl Default for Defaults {
    fn default() -> Self {
        Self { model: None, effort: None, concurrency: None, program_timeout_ms: JamSettings::DEFAULT_PROGRAM_TIMEOUT_SECS * 1000 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    #[serde(skip)]
    pub loaded: Loaded,
    #[serde(default)]
    pub graph_revision: u32,
    pub status: RunStatus,
    pub max_live: u32,
    #[serde(default)]
    pub defaults: Defaults,
    pub nodes: Vec<NodeRun>,
    #[serde(default)]
    pub agent_models: BTreeMap<String, String>,
    #[serde(default)]
    pub agent_efforts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub folder_agent_settings: BTreeMap<PathBuf, BTreeMap<String, AgentSettings>>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub started: i64,
    #[serde(default)]
    pub ended: Option<i64>,
    #[serde(default)]
    pub paused: Option<(i64, String)>,
    #[serde(default)]
    pub cancelled_by: Option<String>,
    #[serde(default)]
    pub failure: Option<String>,
    #[serde(default)]
    pub activity: VecDeque<Activity>,
    #[serde(default)]
    pub incidents: Vec<Incident>,
    #[serde(default)]
    clock: i64,
    #[serde(default)]
    initial_author: Option<String>,
    scopes: Vec<Scope>,
    groups: Vec<Group>,
    queue: VecDeque<Job>,
    settled: VecDeque<usize>,
    agents: BTreeMap<usize, Agent>,
    #[serde(default)]
    programs: BTreeMap<usize, program::LiveProgram>,
    terminal: Option<String>,
    #[serde(default)]
    terminal_failure: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Scope {
    graph: PathBuf,
    prefix: String,
    main: String,
    args: BTreeMap<String, String>,
    parent: Option<(usize, usize)>, // (logical instance row, its group)
    closed: bool,
    live: u32,
    progress: Vec<Progress>,
    edge_visits: Vec<u32>,
    triggers: VecDeque<Trigger>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Trigger {
    Edge { edge: usize },
    LegacyTarget(usize), // wave 1 records stored only the destination
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Progress {
    visit: u32,
    latest: Option<usize>,
    unfinished: usize,
    #[serde(default)]
    added_by: Option<String>,
    #[serde(default)]
    added_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Group {
    scope: usize,
    node: Option<usize>,
    visit: u32,
    remaining: usize,
    rows: Vec<usize>, // in item order, regardless of completion order
    summary: String,
    items: Vec<String>,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    outcomes: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Job {
    group: usize,
    slot: Option<usize>,
    item: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Agent {
    group: usize,
    start: Start,
    restart: bool,
    #[serde(default)]
    faulted: bool,
    // The scope can move to a new graph without changing this visit's role lookup.
    // Older records have no origin and continue to look up roles in their current scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role_origin: Option<RoleOrigin>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum RoleOrigin {
    Standalone,
    Bundle(PathBuf),
}

impl Run {
    pub fn new(id: impl Into<String>, loaded: Loaded, max_live: u32) -> Self {
        Self {
            id: id.into(), loaded, graph_revision: 0, status: RunStatus::Running, max_live, nodes: Vec::new(),
            defaults: Defaults::default(),
            agent_models: BTreeMap::new(), agent_efforts: BTreeMap::new(), folder_agent_settings: BTreeMap::new(),
            config: None, started: 0, ended: None, paused: None, cancelled_by: None, failure: None,
            activity: VecDeque::new(), incidents: Vec::new(), clock: 0, initial_author: None, terminal_failure: None,
            scopes: Vec::new(), groups: Vec::new(), queue: VecDeque::new(),
            settled: VecDeque::new(), agents: BTreeMap::new(), programs: BTreeMap::new(), terminal: None,
        }
    }

    pub fn effective_model<'a>(&'a self, graph: &Graph, agent: &'a AgentNode, launched: Option<&'a NodeRun>) -> Option<(&'a str, Source)> {
        let definition = || self.agent_setting(graph.folder(), agent.agent.as_deref(), &self.agent_models, |s| s.model.as_deref());
        effective_setting(agent.model.as_deref(), definition, self.defaults.model.as_deref(),
            launched.map(|row| (row, row.model.as_deref())))
    }

    pub fn effective_effort<'a>(&'a self, graph: &Graph, agent: &'a AgentNode, launched: Option<&'a NodeRun>) -> Option<(&'a str, Source)> {
        let definition = || self.agent_setting(graph.folder(), agent.agent.as_deref(), &self.agent_efforts, |s| s.effort.as_deref());
        effective_setting(agent.effort.as_deref(), definition, self.defaults.effort.as_deref(),
            launched.map(|row| (row, row.effort.as_deref())))
    }

    pub fn start_settings(&self, folder: Option<&Path>, start: &Start) -> (Option<String>, Option<String>) {
        let name = start.agent.as_deref();
        let model = effective_setting(start.model.as_deref(),
            || self.agent_setting(folder, name, &self.agent_models, |s| s.model.as_deref()), self.defaults.model.as_deref(), None);
        let effort = effective_setting(start.effort.as_deref(),
            || self.agent_setting(folder, name, &self.agent_efforts, |s| s.effort.as_deref()), self.defaults.effort.as_deref(), None);
        (model.map(|(value, _)| value.to_owned()), effort.map(|(value, _)| value.to_owned()))
    }

    fn agent_setting<'a>(&'a self, folder: Option<&Path>, name: Option<&str>, defaults: &'a BTreeMap<String, String>,
        setting: impl FnOnce(&'a AgentSettings) -> Option<&'a str>) -> Option<&'a str>
    {
        let name = name?;
        match folder.and_then(|folder| self.folder_agent_settings.get(folder)?.get(name)) {
            Some(definition) => setting(definition),
            None => defaults.get(name).map(String::as_str),
        }
    }

    pub fn program_timeout_ms(&self, program: &ProgramNode) -> u64 {
        program.timeout_ms.unwrap_or(self.defaults.program_timeout_ms)
    }

    pub fn effective_concurrency(&self, graph: &Graph) -> Option<u32> {
        graph.concurrency.or(self.defaults.concurrency)
    }

    pub fn set_clock(&mut self, now_ms: i64) { self.clock = now_ms; }
    pub fn set_initial_author(&mut self, by: &str) { self.initial_author = Some(by.into()); }

    pub fn set_waiting(&mut self, path: &str, reason: Option<&str>) -> bool {
        let Some(node) = self.nodes.iter_mut().rfind(|node| node.path == path) else { return false };
        if node.waiting.as_deref() == reason { return false; }
        node.waiting = reason.map(str::to_owned);
        true
    }

    fn log(&mut self, row: Option<usize>, text: String) {
        if self.activity.len() >= 200 { self.activity.pop_front(); }
        self.activity.push_back(Activity { at: self.clock, path: row.map(|row| self.nodes[row].path.clone()), text });
    }

    pub fn start(&mut self) -> Vec<Action> {
        if self.active() && self.scopes.is_empty() {
            self.started = self.clock;
            self.log(None, "Run started".into());
            self.open(self.loaded.root.clone(), String::new(), "#main".into(), self.loaded.args.clone(), None);
        }
        self.pump()
    }

    pub fn started(&mut self, path: &str, session: &str, model: Option<String>, effort: Option<String>) {
        let Some(row) = self.agent_row(path) else { return };
        let node = &mut self.nodes[row];
        if self.agents[&row].start.execution == Execution::Native ||
            matches!(node.execution, Some(ExecutionBinding::Native { .. } | ExecutionBinding::Refused { .. })) {
            return;
        }
        node.execution.get_or_insert(ExecutionBinding::Session { fallback_reason: None });
        node.session = Some(session.into());
        node.waiting = None;
        node.record_launch_settings(model, effort);
    }

    /// Journal and persist this intent before sending the launch RPC. Recovery must reconcile it,
    /// never issue a new launch or fall back when the RPC result is ambiguous.
    pub fn native_intent(&mut self, path: &str, owner_session: &str, attempt_id: &str) -> bool {
        let Some(row) = self.agent_row(path) else { return false };
        let start = &self.agents[&row].start;
        if start.execution == Execution::Session || start.independent || self.nodes[row].execution.is_some() ||
            self.native_attempt_row(attempt_id).is_some() {
            return false;
        }
        self.nodes[row].execution = Some(ExecutionBinding::Native {
            owner_session: owner_session.into(), attempt_id: attempt_id.into(), worker_id: None,
        });
        true
    }

    /// Acknowledge the matching intent. Replaying the same acknowledgement is harmless.
    pub fn native_started(&mut self, path: &str, attempt_id: &str, worker_id: &str, model: Option<String>, effort: Option<String>) -> bool {
        let Some(row) = self.agent_row(path) else { return false };
        let node = &mut self.nodes[row];
        let Some(ExecutionBinding::Native { attempt_id: expected, worker_id: worker, .. }) = &mut node.execution else { return false };
        if expected.as_str() != attempt_id { return false }
        if let Some(existing) = worker { return existing.as_str() == worker_id }
        *worker = Some(worker_id.into());
        node.waiting = None;
        node.record_launch_settings(model, effort);
        true
    }

    /// Select a standalone session for Auto after a preflight refusal or a definitive negative
    /// launch response (one guaranteeing that no native worker was started).
    pub fn session_fallback(&mut self, path: &str, reason: &str) -> bool {
        let Some(row) = self.agent_row(path) else { return false };
        if self.agents[&row].start.execution != Execution::Auto || !self.nodes[row].can_refuse_launch() ||
            matches!(self.nodes[row].execution, Some(ExecutionBinding::Session { .. })) {
            return false;
        }
        self.nodes[row].execution = Some(ExecutionBinding::Session { fallback_reason: Some(reason.into()) });
        self.log(Some(row), format!("{path} using a standalone session: {reason}"));
        true
    }

    /// Record a pre-launch refusal without discarding its binding.
    pub fn launch_refused(&mut self, path: &str, reason: &str) -> Vec<Action> {
        let Some(row) = self.agent_row(path) else { return Vec::new() };
        let node = &mut self.nodes[row];
        if !node.can_refuse_launch() { return Vec::new() }
        node.execution = Some(ExecutionBinding::Refused { reason: reason.into() });
        self.fault(path, FaultKind::LaunchRefused, reason)
    }

    /// Derive the board identity of a node attempt without using a CLI or native worker ID.
    pub fn member_id(&self, path: &str) -> String {
        let row = self.nodes.iter().rposition(|node| node.path == path).expect("member identity requires a run node");
        self.member_id_for_row(row)
    }

    /// Find the board identity even after the visit has retired or its path was reused.
    pub fn native_member_id(&self, attempt_id: &str) -> Option<String> {
        self.native_attempt_row(attempt_id).map(|row| self.member_id_for_row(row))
    }

    pub fn native_attempt_live(&self, path: &str, attempt_id: &str) -> bool {
        self.agent_row(path).is_some_and(|row| self.nodes[row].has_native_attempt(attempt_id))
    }

    fn native_attempt_row(&self, attempt_id: &str) -> Option<usize> {
        self.nodes.iter().rposition(|node| node.has_native_attempt(attempt_id))
    }

    fn member_id_for_row(&self, row: usize) -> String {
        let attempt = self.nodes[row].visits.len();
        if attempt <= 1 { format!("jam:{}:{row}", self.id) }
        else { format!("jam:{}:{row}:{attempt}", self.id) }
    }

    /// A deferred launch uses the original visit, not the latest graph. A native
    /// intent (even without an acknowledgement) belongs to recovery, not admission.
    pub fn pending_agent(&self, path: &str) -> Option<(&Start, Execution)> {
        let row = self.agent_row(path)?;
        let node = &self.nodes[row];
        if node.session.is_some() || matches!(node.execution, Some(ExecutionBinding::Native { .. } | ExecutionBinding::Refused { .. })) {
            return None;
        }
        let start = &self.agents[&row].start;
        Some((start, node.transport(start.execution)))
    }

    pub fn outcomes(&self, path: &str) -> Option<&[String]> {
        self.agent_row(path).map(|row| self.row_outcomes(row))
    }

    pub fn done(&mut self, path: &str, outcome: &str, summary: &str, items: Vec<String>) -> Result<(), String> {
        let row = self.agent_row(path).ok_or_else(|| format!("{path} is not a running agent node"))?;
        let allowed = self.row_outcomes(row);
        if !allowed.iter().any(|value| value == outcome) {
            return Err(format!("Invalid outcome {outcome:?} for {path}; use one of: {}", allowed.join(", ")));
        }
        let node = &mut self.nodes[row];
        if matches!(node.execution, Some(ExecutionBinding::Native { .. })) && node.outcome.is_some() {
            return Err(format!("{path} has already reported an outcome"));
        }
        node.outcome = Some(outcome.into());
        node.summary = Some(summary.into());
        node.items = items;
        Ok(())
    }

    pub fn ended(&mut self, path: &str) -> Vec<Action> {
        let Some(row) = self.agent_row(path) else { return Vec::new() };
        let node = &mut self.nodes[row];
        if node.outcome.is_some() {
            return self.finish_worker(row, NodeState::Done);
        }
        if matches!(node.execution, Some(ExecutionBinding::Native { .. })) {
            return self.fault(path, FaultKind::NoOutcome, "Native worker exited without reporting an outcome");
        }
        if node.state == NodeState::Running {
            let Some(session) = node.session.clone() else { return Vec::new() };
            node.state = NodeState::Asked;
            self.log(Some(row), format!("{path} asked for an outcome"));
            return vec![Action::Ask { path: path.into(), session }];
        }
        self.fault(path, FaultKind::NoOutcome, "Worker ended its turn without calling jam_done after a reminder")
    }

    /// Fail an admitted native attempt without discarding its binding.
    pub fn native_failed(&mut self, path: &str, reason: &str) -> Vec<Action> {
        let Some(row) = self.agent_row(path) else { return Vec::new() };
        if !matches!(self.nodes[row].execution, Some(ExecutionBinding::Native { .. })) { return Vec::new() }
        if self.nodes[row].outcome.is_some() {
            return self.finish_worker(row, NodeState::Done);
        }
        let kind = match reason {
            "native_worker_owner_lost" | "native_worker_status_unavailable" | "native_worker_attempt_lost" => FaultKind::Disconnected,
            _ => FaultKind::Exited,
        };
        self.fault(path, kind, reason)
    }

    pub fn control(&mut self, control: Control, by: &str) -> Vec<Action> {
        match control {
            Control::Pause if self.status == RunStatus::Running => {
                self.status = RunStatus::Paused;
                self.paused = Some((self.clock, by.into()));
                self.log(None, format!("Run paused by {by}"));
            }
            Control::Resume if self.status == RunStatus::Paused => {
                self.status = RunStatus::Running;
                self.paused = None;
                self.log(None, format!("Run resumed by {by}"));
                return self.start();
            }
            Control::Cancel if self.active() => {
                let mut actions = Vec::new();
                self.cancelled_by = Some(by.into());
                self.retire(0, &mut actions);
                self.queue.clear();
                self.status = RunStatus::Cancelled;
                self.paused = None;
                self.ended = Some(self.clock);
                self.log(None, format!("Run cancelled by {by}"));
                actions.push(Action::Finished(self.status.clone()));
                return actions;
            }
            _ => {}
        }
        Vec::new()
    }

    pub fn restarted(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        if !self.active() { return actions }
        for (&row, agent) in &mut self.agents {
            if agent.faulted { continue }
            let node = &mut self.nodes[row];
            if let Some(ExecutionBinding::Native { owner_session, attempt_id, worker_id }) = &node.execution {
                actions.push(Action::RecoverNative {
                    path: node.path.clone(), owner_session: owner_session.clone(), attempt_id: attempt_id.clone(),
                    worker_id: worker_id.clone(), main: agent.start.main.clone(), channel: agent.start.channel.clone(),
                });
                continue;
            }
            node.session = None;
            node.state = NodeState::Running;
            agent.restart = true;
        }
        for (&row, program) in &mut self.programs {
            if program.faulted { continue }
            program.restart = self.nodes[row].state == NodeState::Running;
        }
        actions.extend(self.start());
        actions
    }

    pub fn path_of(&self, session: &str) -> Option<&str> {
        self.nodes.iter().rev().find(|node| node.session.as_deref() == Some(session)).map(|node| node.path.as_str())
    }

    /// The definition for an opened scope, or the target of an instance that hasn't started yet.
    pub fn scope_graph(&self, path: &str) -> Option<&Graph> {
        if path.is_empty() { return Some(self.loaded.top()); }
        let (mut key, rest) = self.scopes.iter().rev().find_map(|scope| {
            let suffix = path.strip_prefix(scope.prefix.as_str())?;
            if suffix.is_empty() { Some((scope.graph.as_path(), suffix)) }
            else { suffix.strip_prefix('/').map(|rest| (scope.graph.as_path(), rest)) }
        }).unwrap_or((self.loaded.root.as_path(), path));
        if !rest.is_empty() {
            for instance in rest.split('/') {
                let id = instance.split(['[', '@']).next().unwrap_or(instance);
                let node = self.loaded.graphs.get(key)?.nodes.iter().find(|node| node.id == id)?;
                key = self.loaded.instance_key(key, node)?;
            }
        }
        self.loaded.graphs.get(key)
    }

    pub fn channel_origin(&self, path: &str, channel: &str) -> Option<&str> {
        if channel == crate::MAIN { return None; }
        let (row, group) = self.live_rows().find(|&(row, _)| self.nodes[row].path == path)?;
        let mut scope = self.groups[group].scope;
        if self.scopes[scope].main != channel { return Some(self.nodes[row].path.as_str()); }
        while let Some((instance, group)) = self.scopes[scope].parent {
            scope = self.groups[group].scope;
            if self.scopes[scope].main != channel { return Some(self.nodes[instance].path.as_str()); }
        }
        None
    }

    pub fn to_state(&self) -> String {
        serde_json::to_string(self).expect("run consists of JSON-serializable values")
    }

    pub fn from_parts(state: &str, loaded: Loaded) -> Result<Self, String> {
        let mut run: Self = serde_json::from_str(state).map_err(|err| err.to_string())?;
        run.loaded = loaded;
        Ok(run)
    }

    pub fn from_legacy_record(record: &str) -> Result<Self, String> {
        let mut state: serde_json::Value = serde_json::from_str(record).map_err(|err| err.to_string())?;
        let loaded = state.as_object_mut().and_then(|fields| fields.remove("loaded"))
            .ok_or_else(|| "Jam run record is missing its graph.".to_owned())?;
        let mut run: Self = serde_json::from_value(state).map_err(|err| err.to_string())?;
        run.loaded = serde_json::from_value(loaded).map_err(|err| err.to_string())?;
        Ok(run)
    }

    fn active(&self) -> bool { matches!(self.status, RunStatus::Running | RunStatus::Paused) }

    /// Bundle folder for a live visit's role, independent of its remapped scheduling scope.
    pub fn agent_role_folder(&self, path: &str) -> Option<&Path> {
        self.role_folder(&self.agents[&self.agent_row(path)?])
    }

    pub fn live_bundled_agents(&self) -> impl Iterator<Item = (&Path, &str)> {
        self.agents.values().filter_map(|agent| {
            let name = agent.start.agent.as_deref()?;
            Some((self.role_folder(agent)?, name))
        })
    }

    fn role_folder<'a>(&'a self, agent: &'a Agent) -> Option<&'a Path> {
        match &agent.role_origin {
            Some(RoleOrigin::Standalone) => None,
            Some(RoleOrigin::Bundle(folder)) => Some(folder),
            None => self.graph(self.groups[agent.group].scope).folder(),
        }
    }

    fn agent_row(&self, path: &str) -> Option<usize> {
        self.agents.iter().find_map(|(&row, agent)| (!agent.restart && !agent.faulted && self.nodes[row].path == path).then_some(row))
    }

    fn graph(&self, scope: usize) -> &Graph { self.loaded.graph(&self.scopes[scope].graph) }

    fn parent(&self, scope: usize) -> Option<usize> {
        self.scopes[scope].parent.map(|(_, group)| self.groups[group].scope)
    }

    fn lineage(&self, scope: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(scope), |&id| self.parent(id))
    }

    fn count_live(&mut self, mut scope: usize, add: bool) {
        loop {
            if add { self.scopes[scope].live += 1 } else { self.scopes[scope].live -= 1 }
            let Some(parent) = self.parent(scope) else { break };
            scope = parent;
        }
    }

    fn open(&mut self, graph: PathBuf, prefix: String, main: String, args: BTreeMap<String, String>, parent: Option<(usize, usize)>) {
        let model = self.loaded.graph(&graph);
        let progress = model.nodes.iter().map(|_| Progress {
            added_by: parent.map_or_else(|| self.initial_author.clone(), |(row, _)| self.nodes[row].added_by.clone()),
            added_at: parent.and_then(|(row, _)| self.nodes[row].added_at),
            ..Progress::default()
        }).collect();
        let scope = self.scopes.len();
        self.scopes.push(Scope {
            progress, edge_visits: vec![0; model.edges.len()],
            graph, prefix, main, args, parent, closed: false, live: 0, triggers: VecDeque::new(),
        });
        self.activate(scope);
    }

    fn dependency(&self, scope: usize, node: &str) -> Option<usize> {
        let index = self.graph(scope).nodes.iter().position(|value| value.id == node)?;
        let progress = &self.scopes[scope].progress[index];
        if progress.unfinished == 0 { progress.latest } else { None }
    }

    fn output(&self, scope: usize, node: &str) -> Option<(&str, &[String])> {
        let index = self.graph(scope).nodes.iter().position(|value| value.id == node)?;
        let group = &self.groups[self.scopes[scope].progress[index].latest?];
        (group.remaining == 0).then_some((group.summary.as_str(), group.items.as_slice()))
    }

    fn ready(&self, scope: usize, node: usize, automatic: bool) -> bool {
        let model = &self.graph(scope).nodes[node];
        let last = self.scopes[scope].progress[node].latest;
        let mut fresh = last.is_none();
        for dependency in model.after.iter().map(String::as_str).chain(model.for_each.as_deref().and_then(item_source)) {
            let Some(group) = self.dependency(scope, dependency) else { return false };
            fresh |= last.is_some_and(|last| group > last);
        }
        !automatic || fresh
    }

    fn activate_new(&mut self, scope: usize) { self.activate_with(scope, false); }

    fn activate(&mut self, scope: usize) {
        self.activate_with(scope, true);
    }

    fn activate_with(&mut self, scope: usize, revisit: bool) {
        if self.scopes[scope].closed { return }
        for _ in 0..self.scopes[scope].triggers.len() {
            let trigger = self.scopes[scope].triggers.pop_front().unwrap();
            let node = match trigger {
                Trigger::LegacyTarget(node) => node,
                Trigger::Edge { edge } => {
                    let graph = self.graph(scope);
                    graph.nodes.iter().position(|node| node.id == graph.edges[edge].to).unwrap()
                }
            };
            if self.ready(scope, node, false) {
                self.enqueue(scope, node);
            } else {
                self.scopes[scope].triggers.push_back(trigger);
            }
        }
        for node in 0..self.graph(scope).nodes.len() {
            if !revisit && self.scopes[scope].progress[node].latest.is_some() { continue }
            let graph = self.graph(scope);
            if !graph.edges.iter().any(|edge| edge.to == graph.nodes[node].id) && self.ready(scope, node, true) {
                self.enqueue(scope, node);
            }
        }
    }

    fn enqueue(&mut self, scope: usize, node: usize) {
        let group = self.groups.len();
        let items = self.graph(scope).nodes[node].for_each.as_deref().and_then(item_source)
            .map(|source| self.output(scope, source).unwrap().1.to_vec());
        let remaining = items.as_ref().map_or(1, Vec::len);
        let progress = &mut self.scopes[scope].progress[node];
        progress.visit += 1;
        progress.latest = Some(group);
        progress.unfinished += 1;
        self.groups.push(Group {
            scope, node: Some(node), visit: progress.visit, remaining, rows: Vec::with_capacity(remaining),
            summary: String::new(), items: Vec::new(), outcome: None, outcomes: None,
        });
        if let Some(items) = items {
            self.queue.extend(items.into_iter().enumerate().map(|(slot, item)| Job { group, slot: Some(slot), item: Some(item) }));
        } else {
            self.queue.push_back(Job { group, slot: None, item: None });
        }
        if remaining == 0 { self.settled.push_back(group); }
    }

    fn launch(&mut self, job: Job) -> Option<Action> {
        let group = &self.groups[job.group];
        let scope = group.scope;
        let context = &self.scopes[scope];
        let graph = self.graph(scope);
        let model = &graph.nodes[group.node.unwrap()];
        let mut path = qualify(&context.prefix, &model.id);
        use std::fmt::Write as _;
        if let Some(slot) = job.slot { let _ = write!(path, "[{slot}]"); }
        if group.visit > 1 { let _ = write!(path, "@{}", group.visit); }
        let channel = model.channel.as_deref().map(|name| {
            if name == "#main" { context.main.clone() }
            else { format!("#{}", qualify(&context.prefix, name.trim_start_matches('#'))) }
        });
        let expand = |template| render_with(template, &context.args, job.item.as_deref(), &|node| self.output(scope, node));
        let row = self.nodes.len();
        let node = NodeRun {
            path: path.clone(), node: model.id.clone(), instance: context.prefix.clone(), item: job.item.clone(),
            visit: group.visit, state: NodeState::Running, outcome: None, summary: None, items: Vec::new(), session: None,
            waiting: None,
            execution: None, model: None, effort: None, launch_settings_recorded: false,
            visits: vec![Visit { n: group.visit, started: self.clock, ended: None, outcome: None, exit: None, output: None }],
            added_by: context.progress[group.node.unwrap()].added_by.clone(), added_at: context.progress[group.node.unwrap()].added_at,
            pending: None, invocation: None, approval: None, approval_at: None,
        };
        let action = match &model.kind {
            NodeKind::Agent(agent) => {
                let start = Start {
                    label: path.clone(), path, agent: agent.agent.clone(), prompt: expand(&agent.prompt),
                    harness: agent.harness.clone().unwrap_or_else(|| "omp".into()), model: agent.model.clone(),
                    execution: agent.execution, independent: agent.independent,
                    effort: agent.effort.clone(),
                    access: agent.access.clone().unwrap_or_else(|| "read-only".into()),
                    isolation: agent.isolation.clone().unwrap_or_else(|| "shared".into()), cwd: agent.cwd.as_deref().map(expand),
                    main: context.main.clone(), channel,
                };
                let role_origin = Some(match graph.folder() {
                    Some(folder) => RoleOrigin::Bundle(folder.to_owned()),
                    None => RoleOrigin::Standalone,
                });
                self.agents.insert(row, Agent { group: job.group, start: start.clone(), restart: false, faulted: false, role_origin });
                Action::Start(start)
            }
            NodeKind::Program(program) => {
                let exec = Exec {
                    label: path.clone(), argv: program.argv.as_ref().map(|argv| argv.iter().map(|arg| expand(arg)).collect()),
                    shell: program.shell.clone(), env: self.program_env(scope, &path, job.item.as_deref()), path,
                    timeout_ms: self.program_timeout_ms(program), main: context.main.clone(), channel,
                };
                let live = program::LiveProgram { group: job.group, exec: exec.clone(), exit: program.exit.clone(), restart: false, faulted: false };
                self.programs.insert(row, live);
                Action::Exec(exec)
            }
            NodeKind::Graph { args, .. } => {
                let args = args.iter().map(|(key, template)| (key.clone(), expand(template))).collect();
                let graph = self.loaded.instance_key(&context.graph, model).unwrap().to_owned();
                let main = channel.unwrap_or_else(|| context.main.clone());
                self.begin_node(node, job.group);
                self.open(graph, path, main, args, Some((row, job.group)));
                return None;
            }
        };
        self.begin_node(node, job.group);
        self.count_live(scope, true);
        Some(action)
    }

    fn begin_node(&mut self, node: NodeRun, group: usize) {
        let text = format!("{} started, visit {}", node.path, node.visit);
        let row = self.nodes.len();
        self.groups[group].rows.push(row);
        self.nodes.push(node);
        self.log(Some(row), text);
    }

    fn finish_node(&mut self, row: usize, state: NodeState) {
        let node = &mut self.nodes[row];
        node.state = state;
        node.waiting = None;
        node.pending = None;
        let outcome = node.outcome.clone();
        let visit = node.current_visit();
        visit.ended = Some(self.clock);
        let exit = visit.exit.map_or_else(String::new, |code| format!(" (exit {code})"));
        visit.outcome = outcome;
        let status = match state {
            NodeState::Cancelled => "cancelled",
            NodeState::Failed => "failed",
            _ => "finished",
        };
        let text = format!("{} → {}{exit}, visit {}", node.path,
            node.outcome.as_deref().filter(|_| state != NodeState::Cancelled).unwrap_or(status), node.visit);
        self.log(Some(row), text);
    }

    fn complete(&mut self, row: usize, group: usize, state: NodeState) {
        self.finish_node(row, state);
        self.groups[group].remaining -= 1;
        if self.groups[group].remaining == 0 { self.settled.push_back(group); }
    }

    fn group_outcome(&self, group: &Group, outcomes: &[String]) -> Option<String> {
        let outcomes = group.outcomes.as_deref().unwrap_or(outcomes);
        group.rows.iter().filter_map(|&row| self.nodes[row].outcome.as_deref()).max_by_key(|value| {
            outcomes.iter().position(|allowed| allowed == value).unwrap_or(usize::MAX)
        }).map(str::to_owned)
    }

    fn trigger(&mut self, scope: usize, edge: usize) -> bool {
        let limit = self.graph(scope).edges[edge].max_visits;
        let state = &mut self.scopes[scope];
        let visits = &mut state.edge_visits[edge];
        if limit.is_some_and(|limit| *visits >= limit) { return false }
        *visits = visits.saturating_add(1);
        state.triggers.push_back(Trigger::Edge { edge });
        true
    }

    fn settle(&mut self, id: usize, actions: &mut Vec<Action>) {
        let Group { scope, node: Some(node), ref rows, .. } = self.groups[id] else { return };
        if self.scopes[scope].closed { return }
        let outcome = self.group_outcome(&self.groups[id], &self.graph(scope).nodes[node].outcomes);
        let mut summaries = rows.iter().filter_map(|&row| self.nodes[row].summary.as_deref());
        let mut summary = summaries.next().unwrap_or_default().to_owned();
        for value in summaries {
            summary.push('\n');
            summary.push_str(value);
        }
        let items = rows.iter().flat_map(|&row| self.nodes[row].items.iter().cloned()).collect();
        self.groups[id].summary = summary;
        self.groups[id].items = items;
        self.groups[id].outcome.clone_from(&outcome);
        self.scopes[scope].progress[node].unfinished -= 1;
        if let Some(outcome) = outcome {
            let mut fired = false;
            for index in 0..self.graph(scope).edges.len() {
                let graph = self.graph(scope);
                let edge = &graph.edges[index];
                if edge.from != graph.nodes[node].id || edge.on != outcome { continue }
                fired |= self.trigger(scope, index);
            }
            if !fired {
                if let Some((row, parent_group)) = self.scopes[scope].parent {
                    if self.graph(scope).interface.as_ref().is_some_and(|i| i.outcomes.contains(&outcome)) {
                        self.retire(scope, actions);
                        self.nodes[row].outcome = Some(outcome);
                        self.nodes[row].summary = Some(std::mem::take(&mut self.groups[id].summary));
                        self.nodes[row].items = std::mem::take(&mut self.groups[id].items);
                        self.complete(row, parent_group, NodeState::Done);
                        return;
                    }
                } else {
                    self.terminal = Some(outcome);
                    self.terminal_failure = self.groups[id].rows.iter().rev().find_map(|&row| {
                        let node = &self.nodes[row];
                        (node.state == NodeState::Failed && node.outcome == self.terminal)
                            .then(|| {
                                let reason = node.summary.as_deref().and_then(|text| text.lines().rev().find(|line| !line.trim().is_empty()));
                                reason.map_or_else(|| format!("{} failed", node.path), |reason| {
                                    let end = reason.floor_char_boundary(reason.len().min(240));
                                    format!("{}: {}", node.path, &reason[..end])
                                })
                            })
                    });
                }
            }
        }
        self.activate(scope);
    }

    fn retire(&mut self, scope: usize, actions: &mut Vec<Action>) {
        let descendant = |run: &Self, id| run.lineage(id).any(|ancestor| ancestor == scope);
        let live = self.live_rows().filter_map(|(row, group)| descendant(self, self.groups[group].scope).then_some(row)).collect::<Vec<_>>();
        for row in live {
            self.stop(row, actions);
        }
        for id in scope..self.scopes.len() {
            if self.scopes[id].closed || !descendant(self, id) { continue }
            self.scopes[id].closed = true;
            self.scopes[id].triggers.clear();
            if id != scope {
                let (row, _) = self.scopes[id].parent.unwrap();
                self.finish_node(row, NodeState::Cancelled);
            }
        }
        self.queue.retain(|job| !self.scopes[self.groups[job.group].scope].closed);
    }

    fn live_rows(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.agents.iter().map(|(&row, agent)| (row, agent.group))
            .chain(self.programs.iter().map(|(&row, program)| (row, program.group)))
    }

    // A fault holds its group open but has already returned its slot. Only
    // cancellation needs the program path to stop a still-running process.
    fn remove_worker(&mut self, row: usize) -> (usize, bool, Option<String>) {
        let (group, faulted, program_path) = match self.agents.remove(&row) {
            Some(agent) => (agent.group, agent.faulted, None),
            None => {
                let program = self.programs.remove(&row).unwrap();
                (program.group, program.faulted, Some(program.exec.path))
            }
        };
        if !faulted { self.count_live(self.groups[group].scope, false); }
        (group, faulted, program_path)
    }

    fn finish_worker(&mut self, row: usize, state: NodeState) -> Vec<Action> {
        let (group, _, _) = self.remove_worker(row);
        self.complete(row, group, state);
        self.pump()
    }

    fn stop(&mut self, row: usize, actions: &mut Vec<Action>) {
        let (_, faulted, program_path) = self.remove_worker(row);
        self.finish_node(row, NodeState::Cancelled);
        if faulted {
            self.cancel_incident(row);
            return;
        }
        if let Some(path) = program_path { actions.push(Action::Kill { path }); }
        let node = &self.nodes[row];
        if let Some(ExecutionBinding::Native { owner_session, attempt_id, worker_id }) = &node.execution {
            actions.push(Action::StopNative {
                path: node.path.clone(), owner_session: owner_session.clone(), attempt_id: attempt_id.clone(),
                worker_id: worker_id.clone(),
            });
        } else if let Some(session) = &node.session {
            actions.push(Action::Stop { path: node.path.clone(), session: session.clone() });
        }
    }

    fn can_launch(&self, job: &Job) -> bool {
        let group = &self.groups[job.group];
        if matches!(self.graph(group.scope).nodes[group.node.unwrap()].kind, NodeKind::Graph { .. }) { return true }
        self.scopes[0].live < self.max_live && self.lineage(group.scope).all(|id| {
            self.effective_concurrency(self.graph(id)).is_none_or(|limit| self.scopes[id].live < limit)
        })
    }

    fn pump(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        if !self.active() || self.scopes.is_empty() { return actions }
        if self.status == RunStatus::Running {
            for (&row, agent) in self.agents.iter_mut().filter(|(_, agent)| agent.restart) {
                agent.restart = false;
                let mut start = agent.start.clone();
                start.execution = self.nodes[row].transport(start.execution);
                actions.push(Action::Start(start));
            }
            for (&row, program) in self.programs.iter_mut().filter(|(_, program)| program.restart) {
                if self.nodes[row].pending.is_some() {
                    self.nodes[row].current_visit().started = self.clock;
                }
                program.restart = false;
                actions.push(Action::Exec(program.exec.clone()));
            }
        }
        loop {
            while let Some(group) = self.settled.pop_front() { self.settle(group, &mut actions); }
            let running = self.status == RunStatus::Running;
            if running {
                if let Some(index) = self.queue.iter().position(|job| self.can_launch(job)) {
                    let job = self.queue.remove(index).unwrap();
                    if let Some(action) = self.launch(job) { actions.push(action); }
                    continue;
                }
            }
            // A child with no remaining work cannot produce an interface result.
            let stalled = (1..self.scopes.len()).rev().find(|&id| {
                let scope = &self.scopes[id];
                !scope.closed && scope.live == 0 && !self.has_faulted(id) && ((running && self.scopes[0].live == 0) || !self.queue.iter().any(|job| {
                    self.lineage(self.groups[job.group].scope).any(|ancestor| ancestor == id)
                }))
            });
            if let Some(id) = stalled {
                let (row, group) = self.scopes[id].parent.unwrap();
                self.retire(id, &mut actions);
                self.nodes[row].outcome = Some("failed".into());
                self.complete(row, group, NodeState::Failed);
                continue;
            }
            if running && self.scopes[0].live == 0 && !self.has_faulted(0) {
                self.queue.clear();
                self.failure = self.terminal_failure.take();
                let outcome = self.terminal.take();
                self.status = if self.failure.is_some() { RunStatus::Failed } else { RunStatus::Finished { outcome } };
                self.ended = Some(self.clock);
                self.log(None, self.failure.clone().unwrap_or_else(|| "Run finished".into()));
                actions.push(Action::Finished(self.status.clone()));
            }
            break;
        }
        actions
    }
}

fn effective_setting<'a>(
    node: Option<&'a str>, definition: impl FnOnce() -> Option<&'a str>,
    fallback: Option<&'a str>,
    launched: Option<(&NodeRun, Option<&'a str>)>,
) -> Option<(&'a str, Source)> {
    let configured = node.map(|value| (value, Source::Node))
        .or_else(|| definition().map(|value| (value, Source::Agent)))
        .or(fallback.map(|value| (value, Source::Jam)));
    match launched {
        Some((row, value)) if row.launch_settings_recorded &&
            (row.session.is_some() || matches!(row.execution, Some(ExecutionBinding::Native { worker_id: Some(_), .. }))) &&
            value != configured.map(|(value, _)| value) => {
            value.map(|value| (value, Source::Launched))
        }
        _ => configured,
    }
}

impl NodeRun {
    fn transport(&self, requested: Execution) -> Execution {
        if matches!(self.execution, Some(ExecutionBinding::Session { .. })) { Execution::Session } else { requested }
    }

    fn has_native_attempt(&self, attempt: &str) -> bool {
        matches!(&self.execution, Some(ExecutionBinding::Native { attempt_id, .. }) if attempt_id == attempt)
    }

    fn can_refuse_launch(&self) -> bool {
        self.session.is_none() && self.outcome.is_none() &&
            !matches!(self.execution, Some(ExecutionBinding::Native { worker_id: Some(_), .. } | ExecutionBinding::Refused { .. }))
    }

    fn record_launch_settings(&mut self, model: Option<String>, effort: Option<String>) {
        self.model = model;
        self.effort = effort;
        self.launch_settings_recorded = true;
    }

    fn current_visit(&mut self) -> &mut Visit {
        if self.visits.is_empty() {
            self.visits.push(Visit { n: self.visit, started: 0, ended: None, outcome: None, exit: None, output: None });
        }
        self.visits.last_mut().unwrap()
    }
}

fn item_source(reference: &str) -> Option<&str> { reference.strip_suffix(".items") }

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { name.to_owned() } else { format!("{prefix}/{name}") }
}

pub fn render(template: &str, args: &BTreeMap<String, String>, item: Option<&str>, outputs: &dyn Fn(&str) -> Option<(String, Vec<String>)>) -> String {
    render_with(template, args, item, outputs)
}

fn render_with<S: AsRef<str>, I: AsRef<[String]>>(
    mut template: &str, args: &BTreeMap<String, String>, item: Option<&str>,
    outputs: &dyn Fn(&str) -> Option<(S, I)>,
) -> String {
    let mut result = String::with_capacity(template.len());
    while let Some((before, rest)) = template.split_once("{{") {
        let Some((token, after)) = rest.split_once("}}") else { break };
        result.push_str(before);
        let key = token.trim();
        if key == "item" {
            result.push_str(item.unwrap_or_default());
        } else if let Some(arg) = key.strip_prefix("args.") {
            if let Some(value) = args.get(arg) { result.push_str(value); }
        } else if let Some(node) = key.strip_suffix(".summary") {
            if let Some((summary, _)) = outputs(node) { result.push_str(summary.as_ref()); }
        } else if let Some(node) = item_source(key) {
            if let Some((_, items)) = outputs(node) {
                for (index, item) in items.as_ref().iter().enumerate() {
                    if index != 0 { result.push('\n'); }
                    result.push_str(item);
                }
            }
        } else {
            result.push_str("{{");
            result.push_str(token);
            result.push_str("}}");
        }
        template = after;
    }
    result.push_str(template);
    result
}

#[cfg(test)]
mod tests;
