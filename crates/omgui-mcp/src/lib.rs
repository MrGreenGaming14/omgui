pub mod bridge;
pub mod import;
mod manager;
mod loa_bridge;
pub use loa_bridge::run_loa_bridge;
mod registry;
mod serve;
mod spec;

pub use manager::{Backoff, Event, Manager, Options, ServerView, Status, ToolView, surface_uri};
pub use registry::{Registry, session_disabled_tools};
pub use serve::{HttpHost, ToolServer, detached, host_tools, request_ctx, to_output};
pub use spec::{ServerSpec, http, parse_command, parse_header, validate_name};

pub use rmcp::model;

pub type Filter = dyn Fn(&str, &str) -> bool + Send + Sync;

pub fn allow_all(_: &str, _: &str) -> bool {
    true
}

pub use tokio_util::sync::CancellationToken;
