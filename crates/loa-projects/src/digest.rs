//! The `<digest>` element (at most one under the `<session>`), its prompt and answer, and debounced rebuilds.

use crate::Summarizers;
use crate::sessions::{LiveSessions, blocking, is_excluded, session_project};
use crate::settings::FileSettingsStore;
use loa_core::{CallStatus, DecisionStatus, Dom, Draft, ElementKind as K, MessageKind, Node, NodeId, Role, TodoState, Value, attr};
use loa_settings::projects::{DigestContent, DigestState, FileNote};
use loa_util::error::{Errc, Error, Result};
use loa_util::text::clip;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// Extension attribute: patches the digest's own write committed (old removed, new inserted).
const OWN_PATCHES: &str = "x-own_patches";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Digest {
    pub content: DigestContent,
    pub stale: bool,
    pub model: Option<String>,
}

fn digest_node(dom: &Dom) -> Option<&Node> {
    dom.children_of_kind(dom.root()?.id, K::Digest).last()
}

fn uint(node: &Node, name: &str) -> u64 {
    node.int_attr(name).unwrap_or(0).max(0) as u64
}

pub(crate) fn digest_of(dom: &Dom) -> Option<Digest> {
    let node = digest_node(dom)?;
    let list = |name: &str| -> Vec<String> { node.attr(name).map(|v| v.str_items().map(str::to_owned).collect()).unwrap_or_default() };
    let pointers = node.attr(attr::POINTERS).and_then(Value::as_list).unwrap_or_default();
    let content = DigestContent {
        summary: node.text.clone(),
        decisions: list(attr::DECISIONS),
        files: list(attr::FILES).iter().map(|f| FileNote::parse(f)).collect(),
        open_items: list(attr::OPEN_ITEMS),
        pointers: pointers.iter().filter_map(Value::as_int).map(|id| NodeId(id.max(0) as u64)).collect(),
    };
    // Flagged, or the session has patches beyond those the digest was built from and its own write.
    let stale = node.bool_attr(attr::STALE) == Some(true) || dom.seq() > uint(node, attr::SOURCE_SEQ).saturating_add(uint(node, OWN_PATCHES));
    Some(Digest { content, stale, model: node.str_attr(attr::MODEL).map(str::to_owned) })
}

pub(crate) fn digest_state(dom: &Dom) -> DigestState {
    digest_of(dom).map_or(DigestState::Missing, |d| if d.stale { DigestState::Stale } else { DigestState::Fresh })
}

/// The drafts, committed in order back to back, that replace the digest with `content` built at `source_seq`.
pub(crate) fn write_drafts(dom: &Dom, content: &DigestContent, source_seq: u64, model: Option<&str>, created: i64) -> Vec<Draft> {
    let Some(root) = dom.root() else { return Vec::new() };
    let mut drafts: Vec<Draft> = dom.children_of_kind(root.id, K::Digest).map(|d| Draft::remove(d.id)).collect();
    let int = |n: u64| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
    let strings = |items: &mut dyn Iterator<Item = String>| Value::List(items.map(Value::Str).collect());
    let mut attrs = vec![
        (attr::SOURCE_SEQ, int(source_seq)),
        (OWN_PATCHES, int(drafts.len() as u64 + 1)),
        (attr::DECISIONS, strings(&mut content.decisions.iter().cloned())),
        (attr::FILES, strings(&mut content.files.iter().map(FileNote::encode))),
        (attr::OPEN_ITEMS, strings(&mut content.open_items.iter().cloned())),
        (attr::POINTERS, Value::List(content.pointers.iter().map(|p| int(p.0)).collect())),
        (attr::CREATED, Value::Int(created)),
    ];
    attrs.extend(model.map(|m| (attr::MODEL, Value::from(m))));
    drafts.push(Draft::insert(root.id, K::Digest, attrs, content.summary.clone()));
    drafts
}

/// Prompt bounds in bytes (transcript, message, tool part, abbreviated message) and the newest turns rendered whole.
const MAX_CHARS: usize = 24_000;
const MESSAGE_CHARS: usize = 2_000;
const TOOL_CHARS: usize = 400;
const BRIEF_CHARS: usize = 200;
const FULL_TURNS: usize = 4;

const INSTRUCTIONS: &str = r#"You write the digest of one coding session, so other sessions in the same project know what it did.
Answer with exactly one JSON object and nothing else, in this shape:
{"summary": "two or three sentences on what the session did",
 "decisions": ["each decision that was made, one short line"],
 "files": [{"path": "a file the session read or changed", "note": "one line on what happened to it"}],
 "open_items": ["unfinished todos and unanswered questions"],
 "pointers": ["labels like T3 of the turns the digest is based on"]}
Every key is required; use [] when there is nothing. Pointers must be labels that appear below.
"#;

/// A rendered transcript and the node ids of its `T<n>` turn labels.
pub(crate) struct Prompt {
    pub text: String,
    labels: Vec<NodeId>,
}

/// Recent turns whole, older ones abbreviated, tool output clipped; `InvalidArgument` without turns.
pub(crate) fn build_prompt(dom: &Dom) -> Result<Prompt> {
    let root = dom.root();
    let turns: Vec<&Node> = root.map(|r| dom.children_of_kind(r.id, K::Turn).collect()).unwrap_or_default();
    let (Some(root), false) = (root, turns.is_empty()) else { return Err(Error::new(Errc::InvalidArgument, "the session has no turns to digest")) };
    let mut text = String::from("\n# Session\n");
    if let Some(title) = root.str_attr(attr::TITLE) {
        let _ = writeln!(text, "Title: {}", clip(title, BRIEF_CHARS));
    }
    render_open_items(dom, root, &mut text);
    if let Some(compaction) = dom.children_of_kind(root.id, K::Compaction).last() {
        let _ = writeln!(text, "\n## Earlier summary\n{}", clip_marked(&compaction.text, MESSAGE_CHARS));
    }
    // Newest first until the budget runs out, then emitted oldest first.
    let mut sections: Vec<String> = Vec::new();
    let mut used = 0;
    for (age, (i, turn)) in turns.iter().enumerate().rev().enumerate() {
        let section = render_turn(dom, turn, i + 1, age < FULL_TURNS);
        let room = MAX_CHARS.saturating_sub(used);
        if section.len() > room {
            if sections.is_empty() {
                sections.push(clip_marked(&section, room));
            }
            break;
        }
        used += section.len();
        sections.push(section);
    }
    text.push_str("\n## Turns\n");
    let omitted = turns.len() - sections.len();
    if omitted > 0 {
        let _ = writeln!(text, "[{omitted} earlier turns omitted]");
    }
    sections.iter().rev().for_each(|s| text.push_str(s));
    Ok(Prompt { text, labels: turns.iter().map(|t| t.id).collect() })
}

/// `s` cut to `max` bytes, noting how many were cut.
fn clip_marked(s: &str, max: usize) -> String {
    let kept = clip(s, max);
    if kept.len() == s.len() { s.to_owned() } else { format!("{kept}… [{} more bytes]", s.len() - kept.len()) }
}

fn render_open_items(dom: &Dom, root: &Node, out: &mut String) {
    let open = |n: &&Node| match n.kind {
        K::Todo => n.str_attr(attr::STATE).and_then(TodoState::parse).is_none_or(|s| matches!(s, TodoState::Pending | TodoState::InProgress)),
        K::Decision => n.str_attr(attr::STATUS).and_then(DecisionStatus::parse) == Some(DecisionStatus::Waiting),
        _ => false,
    };
    let mut items: Vec<&Node> = dom.descendants(root.id).filter(open).collect();
    items.sort_by_key(|n| n.kind != K::Todo);
    if !items.is_empty() {
        out.push_str("\n## Open\n");
    }
    for n in items {
        let (what, text) = if n.kind == K::Todo { ("todo", n.text.as_str()) } else { ("waiting for an answer", n.str_attr(attr::TITLE).unwrap_or(&n.text)) };
        let _ = writeln!(out, "- {what}: {}", clip(text, BRIEF_CHARS));
    }
}

fn render_turn(dom: &Dom, turn: &Node, label: usize, full: bool) -> String {
    let mut out = format!("\n### T{label}{}\n", if full { "" } else { " (abbreviated)" });
    let message_chars = if full { MESSAGE_CHARS } else { BRIEF_CHARS };
    let mut tools: Vec<String> = Vec::new();
    for node in dom.children(turn.id) {
        match node.kind {
            K::Message if node.str_attr(attr::KIND).and_then(MessageKind::parse) == Some(MessageKind::Thinking) => {}
            K::Message => {
                let who = match node.str_attr(attr::ROLE).and_then(Role::parse) {
                    Some(Role::User) => "User",
                    Some(Role::Assistant) => "Assistant",
                    _ => "System",
                };
                let _ = writeln!(out, "{who}: {}", clip_marked(node.text.trim(), message_chars));
            }
            K::Call if full => render_call(dom, node, &mut out),
            K::Call => {
                let tool = node.str_attr(attr::TOOL).unwrap_or("tool");
                tools.push(node.str_attr(attr::TITLE).map_or_else(|| tool.to_owned(), |t| format!("{tool} ({})", clip(t, 80))));
            }
            K::Decision => render_decision(node, message_chars, &mut out),
            _ => {}
        }
    }
    if !tools.is_empty() {
        let _ = writeln!(out, "Tools: {}", tools.join(", "));
    }
    out
}

fn render_call(dom: &Dom, call: &Node, out: &mut String) {
    let _ = write!(out, "Tool {}", call.str_attr(attr::TOOL).unwrap_or("tool"));
    if let Some(title) = call.str_attr(attr::TITLE) {
        let _ = write!(out, " ({})", clip(title, 120));
    }
    if call.str_attr(attr::STATUS).and_then(CallStatus::parse) == Some(CallStatus::Error) {
        out.push_str(" [error]");
    }
    out.push('\n');
    for child in dom.children(call.id) {
        let part = match child.kind {
            K::Input => "input",
            K::Result => "result",
            K::Decision => {
                render_decision(child, TOOL_CHARS, out);
                continue;
            }
            _ => continue,
        };
        let _ = writeln!(out, "  {part}: {}", clip_marked(child.text.trim(), TOOL_CHARS));
    }
}

fn render_decision(decision: &Node, max: usize, out: &mut String) {
    let kind = decision.str_attr(attr::KIND).unwrap_or("decision");
    let answer: Vec<&str> = decision.attr(attr::ANSWER).map(|a| a.str_items().collect()).unwrap_or_default();
    let what = decision.str_attr(attr::TITLE).unwrap_or(&decision.text);
    let answer = if answer.is_empty() { "unanswered".to_owned() } else { answer.join(", ") };
    let _ = writeln!(out, "Decision ({kind}): {} -> {answer}", clip(what.trim(), max));
}

#[derive(serde::Deserialize)]
struct Answer {
    summary: String,
    decisions: Vec<String>,
    files: Vec<FileNote>,
    open_items: Vec<String>,
    pointers: Vec<String>,
}

/// Parses and validates an answer to `prompt`, ignoring text around the JSON object; failures are `Errc::Parse`.
pub(crate) fn parse_answer(text: &str, prompt: &Prompt) -> Result<DigestContent> {
    let bad = |why: &str| Error::new(Errc::Parse, format!("invalid digest answer: {why}"));
    let json = match (text.find('{'), text.rfind('}')) {
        (Some(start), Some(end)) if start < end => &text[start..=end],
        _ => return Err(bad("no JSON object in the answer")),
    };
    let answer: Answer = serde_json::from_str(json).map_err(|e| bad(&e.to_string()))?;
    let summary = answer.summary.trim();
    if summary.is_empty() {
        return Err(bad("empty summary"));
    }
    let lines = |items: Vec<String>| items.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
    let mut files = Vec::new();
    for file in answer.files {
        let path = file.path.trim();
        if path.is_empty() {
            return Err(bad("a file entry has an empty path"));
        }
        files.push(FileNote { path: path.to_owned(), note: file.note.trim().to_owned() });
    }
    let mut pointers = Vec::new();
    for label in &answer.pointers {
        let label = label.trim();
        let index = label.strip_prefix(['T', 't']).and_then(|n| n.parse::<usize>().ok());
        let id = index.and_then(|n| prompt.labels.get(n.checked_sub(1)?)).copied();
        let id = id.ok_or_else(|| bad(&format!("pointer `{label}` names no turn")))?;
        if !pointers.contains(&id) {
            pointers.push(id);
        }
    }
    Ok(DigestContent { summary: summary.to_owned(), decisions: lines(answer.decisions), files, open_items: lines(answer.open_items), pointers })
}

/// Reported once per handled session. `Skipped`: up to date, excluded or without turns. After `Failed` the old
/// digest, if any, is flagged stale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebuildOutcome {
    Rebuilt { session: String, source_seq: u64 },
    Skipped { session: String },
    Failed { session: String, error: String },
}

/// Rebuilds missing or stale digests one at a time, each once its session has been quiet for `debounce`. Runs on the
/// current runtime until every sender is dropped and pending sessions are handled.
pub(crate) fn spawn_rebuilds(
    sessions: LiveSessions,
    settings: FileSettingsStore,
    summarizers: Summarizers,
    debounce: Duration,
) -> (mpsc::UnboundedSender<String>, mpsc::UnboundedReceiver<RebuildOutcome>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (out, out_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        // Each session's deadline; a trigger pushes it out by `debounce`.
        let mut due: BTreeMap<String, Instant> = BTreeMap::new();
        let mut open = true;
        while open || !due.is_empty() {
            // Once the last sender is gone, pending sessions run right away.
            let wake = if open { due.values().min().copied() } else { Some(Instant::now()) };
            tokio::select! {
                message = rx.recv(), if open => match message {
                    Some(session) => {
                        due.insert(session, Instant::now() + debounce);
                    }
                    None => open = false,
                },
                () = tokio::time::sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => {
                    let now = Instant::now();
                    let ready: Vec<String> = due.iter().filter(|(_, at)| !open || **at <= now).map(|(session, _)| session.clone()).collect();
                    for session in ready {
                        due.remove(&session);
                        let _ = out.send(handle(&sessions, &settings, &summarizers, session).await);
                    }
                }
            }
        }
    });
    (tx, out_rx)
}

async fn handle(sessions: &LiveSessions, settings: &FileSettingsStore, summarizers: &Summarizers, session: String) -> RebuildOutcome {
    let (s, id) = (sessions.clone(), session.clone());
    let dom = match blocking(move || s.get(&id)).await {
        Ok(dom) => dom,
        Err(e) => return RebuildOutcome::Failed { session, error: e.to_string() },
    };
    let has_turns = dom.root().is_some_and(|root| dom.children_of_kind(root.id, K::Turn).next().is_some());
    if is_excluded(&dom) || !has_turns || digest_state(&dom) == DigestState::Fresh {
        return RebuildOutcome::Skipped { session };
    }
    let rebuilt = async {
        let model = session_project(&dom).map(|project| settings.load(&project)).transpose()?.and_then(|s| s.digest_model);
        let prompt = build_prompt(&dom)?;
        let (summarize, model) = summarizers(model.as_deref());
        let answer = summarize(INSTRUCTIONS.to_owned(), prompt.text.clone()).await.map_err(|e| Error::new(e.code, format!("summarizer failed: {e}")))?;
        let content = parse_answer(&answer, &prompt)?;
        for draft in write_drafts(&dom, &content, dom.seq(), model.as_deref(), loa_core::now_ms()) {
            sessions.commit(&session, draft)?;
        }
        Ok::<_, Error>(dom.seq())
    };
    match rebuilt.await {
        Ok(source_seq) => RebuildOutcome::Rebuilt { session, source_seq },
        Err(error) => {
            let mut error = error.to_string();
            // Flags the old digest stale, unless it already is.
            let stale = digest_node(&dom).filter(|node| node.bool_attr(attr::STALE) != Some(true)).map(|node| Draft::set(node.id, attr::STALE, true));
            if let Some(Err(e)) = stale.map(|draft| sessions.commit(&session, draft)) {
                error = format!("{error}; flagging the old digest stale failed: {e}");
            }
            tracing::warn!(%session, %error, "digest rebuild failed");
            RebuildOutcome::Failed { session, error }
        }
    }
}
