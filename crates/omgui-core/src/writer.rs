use crate::schema::{DecisionStatus, ElementKind, attr};
use crate::sink::{PatchSink, TextUpdate};
use crate::now_ms;
use crate::value::{IntoAttrs, Value};
use crate::Draft;
use omgui_core_api::NodeId;
use omgui_util_api::error::Result;

#[derive(Clone, Copy)]
pub struct DomWriter<'a> {
    sink: &'a dyn PatchSink,
    ts: Option<i64>,
}

impl<'a> DomWriter<'a> {
    pub fn new(sink: &'a dyn PatchSink) -> Self {
        Self { sink, ts: None }
    }

    pub fn at(self, ts: i64) -> Self {
        Self { ts: Some(ts), ..self }
    }

    pub fn now(&self) -> i64 {
        self.ts.unwrap_or_else(now_ms)
    }

    pub fn commit(&self, draft: Draft) -> Result<NodeId> {
        Ok(self.sink.commit_at(draft, self.now())?.node)
    }

    pub fn insert(
        &self,
        parent: NodeId,
        kind: ElementKind,
        attrs: impl IntoAttrs,
        text: impl Into<String>,
    ) -> Result<NodeId> {
        self.commit(Draft::insert(parent, kind, attrs, text))
    }

    pub fn set(&self, node: NodeId, name: &str, value: impl Into<Value>) -> Result<()> {
        self.commit(Draft::set(node, name, value)).map(drop)
    }

    pub fn clear(&self, node: NodeId, name: &str) -> Result<()> {
        self.commit(Draft::clear(node, name)).map(drop)
    }

    pub fn remove(&self, node: NodeId) -> Result<()> {
        self.commit(Draft::remove(node)).map(drop)
    }

    pub fn append(&self, node: NodeId, text: impl Into<String>) -> Result<()> {
        self.commit(Draft::append(node, text)).map(drop)
    }

    pub fn set_text(&self, node: NodeId, text: impl Into<String>) -> Result<()> {
        self.commit(Draft::set_text(node, text)).map(drop)
    }

    pub fn reconcile_text(&self, node: NodeId, update: TextUpdate<'_>) -> Result<()> {
        self.sink.reconcile_text_at(node, update, self.now()).map(drop)
    }

    pub fn close(&self, node: NodeId, status: impl Into<Value>) -> Result<()> {
        self.set(node, attr::STATUS, status)?;
        self.set(node, attr::ENDED, self.now())
    }

    pub fn answer(&self, decision: NodeId, values: impl Into<Value>, by: &str, reason: Option<&str>) -> Result<()> {
        self.set(decision, attr::ANSWER, values)?;
        if !by.is_empty() {
            self.set(decision, attr::BY, by)?;
        }
        if let Some(reason) = reason {
            self.set(decision, attr::REASON, reason)?;
        }
        self.close(decision, DecisionStatus::Answered)
    }

    pub fn ext(&self, parent: NodeId, harness: &str, kind: &str, raw: impl std::fmt::Display) -> Result<NodeId> {
        self.insert(parent, ElementKind::Ext, [(attr::HARNESS, harness), (attr::TYPE, kind)], raw.to_string())
    }
}
