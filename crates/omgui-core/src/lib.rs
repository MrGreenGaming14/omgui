mod dom;
pub mod schema;
pub mod sink;
pub mod xml;

#[cfg(test)]
mod tests;

pub use dom::DomEdit;
pub use sink::MemorySink;

use omgui_util_api::error::{Errc, Error, Result};

fn fail<T>(code: Errc, message: impl Into<String>) -> Result<T> {
    Err(Error { code, message: message.into() })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
