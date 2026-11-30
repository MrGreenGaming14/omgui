//! MCP client (server registry, supervisor, config import), [`ToolSpec`](loa_contracts::tools::ToolSpec) serving,
//! and the omp tools bridge.

pub mod bridge;
pub mod import;
mod manager;
mod registry;
mod serve;
mod spec;

pub use manager::{Backoff, Event, Manager, Options, ServerView, Status, ToolView, surface_uri};
pub use registry::{Registry, from_session_spec, session_disabled_tools, session_spec, transport};
pub use serve::{ToolServer, host_tools, to_output};
pub use spec::{HttpSpec, ServerSpec, StdioSpec, Transport, parse_header, validate_name};

/// MCP protocol types returned by the client: tools, call results, resources.
pub use rmcp::model;

/// Whether `(server, tool)` may be listed and called: a project's toggles, or a peer's grant.
pub type Filter = dyn Fn(&str, &str) -> bool + Send + Sync;

/// The [`Filter`] that lets every tool through.
pub fn allow_all(_: &str, _: &str) -> bool {
    true
}
