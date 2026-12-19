use omgui_core_api::schema::{ElementKind, attr};
use omgui_core_api::{Dom, Op, Patch};
use omgui_core_api::NodeId;

pub const FILE_PART_PLACEHOLDER: &str = r#"{"type":"file"}"#;

pub fn is_opencode_record(kind: ElementKind, attrs: &omgui_core_api::Attrs) -> bool {
    kind == ElementKind::Ext && attrs.get(attr::HARNESS).and_then(|v| v.as_str()) == Some("opencode")
        && matches!(attrs.get(attr::TYPE).and_then(|v| v.as_str()), Some("part" | "message"))
}

pub fn shared_text<'a>(kind: ElementKind, attrs: &omgui_core_api::Attrs, text: &'a str) -> &'a str {
    if !is_opencode_record(kind, attrs) { return text }
    if attrs.get(attr::TYPE).and_then(|v| v.as_str()) == Some("message") { return "{}" }
    #[derive(serde::Deserialize)]
    struct Part<'a> { #[serde(rename = "type")] kind: &'a str }
    match serde_json::from_str::<Part>(text) {
        Ok(part) => match part.kind {
            "file" => FILE_PART_PLACEHOLDER,
            "step-start" => r#"{"type":"step-start"}"#,
            "step-finish" => r#"{"type":"step-finish"}"#,
            "patch" => r#"{"type":"patch"}"#,
            "snapshot" => r#"{"type":"snapshot"}"#,
            _ => "{}",
        },
        Err(_) if text == "{}" => "{}",
        Err(_) => FILE_PART_PLACEHOLDER,
    }
}

const DERIVED_TITLE_CHARS: usize = 60;

const UNTITLED: &str = "New session";

const ROLE_NOTE: &str = "The active model role is now `";

pub fn role_note(role: &str) -> String {
    format!("{ROLE_NOTE}{role}`.")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub node: String,
    pub waiting: bool,
    pub updated: i64,
}

impl SessionSummary {
    pub fn from_dom(dom: &Dom) -> Option<Self> {
        Self::project(dom).map(|(summary, _)| summary)
    }

    pub fn project(dom: &Dom) -> Option<(Self, TitleSource)> {
        let root = dom.root().filter(|n| n.kind == ElementKind::Session)?;
        let mut updated = root.int_attr(attr::CREATED).unwrap_or(0);
        let waiting = dom.waiting_decisions().len() != 0;
        let mut first = None;
        for e in dom.iter() {
            let activity = match e.kind {
                ElementKind::Turn => e.int_attr(attr::ENDED),
                _ if e.is_user_message() => {
                    first.get_or_insert(e);
                    Some(e.created)
                }
                _ => None,
            };
            if let Some(at) = activity { updated = updated.max(at); }
        }
        let (id, node) = (root.str_attr(attr::ID)?.to_owned(), root.str_attr(attr::NODE)?.to_owned());
        let name = explicit_title(dom);
        let title = name.map_or_else(|| prompt_title(first), str::to_owned);
        let source = TitleSource { prompt: first.map(|e| e.id), named: name.is_some() };
        Some((Self { id, title, project: root.str_attr(attr::PROJECT).map(str::to_owned), node, waiting, updated }, source))
    }
}

#[derive(Default)]
pub struct TitleSource {
    prompt: Option<NodeId>,
    named: bool,
}

impl TitleSource {
    pub fn refresh(&mut self, dom: &Dom, title: &mut String) {
        if let Some(name) = explicit_title(dom) {
            if name != title.as_str() { name.clone_into(title); }
            self.named = true;
        } else if self.named {
            *title = prompt_title(self.prompt.and_then(|id| dom.get(id)));
            self.named = false;
        }
    }
}

fn explicit_title(dom: &Dom) -> Option<&str> {
    dom.root()?.str_attr(attr::TITLE).map(str::trim).filter(|t| !t.is_empty())
}

fn prompt_title(first: Option<&omgui_core_api::Node>) -> String {
    first.and_then(|prompt| prompt_line(&prompt.text)).unwrap_or_else(|| UNTITLED.to_owned())
}

pub fn is_summary_neutral_progress(patch: &Patch) -> bool {
    matches!(&patch.op, Op::Set { name, .. } if matches!(name.as_str(),
        attr::MODEL | attr::CONTEXT_TOKENS | attr::CONTEXT_WINDOW | attr::CURRENT_TOOL |
        attr::RUN_DETAILS | attr::INPUT_TOKENS | attr::OUTPUT_TOKENS | attr::CACHE_READ_TOKENS |
        attr::CACHE_WRITE_TOKENS | attr::TOTAL_TOKENS | attr::COST | attr::DURATION_MS))
}

pub fn title(dom: &Dom) -> Option<String> {
    explicit_title(dom).map(str::to_owned)
        .or_else(|| dom.iter().find(|e| e.is_user_message()).and_then(|prompt| prompt_line(&prompt.text)))
}

pub fn turn_prompt(dom: &Dom, turn: NodeId) -> Option<String> {
    dom.children_of_kind(turn, ElementKind::Message).find(|m| m.is_user_message()).and_then(|m| prompt_line(&m.text))
}

pub fn prompt_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with(ROLE_NOTE))?;
    Some(line.char_indices().nth(DERIVED_TITLE_CHARS).map_or_else(|| line.to_owned(), |(cut, _)| format!("{}…", line[..cut].trim_end())))
}

#[cfg(test)]
mod tests;
