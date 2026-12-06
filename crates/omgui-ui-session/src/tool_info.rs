//! A tool listed on the tools page, and the names of the sandbox providers its statuses report.

use omgui_sandbox::{ProviderStatus, SandboxKind};

/// A tool row in the tools page; sandbox contributes its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolInfo { pub name: String, pub description: String, pub details: Vec<ProviderStatus> }
impl ToolInfo { pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self { Self { name: name.into(), description: description.into(), details: Vec::new() } } }

pub const PROVIDERS: [(SandboxKind, &str); 6] = [(SandboxKind::Local, "Local"), (SandboxKind::Docker, "Docker"), (SandboxKind::Firecracker, "Firecracker"), (SandboxKind::Vm, "VM (qemu)"), (SandboxKind::Ssh, "SSH host"), (SandboxKind::Peer, "Peer")];
pub fn kind_label(kind: SandboxKind) -> &'static str { PROVIDERS.iter().find(|(k, _)| *k == kind).map_or("", |(_, name)| name) }
