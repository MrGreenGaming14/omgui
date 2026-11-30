//! A harness without a process for app tests: a prompt is answered `ok` at once, except `ask`, which waits on an
//! approval until it is answered; models and effort are switched on with builder flags.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use loa_contracts::harness::{
    Adapter, Answer, Availability, Capabilities, HarnessModel, HarnessSession, ModelSelection, Prompt, SessionConfig, SessionState, unsupported,
};
use loa_contracts::tools::{ToolOutput, ToolRun, ToolSpec};
use loa_core::{DecisionKind, DecisionStatus, Dom, Draft, ElementKind, NodeId, PatchSink, Role, SessionMode, TurnStatus, Value, answer, attr, now_ms};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};

/// What every session of a [`ScriptedAdapter`] was asked to do.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub configs: Vec<SessionConfig>,
    pub prompts: Vec<String>,
    pub interrupts: usize,
}

/// The scripted harness.
#[derive(Clone)]
pub struct ScriptedAdapter {
    id: &'static str,
    capabilities: Capabilities,
    effort: bool,
    models: Vec<HarnessModel>,
    seen: Arc<Mutex<Seen>>,
}

impl ScriptedAdapter {
    pub fn new(id: &'static str) -> Self {
        Self { id, capabilities: Capabilities::builder().build(), effort: false, models: Vec::new(), seen: Arc::default() }
    }

    pub fn capabilities(self, capabilities: Capabilities) -> Self {
        Self { capabilities, ..self }
    }

    /// Sessions list these models (`id`, efforts) and switch to any of them.
    pub fn models(self, models: &[(&str, &[&str])]) -> Self {
        let model = |(id, efforts): &(&str, &[&str])| HarnessModel {
            id: (*id).to_owned(),
            name: (*id).to_owned(),
            provider: id.split('/').next().unwrap_or_default().to_owned(),
            efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(),
        };
        Self { models: models.iter().map(model).collect(), ..self }
    }

    /// Sessions change their effort mid-session.
    pub fn effort(self) -> Self {
        Self { effort: true, ..self }
    }

    pub fn seen(&self) -> Seen {
        self.seen.locked().clone()
    }

    fn session(&self, config: SessionConfig, sink: Arc<dyn PatchSink>, root: NodeId) -> Box<dyn HarnessSession> {
        // The record keeps each host tool but not its runner, which holds the app's services alive.
        let inert: ToolRun = Arc::new(|_, _| -> std::pin::Pin<Box<dyn Future<Output = Result<ToolOutput>> + Send>> { Box::pin(async { fail(Errc::Closed, "a recorded tool doesn't run") }) });
        let host_tools = config.host_tools.iter().map(|tool| ToolSpec { run: Arc::clone(&inert), ..tool.clone() }).collect();
        self.seen.locked().configs.push(SessionConfig { host_tools, ..config });
        Box::new(ScriptedSession { adapter: self.clone(), sink, root, waiting: Mutex::new(None) })
    }
}

#[async_trait]
impl Adapter for ScriptedAdapter {
    fn harness(&self) -> &'static str {
        self.id
    }

    async fn availability(&self) -> Availability {
        Availability::ready(None, Some("1.0".into()))
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let mut attrs: Vec<(&str, Value)> = vec![
            (attr::ID, config.session_id.as_str().into()),
            (attr::NODE, config.node.as_str().into()),
            (attr::HARNESS, self.id.into()),
            (attr::CREATED, now_ms().into()),
            (attr::CWD, config.cwd.display().to_string().into()),
            (attr::NATIVE_ID, format!("native-{}", config.session_id).into()),
        ];
        // As the real adapters do through `kit::ledger::insert_root`.
        attrs.extend(config.project.as_deref().map(|project| (attr::PROJECT, Value::from(project))));
        let root = sink.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, attrs, ""))?.node;
        Ok(self.session(config, sink, root))
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let root = dom.root().map(|root| root.id).ok_or_else(|| Error::new(Errc::Corrupt, "empty DOM"))?;
        Ok(self.session(config, sink, root))
    }
}

struct ScriptedSession {
    adapter: ScriptedAdapter,
    sink: Arc<dyn PatchSink>,
    root: NodeId,
    /// The turn waiting on a decision.
    waiting: Mutex<Option<NodeId>>,
}

impl ScriptedSession {
    fn end(&self, turn: NodeId) -> Result<()> {
        let attrs: [(&str, Value); 1] = [(attr::ROLE, Role::Assistant.into())];
        self.sink.commit(Draft::insert(turn, ElementKind::Message, attrs, "ok"))?;
        self.sink.commit(Draft::set(turn, attr::ENDED, now_ms()))?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done))?;
        Ok(())
    }

    fn set(&self, name: &str, value: impl Into<Value>) -> Result<()> {
        self.sink.commit(Draft::set(self.root, name, value)).map(drop)
    }
}

#[async_trait]
impl HarnessSession for ScriptedSession {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        self.adapter.seen.locked().prompts.push(prompt.text.clone());
        let started: [(&str, Value); 2] = [(attr::STATUS, TurnStatus::Running.into()), (attr::STARTED, now_ms().into())];
        let turn = self.sink.commit(Draft::insert(self.root, ElementKind::Turn, started, ""))?.node;
        let by: [(&str, Value); 2] = [(attr::ROLE, Role::User.into()), (attr::BY, prompt.by.as_str().into())];
        self.sink.commit(Draft::insert(turn, ElementKind::Message, by, prompt.text.as_str()))?;
        if prompt.text != "ask" {
            return self.end(turn);
        }
        let options = Value::List([answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY].map(Value::from).to_vec());
        let attrs: [(&str, Value); 4] = [(attr::OPTIONS, options), (attr::KIND, DecisionKind::Approval.into()), (attr::STATUS, DecisionStatus::Waiting.into()), (attr::TITLE, "Run ls".into())];
        self.sink.commit(Draft::insert(turn, ElementKind::Decision, attrs, "ls"))?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Waiting))?;
        *self.waiting.locked() = Some(turn);
        Ok(())
    }

    async fn interrupt(&self) -> Result<()> {
        self.adapter.seen.locked().interrupts += 1;
        Ok(())
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        let turn = self.waiting.locked().take().ok_or_else(|| Error::new(Errc::NotFound, format!("unknown decision {decision}")))?;
        let values = Value::List(answer.values.into_iter().map(Value::from).collect());
        self.sink.commit(Draft::set(decision, attr::ANSWER, values))?;
        self.sink.commit(Draft::set(decision, attr::BY, answer.by))?;
        if let Some(reason) = answer.reason {
            self.sink.commit(Draft::set(decision, attr::REASON, reason))?;
        }
        self.sink.commit(Draft::set(decision, attr::STATUS, DecisionStatus::Answered))?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Running))?;
        self.end(turn)
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        if !self.adapter.models.iter().any(|model| model.id == selection.model) {
            return fail(Errc::Protocol, format!("unknown model {}", selection.model));
        }
        self.set(attr::MODEL, selection.model)
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        self.set(attr::MODE, mode.as_str())
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        if self.adapter.models.is_empty() {
            return Err(unsupported(self.adapter.id, "listing models"));
        }
        Ok(self.adapter.models.clone())
    }

    async fn set_effort(&self, effort: String) -> Result<()> {
        if !self.adapter.effort {
            return Err(unsupported(self.adapter.id, "set_effort"));
        }
        self.set(attr::EFFORT, effort)
    }

    async fn compact(&self, _: Option<String>) -> Result<()> {
        Ok(())
    }

    fn harness(&self) -> &'static str {
        self.adapter.id
    }

    fn state(&self) -> SessionState {
        SessionState::Idle
    }

    async fn wait_idle(&self) -> Result<()> {
        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}
