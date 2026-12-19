use crate::{DomEdit, now_ms};
use omgui_core_api::{Dom, Draft, NodeId, Patch, PatchSink, TextUpdate};
use omgui_util_api::error::{Errc, Error, Result};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub fn text_draft(update: TextUpdate<'_>, dom: &Dom, node: NodeId) -> Result<Option<Draft>> {
    let current = &dom.get(node).ok_or_else(|| Error { code: Errc::NotFound, message: format!("node {node} doesn't exist") })?.text;
    Ok(match update {
        TextUpdate::Final(text) => (text != current.as_str()).then(|| Draft::set_text(node, text.into_owned())),
        TextUpdate::Growing(text) => match text.strip_prefix(current.as_str()) {
            Some("") => None,
            Some(tail) => Some(Draft::append(node, tail)),
            None => Some(Draft::set_text(node, text)),
        },
    })
}

#[derive(Debug, Default)]
pub struct MemorySink {
    state: Mutex<(Dom, Vec<Patch>)>,
}

impl MemorySink {
    fn state(&self) -> MutexGuard<'_, (Dom, Vec<Patch>)> { self.state.lock().unwrap_or_else(PoisonError::into_inner) }

    pub fn new() -> Self { Self::default() }
    pub fn from_dom(dom: Dom) -> Self { Self { state: Mutex::new((dom, Vec::new())) } }
    pub fn dom(&self) -> Dom { self.state().0.clone() }
    pub fn patches(&self) -> Vec<Patch> { self.state().1.clone() }
    pub fn with_dom<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { read(&self.state().0) }
}

impl PatchSink for MemorySink {
    fn commit(&self, draft: Draft) -> Result<Patch> {
        self.commit_at(draft, now_ms())
    }

    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        let mut state = self.state();
        let patch = state.0.commit(draft, ts)?;
        state.1.push(patch.clone());
        Ok(patch)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        let mut state = self.state();
        let Some(draft) = text_draft(update, &state.0, node)? else { return Ok(None) };
        let patch = state.0.commit(draft, ts)?;
        let seq = patch.seq;
        state.1.push(patch);
        Ok(Some(seq))
    }
}
