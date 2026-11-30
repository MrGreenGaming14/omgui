//! `project_search` and `project_read` over the calling session's project.

use crate::sessions::{LiveSessions, blocking, is_excluded, not_found, session_project};
use loa_contracts::tools::{CallCtx, ToolOutput, ToolSpec};
use loa_core::{Dom, ElementKind, Node, NodeId, Value, attr};
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::text::{clip, floor_boundary};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub const PROJECT_SEARCH: &str = "project_search";
pub const PROJECT_READ: &str = "project_read";

/// Bytes of context kept before and after a match.
const BEFORE: usize = 60;
const AFTER: usize = 120;

/// Both tools over `sessions`.
pub(crate) fn tools(sessions: LiveSessions) -> Vec<ToolSpec> {
    let s = sessions.clone();
    let run_search = move |ctx: CallCtx, args: SearchArgs| {
        let s = s.clone();
        blocking(move || search(&s, &ctx.session_id, args))
    };
    let run_read = move |ctx: CallCtx, args: ReadArgs| {
        let s = sessions.clone();
        blocking(move || read(&s, &ctx.session_id, args))
    };
    vec![
        ToolSpec::typed(PROJECT_SEARCH, "Search the other sessions of this project by text or element type (decisions, calls, messages, todos, ...). \
             Returns hits with session id, node id, a snippet and where the node sits. Read a hit with project_read.", run_search),
        ToolSpec::typed(PROJECT_READ, "Read the full record behind a project_search hit or a digest pointer: the element and everything inside it, in pages.", run_read),
    ]
}

fn project_of(sessions: &LiveSessions, session: &str) -> Result<String> {
    session_project(&*sessions.get(session)?).ok_or_else(|| Error::new(Errc::InvalidArgument, "this session is not in a project"))
}

/// How a text query matches.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum TextMode {
    /// The whole query as one substring.
    #[default]
    Phrase,
    /// Every whitespace separated word, anywhere.
    AllWords,
}

/// Search arguments.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    /// Text to find, case insensitive.
    query: Option<String>,
    /// phrase: the whole query as written. all_words: every word, anywhere.
    #[serde(default)]
    mode: TextMode,
    /// Only elements of this type (message, call, decision, todo, ...). The query then matches anywhere
    /// inside the element, e.g. element=call with a file path finds every call that touched it.
    element: Option<String>,
    /// Attributes the element must have. A string matches part of the value; null only requires the
    /// attribute, e.g. {"answer": null} on decisions.
    #[serde(default)]
    attributes: BTreeMap<String, Option<String>>,
    /// Only these session ids. List this chat's own id to search it too.
    sessions: Option<Vec<String>>,
    /// Also search sessions excluded from project context.
    #[serde(default)]
    include_excluded: bool,
    #[schemars(range(min = 1, max = 100))]
    limit: Option<usize>,
    /// next_cursor of the previous page.
    cursor: Option<String>,
}

/// Read arguments.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    /// Session id from a search hit or digest.
    session: String,
    /// Node id from a search hit or digest pointer. Omit for the whole session.
    #[schemars(range(min = 1))]
    node: Option<u64>,
    /// next_offset of the previous page.
    #[serde(default)]
    offset: usize,
    #[schemars(range(min = 1, max = 32000))]
    max_bytes: Option<usize>,
}

fn search(sessions: &LiveSessions, caller: &str, args: SearchArgs) -> Result<ToolOutput> {
    let project = project_of(sessions, caller)?;
    let kind = args.element.as_deref().map(|e| ElementKind::parse(e).ok_or_else(|| Error::new(Errc::InvalidArgument, format!("unknown element `{e}`")))).transpose()?;
    let text = args.query.as_deref().map(str::trim).unwrap_or_default();
    let needles: Vec<String> = match args.mode {
        _ if text.is_empty() => Vec::new(),
        TextMode::Phrase => vec![text.to_lowercase()],
        TextMode::AllWords => text.split_whitespace().map(str::to_lowercase).collect(),
    };
    if needles.is_empty() && kind.is_none() && args.attributes.is_empty() {
        return fail(Errc::InvalidArgument, "give a text query, an element type or an attribute");
    }
    let skip = match &args.cursor {
        Some(cursor) => cursor.parse::<usize>().map_err(|_| Error::new(Errc::InvalidArgument, format!("bad cursor `{cursor}`")))?,
        None => 0,
    };
    let limit = match args.limit {
        None | Some(0) => 20,
        Some(n) => n.min(100),
    };
    // The caller's own session is left out unless `sessions` names it.
    let wanted = |id: &String| args.sessions.as_ref().map_or(id != caller, |only| only.contains(id));
    let (mut hits, mut total) = (Vec::new(), 0);
    for (info, dom) in sessions.project(&project)? {
        if !wanted(&info.id) || (!args.include_excluded && is_excluded(&dom)) {
            continue;
        }
        for node in dom.iter() {
            let Some(snippet) = matches(&args, kind, &needles, &dom, node) else { continue };
            total += 1;
            if total > skip && hits.len() < limit {
                let mut path: Vec<String> = dom.ancestors(node.id).map(label).collect();
                path.reverse();
                let path = path.join(" > ");
                hits.push(json!({"session": info.id, "session_title": info.title, "node": node.id.0, "element": node.kind.as_str(), "snippet": snippet, "path": path}));
            }
        }
    }
    let shown = skip + hits.len();
    let next_cursor = (shown < total).then(|| shown.to_string());
    Ok(ToolOutput::text(json!({"total": total, "hits": hits, "next_cursor": next_cursor}).to_string()))
}

/// The snippet when `node` matches `kind`, `needles` (lowercased) and `args`' attributes.
fn matches(args: &SearchArgs, kind: Option<ElementKind>, needles: &[String], dom: &Dom, node: &Node) -> Option<String> {
    if kind.is_some_and(|k| k != node.kind) {
        return None;
    }
    let mut prefix = String::new();
    for (name, want) in &args.attributes {
        let value = node.attr(name)?;
        if want.as_ref().is_some_and(|want| !strings(value).any(|v| v.to_lowercase().contains(&want.to_lowercase()))) {
            return None;
        }
        prefix += &format!("{name}={} ", render_value(value));
    }
    if needles.is_empty() {
        let text = node.text.trim();
        let shown = if text.is_empty() { node.str_attr(attr::TITLE).unwrap_or_default() } else { text };
        return Some(format!("{prefix}{}", one_line(clip(shown, BEFORE + AFTER))).trim_end().to_owned());
    }
    // An element filter widens the text scope to the subtree.
    let scope: Vec<&Node> = if kind.is_some() { dom.descendants(node.id).collect() } else { vec![node] };
    let mut found = vec![false; needles.len()];
    let mut snippet = None;
    for field in scope.iter().flat_map(|n| std::iter::once(n.text.as_str()).chain(n.attrs.values().flat_map(strings))) {
        let (lower, origin) = fold(field);
        for (i, needle) in needles.iter().enumerate() {
            if let Some(at) = lower.find(needle.as_str()) {
                found[i] = true;
                let back = |at: usize| origin[at.min(origin.len() - 1)];
                snippet.get_or_insert_with(|| window(field, back(at), back(at + needle.len())));
            }
        }
        if found.iter().all(|f| *f) {
            return Some(format!("{prefix}{}", snippet.unwrap_or_default()));
        }
    }
    None
}
/// Lowercased `text` and, per byte of it, the offset in `text` it came from.
fn fold(text: &str) -> (String, Vec<usize>) {
    let (mut lower, mut origin) = (String::with_capacity(text.len()), Vec::with_capacity(text.len() + 1));
    for (at, ch) in text.char_indices() {
        ch.to_lowercase().for_each(|low| lower.push(low));
        origin.resize(lower.len(), at);
    }
    origin.push(text.len());
    (lower, origin)
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value.as_str().into_iter().chain(value.str_items())
}

fn render_value(value: &Value) -> String {
    match value {
        Value::Bool(v) => v.to_string(),
        Value::Int(v) => v.to_string(),
        Value::Float(v) => v.to_string(),
        Value::Str(v) if v.is_empty() || v.contains(char::is_whitespace) => format!("{v:?}"),
        Value::Str(v) => v.clone(),
        Value::Bytes(v) => format!("<{} bytes>", v.len()),
        Value::List(items) => format!("[{}]", items.iter().map(render_value).collect::<Vec<_>>().join(", ")),
    }
}

/// `text[start..end]` with context around it, on one line.
fn window(text: &str, start: usize, end: usize) -> String {
    let from = floor_boundary(text, start.saturating_sub(BEFORE));
    let to = ceil_boundary(text, end.saturating_add(AFTER));
    let (pre, post) = (if from > 0 { "…" } else { "" }, if to < text.len() { "…" } else { "" });
    format!("{pre}{}{post}", one_line(&text[from..to]))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A short label for a node in a hit path.
fn label(node: &Node) -> String {
    let detail = match node.kind {
        ElementKind::Session => node.str_attr(attr::TITLE).or(node.str_attr(attr::ID)),
        ElementKind::Message => node.str_attr(attr::ROLE),
        ElementKind::Call => node.str_attr(attr::TOOL),
        ElementKind::Decision | ElementKind::Job => node.str_attr(attr::KIND),
        _ => None,
    };
    match detail {
        Some(d) => format!("{} {} #{}", node.kind, one_line(clip(d, 60)), node.id),
        None => format!("{} #{}", node.kind, node.id),
    }
}

fn read(sessions: &LiveSessions, caller: &str, args: ReadArgs) -> Result<ToolOutput> {
    let dom = sessions.in_project(&project_of(sessions, caller)?, &args.session)?;
    let node = args.node.map(NodeId).or(dom.root().map(|r| r.id)).ok_or_else(|| not_found(&args.session))?;
    if !dom.contains(node) {
        return fail(Errc::NotFound, format!("node {node} not found in session {}", args.session));
    }
    let rendered = render_subtree(&dom, node);
    let (range, next) = page(&rendered, args.offset, args.max_bytes.unwrap_or(0));
    let (start, end) = (range.start, range.end);
    let mut out = format!("session {} node {node} (bytes {start}..{end} of {})\n{}", args.session, rendered.len(), &rendered[range]);
    if let Some(next) = next {
        out += &format!("\n[more: call project_read with offset={next}]\n");
    }
    Ok(ToolOutput::text(out))
}

fn ceil_boundary(s: &str, i: usize) -> usize {
    (i.min(s.len())..=s.len()).find(|&i| s.is_char_boundary(i)).unwrap_or(s.len())
}

/// Page size for `max` bytes: 0 is the default, the rest capped.
pub(crate) fn page_size(max: usize) -> usize {
    if max == 0 { 8_000 } else { max.min(32_000) }
}

/// The byte page of `text` at `offset` and the next page's offset. Pages end on char boundaries, on a line break
/// when one is in the page's second half, and always advance.
fn page(text: &str, offset: usize, max: usize) -> (std::ops::Range<usize>, Option<usize>) {
    let max = page_size(max);
    let start = floor_boundary(text, offset);
    let mut end = floor_boundary(text, start.saturating_add(max));
    if end < text.len() {
        if let Some(nl) = text[start..end].rfind('\n').filter(|nl| *nl > max / 2) {
            end = start + nl + 1;
        }
        if end == start {
            end = ceil_boundary(text, start + 1);
        }
    }
    (start..end, (end < text.len()).then_some(end))
}

/// `kind #id attr=value …` lines, each node's text one level deeper.
pub(crate) fn render_subtree(dom: &Dom, node: NodeId) -> String {
    let mut out = String::new();
    let base = dom.ancestors(node).count();
    for n in dom.descendants(node) {
        let indent = "  ".repeat(dom.ancestors(n.id).count() - base);
        let _ = write!(out, "{indent}{} #{}", n.kind, n.id);
        for (name, value) in &n.attrs {
            let _ = write!(out, " {name}={}", render_value(value));
        }
        out.push('\n');
        for line in n.text.lines() {
            let _ = writeln!(out, "{indent}  {line}");
        }
    }
    out
}
