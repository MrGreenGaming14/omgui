//! `sandbox_task`: a worker session whose commands run in a sandbox while its model calls stay on the host.
//! [`proto`] is all the stub needs; everything else is behind feature `host`.

pub mod proto;

#[cfg(feature = "host")]
mod client;
#[cfg(feature = "host")]
pub mod isolation;
#[cfg(feature = "host")]
mod provider;
#[cfg(feature = "host")]
mod sync;
#[cfg(feature = "host")]
mod task;
#[cfg(feature = "vm")]
mod vm;

#[cfg(feature = "host")]
pub use client::{ExecOutput, StubClient};
#[cfg(feature = "host")]
pub use provider::{Availability, Channel, Machine, PROTOCOL, PeerLink, ProviderStatus, Sandbox, SandboxKind, SandboxOptions, SandboxSpec, WorkspaceMode, serve_stub, start};
#[cfg(feature = "host")]
pub use sync::{copy_in, copy_out};
#[cfg(feature = "host")]
pub use task::{OpenJournal, RunEntry, RunLog, RunState, SandboxConfig, SandboxEvent, SandboxRun, SandboxService, SandboxTaskResult, TOOL};
