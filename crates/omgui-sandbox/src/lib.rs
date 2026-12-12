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
pub use sync::{copy_in, copy_out, Manifest};
#[cfg(feature = "host")]
pub use omgui_contracts_base::tools::CallCtx;
#[cfg(feature = "host")]
pub use task::{Admission, Approvals, Cancel, CancelTrigger, Observer, OpenJournal, RunEntry, RunLog, RunState, SandboxEvent, SandboxRun, SandboxService, SandboxTaskResult, TOOL};
