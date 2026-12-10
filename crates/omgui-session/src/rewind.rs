//! A native rewind crosses the journal and an external process. Only a durable,
//! bound receipt authorizes local truncation. The journal remains authoritative
//! for the draft until the editor has successfully handed it off.
use crate::library::Live;
use omgui_contracts_harness::{OMP_REWIND_TODOS_ATTR, OmpRewindTodo, RewindBinding, RewindReceipt, omp_root_todos};
use omgui_core::{Dom, Draft, ElementKind, Node, NodeId, Op, PatchSink, Value, attr};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use serde::{Deserialize, Serialize};

use omgui_core::attr::PENDING_REWIND as MARKER;

#[derive(Debug, PartialEq, Eq)]
pub enum Recovery {
    Unconfirmed { operation: NodeId, target: NodeId, draft: RewindDraft, checkpoint: u64 },
    Completed { operation: NodeId, draft: String },
    DeliveryUncertain { operation: NodeId, delivery: NodeId, draft: String, submitted: String },
}

#[derive(Serialize, Deserialize)]
enum Record {
    Rewind(Operation),
    EditorDraft(EditorDraft),
}

pub use omgui_contracts_harness::DraftAttachments;

#[derive(Serialize, Deserialize)]
struct EditorDraft {
    operation: NodeId,
    session_id: String,
    text: String,
    #[serde(default, skip_serializing_if = "DraftAttachments::is_empty")]
    attachments: DraftAttachments,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submission: Option<Submission>,
}

#[derive(Serialize, Deserialize)]
struct Submission {
    id: NodeId,
    text: String,
    state: DeliveryState,
    #[serde(default, skip_serializing_if = "DraftAttachments::is_empty")]
    attachments: DraftAttachments,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum DeliveryState { Prepared, Dispatched, Accepted, Rejected }

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindDraft {
    #[serde(rename = "draft")]
    pub text: String,
    #[serde(default, skip_serializing_if = "DraftAttachments::is_empty")]
    pub attachments: DraftAttachments,
}

impl From<&str> for RewindDraft {
    fn from(text: &str) -> Self { Self { text: text.to_owned(), ..Self::default() } }
}

#[derive(Serialize, Deserialize)]
struct Operation {
    id: NodeId,
    binding: RewindBinding,
    checkpoint: u64,
    #[serde(flatten)]
    draft: RewindDraft,
    source_revision: u64,
    phase: Phase,
}

#[derive(Serialize, Deserialize)]
enum Phase {
    Pending,
    Confirmed(ConfirmedReceipt),
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct ConfirmedReceipt {
    binding: RewindBinding,
    editor_text: String,
    root_attrs: Vec<(String, Option<String>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    omp_todos: Option<Vec<OmpRewindTodo>>,
}

/// Even an unreadable recovery marker must survive empty-session cleanup for inspection.
pub fn has_recovery_state(dom: &Dom) -> bool {
    dom.root().is_some_and(|root| root.attr(MARKER).is_some())
}

/// Inspect admission without settling an editor delivery or applying a rewind receipt.
pub fn recovery_block(dom: &Dom) -> Result<Option<&'static str>> {
    Ok(match read(dom)? {
        Some(Record::Rewind(_)) => Some("Recover this rewind before continuing"),
        Some(Record::EditorDraft(EditorDraft { submission: Some(Submission { state: DeliveryState::Dispatched, .. }), .. })) => {
            Some("Resolve the recovered prompt delivery before continuing")
        }
        _ => None,
    })
}

/// A copied prefix owns its conversation history, while its recovery state
/// and editor belong to the original journal.
pub(crate) fn detach_for_fork(dom: &Dom) -> Option<Draft> {
    let root = dom.root()?;
    root.attr(MARKER).map(|_| Draft::clear(root.id, MARKER))
}

fn read(dom: &Dom) -> Result<Option<Record>> {
    let Some(root) = dom.root() else { return Ok(None) };
    let Some(value) = root.attr(MARKER) else { return Ok(None) };
    let encoded = value.as_str().ok_or_else(|| Error::new(Errc::Corrupt, "invalid rewind journal marker"))?;
    let record: Record = serde_json::from_str(encoded)?;
    let session = crate::session_id(dom)?;
    match &record {
        Record::Rewind(op) => {
            if op.source_revision.checked_add(1) != Some(op.id.0) || op.binding.session_id != session || op.id.to_string() != op.binding.operation_id {
                return fail(Errc::Conflict, "rewind journal marker belongs to another operation or session");
            }
            if let Phase::Confirmed(receipt) = &op.phase { validate_receipt(op, receipt, root)?; }
        }
        Record::EditorDraft(draft) if draft.session_id != session => return fail(Errc::Conflict, "editor draft belongs to another session"),
        Record::EditorDraft(_) => {}
    }
    Ok(Some(record))
}

/// Return the original draft and checkpoint even when a concurrent edit prevents
/// completing the confirmed operation. The adapter must still verify the prefix.
pub fn checkpoint(live: &Live) -> Result<Option<(u64, RewindDraft)>> {
    match live.writer.with_dom(read)? {
        Some(Record::Rewind(op)) => Ok(Some((op.checkpoint, op.draft))),
        _ => Ok(None),
    }
}

fn current(live: &Live, operation: NodeId) -> Result<Operation> {
    match live.writer.with_dom(read)? {
        Some(Record::Rewind(op)) if op.id == operation => Ok(op),
        _ => fail(Errc::Conflict, "rewind operation is no longer current"),
    }
}

fn editor_draft(live: &Live, operation: NodeId) -> Result<EditorDraft> {
    match live.writer.with_dom(read)? {
        Some(Record::EditorDraft(draft)) if draft.operation == operation => Ok(draft),
        _ => fail(Errc::Conflict, "recovered editor draft is no longer current"),
    }
}

fn write(live: &Live, state: Option<Record>, expected: Option<u64>) -> Result<()> {
    let root = live.writer.with_dom(|dom| dom.root().map(|n| n.id)).ok_or_else(crate::no_session)?;
    let patch = match state {
        Some(op) => Draft::set(root, MARKER, serde_json::to_string(&op)?),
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
    let (id, session_id, removals, attachments) = live.writer.with_dom(|dom| {
        if dom.seq() != source_revision { return fail(Errc::Conflict, "rewind selection is stale"); }
        if read(dom)?.is_some() {
            return fail(Errc::Busy, "the previous rewind still needs recovery");
        }
        if !dom.get(target).is_some_and(|node| node.is_user_message() || node.kind == ElementKind::Turn) {
            return fail(Errc::InvalidArgument, "rewind requires a user message or turn");
        }
        let message = dom.get(target).filter(|node| node.is_user_message())
            .or_else(|| dom.children(target).find(|node| node.is_user_message()));
        let attachments = message.map(DraftAttachments::from_message).transpose()?.unwrap_or_default();
        Ok((NodeId(dom.seq() + 1), crate::session_id(dom)?.to_owned(), truncate_from(dom, target), attachments))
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
    let draft = RewindDraft { text: draft.to_owned(), attachments };
    write(live, Some(Record::Rewind(Operation { id, binding, checkpoint, draft, source_revision, phase: Phase::Pending })), Some(source_revision))?;
    Ok(id)
}

fn validate_receipt(op: &Operation, receipt: &ConfirmedReceipt, root: &Node) -> Result<()> {
    if receipt.binding != op.binding
        || (receipt.omp_todos.is_some() && root.str_attr(attr::HARNESS) != Some("omp"))
        || receipt.root_attrs.iter().any(|(key, _)| key != attr::NATIVE_ID
            && (!key.starts_with("x-") || matches!(key.as_str(), attr::EDITOR_FILES | attr::PENDING_REWIND | OMP_REWIND_TODOS_ATTR)))
    {
        return fail(Errc::Conflict, "rewind receipt does not match the operation or contains an invalid session attribute");
    }
    Ok(())
}

fn project_receipt(receipt: &RewindReceipt) -> Result<ConfirmedReceipt> {
    let mut root_attrs = Vec::new();
    let mut omp_todos = None;
    for (key, value) in &receipt.root_attrs {
        if key != OMP_REWIND_TODOS_ATTR {
            root_attrs.push((key.clone(), value.clone()));
            continue;
        }
        let Some(encoded) = value.as_deref().filter(|_| omp_todos.is_none()) else {
            return fail(Errc::Conflict, "rewind receipt must contain one encoded OMP todo snapshot");
        };
        omp_todos = Some(serde_json::from_str(encoded)?);
    }
    Ok(ConfirmedReceipt { binding: receipt.binding.clone(), editor_text: receipt.editor_text.clone(), root_attrs, omp_todos })
}

pub fn confirm(live: &Live, operation: NodeId, receipt: &RewindReceipt) -> Result<()> {
    let _guard = live.rewind.locked();
    let mut op = current(live, operation)?;
    let receipt = project_receipt(receipt)?;
    live.writer.with_dom(|dom| validate_receipt(&op, &receipt, dom.root().ok_or_else(crate::no_session)?))?;
    match &op.phase {
        Phase::Pending => {}
        Phase::Confirmed(saved) if saved == &receipt => return live.journal.sync(),
        _ => return fail(Errc::Conflict, "rewind already has a different outcome"),
    }
    op.phase = Phase::Confirmed(receipt);
    write(live, Some(Record::Rewind(op)), None)
}

/// May only be called when the adapter positively reports no native change.
pub fn reject(live: &Live, operation: NodeId) -> Result<()> {
    let _guard = live.rewind.locked();
    if !matches!(current(live, operation)?.phase, Phase::Pending) {
        return fail(Errc::Conflict, "confirmed rewind cannot be rejected");
    }
    write(live, None, None)
}

// Accept partially applied projections written by earlier versions. A concurrent
// turn or edit to the captured history is a different timeline and requires review.
fn verified_revision(live: &Live, op: &Operation, root: &Node, receipt: &ConfirmedReceipt, removals: &[NodeId]) -> Result<u64> {
    let revision = live.writer.seq();
    let mut confirmed = false;
    let omp = root.str_attr(attr::HARNESS) == Some("omp");
    for patch in live.journal.patches(op.source_revision + 1)? {
        let patch = patch?;
        if patch.seq > revision { break }
        match &patch.op {
            Op::Set { name, value: Some(encoded) } if patch.node == root.id && name == MARKER => {
                let encoded = encoded.as_str().ok_or_else(|| Error::new(Errc::Corrupt, "invalid rewind phase"))?;
                let Record::Rewind(saved) = serde_json::from_str(encoded)? else { return fail(Errc::Conflict, "rewind is already complete") };
                match saved.phase {
                    Phase::Pending if !confirmed && patch.seq == op.id.0 && saved.binding == op.binding => {}
                    Phase::Confirmed(ref persisted) if saved.binding == op.binding && persisted == receipt => confirmed = true,
                    _ => return fail(Errc::Conflict, "rewind operation changed during recovery"),
                }
            }
            // OMP navigation may clear extension status/widgets while the receipt is in flight.
            // This is session chrome, not turn state or part of the native rewind projection.
            Op::Set { name, .. } if omp && patch.node == root.id && name == attr::STATUS => {}
            Op::Set { name, value } if confirmed && patch.node == root.id &&
                receipt.root_attrs.iter().any(|(key, text)| key == name && value.as_ref().and_then(|v| v.as_str()) == text.as_deref()) => {}
            Op::Remove if confirmed && removals.contains(&patch.node) => {}
            _ => return fail(Errc::Conflict, "session changed during rewind; its journal has been preserved"),
        }
    }
    if !confirmed { return fail(Errc::Corrupt, "rewind journal has no corresponding confirmation"); }
    Ok(revision)
}

fn restore_omp_todos(drafts: &mut Vec<Draft>, dom: &Dom, root: NodeId, todos: &[OmpRewindTodo]) {
    let mut nodes = omp_root_todos(dom);
    for (index, OmpRewindTodo(text, state, phase)) in todos.iter().enumerate() {
        let id = index.to_string();
        if let Some(node) = nodes.next() {
            if node.text != *text { drafts.push(Draft::set_text(node.id, text.as_str())); }
            for (attr, value) in [
                (attr::ID, Some(id.as_str())),
                (attr::STATE, Some(state.as_str())),
                (attr::ORIGIN, Some("harness")),
                (attr::PHASE, phase.as_deref()),
            ] {
                if node.str_attr(attr) != value {
                    drafts.push(match value {
                        Some(value) => Draft::set(node.id, attr, value),
                        None => Draft::clear(node.id, attr),
                    });
                }
            }
        } else {
            let attrs = [(attr::ID, Value::from(id)), (attr::STATE, Value::from(*state)), (attr::ORIGIN, Value::from("harness"))];
            let phase = phase.as_deref().map(|phase| (attr::PHASE, Value::from(phase)));
            drafts.push(Draft::insert(root, ElementKind::Todo, attrs.into_iter().chain(phase), text.as_str()));
        }
    }
    drafts.extend(nodes.map(|node| Draft::remove(node.id)));
}

pub fn recover(live: &Live) -> Result<Option<Recovery>> {
    let _guard = live.rewind.locked();
    let op = match live.writer.with_dom(read)? {
        Some(Record::Rewind(op)) => op,
        Some(Record::EditorDraft(draft)) => {
            live.journal.sync()?;
            return recover_draft(live, draft);
        }
        None => return Ok(None),
    };
    match &op.phase {
        Phase::Pending => Ok(Some(Recovery::Unconfirmed { operation: op.id, target: op.binding.target, draft: op.draft, checkpoint: op.checkpoint })),
        Phase::Confirmed(receipt) => {
            // A previous sync may have errored after appending the receipt.
            live.journal.sync()?;
            let before = live.journal.load_at(op.source_revision)?;
            let removals = truncate_from(&before, op.binding.target);
            if crate::session_id(&before)? != op.binding.session_id || removals.is_empty() {
                return fail(Errc::Corrupt, "rewind target is absent from the recorded timeline");
            }
            let source = before.root().ok_or_else(crate::no_session)?;
            let root = source.id;
            let revision = verified_revision(live, &op, source, receipt, &removals)?;
            let mut drafts: Vec<_> = receipt.root_attrs.iter().map(|(name, value)| match value {
                Some(text) => Draft::set(root, name, text.as_str()),
                None => Draft::clear(root, name),
            }).collect();
            live.writer.with_dom(|dom| {
                drafts.extend(removals.into_iter().filter(|id| dom.contains(*id)).map(Draft::remove));
                if let Some(todos) = &receipt.omp_todos {
                    restore_omp_todos(&mut drafts, dom, root, todos);
                }
            });
            let text = if op.draft.text.is_empty() { receipt.editor_text.clone() } else { op.draft.text };
            let draft = EditorDraft { operation: op.id, session_id: op.binding.session_id, text: text.clone(), attachments: op.draft.attachments, submission: None };
            drafts.push(Draft::set(root, MARKER, serde_json::to_string(&Record::EditorDraft(draft))?));
            live.writer.commit_batch_if_revision(revision, drafts)?;
            live.journal.sync()?;
            Ok(Some(Recovery::Completed { operation: op.id, draft: text }))
        }
    }
}

// A recovery fork replaces the copied editor state with its own draft before publication.
pub(crate) fn fork_draft(dom: &Dom, draft: RewindDraft) -> Result<Draft> {
    let root = dom.root().ok_or_else(crate::no_session)?.id;
    let draft = EditorDraft {
        operation: NodeId(dom.seq() + 1),
        session_id: crate::session_id(dom)?.to_owned(),
        text: draft.text,
        attachments: draft.attachments, submission: None,
    };
    Ok(Draft::set(root, MARKER, serde_json::to_string(&Record::EditorDraft(draft))?))
}

/// Stage a draft in an explicitly chosen recovery destination before presenting it.
pub fn stage_draft(live: &Live, draft: impl Into<RewindDraft>) -> Result<()> {
    let draft = draft.into();
    let _guard = live.rewind.locked();
    let (revision, session_id) = live.writer.with_dom(|dom| {
        if read(dom)?.is_some() { return fail(Errc::Conflict, "the destination already has a recovery draft"); }
        Ok((dom.seq(), crate::session_id(dom)?.to_owned()))
    })?;
    let draft = EditorDraft { operation: NodeId(revision + 1), session_id, text: draft.text, attachments: draft.attachments, submission: None };
    write(live, Some(Record::EditorDraft(draft)), Some(revision))
}

/// Keep edits to the composer separate from a prompt already submitted to the harness.
pub fn update_draft(live: &Live, operation: NodeId, text: &str) -> Result<bool> {
    update_editor(live, operation, text, None)
}

pub fn draft_attachments(live: &Live, operation: NodeId) -> Result<DraftAttachments> {
    let draft = editor_draft(live, operation)?;
    let mut attachments = draft.attachments;
    if let Some(submission) = draft.submission { attachments.include(DraftAttachments { files: Vec::new(), ..submission.attachments }); }
    Ok(attachments)
}

pub fn update_editor(live: &Live, operation: NodeId, text: &str, attachments: Option<DraftAttachments>) -> Result<bool> {
    save_editor(live, operation, text, attachments, false)
}

/// A live editor may hold undo/redo revisions after its visible text is cleared.
/// Reopening still consumes an empty draft once that editor history is gone.
pub fn save_editor(live: &Live, operation: NodeId, text: &str, attachments: Option<DraftAttachments>, keep_empty: bool) -> Result<bool> {
    let _guard = live.rewind.locked();
    let mut saved = editor_draft(live, operation)?;
    if text.is_empty() && attachments.as_ref().unwrap_or(&saved.attachments).files.is_empty() && saved.submission.is_none() && !keep_empty {
        write(live, None, None)?;
        return Ok(false);
    }
    if saved.text == text && attachments.as_ref().is_none_or(|files| files == &saved.attachments) {
        live.journal.sync()?;
    } else {
        saved.text = text.to_owned();
        if let Some(files) = attachments { saved.attachments = files; }
        write(live, Some(Record::EditorDraft(saved)), None)?;
    }
    Ok(true)
}

/// Reserve delivery before dispatch and verify the composer still owns the saved draft.
pub fn submit_draft(live: &Live, operation: NodeId, text: &str) -> Result<NodeId> {
    let _guard = live.rewind.locked();
    let mut saved = editor_draft(live, operation)?;
    if saved.submission.is_some() {
        return fail(Errc::Busy, "Wait for the recovered prompt to finish sending");
    }
    if saved.text.trim() != text { return fail(Errc::Conflict, "The submitted text does not match the saved recovered draft"); }
    let revision = live.writer.seq();
    let id = NodeId(revision + 1);
    saved.text.clear();
    let attachments = std::mem::take(&mut saved.attachments);
    saved.submission = Some(Submission { id, text: text.to_owned(), state: DeliveryState::Prepared, attachments });
    write(live, Some(Record::EditorDraft(saved)), Some(revision))?;
    Ok(id)
}

/// Mark the point after which a crash can leave delivery uncertain.
pub fn dispatch_draft(live: &Live, operation: NodeId, id: NodeId) -> Result<()> {
    advance_delivery(live, operation, id, DeliveryState::Dispatched)
}

/// Save the native result before exposing it to the desktop event loop.
pub fn record_delivery(live: &Live, operation: NodeId, id: NodeId, accepted: bool) -> Result<()> {
    let state = if accepted { DeliveryState::Accepted } else { DeliveryState::Rejected };
    advance_delivery(live, operation, id, state)
}

fn advance_delivery(live: &Live, operation: NodeId, id: NodeId, state: DeliveryState) -> Result<()> {
    let _guard = live.rewind.locked();
    let mut saved = editor_draft(live, operation)?;
    let submission = saved.submission.as_mut().filter(|submission| submission.id == id)
        .ok_or_else(|| Error::new(Errc::Conflict, "recovered draft delivery is no longer current"))?;
    match (submission.state, state) {
        (current, next) if current == next => return live.journal.sync(),
        (DeliveryState::Prepared, DeliveryState::Dispatched | DeliveryState::Rejected)
        | (DeliveryState::Dispatched, DeliveryState::Accepted | DeliveryState::Rejected) => {}
        _ => return fail(Errc::Conflict, "recovered draft delivery already has a different result"),
    }
    submission.state = state;
    write(live, Some(Record::EditorDraft(saved)), None)
}

fn settle_draft(live: &Live, mut saved: EditorDraft, restore: bool) -> Result<Option<String>> {
    if let Some(submission) = saved.submission.take().filter(|_| restore) {
        saved.attachments.include(submission.attachments);
        saved.text = if saved.text.is_empty() { submission.text } else { format!("{}\n\n{}", submission.text, saved.text) };
    }
    if saved.text.is_empty() && saved.attachments.files.is_empty() {
        write(live, None, None)?;
        return Ok(None);
    }
    let text = saved.text.clone();
    write(live, Some(Record::EditorDraft(saved)), None)?;
    Ok(Some(text))
}

pub enum DeliveryResult {
    Finished { draft: Option<String>, rejected: bool },
    Uncertain { submitted: String },
    Stale,
}

/// Apply a result only to the attempt whose task produced it.
pub fn finish_delivery(live: &Live, operation: NodeId, id: NodeId) -> Result<DeliveryResult> {
    let _guard = live.rewind.locked();
    let Some(Record::EditorDraft(saved)) = live.writer.with_dom(read)? else { return Ok(DeliveryResult::Stale) };
    let Some(submission) = saved.submission.as_ref().filter(|submission| saved.operation == operation && submission.id == id)
        else { return Ok(DeliveryResult::Stale) };
    if submission.state == DeliveryState::Dispatched {
        return Ok(DeliveryResult::Uncertain { submitted: submission.text.clone() });
    }
    let rejected = submission.state != DeliveryState::Accepted;
    let draft = settle_draft(live, saved, rejected)?;
    Ok(DeliveryResult::Finished { draft, rejected })
}

pub fn resolve_delivery(live: &Live, operation: NodeId, id: NodeId, restore: bool) -> Result<Option<String>> {
    let _guard = live.rewind.locked();
    let saved = editor_draft(live, operation)?;
    if !saved.submission.as_ref().is_some_and(|submission| submission.id == id && submission.state == DeliveryState::Dispatched) {
        return fail(Errc::Conflict, "recovered draft delivery is no longer uncertain");
    }
    settle_draft(live, saved, restore)
}

fn recover_draft(live: &Live, saved: EditorDraft) -> Result<Option<Recovery>> {
    let operation = saved.operation;
    let Some(submission) = &saved.submission else {
        return if saved.text.is_empty() && saved.attachments.files.is_empty() {
            settle_draft(live, saved, false).map(|_| None)
        } else {
            Ok(Some(Recovery::Completed { operation, draft: saved.text }))
        }
    };
    if submission.state == DeliveryState::Dispatched {
        return Ok(Some(Recovery::DeliveryUncertain {
            operation, delivery: submission.id, draft: saved.text, submitted: submission.text.clone(),
        }));
    }
    let restore = submission.state != DeliveryState::Accepted;
    Ok(settle_draft(live, saved, restore)?.map(|draft| Recovery::Completed { operation, draft }))
}

pub fn consume(live: &Live, operation: NodeId) -> Result<()> {
    let _guard = live.rewind.locked();
    if editor_draft(live, operation)?.submission.is_some() {
        return fail(Errc::Busy, "recovered draft delivery is still active");
    }
    write(live, None, None)
}

#[cfg(test)]
mod tests;
