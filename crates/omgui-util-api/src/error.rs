use serde::{Deserialize, Serialize};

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
