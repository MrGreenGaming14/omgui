//! Read-only activity metadata from the canonical local session DOM.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use omgui_core::{Dom, ElementKind as E, JobKind, Node, NodeId, Op, Patch, attr, schema::TEXT};
use serde::{Deserialize, Serialize};

/// Journal extension on Usage nodes. Historic adapters did not record this classification.
pub const USAGE_MODE: &str = "x-omgui-usage-mode";
/// Only a typed estimate flag on the node supplying both context counters is authoritative.
const CONTEXT_ESTIMATED: &str = "x-omgui-context-estimated";
const MAX_SAFE_NUMBER: i64 = 9_007_199_254_740_991;
const DETAIL_CHARS: usize = 240;
const MAX_NOTICE_BYTES: usize = 16_384;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineUpdate {
    pub revision: String,
    pub reset: bool,
    pub rows: Vec<ActivityRow>,
    pub removed: Vec<String>,
    pub harness: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RowKind {
    Turn,
    Model,
    Call,
    Job,
    Decision,
    Error,
    Compaction,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityRow {
    pub id: String,
    pub kind: RowKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
    pub ancestors: Vec<String>,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub covers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_group: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Context {
    pub used: i64,
    pub window: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageMode {
    Step,
    Cumulative,
}

impl UsageMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Step => "step",
            Self::Cumulative => "cumulative",
        }
    }

    fn recorded(node: &Node) -> Option<Self> {
        match node.str_attr(USAGE_MODE)? {
            "step" => Some(Self::Step),
            "cumulative" => Some(Self::Cumulative),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub mode: UsageMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<i64>,
}

impl Usage {
    fn read(node: &Node, mode: UsageMode, explicitly_recorded: bool) -> Option<Self> {
        let usage = Self {
            mode,
            input: count(node, attr::INPUT_TOKENS),
            output: count(node, attr::OUTPUT_TOKENS),
            total: count(node, attr::TOTAL_TOKENS),
            cache_read: count(node, attr::CACHE_READ_TOKENS),
            cache_write: count(node, attr::CACHE_WRITE_TOKENS),
        };
        (explicitly_recorded || [usage.input, usage.output, usage.total, usage.cache_read, usage.cache_write]
            .iter().any(Option::is_some)).then_some(usage)
    }

    fn add(self, next: Self) -> Self {
        // A counter missing from either reading is unknown for the scope, not zero.
        let add = |a: Option<i64>, b: Option<i64>| a.zip(b).map(|(a, b)| a + b).filter(|&n| n <= MAX_SAFE_NUMBER);
        Self {
            mode: UsageMode::Step,
            input: add(self.input, next.input),
            output: add(self.output, next.output),
            total: add(self.total, next.total),
            cache_read: add(self.cache_read, next.cache_read),
            cache_write: add(self.cache_write, next.cache_write),
        }
    }
}

#[derive(Default)]
struct Readings {
    usage: Option<Usage>,
    duration: Option<i64>,
}

fn readings(dom: &Dom, owner: &Node, harness: &str) -> Readings {
    let children = || dom.children_of_kind(owner.id, E::Usage);
    // Legacy Codex imports inserted every `last_token_usage`; the live adapter
    // inserted one already-reduced reading. A lone unmarked reading is equivalent
    // numerically, but multiple unmarked readings aren't a replacement aggregate.
    let legacy_mode = match (owner.kind, harness) {
        (E::Turn, "codex") if children().nth(1).is_some() => UsageMode::Step,
        (E::Turn, "codex" | "claude-code" | "opencode") | (E::Job, "omp") => UsageMode::Cumulative,
        _ => UsageMode::Step,
    };
    let mut steps = None;
    let mut aggregate = None;
    let mut duration = None;
    for node in children() {
        let recorded = UsageMode::recorded(node);
        let mode = recorded.unwrap_or(legacy_mode);
        if (owner.kind != E::Turn || mode == UsageMode::Cumulative)
            && let Some(ms) = count(node, attr::DURATION_MS)
            && duration.is_none_or(|(id, _)| node.id > id)
        {
            duration = Some((node.id, ms));
        }
        let Some(next) = Usage::read(node, mode, recorded.is_some()) else { continue };
        match mode {
            UsageMode::Step => steps = Some(steps.map_or_else(|| next, |current: Usage| current.add(next))),
            UsageMode::Cumulative if aggregate.as_ref().is_none_or(|(id, _)| node.id > *id) => {
                aggregate = Some((node.id, next));
            }
            UsageMode::Cumulative => {}
        }
    }
    Readings { usage: aggregate.map(|(_, usage)| usage).or(steps), duration: duration.map(|(_, ms)| ms) }
}

fn number(node: &Node, name: &str) -> Option<i64> {
    node.int_attr(name).filter(|&n| (-MAX_SAFE_NUMBER..=MAX_SAFE_NUMBER).contains(&n))
}

fn count(node: &Node, name: &str) -> Option<i64> {
    number(node, name).filter(|&n| n >= 0)
}

fn created(node: &Node) -> Option<i64> {
    number(node, attr::CREATED).or_else(|| (node.created != 0 && (-MAX_SAFE_NUMBER..=MAX_SAFE_NUMBER).contains(&node.created)).then_some(node.created))
}

fn node_id(id: i64) -> Option<NodeId> {
    u64::try_from(id).ok().filter(|&id| id != 0).map(NodeId)
}

fn metadata(text: &str) -> Option<String> {
    let end = text.char_indices().nth(DETAIL_CHARS).map(|(i, _)| i);
    let preview = text[..end.unwrap_or(text.len())].trim();
    if preview.is_empty() { return None; }
    if end.is_some() { Some(format!("{preview}…")) } else { Some(preview.to_owned()) }
}

fn direct(dom: &Dom, node: &Node) -> bool {
    dom.get(node.parent).is_some_and(|p| matches!(p.kind, E::Session | E::Turn))
}

fn assistant(node: &Node) -> bool {
    node.kind == E::Message && node.str_attr(attr::ROLE) == Some("assistant")
}

fn message_notice(node: &Node) -> bool {
    node.str_attr(attr::ROLE) == Some("system")
        && (node.str_attr(attr::KIND) == Some("warning") || node.str_attr(attr::STATUS) == Some("error"))
}

#[derive(Clone, Copy)]
enum Notice {
    Error,
    PromptError,
    Notice,
}

#[derive(Deserialize)]
struct NoticeMessage<'a> {
    #[serde(borrow)]
    message: Cow<'a, str>,
}

impl Notice {
    fn of(node: &Node) -> Option<Self> {
        match (node.str_attr(attr::HARNESS)?, node.str_attr(attr::TYPE)?) {
            ("codex" | "claude-code" | "acp" | "opencode" | "omp2", "error") => Some(Self::Error),
            ("omp", "prompt_error") => Some(Self::PromptError),
            ("omp", "notice") => Some(Self::Notice),
            _ => None,
        }
    }

    fn detail(self, node: &Node) -> Option<String> {
        if matches!(self, Self::Error) { return metadata(&node.text); }
        let raw = if node.text.is_empty() { node.str_attr(attr::RAW)? } else { &node.text };
        if raw.len() > MAX_NOTICE_BYTES { return None; }
        let notice: NoticeMessage<'_> = serde_json::from_str(raw).ok()?;
        metadata(&notice.message)
    }
}

fn linked_call<'a>(dom: &'a Dom, node: &Node) -> Option<&'a Node> {
    node_id(node.int_attr(attr::CALL)?).and_then(|id| dom.get(id)).filter(|call| call.kind == E::Call)
}

fn parent_call<'a>(dom: &'a Dom, node: &Node) -> Option<&'a Node> {
    let parent = dom.get(node.parent)?;
    if parent.kind == E::Call { return Some(parent); }
    linked_call(dom, node).filter(|call| match parent.kind {
        E::Turn => call.parent == parent.id,
        E::Session => dom.get(call.parent).is_some_and(|turn| turn.kind == E::Turn && turn.parent == parent.id),
        _ => false,
    })
}

fn nesting(dom: &Dom, node: &Node) -> (Option<String>, Vec<String>) {
    let mut ids = Vec::new();
    if node.kind == E::Turn { return (None, ids); }
    let mut record = node;
    while let Some(parent) = dom.get(record.parent) {
        let next = match record.kind {
            E::Job | E::Decision => parent_call(dom, record).unwrap_or(parent),
            _ => parent,
        };
        match next.kind {
            E::Session => break,
            E::Turn => {
                let turn = next.id.to_string();
                ids.push(turn.clone());
                return (Some(turn), ids);
            }
            E::Call | E::Job | E::Decision => ids.push(next.id.to_string()),
            E::Message if assistant(next) => ids.push(next.id.to_string()),
            _ => {}
        }
        record = next;
    }
    (None, ids)
}

struct Projection<'a> {
    dom: &'a Dom,
    harness: &'a str,
    groups: HashMap<NodeId, HashMap<&'a str, NodeId>>,
    legacy_shells: HashMap<NodeId, HashSet<&'a str>>,
}

impl<'a> Projection<'a> {
    fn new(dom: &'a Dom) -> Self {
        let harness = dom.root().filter(|node| node.kind == E::Session).and_then(|node| node.str_attr(attr::HARNESS)).unwrap_or_default();
        Self { dom, harness, groups: HashMap::new(), legacy_shells: HashMap::new() }
    }

    fn usage_group(&mut self, node: &Node) -> Option<String> {
        let native = node.str_attr(attr::ID).filter(|id| !id.is_empty())?;
        let group = self.groups.entry(node.parent).or_insert_with(|| {
            let mut ids = HashMap::new();
            for sibling in self.dom.children_of_kind(node.parent, E::Message).filter(|n| assistant(n)) {
                if let Some(native) = sibling.str_attr(attr::ID).filter(|id| !id.is_empty()) {
                    ids.entry(native).and_modify(|first: &mut NodeId| *first = (*first).min(sibling.id)).or_insert(sibling.id);
                }
            }
            ids
        });
        group.get(native).map(ToString::to_string)
    }

    fn mirrors_shell(&mut self, node: &Node) -> bool {
        if node.str_attr(attr::KIND) != Some(JobKind::Shell.as_str()) { return false; }
        if node.attr(attr::CALL).is_some() { return linked_call(self.dom, node).is_some(); }
        if self.dom.get(node.parent).is_some_and(|parent| parent.kind == E::Call) { return true; }
        let Some(native) = node.str_attr(attr::ID).filter(|_| self.harness == "omp") else { return false; };
        self.legacy_shells.entry(node.parent).or_insert_with(|| {
            self.dom.children_of_kind(node.parent, E::Call).filter_map(|call| call.str_attr(attr::CALL_ID)).collect()
        }).contains(native)
    }

    fn row(&mut self, node: &'a Node) -> Option<ActivityRow> {
        let dom = self.dom;
        let (kind, label, detail, chat) = match node.kind {
            E::Turn => (RowKind::Turn, "Turn", None, dom.children_of_kind(node.id, E::Message).find(|n| n.is_user_message()).map(|n| n.id)),
            E::Message if assistant(node) && direct(dom, node) => {
                let label = if node.is_thinking() { "Model reasoning" } else { "Model response" };
                (RowKind::Model, label, node.str_attr(attr::MODEL).and_then(metadata), Some(node.id))
            }
            E::Message if message_notice(node) && direct(dom, node) => {
                let label = if node.str_attr(attr::STATUS) == Some("error") { "Session error" } else { "Session warning" };
                (RowKind::Error, label, None, Some(node.id))
            }
            E::Call if direct(dom, node) => (RowKind::Call, node.str_attr(attr::TOOL).unwrap_or("Tool call"), None, Some(node.id)),
            E::Job => {
                let label = if node.str_attr(attr::KIND) == Some(JobKind::Shell.as_str()) { "Shell job" } else { "Delegated job" };
                let detail = number(node, attr::EXIT_CODE).map(|code| format!("Exit code: {code}"))
                    .or_else(|| node.str_attr(attr::MODEL).and_then(metadata));
                (RowKind::Job, label, detail, (direct(dom, node) && !self.mirrors_shell(node)).then_some(node.id))
            }
            E::Decision => {
                let label = match node.str_attr(attr::KIND) {
                    Some("approval") => "Approval",
                    Some("question") => "Question",
                    Some("plan") => "Plan decision",
                    Some("form") => "Form decision",
                    _ => "Decision",
                };
                (RowKind::Decision, label, node.str_attr(attr::TITLE).and_then(metadata), parent_call(dom, node).filter(|call| direct(dom, call)).map(|call| call.id))
            }
            E::Ext => {
                let notice = Notice::of(node)?;
                let detail = notice.detail(node);
                let label = if matches!(notice, Notice::Notice) { "Session notice" } else { "Session error" };
                let chat = detail.as_ref().map(|_| node.id);
                (RowKind::Error, label, detail, chat)
            }
            E::Compaction => (RowKind::Compaction, "Context compaction",
                count(node, attr::TOKENS_BEFORE).map(|tokens| format!("Tokens before compaction: {tokens}")),
                (!node.text.trim_start().is_empty()).then_some(node.id)),
            _ => return None,
        };
        let (turn, ancestors) = nesting(dom, node);
        let started = match kind {
            RowKind::Decision | RowKind::Compaction | RowKind::Error => created(node),
            _ => number(node, attr::STARTED),
        };
        let ended = (node.kind != E::Ext).then(|| number(node, attr::ENDED)).flatten();
        let recorded = match kind {
            RowKind::Turn | RowKind::Model | RowKind::Call | RowKind::Job => readings(dom, node, self.harness),
            _ => Readings::default(),
        };
        let duration_ms = started.zip(ended).map(|(start, end)| end - start)
            .filter(|ms| (0..=MAX_SAFE_NUMBER).contains(ms)).or(recorded.duration);
        let status = match node.kind {
            E::Ext => (label == "Session error").then(|| "error".to_owned()),
            E::Call if node.attr(attr::STATUS).is_none()
                && dom.children_of_kind(node.id, E::Result).any(|r| r.bool_attr(attr::IS_ERROR) == Some(true)) =>
                    Some("error".to_owned()),
            _ => node.str_attr(attr::STATUS).map(str::to_owned),
        };
        let covers = (kind == RowKind::Compaction).then(|| {
            let ids = node.attr(attr::COVERS)?.as_list()?;
            let mut seen = HashSet::new();
            Some(ids.iter().filter_map(|value| node_id(value.as_int()?))
                .filter(|&id| dom.get(id).is_some_and(|turn| turn.kind == E::Turn && turn.parent == node.parent) && seen.insert(id))
                .map(|id| id.to_string()).collect())
        }).flatten();
        let context = if kind == RowKind::Job {
            count(node, attr::CONTEXT_TOKENS).zip(count(node, attr::CONTEXT_WINDOW).filter(|&window| window != 0))
                .map(|(used, window)| Context { used, window, estimated: node.bool_attr(CONTEXT_ESTIMATED) })
        } else { None };
        Some(ActivityRow {
            id: node.id.to_string(), kind, turn,
            parent: ancestors.first().cloned(), chat: chat.map(|id| id.to_string()), ancestors,
            label: metadata(label).unwrap_or_else(|| "Tool call".to_owned()), status, started, ended, duration_ms, detail, covers,
            context, usage: recorded.usage, usage_group: if kind == RowKind::Model { self.usage_group(node) } else { None },
        })
    }

    fn update(&self, reset: bool, rows: Vec<ActivityRow>, removed: Vec<String>) -> TimelineUpdate {
        TimelineUpdate { revision: self.dom.seq().to_string(), reset, rows, removed, harness: self.harness.to_owned() }
    }
}

pub fn snapshot(dom: &Dom) -> TimelineUpdate {
    let mut projection = Projection::new(dom);
    let mut rows: Vec<_> = dom.root().filter(|root| root.kind == E::Session).into_iter()
        .flat_map(|root| dom.descendants(root.id)).filter_map(|node| projection.row(node)).collect();
    rows.sort_unstable_by(|a, b| a.id.len().cmp(&b.id.len()).then_with(|| a.id.cmp(&b.id)));
    projection.update(true, rows, Vec::new())
}

/// Compact invalidation from a committed journal patch. Never retains text or attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Neutral,
    Insert(NodeId),
    Metadata(NodeId),
    Harness(NodeId),
    Identity(NodeId),
    Link(NodeId),
    Text(NodeId),
    Remove,
}

impl Change {
    pub fn from_patch(patch: &Patch) -> Self {
        let id = patch.node;
        match &patch.op {
            Op::Insert { .. } => Self::Insert(id),
            Op::Remove => Self::Remove,
            Op::Append { .. } => Self::Text(id),
            Op::Set { name, .. } => match name.as_str() {
                TEXT | attr::RAW => Self::Text(id),
                attr::ROLE | attr::ID | attr::CALL_ID => Self::Identity(id),
                attr::CALL => Self::Link(id),
                attr::HARNESS => Self::Harness(id),
                attr::STATUS | attr::STARTED | attr::ENDED | attr::CREATED | attr::KIND | attr::TITLE | attr::TOOL | attr::MODEL
                | attr::EXIT_CODE | attr::IS_ERROR | attr::DURATION_MS | attr::COVERS | attr::TOKENS_BEFORE
                | attr::CONTEXT_TOKENS | attr::CONTEXT_WINDOW | CONTEXT_ESTIMATED | attr::TYPE | USAGE_MODE
                | attr::INPUT_TOKENS | attr::OUTPUT_TOKENS | attr::TOTAL_TOKENS | attr::CACHE_READ_TOKENS | attr::CACHE_WRITE_TOKENS => Self::Metadata(id),
                _ => Self::Neutral,
            },
        }
    }
}

/// Re-project only affected rows and explicit dependencies from a contiguous patch range.
pub fn delta(dom: &Dom, changes: impl IntoIterator<Item = Change>) -> TimelineUpdate {
    let mut projection = Projection::new(dom);
    let mut changed = BTreeMap::<NodeId, bool>::new();
    for change in changes {
        let id = match change {
            Change::Neutral => continue,
            // Remove has no before-image: descendants, coverage, usage owners and
            // non-structural links may all be affected. Reset to drop them atomically.
            Change::Remove => return snapshot(dom),
            Change::Insert(id) | Change::Metadata(id) | Change::Harness(id) | Change::Identity(id) | Change::Link(id) | Change::Text(id) => id,
        };
        let Some(node) = dom.get(id) else { continue; };
        if matches!(change, Change::Text(_)) && !matches!(node.kind, E::Compaction | E::Ext) { continue; }
        match node.kind {
            E::Session => {
                if matches!(change, Change::Harness(_)) { return snapshot(dom); }
                continue;
            }
            E::Result if dom.get(node.parent).is_some_and(|call| call.attr(attr::STATUS).is_some()) => continue,
            E::Usage | E::Result => {
                changed.entry(node.parent).or_default();
                continue;
            }
            E::Turn | E::Message | E::Call | E::Job | E::Decision | E::Ext | E::Compaction => {}
            _ => continue,
        }
        let may_disappear = !matches!(change, Change::Insert(_) | Change::Text(_)) && matches!(node.kind, E::Message | E::Ext);
        changed.entry(id).and_modify(|gone| *gone |= may_disappear).or_insert(may_disappear);
        if node.kind == E::Message {
            if matches!(change, Change::Identity(_)) {
                // The oldest canonical block is the group key; a role/ID correction can move it.
                for sibling in dom.children_of_kind(node.parent, E::Message).filter(|n| assistant(n)) {
                    changed.entry(sibling.id).or_default();
                }
                if dom.get(node.parent).is_some_and(|parent| parent.kind == E::Turn) {
                    changed.entry(node.parent).or_default();
                }
            } else if matches!(change, Change::Insert(_)) && node.is_user_message()
                && dom.get(node.parent).is_some_and(|parent| parent.kind == E::Turn)
            {
                changed.entry(node.parent).or_default();
            }
        }
        if projection.harness == "omp" && node.kind == E::Call && matches!(change, Change::Insert(_) | Change::Identity(_)) {
            for job in dom.children_of_kind(node.parent, E::Job)
                .filter(|job| job.str_attr(attr::KIND) == Some(JobKind::Shell.as_str()) && job.attr(attr::CALL).is_none() && job.attr(attr::ID).is_some())
            {
                changed.entry(job.id).or_default();
            }
        }
        if matches!(node.kind, E::Job | E::Decision) && matches!(change, Change::Link(_))
            || node.kind == E::Message && matches!(change, Change::Identity(_))
        {
            for notice in dom.descendants(id).skip(1).filter(|n| n.kind == E::Ext && Notice::of(n).is_some()) {
                changed.entry(notice.id).or_default();
            }
        }
    }
    let mut rows = Vec::new();
    let mut removed = Vec::new();
    for (id, may_disappear) in changed {
        if let Some(row) = dom.get(id).and_then(|node| projection.row(node)) { rows.push(row); }
        else if may_disappear { removed.push(id.to_string()); }
    }
    projection.update(false, rows, removed)
}

#[cfg(test)]
mod tests;
