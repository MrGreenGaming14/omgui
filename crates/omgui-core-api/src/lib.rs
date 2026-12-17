use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DecisionKind {
    Approval,
    Question,
    Plan,
    Form,
}

impl From<DecisionKind> for &'static str {
    fn from(kind: DecisionKind) -> Self {
        match kind {
            DecisionKind::Approval => "approval",
            DecisionKind::Question => "question",
            DecisionKind::Plan => "plan",
            DecisionKind::Form => "form",
        }
    }
}

pub mod answer {
    pub const ALLOW_ONCE: &str = "allow_once";
    pub const ALLOW_SESSION: &str = "allow_session";
    pub const DENY: &str = "deny";
    pub const APPROVE: &str = "approve";
    pub const EDIT: &str = "edit";
    pub const REJECT: &str = "reject";
}
