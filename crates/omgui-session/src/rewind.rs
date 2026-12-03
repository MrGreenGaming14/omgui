//! A native rewind crosses the journal and an external process. Only a durable,
//! bound receipt authorizes local truncation. The journal remains authoritative
//! for the draft until the editor has successfully handed it off.
use crate::library::Live;
use omgui_contracts::harness::{RewindBinding, RewindReceipt};
use omgui_core::{Dom, Draft, ElementKind, NodeId, Op, PatchSink, attr};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use serde::{Deserialize, Serialize};

const MARKER: &str = "x-omgui-pending-rewind";

#[derive(Debug, PartialEq, Eq)]
pub enum Recovery {
    Unconfirmed { operation: NodeId, target: NodeId, draft: String, checkpoint: u64 },
    Completed { operation: NodeId, draft: String },
}

#[derive(Serialize, Deserialize)]
struct Operation {
    id: NodeId,
    binding: RewindBinding,
    checkpoint: u64,
    draft: String,
    source_revision: u64,
    phase: Phase,
}

#[derive(Serialize, Deserialize)]
enum Phase {
    Pending,
    Confirmed(RewindReceipt),
    Completed,
}

fn read(dom: &Dom) -> Result<Option<Operation>> {
    let Some(root) = dom.root() else { return Ok(None) };
    let Some(value) = root.attr(MARKER) else { return Ok(None) };
    let encoded = value.as_str().ok_or_else(|| Error::new(Errc::Corrupt, "invalid rewind journal marker"))?;
    let op: Operation = serde_json::from_str(encoded)?;
    if op.source_revision.checked_add(1) != Some(op.id.0) || root.str_attr(attr::ID) != Some(op.binding.session_id.as_str()) || op.id.to_string() != op.binding.operation_id {
        return fail(Errc::Conflict, "rewind journal marker belongs to another operation or session");
    }
    if let Phase::Confirmed(receipt) = &op.phase { validate_receipt(&op, receipt)?; }
    Ok(Some(op))
}

/// Return the original draft and checkpoint even when a concurrent edit prevents
/// completing the confirmed operation. The adapter must still verify the prefix.
pub fn checkpoint(live: &Live) -> Result<Option<(u64, String)>> {
    live.writer.with_dom(read).map(|state| state.map(|op| (op.checkpoint, op.draft)))
}

fn current(live: &Live, operation: NodeId) -> Result<Operation> {
    live.writer.with_dom(read)?.filter(|op| op.id == operation).ok_or_else(|| Error::new(Errc::Conflict, "rewind operation is no longer current"))
}

fn write(live: &Live, state: Option<&Operation>, expected: Option<u64>) -> Result<()> {
    let root = live.writer.with_dom(|dom| dom.root().map(|n| n.id)).ok_or_else(crate::no_session)?;
    let patch = match state {
        Some(op) => Draft::set(root, MARKER, serde_json::to_string(op)?),
        None => Draft::clear(root, MARKER),
    };
    match expected {
        Some(seq) => live.writer.commit_if_revision(seq, patch)?,
        None => live.writer.commit(patch)?,
    };
    live.journal.sync()
}

/// Compute the suffix removed by an in-place rewind of this snapshot.
pub fn truncate_from(dom: &Dom, target: NodeId) -> Vec<NodeId> {
    let Some(node) = dom.get(target) else { return Vec::new() };
    let turn = if node.kind == ElementKind::Turn { target } else { node.parent };
    let Some(turn_node) = dom.get(turn).filter(|n| n.kind == ElementKind::Turn) else { return Vec::new() };
    let mut timeline = dom.children(turn_node.parent)
        .filter(|n| matches!(n.kind, ElementKind::Turn | ElementKind::Compaction))
        .skip_while(|n| n.id != turn);
    let mut removals = Vec::new();
    if target != turn && turn_node.children.first() != Some(&target) {
        removals.extend(turn_node.children.iter().copied().skip_while(|id| *id != target));
        timeline.next();
    }
    removals.extend(timeline.map(|n| n.id));
    removals
}

pub fn begin(live: &Live, source_revision: u64, target: NodeId, draft: &str) -> Result<NodeId> {
    let _guard = live.rewind.locked();
    let (id, session_id, removals) = live.writer.with_dom(|dom| {
        if dom.seq() != source_revision { return fail(Errc::Conflict, "rewind selection is stale"); }
        if read(dom)?.is_some() {
            return fail(Errc::Busy, "the previous rewind still needs recovery");
        }
        if !dom.get(target).is_some_and(|node| node.is_user_message() || node.kind == ElementKind::Turn) {
            return fail(Errc::InvalidArgument, "rewind requires a user message or turn");
        }
        Ok((NodeId(dom.seq() + 1), crate::session_id(dom)?.to_owned(), truncate_from(dom, target)))
    })?;
    let first = removals.first().ok_or_else(|| Error::new(Errc::NotFound, "rewind point is outside the timeline"))?;
    let mut checkpoint = None;
    for patch in live.journal.patches(1)? {
        let patch = patch?;
        if patch.node == *first && matches!(patch.op, Op::Insert { .. }) {
            checkpoint = Some(patch.seq - 1);
            break;
        }
    }
    let checkpoint = checkpoint.ok_or_else(|| Error::new(Errc::Corrupt, "rewind point has no journal checkpoint"))?;
    let binding = RewindBinding { session_id, operation_id: id.to_string(), target };
    write(live, Some(&Operation { id, binding, checkpoint, draft: draft.to_owned(), source_revision, phase: Phase::Pending }), Some(source_revision))?;
    Ok(id)
}

fn validate_receipt(op: &Operation, receipt: &RewindReceipt) -> Result<()> {
    if receipt.binding != op.binding || receipt.root_attrs.iter().any(|(key, _)| key != attr::NATIVE_ID && (!key.starts_with("x-") || key == MARKER)) {
        return fail(Errc::Conflict, "rewind receipt does not match the operation or contains an invalid session attribute");
    }
    Ok(())
}

pub fn confirm(live: &Live, operation: NodeId, receipt: &RewindReceipt) -> Result<()> {
    let _guard = live.rewind.locked();
    let mut op = current(live, operation)?;
    validate_receipt(&op, receipt)?;
    match &op.phase {
        Phase::Pending => {}
        Phase::Confirmed(saved) if saved == receipt => return live.journal.sync(),
        _ => return fail(Errc::Conflict, "rewind already has a different outcome"),
    }
    op.phase = Phase::Confirmed(receipt.clone());
    write(live, Some(&op), None)
}

/// May only be called when the adapter positively reports no native change.
pub fn reject(live: &Live, operation: NodeId) -> Result<()> {
    let _guard = live.rewind.locked();
    if !matches!(current(live, operation)?.phase, Phase::Pending) {
        return fail(Errc::Conflict, "confirmed rewind cannot be rejected");
    }
    write(live, None, None)
}

// Replay can resume after any projection patch. A concurrently appended turn or
// edit to the captured history is a different timeline and requires review.
fn verified_revision(live: &Live, op: &Operation, root: NodeId, receipt: &RewindReceipt, removals: &[NodeId]) -> Result<u64> {
    let revision = live.writer.seq();
    let mut confirmed = false;
    for patch in live.journal.patches(op.source_revision + 1)? {
        let patch = patch?;
        if patch.seq > revision { break }
        match &patch.op {
            Op::Set { name, value: Some(encoded) } if patch.node == root && name == MARKER => {
                let encoded = encoded.as_str().ok_or_else(|| Error::new(Errc::Corrupt, "invalid rewind phase"))?;
                let saved: Operation = serde_json::from_str(encoded)?;
                match saved.phase {
                    Phase::Pending if !confirmed && patch.seq == op.id.0 && saved.binding == op.binding => {}
                    Phase::Confirmed(ref persisted) if saved.binding == op.binding && persisted == receipt => confirmed = true,
                    _ => return fail(Errc::Conflict, "rewind operation changed during recovery"),
                }
            }
            Op::Set { name, value } if confirmed && patch.node == root &&
                receipt.root_attrs.iter().any(|(key, text)| key == name && value.as_ref().and_then(|v| v.as_str()) == text.as_deref()) => {}
            Op::Remove if confirmed && removals.contains(&patch.node) => {}
            _ => return fail(Errc::Conflict, "session changed during rewind; its journal has been preserved"),
        }
    }
    if !confirmed { return fail(Errc::Corrupt, "rewind journal has no corresponding confirmation"); }
    Ok(revision)
}

pub fn recover(live: &Live) -> Result<Option<Recovery>> {
    let _guard = live.rewind.locked();
    let Some(mut op) = live.writer.with_dom(read)? else { return Ok(None) };
    match &op.phase {
        Phase::Pending => return Ok(Some(Recovery::Unconfirmed { operation: op.id, target: op.binding.target, draft: op.draft, checkpoint: op.checkpoint })),
        Phase::Completed => {}
        Phase::Confirmed(receipt) => {
            // A previous sync may have errored after appending the receipt.
            live.journal.sync()?;
            let before = live.journal.load_at(op.source_revision)?;
            let removals = truncate_from(&before, op.binding.target);
            if crate::session_id(&before)? != op.binding.session_id || removals.is_empty() {
                return fail(Errc::Corrupt, "rewind target is absent from the recorded timeline");
            }
            let root = before.root().ok_or_else(crate::no_session)?.id;
            let mut revision = verified_revision(live, &op, root, receipt, &removals)?;
            for (name, value) in &receipt.root_attrs {
                if live.writer.with_dom(|dom| dom.get(root).and_then(|n| n.str_attr(name)) == value.as_deref()) { continue }
                let draft = match value {
                    Some(text) => Draft::set(root, name, text.as_str()),
                    None => Draft::clear(root, name),
                };
                revision = live.writer.commit_if_revision(revision, draft)?.seq;
            }
            for id in removals {
                if live.writer.with_dom(|dom| dom.contains(id)) {
                    revision = live.writer.commit_if_revision(revision, Draft::remove(id))?.seq;
                }
            }
            if op.draft.is_empty() { op.draft.clone_from(&receipt.editor_text); }
            op.phase = Phase::Completed;
            write(live, Some(&op), Some(revision))?;
        }
    }
    Ok(Some(Recovery::Completed { operation: op.id, draft: op.draft }))
}

/// Keep edits to the recovered composer durable until its prompt is accepted.
pub fn update_draft(live: &Live, operation: NodeId, draft: &str) -> Result<()> {
    let _guard = live.rewind.locked();
    let mut op = current(live, operation)?;
    if !matches!(op.phase, Phase::Completed) {
        return fail(Errc::Conflict, "only a completed rewind draft can be edited");
    }
    if op.draft == draft { return live.journal.sync() }
    op.draft = draft.to_owned();
    write(live, Some(&op), None)
}

pub fn consume(live: &Live, operation: NodeId) -> Result<()> {
    let _guard = live.rewind.locked();
    if !matches!(current(live, operation)?.phase, Phase::Completed) {
        return fail(Errc::Conflict, "only a completed rewind draft can be consumed");
    }
    write(live, None, None)
}
