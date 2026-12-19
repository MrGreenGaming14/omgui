mod dom;
pub mod schema;
pub mod sink;
mod todo;
pub mod writer;
pub mod xml;

#[cfg(test)]
mod tests;

pub use dom::DomEdit;
pub use sink::MemorySink;
pub use todo::{current_todos, is_harness_root_todo, latest_todos, omp_root_todos};
pub use writer::DomWriter;

use omgui_util_api::error::{Errc, Error, Result};

fn fail<T>(code: Errc, message: impl Into<String>) -> Result<T> {
    Err(Error { code, message: message.into() })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
