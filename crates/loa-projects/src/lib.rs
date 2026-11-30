//! Projects: CRUD, `.omgui` links, session digests, project context and the `project_search`/`project_read` tools.

mod context;
mod digest;
mod service;
mod sessions;
mod settings;
mod tools;
#[cfg(test)]
mod tests;

pub use digest::RebuildOutcome;
pub use service::{LINKS_DIR, ProjectService, ProjectSummary};
pub use sessions::LiveSessions;
pub use settings::FileSettingsStore;
pub use tools::{PROJECT_READ, PROJECT_SEARCH};

/// Picks the summarizer for a model or role (`None`: the default) and the model name recorded as `<digest model>`.
pub type Summarizers = std::sync::Arc<dyn Fn(Option<&str>) -> (loa_contracts::Summarize, Option<String>) + Send + Sync>;
