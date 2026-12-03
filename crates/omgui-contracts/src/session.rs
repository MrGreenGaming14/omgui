use omgui_core::schema::{ElementKind, attr};
use omgui_core::{Dom, Node, NodeId};

pub const FILE_PART_PLACEHOLDER: &str = r#"{"type":"file"}"#;

/// OpenCode extension text stores opaque native records for lossless export.
pub fn is_opencode_record(kind: ElementKind, attrs: &omgui_core::Attrs) -> bool {
    kind == ElementKind::Ext && attrs.get(attr::HARNESS).and_then(|v| v.as_str()) == Some("opencode")
        && matches!(attrs.get(attr::TYPE).and_then(|v| v.as_str()), Some("part" | "message"))
}

/// Visible conversation text and tool output have dedicated DOM nodes. Expose
/// only known part labels from native records, including those in older journals.
pub fn shared_text<'a>(kind: ElementKind, attrs: &omgui_core::Attrs, text: &'a str) -> &'a str {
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
        let root = dom.root().filter(|n| n.kind == ElementKind::Session)?;
        let (mut updated, mut waiting) = (root.int_attr(attr::CREATED).unwrap_or(0), false);
        for e in dom.iter() {
            updated = updated.max(ended_at(e));
            waiting |= e.is_waiting_decision();
        }
        let (id, node) = (root.str_attr(attr::ID)?.to_owned(), root.str_attr(attr::NODE)?.to_owned());
        Some(Self { id, title: title_of(dom), project: root.str_attr(attr::PROJECT).map(str::to_owned), node, waiting, updated })
    }
}

pub fn title(dom: &Dom) -> Option<String> {
    match dom.root()?.str_attr(attr::TITLE).map(str::trim) {
        Some(t) if !t.is_empty() => Some(t.to_owned()),
        _ => dom.iter().find(|e| e.is_user_message()).and_then(|prompt| prompt_line(&prompt.text)),
    }
}

pub fn turn_prompt(dom: &Dom, turn: NodeId) -> Option<String> {
    dom.children_of_kind(turn, ElementKind::Message).find(|m| m.is_user_message()).and_then(|m| prompt_line(&m.text))
}

fn title_of(dom: &Dom) -> String { title(dom).unwrap_or_else(|| UNTITLED.to_owned()) }

fn ended_at(element: &Node) -> i64 { element.int_attr(attr::ENDED).unwrap_or(i64::MIN) }

pub fn prompt_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with(ROLE_NOTE))?;
    Some(omgui_util::text::ellipsize(line, DERIVED_TITLE_CHARS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{Draft, NodeId, Value};

    fn insert(dom: &mut Dom, parent: NodeId, kind: ElementKind, attrs: Vec<(&str, Value)>, text: &str) -> NodeId {
        dom.commit(Draft::insert(parent, kind, attrs, text), 1).expect("insert").node
    }

    fn base_attrs() -> Vec<(&'static str, Value)> {
        vec![(attr::ID, Value::from("s1")), (attr::HARNESS, Value::from("omp")), (attr::NODE, Value::from("key-laptop")), (attr::CREATED, Value::Int(100))]
    }

    #[test]
    fn untitled_session_takes_first_prompt_line_and_waiting_decision() {
        let mut dom = Dom::new();
        let root = insert(&mut dom, NodeId::DOCUMENT, ElementKind::Session, base_attrs(), "");
        let turn = insert(&mut dom, root, ElementKind::Turn, vec![(attr::STATUS, Value::from("waiting")), (attr::STARTED, Value::Int(500))], "");
        let user = vec![(attr::ROLE, Value::from("user")), (attr::STATUS, Value::from("done"))];
        insert(&mut dom, turn, ElementKind::Message, user, "\n  Fix the flaky deploy test  \nmore detail");
        let call_attrs = vec![(attr::TOOL, Value::from("bash")), (attr::CALL_ID, Value::from("c1")), (attr::STATUS, Value::from("running")), (attr::STARTED, Value::Int(900))];
        let call = insert(&mut dom, turn, ElementKind::Call, call_attrs, "");
        insert(&mut dom, call, ElementKind::Decision, vec![(attr::KIND, Value::from("approval")), (attr::STATUS, Value::from("waiting"))], "");

        let summary = SessionSummary::from_dom(&dom).expect("summary");
        assert_eq!(summary.title, "Fix the flaky deploy test");
        assert!(summary.waiting);
        assert_eq!(summary.updated, 100);
        assert_eq!(summary.node, "key-laptop");
    }

    #[test]
    fn derived_title_cuts_on_a_char_boundary_and_skips_the_role_note() {
        let title = prompt_line(&"é".repeat(80)).expect("title");
        assert_eq!((title.chars().count(), title.ends_with('…')), (DERIVED_TITLE_CHARS + 1, true));
        assert_eq!(prompt_line(&format!("{}\n\nFix the deploy", role_note("CODE"))).as_deref(), Some("Fix the deploy"));
        assert_eq!(prompt_line(&role_note("CODE")), None);
    }
}
