#[derive(Clone, Debug, PartialEq)]
pub struct QuotaLimit {
    pub label: String,
    pub window: &'static str,
    pub fraction: f32,
    pub resets_at: Option<i64>,
}

#[derive(Debug)]
pub enum LiveUsageError {
    Timeout,
    Read(String),
}

impl std::fmt::Display for LiveUsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => f.write_str("Reading usage from agy timed out."),
            Self::Read(message) => write!(f, "Could not read usage from agy: {message}"),
        }
    }
}

impl std::error::Error for LiveUsageError {}
