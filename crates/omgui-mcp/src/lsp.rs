//! A harness supplies its own LSP connection. The broker multiplexes requests above
//! that connection: OMP's daemon leases one server to only one tunnel at a time.
use futures::future::BoxFuture;
use omgui_util::error::Result;
use serde_json::Value;
use std::path::Path;

mod omp;
pub use omp::OmpLspMux;
pub(crate) use omp::Tunnel;

pub trait LspMuxStrategy: Send + Sync {
    fn harness(&self) -> &'static str;
    /// One strategy instance fixes the server, environment and initialization policy.
    /// Each pool belongs to exactly one such instance. Never fall back to a private LSP.
    fn acquire<'a>(&'a self, root: &'a Path) -> BoxFuture<'a, Result<Box<dyn LspConnection>>>;
}

/// Dropping a connection releases its native lease, including on cancellation and shutdown.
pub trait LspConnection: Send + Sync {
    fn healthy(&self) -> bool;
    fn symbols<'a>(&'a self, file: &'a Path) -> BoxFuture<'a, Result<Value>>;
}
