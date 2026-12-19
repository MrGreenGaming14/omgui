use omgui_session_view::editor_files::JournalPrompt;
use omgui_harness_api::{Prompt, SessionState};
use omgui_harness_runtime::SessionConfig;
use omgui_core::DomWriter;
use omgui_core_api::{CallStatus, DecisionStatus, Dom, ElementKind as E, JobStatus, MessageStatus, Role, SCHEMA_VERSION, TurnStatus, Value, attr};
use omgui_core_api::NodeId;
use omgui_util_api::error::Result;
use std::collections::HashMap;
use std::hash::Hash;

#[derive(Debug)]
pub struct OpenTurn<K> {
    pub node: NodeId,
    pub open: HashMap<K, NodeId>,
    pub waiting: Vec<NodeId>,
}

#[derive(Debug)]
pub enum EndEvent<'a, K> {
    Child { key: &'a K, node: NodeId },
    Decision(NodeId),
    Turn { node: NodeId, status: TurnStatus },
}

pub fn cancel_stale(dom: &Dom, w: &DomWriter) -> Result<()> {
    for node in dom.root().into_iter().flat_map(|root| dom.descendants(root.id)) {
        let status = node.str_attr(attr::STATUS).unwrap_or_default();
        match node.kind {
            E::Message if status == "streaming" => w.set(node.id, attr::STATUS, MessageStatus::Cancelled)?,
            E::Turn if node.is_open_turn() => w.close(node.id, TurnStatus::Cancelled)?,
            E::Call if matches!(status, "running" | "pending") => w.close(node.id, CallStatus::Cancelled)?,
            E::Decision if status == "waiting" => w.close(node.id, DecisionStatus::Cancelled)?,
            E::Job if status == "running" => w.close(node.id, JobStatus::Cancelled)?,
            _ => {}
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct TurnLedger<K: Hash + Eq> {
    pub session: NodeId,
    turn: Option<OpenTurn<K>>,
    closed: bool,
}

impl<K: Hash + Eq> TurnLedger<K> {
    pub fn new(session: NodeId) -> Self {
        Self { session, turn: None, closed: false }
    }

    pub fn from_dom(dom: &Dom) -> Self {
        let session = dom.root().map_or(omgui_core_api::DOCUMENT, |root| root.id);
        let turn = dom.children_of_kind(session, E::Turn).last().filter(|t| t.is_open_turn()).map(|turn| OpenTurn {
            node: turn.id,
            open: HashMap::new(),
            waiting: dom
                .descendants(turn.id)
                .filter(|n| n.is_waiting_decision())
                .map(|n| n.id)
                .collect(),
        });
        Self { session, turn, closed: false }
    }

    pub fn state(&self) -> SessionState {
        match &self.turn {
            _ if self.closed => SessionState::Closed,
            Some(turn) if !turn.waiting.is_empty() => SessionState::Waiting,
            Some(_) => SessionState::Running,
            None => SessionState::Idle,
        }
    }

    pub fn turn(&self) -> Option<&OpenTurn<K>> {
        self.turn.as_ref()
    }

    pub fn begin(&mut self, w: &DomWriter, p: &Prompt) -> Result<NodeId> {
        self.begin_with(w, Some(p))
    }

    pub fn begin_with(&mut self, w: &DomWriter, prompt: Option<&Prompt>) -> Result<NodeId> {
        let node = w.insert(self.session, E::Turn, [(attr::STATUS, TurnStatus::Running.as_str())], "")?;
        if let Some(p) = prompt {
            let by = [(attr::ROLE, Role::User.as_str()), (attr::STATUS, MessageStatus::Done.as_str()), (attr::BY, p.by.as_str())];
            w.commit(p.journal_message(node, by)?)?;
        }
        self.adopt(node);
        Ok(node)
    }

    pub fn adopt(&mut self, node: NodeId) {
        self.turn = Some(OpenTurn { node, open: HashMap::new(), waiting: Vec::new() });
    }

    pub fn open(&mut self, key: K, node: NodeId) {
        if let Some(turn) = &mut self.turn {
            turn.open.insert(key, node);
        }
    }

    pub fn get(&self, key: &K) -> Option<NodeId> {
        self.turn.as_ref()?.open.get(key).copied()
    }

    pub fn take(&mut self, key: &K) -> Option<NodeId> {
        self.turn.as_mut()?.open.remove(key)
    }

    pub fn wait(&mut self, decision: NodeId) {
        if let Some(turn) = &mut self.turn {
            turn.waiting.push(decision);
        }
    }

    pub fn answered(&mut self, decision: NodeId) {
        if let Some(turn) = &mut self.turn {
            turn.waiting.retain(|d| *d != decision);
        }
    }

    pub fn end_turn(&mut self, w: &DomWriter, status: TurnStatus, mut hook: impl FnMut(EndEvent<'_, K>)) -> Result<()> {
        let Some(turn) = self.turn.take() else { return Ok(()) };
        let failed = status == TurnStatus::Error;
        for (key, node) in &turn.open {
            w.set(*node, attr::STATUS, if failed { CallStatus::Error } else { CallStatus::Cancelled })?;
            hook(EndEvent::Child { key, node: *node });
        }
        for decision in turn.waiting {
            w.close(decision, DecisionStatus::Cancelled)?;
            hook(EndEvent::Decision(decision));
        }
        w.close(turn.node, status)?;
        hook(EndEvent::Turn { node: turn.node, status });
        Ok(())
    }

    pub fn close(&mut self) {
        self.closed = true;
    }
}

pub fn insert_root(w: &DomWriter, harness: &str, config: &SessionConfig) -> Result<NodeId> {
    let mut attrs = vec![(attr::ID, Value::from(config.session_id.as_str())), (attr::HARNESS, harness.into()), (attr::NODE, config.node.as_str().into())];
    attrs.extend([(attr::CREATED, Value::Int(w.now())), (attr::SCHEMA, Value::Int(i64::from(SCHEMA_VERSION))), (attr::CWD, config.cwd.to_string_lossy().as_ref().into())]);
    let optional = [(attr::PROJECT, &config.project), (attr::MODEL, &config.model), (attr::MODEL_ROLE, &config.model_role), (attr::EFFORT, &config.effort)];
    attrs.extend(optional.into_iter().filter_map(|(name, value)| Some((name, value.as_deref()?.into()))));
    attrs.extend(config.mode.map(|mode| (attr::MODE, mode.into())));
    w.insert(omgui_core_api::DOCUMENT, E::Session, attrs, "")
}
