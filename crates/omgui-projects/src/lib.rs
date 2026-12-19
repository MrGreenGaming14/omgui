mod platform;
mod context;
mod digest;
pub mod model;
mod service;
mod sessions;
mod settings;
mod tools;
#[cfg(test)]
mod tests;

pub use context::project_context;
pub use digest::RebuildOutcome;
pub use service::{LINKS_DIR, ProjectService, ProjectSummary};
pub use sessions::LiveSessions;
pub use settings::FileSettingsStore;
pub use tools::{PROJECT_READ, PROJECT_SEARCH, transcript_page};

pub type Summarizers = std::sync::Arc<dyn Fn(Option<&str>) -> (omgui_contracts_base::Summarize, Option<String>) + Send + Sync>;
