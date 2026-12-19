#[derive(Clone, Debug, PartialEq)]
pub struct QuotaLimit {
    pub label: String,
    pub window: &'static str,
    pub fraction: f32,
    pub resets_at: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum LiveUsageError {
    #[error("Reading usage from agy timed out.")]
    Timeout,
    #[error("Could not read usage from agy: {0}")]
    Read(String),
}
