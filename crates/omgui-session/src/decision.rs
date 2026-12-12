//! The decision model read from a session's journal: what a waiting approval, question, plan or form asks, and its answer choices.

pub mod form;

use omgui_core::{DecisionKind as K, DecisionStatus, Dom, ElementKind, Node, NodeId, answer, attr};

use form::Form;

/// Who answered a decision nobody answered in time: its own default or the unattended policy.
pub const TIMEOUT_BY: &str = "timeout";

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub id: NodeId, pub kind: K, pub status: DecisionStatus, pub title: Option<String>, pub body: String, pub options: Vec<String>, pub multi: bool,
    pub answer: Vec<String>, pub by: Option<String>, pub reason: Option<String>, pub fields: Option<String>, pub default: Vec<String>,
    pub timeout_ms: Option<i64>, pub created: Option<i64>, pub tool: Option<String>, pub harness: Option<String>,
    /// The file a file tool's approval is about, read from its linked call's arguments. A harness's
    /// approval text may describe the grant's scope (such as the project folder) instead.
    pub target: Option<String>,
    /// What a "for this session" grant would remember: `file`, `directory: <label>` or `tool`.
    pub session_scope: Option<String>,
}

impl Decision {
    pub fn from_node(dom: &Dom, node: &Node) -> Option<Self> {
        if node.kind != ElementKind::Decision {
            return None;
        }
        let strings = |name: &str| -> Vec<String> { node.attr(name).map(|v| v.str_items().map(str::to_owned).collect()).unwrap_or_default() };
        let attr_text = |name: &str| node.str_attr(name).map(str::to_owned);
        let named = node.int_attr(attr::CALL).and_then(|id| dom.get(NodeId(u64::try_from(id).ok()?))).filter(|n| n.kind == ElementKind::Call);
        let call = named.or_else(|| dom.ancestors(node.id).find(|n| n.kind == ElementKind::Call));
        let kind = node.str_attr(attr::KIND).and_then(K::parse)?;
        let tool = call.and_then(|c| c.str_attr(attr::TOOL)).map(str::to_owned);
        let target = call.filter(|_| kind == K::Approval).zip(tool.as_deref()).and_then(|(call, tool)| file_target(dom, call, tool));
        Some(Self {
            id: node.id,
            kind,
            status: node.str_attr(attr::STATUS).and_then(DecisionStatus::parse).unwrap_or(DecisionStatus::Waiting),
            title: attr_text(attr::TITLE),
            body: node.text.clone(),
            options: strings(attr::OPTIONS),
            multi: node.bool_attr(attr::MULTI).unwrap_or(false),
            answer: strings(attr::ANSWER),
            by: attr_text(attr::BY),
            reason: attr_text(attr::REASON),
            fields: attr_text(attr::FIELDS),
            default: strings(attr::DEFAULT),
            timeout_ms: node.int_attr(attr::TIMEOUT_MS),
            created: node.int_attr(attr::CREATED),
            tool,
            harness: attr_text(attr::HARNESS).or_else(|| dom.ancestors(node.id).find_map(|n| n.str_attr(attr::HARNESS)).map(str::to_owned)),
            target,
            session_scope: attr_text(attr::SESSION_SCOPE),
        })
    }

    pub fn is_waiting(&self) -> bool { self.status == DecisionStatus::Waiting }

    pub fn approvals(&self) -> Vec<Choice> { APPROVALS.into_iter().filter(|c| c.0 != answer::ALLOW_SESSION || self.options.iter().any(|o| o == answer::ALLOW_SESSION)).collect() }

    pub fn approval(&self, value: &str) -> Option<Choice> {
        let c = find(&APPROVALS, value)?;
        Some(if c.0 == answer::ALLOW_SESSION && self.approvals().len() < 3 { APPROVALS[0] } else { c })
    }

    pub fn default_values(&self) -> Option<Vec<String>> {
        let d = &self.default;
        let valid = match self.kind {
            K::Approval => return Some(vec![self.approval(d.first().filter(|_| d.len() == 1)?)?.0.to_owned()]),
            K::Question => d.len() == 1 || (d.len() > 1 && self.multi && d.iter().all(|a| self.options.contains(a))),
            K::Plan => matches!(d.as_slice(), [a] if find(&PLANS, a).is_some_and(|c| c.0 != answer::EDIT)),
            K::Form => matches!(d.as_slice(), [json] if serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| v.is_object())),
        };
        valid.then(|| d.clone())
    }

    pub fn policy(&self, configured: &str) -> Option<(String, bool)> {
        match self.kind {
            K::Approval => self.approval(configured).map(|c| (c.0.to_owned(), c.0 == answer::DENY)),
            K::Question => Some((self.options.iter().find(|o| o.eq_ignore_ascii_case(configured)).map_or(configured, String::as_str).to_owned(), false)),
            K::Plan => find(&PLANS, configured).filter(|c| c.0 != answer::EDIT).map(|c| (c.0.to_owned(), c.0 == answer::REJECT)),
            K::Form => {
                let Ok(serde_json::Value::Object(overrides)) = serde_json::from_str(configured) else { return None };
                let defaults = self.fields.as_deref().and_then(|s| Form::parse(s).ok()?.submit()).and_then(|json| serde_json::from_str(&json).ok());
                let mut values: serde_json::Map<String, serde_json::Value> = defaults.unwrap_or_default();
                values.extend(overrides);
                Some((serde_json::Value::Object(values).to_string(), false))
            }
        }
    }

    pub fn summary(&self) -> String {
        let first = self.body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        let first = self.target.as_deref().unwrap_or(first);
        let lead = if self.kind == K::Approval && self.tool.is_some() { self.tool.as_ref() } else { self.title.as_ref() };
        match lead {
            Some(lead) if first.is_empty() => lead.clone(),
            Some(lead) => format!("{lead}: {first}"),
            None => first.to_owned(),
        }
    }
}

/// Tools whose `path` argument names the file the call reads, writes or opens.
const FILE_TOOLS: [&str; 5] = ["read", "write", "edit", "ast_edit", "surface_open_file"];

fn file_target(dom: &Dom, call: &Node, tool: &str) -> Option<String> {
    if !FILE_TOOLS.contains(&tool) {
        return None;
    }
    let input = dom.children_of_kind(call.id, ElementKind::Input).last()?;
    let args: serde_json::Value = serde_json::from_str(&input.text).ok()?;
    ["path", "file_path", "file"].into_iter().find_map(|key| args.get(key)?.as_str().map(str::trim).filter(|path| !path.is_empty())).map(str::to_owned)
}

pub type Choice = (&'static str, &'static str, &'static str);
pub const APPROVALS: [Choice; 3] = [(answer::ALLOW_ONCE, "Allow once", "Allowed"), (answer::ALLOW_SESSION, "Allow for this session", "Allowed for this session"), (answer::DENY, "Deny", "Denied")];
pub const PLANS: [Choice; 3] = [(answer::APPROVE, "Approve", "Approved"), (answer::EDIT, "Edit", "Approved with edits"), (answer::REJECT, "Reject", "Rejected")];
pub fn answer_label(value: &str) -> Option<&'static str> { find(&APPROVALS, value).map(|c| c.1) }

pub fn find(choices: &[Choice], value: &str) -> Option<Choice> { choices.iter().copied().find(|c| c.0 == value) }

pub fn presets(kind: K) -> Vec<(&'static str, &'static str)> {
    match kind {
        K::Approval => APPROVALS.iter().rev().map(|c| (c.0, c.1)).collect(),
        K::Question => Vec::new(),
        K::Plan => vec![(PLANS[2].0, PLANS[2].1), (PLANS[0].0, PLANS[0].1)],
        K::Form => vec![("{}", "Submit the form's defaults")],
    }
}
