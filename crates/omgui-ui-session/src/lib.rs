//! The agent session layer on top of the GUI core: sessions, harness settings and the session hooks.
//! Nothing here names another feature module; upcalls go through [`hooks::Hooks`].

pub mod harness;
pub mod decision;
pub mod hooks;
pub mod sessions;
pub mod tool_info;
