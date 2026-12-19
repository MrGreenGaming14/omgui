pub mod dom;
pub mod patch;
pub mod projects;
pub mod schema;
pub mod session;
pub mod sink;
pub mod value;
pub mod writer;

pub use dom::{Dom, Node};
pub use patch::{Attrs, Draft, Op, Patch};
pub use schema::{
    CallStatus, DecisionStatus, ElementKind, JobKind, JobStatus, MessageKind, MessageStatus, Role,
    SCHEMA_VERSION, SessionMode, SurfaceStatus, TodoState, TurnStatus, attr,
};
pub use sink::{PatchSink, TextUpdate};
pub use value::{IntoAttrs, Value, ValueType};

use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct NodeId(pub u64);

pub const DOCUMENT: NodeId = NodeId(0);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.0) }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceMode {
    Pixel,
    Document,
}

impl From<SurfaceMode> for &'static str {
    fn from(mode: SurfaceMode) -> Self {
        match mode {
            SurfaceMode::Pixel => "pixel",
            SurfaceMode::Document => "document",
        }
    }
}

impl std::str::FromStr for SurfaceMode {
    type Err = ();
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "pixel" => Ok(Self::Pixel),
            "document" => Ok(Self::Document),
            _ => Err(()),
        }
    }
}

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
