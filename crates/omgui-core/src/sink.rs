use crate::dom::Dom;
use crate::patch::{Draft, Patch};
use omgui_util::LockExt;
use omgui_util::error::Result;
use omgui_util::time::now_ms;
use std::sync::Mutex;

pub trait PatchSink: Send + Sync {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch>;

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
}
