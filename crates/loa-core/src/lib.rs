//! Session DOM shared by every crate: schema v1, the typed tree, patches, the single-writer sink and xml export.

pub mod dom;
pub mod patch;
pub mod schema;
pub mod sink;
pub mod value;
pub mod writer;
pub mod xml;

#[cfg(test)]
mod tests;

pub use dom::{Dom, Node, NodeId};
pub use patch::{Attrs, Draft, Op, Patch};
pub use schema::{
    CallStatus, DecisionKind, DecisionStatus, ElementKind, JobKind, JobStatus, MessageKind, MessageStatus, Role,
    SCHEMA_VERSION, SessionMode, SurfaceMode, SurfaceStatus, TodoState, TurnStatus, answer, attr,
};
pub use sink::{MemorySink, PatchSink, now_ms};
pub use value::{IntoAttrs, Value, ValueType};
pub use writer::DomWriter;
