mod platform;
pub mod bridge;
pub mod import;
mod manager;
mod loa_bridge;
pub use loa_bridge::run_loa_bridge;
mod registry;
pub mod lsp;
mod serve;
mod spec;
mod surfaces;

pub use manager::{Backoff, Event, Manager, Options, ServerView, Status, ToolView, surface_uri};
pub use registry::{Registry, session_disabled_tools};
pub use serve::{image, HttpHost, HttpServer, ToolServer, host_tools, to_output};
pub use spec::{ServerSpec, http, parse_command, parse_header, validate_name};

pub use rmcp::model;

pub fn run_bridge_command<I: Iterator<Item = String>, F: Future<Output = std::process::ExitCode>>(
    command: &str, args: I, run_omp: impl FnOnce(I) -> F,
) -> std::process::ExitCode {
    use std::process::ExitCode;

    if command == "lsp-bridge" {
        return match lsp::bridge() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("lsp-bridge: {error}", error = error.message);
                ExitCode::FAILURE
            }
        };
    }
    if !matches!(command, "omp-bridge" | "mcp-bridge") {
        eprintln!("usage: omgui-bridge <omp-bridge|mcp-bridge|lsp-bridge> [args...]");
        return ExitCode::FAILURE;
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("bridge: can't start the async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    if command == "omp-bridge" {
        return runtime.block_on(run_omp(args));
    }
    match runtime.block_on(run_loa_bridge()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mcp-bridge: {error}", error = error.message);
            ExitCode::FAILURE
        }
    }
}

pub type Filter = dyn Fn(&str, &str) -> bool + Send + Sync;

pub fn allow_all(_: &str, _: &str) -> bool {
    true
}

pub use tokio_util::sync::CancellationToken;
