use crate::{Draft, NodeId, Patch};
use omgui_util_api::error::Result;
use std::borrow::Cow;

pub enum TextUpdate<'a> {
    Final(Cow<'a, str>),
    Growing(&'a str),
}

pub trait PatchSink: Send + Sync {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch>;

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>>;

    fn commit(&self, draft: Draft) -> Result<Patch>;
}
