//! App hosted `remote` tools and terminal shells over SSH; ssh-agent only (`clippy.toml` bans private key loaders).

mod audit;
mod hosts;
mod http;
mod known_hosts;
mod prompts;
mod service;
mod sftp;
mod ssh;

pub use audit::{Action, Audit, AuditRecord, Outcome};
pub use hosts::{AgentSocket, Endpoint, Host, HostLimits, HostRegistry, OpenSshCli, import_aliases, load};
pub use http::RemoteHttp;
pub use known_hosts::{KnownKey, fingerprint, host_name};
pub use prompts::{Approval, ApprovalRequest, HostKeyChange, HostKeyPrompt, Prompt, PromptQueue, PromptView};
pub use service::{REMOTE_BASH, REMOTE_FILE, RemoteService, RemoteServiceConfig, SERVER_NAME, TERMINAL_SESSION, tools};
pub use ssh::{Shell, ShellRead, ShellReader, ShellWriter};
