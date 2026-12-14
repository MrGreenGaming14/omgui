use crate::dom::{Dom, NodeId};
use crate::patch::{Draft, Patch};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use omgui_util::time::now_ms;
use std::borrow::Cow;
use std::sync::Mutex;

/// A complete value, not a delta. Only growing snapshots may become append
/// patches: consumers distinguish final corrections from streaming progress.
pub enum TextUpdate<'a> {
    Final(Cow<'a, str>),
    Growing(&'a str),
}

impl TextUpdate<'_> {
    pub fn draft(self, dom: &Dom, node: NodeId) -> Result<Option<Draft>> {
        let current = &dom.get(node).ok_or_else(|| Error::new(Errc::NotFound, format!("node {node} doesn't exist")))?.text;
        Ok(match self {
            Self::Final(text) => (text != current.as_str()).then(|| Draft::set_text(node, text.into_owned())),
            Self::Growing(text) => match text.strip_prefix(current.as_str()) {
                Some("") => None,
                Some(tail) => Some(Draft::append(node, tail)),
                None => Some(Draft::set_text(node, text)),
            },
        })
    }
}

pub trait PatchSink: Send + Sync {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch>;

    /// Compare and commit under the same writer lock. An identical value
    /// returns no sequence and must not journal a patch or notify observers.
    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>>;

    fn commit(&self, draft: Draft) -> Result<Patch> {
        self.commit_at(draft, now_ms())
    }
}

#[derive(Debug, Default)]
pub struct MemorySink {
    state: Mutex<(Dom, Vec<Patch>)>,
}

impl MemorySink {
    pub fn new() -> Self { Self::default() }
    pub fn from_dom(dom: Dom) -> Self { Self { state: Mutex::new((dom, Vec::new())) } }
    pub fn dom(&self) -> Dom { self.state.locked().0.clone() }
    pub fn patches(&self) -> Vec<Patch> { self.state.locked().1.clone() }
    pub fn with_dom<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { read(&self.state.locked().0) }
}

impl PatchSink for MemorySink {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        let mut state = self.state.locked();
        let patch = state.0.commit(draft, ts)?;
        state.1.push(patch.clone());
        Ok(patch)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        let mut state = self.state.locked();
        let Some(draft) = update.draft(&state.0, node)? else { return Ok(None) };
        let patch = state.0.commit(draft, ts)?;
        let seq = patch.seq;
        state.1.push(patch);
        Ok(Some(seq))
    }
}
