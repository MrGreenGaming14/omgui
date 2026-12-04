//! The agent conversation feature: sessions, the chat tile and pending decisions, on top of the GUI core.
//! Nothing here names another feature module; upcalls go through [`hooks::Hooks`].


pub mod chat;
pub mod decisions;
pub mod harness;
pub mod hooks;
pub mod sessions;
