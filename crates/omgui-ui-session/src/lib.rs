//! The agent conversation feature: sessions, the chat tile and pending decisions, on top of the GUI core.
//! Nothing here names another feature module; upcalls go through [`hooks::Hooks`].

pub use omgui_ui_core::{app, commands, kit, services, shell, watch};

pub mod chat;
pub mod decisions;
pub mod harness;
pub mod hooks;
pub mod sessions;
