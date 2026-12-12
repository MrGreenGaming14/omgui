use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Adapter, Answer, Availability, Capabilities, DeliveryError, HarnessModel, HarnessSession, LaunchReviewFile, ModelSelection, Prompt, QueueKind, SessionConfig, SessionState, SubagentTranscript, unsupported};
use omgui_contracts_base::tools::{ToolOutput, ToolRun, ToolSpec};
use omgui_core::{DecisionKind, DecisionStatus, Dom, DomWriter, Draft, ElementKind, NodeId, PatchSink, Role, SessionMode, TurnStatus, Value, answer, attr};
use omgui_util::time::now_ms;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};

#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub configs: Vec<SessionConfig>,
    pub prompts: Vec<String>,
    pub child_messages: Vec<(String, String)>,
    pub interrupts: usize,
    pub promoted: Vec<String>,
    pub removed: Vec<(QueueKind, String)>,
    pub steers: Vec<String>,
    /// Model and effort switches in the order the session received them.
    pub calls: Vec<String>,
}

#[derive(Clone)]
pub struct ScriptedAdapter {
    id: &'static str,
    capabilities: Capabilities,
    effort: bool,
    models: Vec<HarnessModel>,
    delegation_access: &'static [AccessLevel],
    launch_review: Vec<LaunchReviewFile>,
    question: bool,
    prediction: Option<String>,
    /// Keep a sent turn running instead of completing it, so steering can be exercised.
    hold: bool,
    probed: Arc<AtomicBool>,
    after_probe: Option<Capabilities>,
    seen: Arc<Mutex<Seen>>,
}

impl ScriptedAdapter {
    pub fn new(id: &'static str) -> Self {
        Self {
            id, capabilities: Capabilities::builder().build(), effort: false, models: Vec::new(), delegation_access: &[],
            launch_review: Vec::new(), question: false, prediction: None, hold: false, probed: Arc::default(),
            after_probe: None, seen: Arc::default(),
        }
    }

    /// Report `capabilities` only once [`Adapter::ensure_capabilities`] has run.
    pub fn capabilities_after_probe(self, capabilities: Capabilities) -> Self {
        Self { after_probe: Some(capabilities), ..self }
    }

    /// A sent turn stays running so the session can be steered.
    pub fn holding(self) -> Self { Self { hold: true, ..self } }

    pub fn with_question(self) -> Self { Self { question: true, ..self } }

    pub fn capabilities(self, capabilities: Capabilities) -> Self {
        Self { capabilities, ..self }
    }

    pub fn models(self, models: &[(&str, &[&str])]) -> Self {
        let model = |(id, efforts): &(&str, &[&str])| HarnessModel {
            id: (*id).to_owned(),
            name: (*id).to_owned(),
            provider: id.split('/').next().unwrap_or_default().to_owned(),
            efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(),
        };
        Self { models: models.iter().map(model).collect(), ..self }
    }

    pub fn with_delegation_access(self, delegation_access: &'static [AccessLevel]) -> Self { Self { delegation_access, ..self } }

    /// Reports these files from `launch_review`, whatever the cwd.
    pub fn with_launch_review(self, launch_review: Vec<LaunchReviewFile>) -> Self { Self { launch_review, ..self } }

    pub fn effort(self) -> Self {
        Self { effort: true, ..self }
    }

    /// Answers `predict_word` with this suffix.
    pub fn predict(self, suffix: &str) -> Self {
        Self { prediction: Some(suffix.to_owned()), ..self }
    }

    pub fn seen(&self) -> Seen {
        self.seen.locked().clone()
    }

    fn session(&self, config: SessionConfig, sink: Arc<dyn PatchSink>, root: NodeId) -> Box<dyn HarnessSession> {
        let inert: ToolRun = Arc::new(|_, _| -> std::pin::Pin<Box<dyn Future<Output = Result<ToolOutput>> + Send>> { Box::pin(async { fail(Errc::Closed, "a recorded tool doesn't run") }) });
        let host_tools = config.host_tools.iter().map(|tool| ToolSpec { run: Arc::clone(&inert), ..tool.clone() }).collect();
        let approval_mode = config.approval_mode.clone();
        let plan_only = config.app_plan;
        self.seen.locked().configs.push(SessionConfig { host_tools, ..config });
        Box::new(ScriptedSession { adapter: self.clone(), sink, root, waiting: Mutex::new(None), approval_mode, plan_only, running: AtomicBool::new(false) })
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

    async fn ensure_capabilities(&self) { self.probed.store(true, Ordering::Release); }

    fn capabilities(&self) -> Capabilities {
        if self.probed.load(Ordering::Acquire)
            && let Some(capabilities) = &self.after_probe
        {
            return capabilities.clone();
        }
        self.capabilities.clone()
    }

    fn delegation_access(&self) -> &'static [AccessLevel] { self.delegation_access }

    fn launch_review(&self, _cwd: &std::path::Path) -> Result<Vec<LaunchReviewFile>> { Ok(self.launch_review.clone()) }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let w = DomWriter::new(&*sink);
        let root = crate::kit::ledger::insert_root(&w, self.id, &config)?;
        w.set(root, attr::NATIVE_ID, format!("native-{}", config.session_id))?;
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
    waiting: Mutex<Option<NodeId>>,
    approval_mode: Option<String>,
    plan_only: bool,
    running: AtomicBool,
}

impl ScriptedSession {
    fn end(&self, turn: NodeId) -> Result<()> {
        let attrs: [(&str, Value); 1] = [(attr::ROLE, Role::Assistant.into())];
        self.sink.commit(Draft::insert(turn, ElementKind::Message, attrs, "ok"))?;
        self.sink.commit(Draft::set(turn, attr::ENDED, now_ms()))?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done))?;
        self.running.store(false, Ordering::Release);
        Ok(())
    }

    fn set(&self, name: &str, value: impl Into<Value>) -> Result<()> {
        self.sink.commit(Draft::set(self.root, name, value)).map(drop)
    }
}

#[async_trait]
impl HarnessSession for ScriptedSession {
    fn delegation_approval_mode(&self) -> Option<String> { self.approval_mode.clone() }

    async fn send(&self, prompt: Prompt) -> Result<()> {
        self.adapter.seen.locked().prompts.push(prompt.model_text().into_owned());
        let started: [(&str, Value); 2] = [(attr::STATUS, TurnStatus::Running.into()), (attr::STARTED, now_ms().into())];
        let turn = self.sink.commit(Draft::insert(self.root, ElementKind::Turn, started, ""))?.node;
        let by: [(&str, Value); 2] = [(attr::ROLE, Role::User.into()), (attr::BY, prompt.by.as_str().into())];
        self.sink.commit(prompt.journal_message(turn, by)?)?;
        if self.adapter.hold {
            self.running.store(true, Ordering::Release);
            return Ok(());
        }
        let (kind, title, body, options) = if self.adapter.question {
            (DecisionKind::Question, "Color", "Which color should I use?", vec!["Red", "Blue"])
        } else if prompt.text == "ask" {
            (DecisionKind::Approval, "Run ls", "ls", vec![answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY])
        } else {
            return self.end(turn);
        };
        let attrs: [(&str, Value); 5] = [
            (attr::OPTIONS, Value::List(options.into_iter().map(Value::from).collect())),
            (attr::KIND, kind.into()),
            (attr::STATUS, DecisionStatus::Waiting.into()),
            (attr::TITLE, title.into()),
            (attr::REQUEST_ID, format!("scripted:{}", turn.0).into()),
        ];
        self.sink.commit(Draft::insert(turn, ElementKind::Decision, attrs, body))?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Waiting))?;
        *self.waiting.locked() = Some(turn);
        Ok(())
    }

    async fn subagent_transcript(&self, _: &str) -> Result<SubagentTranscript> {
        Ok(SubagentTranscript { dom: Dom::new(), addressable: true })
    }

    async fn message_subagent(&self, id: &str, text: String) -> Result<()> {
        self.adapter.seen.locked().child_messages.push((id.to_owned(), text));
        Ok(())
    }

    async fn promote_queued(&self, message: String) -> Result<bool> {
        self.adapter.seen.locked().promoted.push(message);
        Ok(true)
    }

    async fn remove_queued(&self, message: String, queue: QueueKind) -> Result<bool> {
        self.adapter.seen.locked().removed.push((queue, message));
        Ok(true)
    }

    async fn interrupt(&self) -> Result<()> {
        self.adapter.seen.locked().interrupts += 1;
        Ok(())
    }

    async fn steer_with_delivery(&self, _turn: NodeId, prompt: Prompt) -> Result<(), DeliveryError> {
        if !self.adapter.hold || !self.running.load(Ordering::Acquire) {
            return Err(DeliveryError::Rejected(Error::new(Errc::Unsupported,
                "This harness does not support steering a running turn. Use Queue to send after the turn ends.")));
        }
        self.adapter.seen.locked().steers.push(prompt.model_text().into_owned());
        Ok(())
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        let turn = self.waiting.locked().take().ok_or_else(|| Error::new(Errc::NotFound, format!("unknown decision {decision}")))?;
        DomWriter::new(self.sink.as_ref()).answer(decision, answer.values, &answer.by, answer.reason.as_deref())?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Running))?;
        self.end(turn)
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        if !self.adapter.models.iter().any(|model| model.id == selection.model) {
            return fail(Errc::Protocol, format!("unknown model {}", selection.model));
        }
        self.adapter.seen.locked().calls.push(format!("model:{}", selection.model));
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
        self.adapter.seen.locked().calls.push(format!("effort:{effort}"));
        self.set(attr::EFFORT, effort)
    }

    async fn compact(&self, _: Option<String>) -> Result<()> {
        Ok(())
    }

    async fn predict_word(&self, _: String, _: u32) -> Result<Option<String>> {
        Ok(self.adapter.prediction.clone())
    }

    fn harness(&self) -> &'static str {
        self.adapter.id
    }

    fn plan_only(&self) -> bool { self.plan_only }

    fn state(&self) -> SessionState {
        if self.adapter.hold && self.running.load(Ordering::Acquire) { SessionState::Running } else { SessionState::Idle }
    }

    async fn wait_idle(&self) -> Result<()> {
        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}
