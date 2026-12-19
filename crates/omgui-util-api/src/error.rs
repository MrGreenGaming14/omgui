use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Errc {
    #[default]
    Unknown,
    InvalidArgument,
    Parse,
    Io,
    NotFound,
    AlreadyExists,
    PermissionDenied,
    Timeout,
    Cancelled,
    Unsupported,
    Internal,
    Busy,
    Locked,
    Closed,
    Conflict,
    Corrupt,
    Protocol,
    Rejected,
    Auth,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Error {
    pub code: Errc,
    pub message: String,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self {
            code: match e.kind() {
                std::io::ErrorKind::NotFound => Errc::NotFound,
                std::io::ErrorKind::AlreadyExists => Errc::AlreadyExists,
                std::io::ErrorKind::PermissionDenied => Errc::PermissionDenied,
                std::io::ErrorKind::TimedOut => Errc::Timeout,
                std::io::ErrorKind::InvalidInput => Errc::InvalidArgument,
                std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof => Errc::Parse,
                std::io::ErrorKind::Unsupported => Errc::Unsupported,
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::NotConnected => Errc::Closed,
                _ => Errc::Io,
            },
            message: e.to_string(),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self {
            code: match e.classify() {
                serde_json::error::Category::Io => Errc::Io,
                _ => Errc::Parse,
            },
            message: e.to_string(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.message) }
}

impl std::error::Error for Error {}

pub fn err(code: Errc, message: impl Into<String>) -> Error {
    Error { code, message: message.into() }
}

pub fn fail<T>(code: Errc, message: impl Into<String>) -> Result<T> {
    Err(err(code, message))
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
