pub mod dom;
pub mod patch;
pub mod schema;
pub mod sink;
mod todo;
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
pub use sink::{MemorySink, PatchSink, TextUpdate};
pub use todo::{current_todos, is_harness_root_todo, latest_todos};
pub use value::{IntoAttrs, Value, ValueType};
pub use writer::DomWriter;

const _: () = ();
const _: () = ();
