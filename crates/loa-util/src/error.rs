//! The workspace's one error type: a code plus a human message. Detail that used to live in
//! per-crate error variants (paths, offsets, sequence numbers) goes in `msg`.

use std::fmt;

/// What kind of failure an [`Error`] is; callers branch on this, never on `msg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Errc {
    #[default]
    Unknown,
    /// Bad input from a caller or a config file.
    InvalidArgument,
    /// Malformed text or bytes.
    Parse,
    /// OS or network failure.
    Io,
    NotFound,
    AlreadyExists,
    /// OS permission, grant or trust refusal.
    PermissionDenied,
    Timeout,
    Cancelled,
    /// An optional operation the implementation does not offer.
    Unsupported,
    /// A bug: an invariant broke.
    Internal,
    /// The resource is mid-operation (turn running, SQLite busy).
    Busy,
    /// Held by another process (journal lock, db lock).
    Locked,
    /// The channel, session or process is already gone.
    Closed,
    /// Concurrent modification or constraint violation.
    Conflict,
    /// Persisted data fails validation.
    Corrupt,
    /// A peer or child spoke its wire protocol wrongly.
    Protocol,
    /// The remote side answered with a refusal.
    Rejected,
    /// Sign-in required or credentials invalid.
    Auth,
}

/// A failure: `code` to branch on, `msg` for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub code: Errc,
    pub msg: String,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn new(code: Errc, msg: impl Into<String>) -> Self {
        Self { code, msg: msg.into() }
    }
}

/// `return fail(Errc::Io, format!("reading {}", path.display()));`
pub fn fail<T>(code: Errc, msg: impl Into<String>) -> Result<T> {
    Err(Error::new(code, msg))
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind as K;
        let code = match e.kind() {
            K::NotFound => Errc::NotFound,
            K::AlreadyExists => Errc::AlreadyExists,
            K::PermissionDenied => Errc::PermissionDenied,
            K::TimedOut => Errc::Timeout,
            K::InvalidInput => Errc::InvalidArgument,
            K::InvalidData | K::UnexpectedEof => Errc::Parse,
            K::Unsupported => Errc::Unsupported,
            K::BrokenPipe | K::ConnectionReset | K::ConnectionAborted | K::NotConnected => Errc::Closed,
            _ => Errc::Io,
        };
        Self::new(code, e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        let code = if e.is_io() { Errc::Io } else { Errc::Parse };
        Self::new(code, e.to_string())
    }
}

impl From<tokio::task::JoinError> for Error {
    fn from(e: tokio::task::JoinError) -> Self {
        Self::new(if e.is_cancelled() { Errc::Cancelled } else { Errc::Internal }, e.to_string())
    }
}

/// Adds a prefix naming what was being done: `.context("opening journal")?` gives
/// `"opening journal: <msg>"` and keeps the code.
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
    Error { code: e.code, msg: format!("{what}: {}", e.msg) }
}
