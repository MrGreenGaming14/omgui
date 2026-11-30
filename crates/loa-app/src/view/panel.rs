//! An app tool as the Tools page lists it.

use loa_contracts::tools::ToolSpec;
use loa_sandbox::ProviderStatus;

/// A tool as listed: a name, what it does, and readiness details (one per sandbox provider).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    pub details: Vec<ProviderStatus>,
}

impl ToolInfo {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self { name: name.into(), description: description.into(), details: Vec::new() }
    }
}

impl From<&ToolSpec> for ToolInfo {
    fn from(spec: &ToolSpec) -> Self { Self::new(spec.name.clone(), spec.description.clone()) }
}
