//! The tools feature: built-in tools, MCP servers, remote hosts, plugins and agent interop (delegation).
//! Upcalls to features above it go through [`hooks::Hooks`].

pub use omgui_ui_session::{app, chat, commands, decisions, harness, kit, sessions, shell, watch};
pub use omgui_ui_sandbox::sandbox;
pub use omgui_ui_terminal::terminal;

pub mod hooks;
pub mod tools;
