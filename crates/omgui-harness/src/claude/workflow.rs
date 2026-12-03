use crate::kit::insert_root;
use omgui_contracts::harness::{SessionConfig, SubagentTranscript};
use omgui_core::{DomWriter, ElementKind, JobKind, JobStatus, MemorySink, MessageStatus, Node, NodeId, Role, TurnStatus, Value as V, attr};
use omgui_util::error::Result;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const RUN: &str = "x-omgui-host-claude-workflow-run";
const AGENT: &str = "x-omgui-host-claude-workflow-agent";
const PROMPT: &str = "x-omgui-host-claude-workflow-prompt";

pub(super) const TASK_TYPE: &str = "local_workflow";

pub(super) fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) struct Workflow {
    scope: NodeId,
    title: String,
    pub tool: Option<String>,
    run: Option<String>,
    status: JobStatus,
    members: BTreeMap<u64, Member>,
}

impl Workflow {
    pub fn new(scope: NodeId, frame: &Value) -> Self {
        let title = frame["workflow_name"].as_str().or_else(|| frame["description"].as_str()).unwrap_or("Workflow");
        let tool = frame["tool_use_id"].as_str().map(str::to_owned);
        Self { scope, title: title.to_owned(), tool, run: None, status: JobStatus::Running, members: BTreeMap::new() }
    }

    pub fn progress(&mut self, writer: &DomWriter<'_>, task: &str, frame: &Value) -> Result<()> {
        for row in frame["workflow_progress"].as_array().into_iter().flatten().filter(|row| row["type"] == "workflow_agent") {
            let (Some(index), Some(label), Some(status)) = (row["index"].as_u64(), row["label"].as_str(), status(row)) else { continue };
            let title = format!("{} · {label}", self.title);
            let attempt = row["attempt"].as_u64().or_else(|| self.members.get(&index).map(|member| member.attempt)).unwrap_or(1);
            let member = match self.members.entry(index) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let id = format!("{task}#{index}");
                    let ui_status = visible_status(status, self.status);
                    let mut attrs = vec![(attr::KIND, V::from(JobKind::Subagent)), (attr::ID, id.into()), (attr::TITLE, title.as_str().into()),
                        (attr::CANCELLABLE, false.into()), (attr::STATUS, ui_status.into())];
                    attrs.extend(self.run.as_deref().map(|run| (RUN, run.into())));
                    let node = writer.insert(self.scope, ElementKind::Job, attrs, "")?;
                    entry.insert(Member { node, title: title.clone(), attempt, state: status, shown: ui_status, ..Member::default() })
                }
            };
            member.update(writer, row, title, attempt, status, self.status)?;
        }
        Ok(())
    }

    pub fn set_run(&mut self, writer: &DomWriter<'_>, run: &str) -> Result<()> {
        if self.run.as_deref() != Some(run) {
            for member in self.members.values() { writer.set(member.node, RUN, run)?; }
            self.run = Some(run.to_owned());
        }
        Ok(())
    }

    pub fn close(&mut self, writer: &DomWriter<'_>, status: JobStatus) -> Result<()> {
        self.status = status;
        for member in self.members.values_mut() {
            member.show_status(writer, visible_status(member.state, status))?;
        }
        Ok(())
    }

    pub fn member(&self, index: u64) -> Option<Snapshot> {
        let member = self.members.get(&index)?;
        let location = self.run.clone().zip(member.agent.clone());
        Some(Snapshot { title: member.title.clone(), prompt: member.prompt.clone(), result: member.result.clone(), status: member.shown, location })
    }
}

struct Member {
    node: NodeId,
    title: String,
    attempt: u64,
    state: JobStatus,
    shown: JobStatus,
    started: Option<i64>,
    agent: Option<String>,
    prompt: String,
    result: String,
}

impl Default for Member {
    fn default() -> Self {
        Self { node: NodeId::DOCUMENT, title: String::new(), attempt: 1, state: JobStatus::Running, shown: JobStatus::Running,
            started: None, agent: None, prompt: String::new(), result: String::new() }
    }
}

impl Member {
    fn update(&mut self, writer: &DomWriter<'_>, row: &Value, title: String, attempt: u64, status: JobStatus, coordinator: JobStatus) -> Result<()> {
        if attempt < self.attempt || (attempt == self.attempt && self.state != JobStatus::Running && status != self.state) { return Ok(()) }
        if attempt > self.attempt {
            self.attempt = attempt;
            if self.agent.take().is_some() { writer.clear(self.node, AGENT)?; }
            if !self.prompt.is_empty() {
                writer.clear(self.node, PROMPT)?;
                self.prompt.clear();
            }
            if self.started.take().is_some() { writer.clear(self.node, attr::STARTED)?; }
            if !self.result.is_empty() {
                self.result.clear();
                writer.set_text(self.node, "")?;
            }
        }
        self.state = status;
        let started = row["startedAt"].as_i64().filter(|n| *n >= 0);
        if let Some(started) = started.filter(|start| self.started != Some(*start)) {
            writer.set(self.node, attr::STARTED, started)?;
            self.started = Some(started);
        }
        if self.title != title {
            writer.set(self.node, attr::TITLE, title.as_str())?;
            self.title = title;
        }
        if let Some(agent) = row["agentId"].as_str().filter(|id| safe_id(id) && self.agent.as_deref() != Some(*id)) {
            writer.set(self.node, AGENT, agent)?;
            self.agent = Some(agent.to_owned());
        }
        if let Some(prompt) = row["promptPreview"].as_str().filter(|text| !text.is_empty() && self.prompt != *text) {
            writer.set(self.node, PROMPT, prompt)?;
            self.prompt = prompt.to_owned();
        }
        if let Some(result) = row["resultPreview"].as_str().filter(|text| self.result != *text) {
            writer.set_text(self.node, result)?;
            self.result = result.to_owned();
        }
        self.show_status(writer, visible_status(status, coordinator))
    }

    fn show_status(&mut self, writer: &DomWriter<'_>, status: JobStatus) -> Result<()> {
        if self.shown == status { return Ok(()) }
        if status == JobStatus::Running {
            writer.clear(self.node, attr::ENDED)?;
            writer.set(self.node, attr::STATUS, status)?;
        } else {
            writer.close(self.node, status)?;
        }
        self.shown = status;
        Ok(())
    }
}

fn status(row: &Value) -> Option<JobStatus> {
    match row["state"].as_str()? {
        "queued" | "start" => Some(JobStatus::Running),
        "done" => Some(JobStatus::Done),
        "error" => Some(JobStatus::Error),
        _ => None,
    }
}

fn visible_status(member: JobStatus, coordinator: JobStatus) -> JobStatus {
    if member == JobStatus::Running { coordinator } else { member }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    title: String,
    prompt: String,
    result: String,
    status: JobStatus,
    location: Option<(String, String)>,
}

impl Snapshot {
    pub fn from_job(node: &Node) -> Option<(&str, Self)> {
        if node.kind != ElementKind::Job || node.str_attr(attr::KIND) != Some(JobKind::Subagent.as_str())
            || node.bool_attr(attr::CANCELLABLE) != Some(false) { return None }
        let id = node.str_attr(attr::ID)?;
        let (task, index) = id.split_once('#')?;
        if !safe_id(task) || index.parse::<u64>().is_err() { return None }
        let status = node.str_attr(attr::STATUS).and_then(JobStatus::parse)?;
        // The reattached ledger cancels jobs left running by the previous process.
        let status = if status == JobStatus::Running { JobStatus::Cancelled } else { status };
        let location = node.str_attr(RUN).zip(node.str_attr(AGENT))
            .filter(|(run, agent)| safe_id(run) && safe_id(agent)).map(|(run, agent)| (run.into(), agent.into()));
        Some((id, Self { title: node.str_attr(attr::TITLE).unwrap_or(id).to_owned(),
            prompt: node.str_attr(PROMPT).unwrap_or_default().to_owned(), result: node.text.clone(), status, location }))
    }

    pub fn transcript_path(&self, subagents: &Path) -> Option<PathBuf> {
        let (run, agent) = self.location.as_ref()?;
        let base = subagents.canonicalize().ok()?;
        let directory = base.join("workflows").join(run);
        let expected = directory.join(format!("agent-{agent}.jsonl"));
        let actual = expected.canonicalize().ok()?;
        (actual == expected && actual.starts_with(&base) && actual.is_file()).then_some(actual)
    }

    pub fn preview(self, id: String) -> Result<SubagentTranscript> {
        use super::HARNESS;
        let sink = MemorySink::new();
        let writer = DomWriter::new(&sink).at(0);
        let root = insert_root(&writer, HARNESS, &SessionConfig { session_id: id, ..Default::default() })?;
        writer.set(root, attr::TITLE, self.title)?;
        if !self.prompt.is_empty() || !self.result.is_empty() {
            let status = match self.status {
                JobStatus::Done => TurnStatus::Done,
                JobStatus::Error => TurnStatus::Error,
                JobStatus::Cancelled => TurnStatus::Cancelled,
                _ => TurnStatus::Running,
            };
            let turn = writer.insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")?;
            for (role, message) in [(Role::User, self.prompt), (Role::Assistant, self.result)].into_iter().filter(|(_, text)| !text.is_empty()) {
                writer.insert(turn, ElementKind::Message, [(attr::ROLE, V::from(role)), (attr::STATUS, MessageStatus::Done.into())], message)?;
            }
        }
        Ok(SubagentTranscript { dom: sink.dom(), addressable: false })
    }
}
