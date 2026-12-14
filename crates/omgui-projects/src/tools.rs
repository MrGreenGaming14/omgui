use crate::sessions::{LiveSessions, blocking, is_excluded, not_found, session_project};
use omgui_contracts_base::session::shared_text;
use omgui_core::schema::is_shared_field;
use omgui_contracts_base::tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_core::{Dom, ElementKind, Node, NodeId, Value, attr};
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::text::clip;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub const PROJECT_SEARCH: &str = "project_search";
pub const PROJECT_READ: &str = "project_read";

const BEFORE: usize = 60;
const AFTER: usize = 120;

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

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum TextMode {
    #[default]
    Phrase,
    AllWords,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: Option<String>,
    #[serde(default)]
    mode: TextMode,
    element: Option<String>,
    #[serde(default)]
    attributes: BTreeMap<String, Option<String>>,
    sessions: Option<Vec<String>>,
    #[serde(default)]
    include_excluded: bool,
    #[schemars(range(min = 1, max = 100))]
    limit: Option<usize>,
    cursor: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    session: String,
    #[schemars(range(min = 1))]
    node: Option<u64>,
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
    let wanted = |id: &String| args.sessions.as_ref().map_or(id != caller, |only| only.contains(id));
    let (mut hits, mut total) = (Vec::new(), 0);
    let mut members = sessions.library.project_members(Some(&project))?;
    members.retain(|info| wanted(&info.id));
    members.sort_unstable_by(|a, b| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
    for info in members {
        // Search outside the writer lock, holding just the current history.
        // Recheck identity and scope since the catalog read preceded this load.
        let Ok(Some(dom)) = sessions.load(&info.id).inspect_err(|error| {
            tracing::warn!(session = %info.id, %error, "skipping an unreadable session journal");
        }) else { continue };
        if dom.root().and_then(|r| r.str_attr(attr::ID)) != Some(info.id.as_str())
            || session_project(&dom).as_ref() != Some(&project) || (!args.include_excluded && is_excluded(&dom)) { continue; }
        let mut title = None;
        for node in dom.iter() {
            let Some(snippet) = matches(&args, kind, &needles, &dom, node) else { continue };
            total += 1;
            if total > skip && hits.len() < limit {
                let mut path: Vec<String> = dom.ancestors(node.id).map(label).collect();
                path.reverse();
                let path = path.join(" > ");
                let title = title.get_or_insert_with(|| omgui_contracts_base::session::title(&dom));
                hits.push(json!({"session": info.id, "session_title": title, "node": node.id.0, "element": node.kind.as_str(), "snippet": snippet, "path": path}));
            }
        }
    }
    let shown = skip + hits.len();
    let next_cursor = (shown < total).then(|| shown.to_string());
    Ok(ToolOutput::text(json!({"total": total, "hits": hits, "next_cursor": next_cursor}).to_string()))
}

fn matches(args: &SearchArgs, kind: Option<ElementKind>, needles: &[String], dom: &Dom, node: &Node) -> Option<String> {
    if kind.is_some_and(|k| k != node.kind) {
        return None;
    }
    let mut prefix = String::new();
    for (name, want) in &args.attributes {
        if !is_shared_field(node.kind, name, true) { return None }
        let value = node.attr(name)?;
        if want.as_ref().is_some_and(|want| !strings(value).any(|v| v.to_lowercase().contains(&want.to_lowercase()))) {
            return None;
        }
        prefix += &format!("{name}={} ", render_value(value));
    }
    if needles.is_empty() {
        let text = shared_text(node.kind, &node.attrs, &node.text).trim();
        let shown = if text.is_empty() { node.str_attr(attr::TITLE).unwrap_or_default() } else { text };
        return Some(format!("{prefix}{}", one_line(clip(shown, BEFORE + AFTER))).trim_end().to_owned());
    }
    let scope = std::iter::once(node).chain(kind.into_iter().flat_map(|_| dom.descendants(node.id).skip(1)));
    let mut found = vec![false; needles.len()];
    let mut snippet = None;
    for field in scope.flat_map(|n| std::iter::once(shared_text(n.kind, &n.attrs, &n.text)).chain(
        n.attrs.iter().filter(|(name, _)| is_shared_field(n.kind, name, true)).flat_map(|(_, value)| strings(value)))) {
        let lower: String = field.chars().flat_map(char::to_lowercase).collect();
        for (i, needle) in needles.iter().enumerate() {
            if let Some(at) = lower.find(needle.as_str()) {
                found[i] = true;
                snippet.get_or_insert_with(|| {
                    let back = |at| if field.is_ascii() { at } else { original_offset(field, at) };
                    window(field, back(at), back(at + needle.len()))
                });
            }
        }
        if found.iter().all(|f| *f) {
            return Some(format!("{prefix}{}", snippet.unwrap_or_default()));
        }
    }
    None
}

// Only a displayed match needs source offsets. Case folding can expand a
// character, so a byte offset inside the expansion maps to its start.
fn original_offset(text: &str, mut offset: usize) -> usize {
    for (at, ch) in text.char_indices() {
        let width: usize = ch.to_lowercase().map(char::len_utf8).sum();
        if offset < width { return at; }
        offset -= width;
    }
    text.len()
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

fn window(text: &str, start: usize, end: usize) -> String {
    let from = text.floor_char_boundary(start.saturating_sub(BEFORE));
    let to = text.ceil_char_boundary(end.saturating_add(AFTER));
    let (pre, post) = (if from > 0 { "…" } else { "" }, if to < text.len() { "…" } else { "" });
    format!("{pre}{}{post}", one_line(&text[from..to]))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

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
    Ok(transcript_page(&dom, node, &args.session, PROJECT_READ, args.offset, args.max_bytes))
}

pub fn transcript_page(dom: &Dom, node: NodeId, session: &str, tool: &str, offset: usize, max_bytes: Option<usize>) -> ToolOutput {
    let rendered = render_subtree(dom, node);
    let (range, next) = page(&rendered, offset, max_bytes.unwrap_or(0));
    let (start, end) = (range.start, range.end);
    let mut out = format!("session {session} node {node} (bytes {start}..{end} of {})\n{}", rendered.len(), &rendered[range]);
    if let Some(next) = next {
        out += &format!("\n[more: call {tool} with offset={next}]\n");
    }
    ToolOutput::text(out)
}

pub(crate) fn page_size(max: usize) -> usize {
    if max == 0 { 8_000 } else { max.min(32_000) }
}

fn page(text: &str, offset: usize, max: usize) -> (std::ops::Range<usize>, Option<usize>) {
    let max = page_size(max);
    let start = text.floor_char_boundary(offset);
    let mut end = text.floor_char_boundary(start.saturating_add(max));
    if end < text.len() {
        if let Some(nl) = text[start..end].rfind('\n').filter(|nl| *nl > max / 2) {
            end = start + nl + 1;
        }
        if end == start {
            end = text.ceil_char_boundary(start + 1);
        }
    }
    (start..end, (end < text.len()).then_some(end))
}

pub(crate) fn render_subtree(dom: &Dom, node: NodeId) -> String {
    let mut out = String::new();
    let base = dom.ancestors(node).count();
    for n in dom.descendants(node) {
        let indent = "  ".repeat(dom.ancestors(n.id).count() - base);
        let _ = write!(out, "{indent}{} #{}", n.kind, n.id);
        for (name, value) in n.attrs.iter().filter(|(name, _)| is_shared_field(n.kind, name, true)) {
            let _ = write!(out, " {name}={}", render_value(value));
        }
        out.push('\n');
        for line in shared_text(n.kind, &n.attrs, &n.text).lines() {
            let _ = writeln!(out, "{indent}  {line}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::page;

    #[test]
    fn transcript_pages_break_safely_and_clamp_byte_requests() {
        for (text, offset, max, range, next) in [
            ("aé✓z", 0, 2, 0..1, Some(1)), // Don't split the next character.
            ("aé✓z", 2, 1, 1..3, Some(3)), // Resume at the character containing the offset.
            ("😀z", 0, 1, 0..4, Some(4)), // A single character may exceed the byte budget.
            ("aé✓z", usize::MAX, 1, 7..7, None),
            ("", 0, 1, 0..0, None),
            ("123\n45678", 0, 6, 0..6, Some(6)), // Don't prefer a newline at exactly half the budget.
        ] {
            assert_eq!(page(text, offset, max), (range, next), "{text:?}, offset {offset}, max {max}");
        }

        let long = "x".repeat(32_001);
        assert_eq!(page(&long, 0, 0), (0..8_000, Some(8_000)));
        assert_eq!(page(&long, 0, usize::MAX), (0..32_000, Some(32_000)));
    }
}
