//! [`EventMapper`]: the protocol-to-DOM translation of the dialects not yet on [`super::engine`].

use super::ledger::TurnLedger;
use loa_contracts::harness::Answer;
use loa_core::{DomWriter, NodeId};
use loa_util::error::Result;

/// Pure protocol-to-DOM translation of one harness.
pub trait EventMapper: Send + 'static {
    type Event: Send;
    /// What the mapper needs sent back (auto-approvals, decision answers).
    type Reply: Send;

    fn apply(&mut self, ev: Self::Event, w: &DomWriter) -> Result<Vec<Self::Reply>>;
    /// The reply answering `decision`; `None` when the harness needs none.
    fn answer(&mut self, decision: NodeId, answer: &Answer, w: &DomWriter) -> Result<Option<Self::Reply>>;
    fn ledger(&self) -> &TurnLedger<String>;
    fn ledger_mut(&mut self) -> &mut TurnLedger<String>;
}
