use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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

pub trait OrCode<T> {
    fn or_code(self, code: Errc) -> Result<T>;
}

impl<T, E: fmt::Display> OrCode<T> for std::result::Result<T, E> {
    fn or_code(self, code: Errc) -> Result<T> {
        self.map_err(|e| Error::new(code, e.to_string()))
    }
}
