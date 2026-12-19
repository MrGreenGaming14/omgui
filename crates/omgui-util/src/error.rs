use omgui_util_api::error::{Errc, Error, Result};
use std::fmt;

pub fn err(code: Errc, message: impl Into<String>) -> Error {
    Error { code, message: message.into() }
}

pub fn fail<T>(code: Errc, message: impl Into<String>) -> Result<T> {
    Err(err(code, message))
}

pub fn join_error(error: tokio::task::JoinError) -> Error {
    err(if error.is_cancelled() { Errc::Cancelled } else { Errc::Internal }, error.to_string())
}

pub trait Context<T> {
    fn context(self, what: impl fmt::Display) -> Result<T>;
    fn with_context<D: fmt::Display>(self, what: impl FnOnce() -> D) -> Result<T>;
}

impl<T, E: Into<Error>> Context<T> for std::result::Result<T, E> {
    fn context(self, what: impl fmt::Display) -> Result<T> {
        self.map_err(|e| prefix(e.into(), &what))
    }

    fn with_context<D: fmt::Display>(self, what: impl FnOnce() -> D) -> Result<T> {
        self.map_err(|e| prefix(e.into(), &what()))
    }
}

fn prefix(e: Error, what: &dyn fmt::Display) -> Error {
    err(e.code, format!("{what}: {}", e.message))
}

pub trait OrCode<T> {
    fn or_code(self, code: Errc) -> Result<T>;
}

impl<T, E: fmt::Display> OrCode<T> for std::result::Result<T, E> {
    fn or_code(self, code: Errc) -> Result<T> {
        self.map_err(|e| err(code, e.to_string()))
    }
}
