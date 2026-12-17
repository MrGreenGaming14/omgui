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
    CallStatus, DecisionStatus, ElementKind, JobKind, JobStatus, MessageKind, MessageStatus, Role,
    SCHEMA_VERSION, SessionMode, SurfaceMode, SurfaceStatus, TodoState, TurnStatus, attr,
};
pub use sink::{MemorySink, PatchSink, TextUpdate};
pub use todo::{current_todos, is_harness_root_todo, latest_todos};
pub use value::{IntoAttrs, Value, ValueType};
pub use writer::DomWriter;

use omgui_util_api::error::{Errc, Error, Result};

fn fail<T>(code: Errc, message: impl Into<String>) -> Result<T> {
    Err(Error { code, message: message.into() })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
