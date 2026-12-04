//! The terminal feature: local and remote shell tabs. Upcalls go through [`hooks::Hooks`].

pub use omgui_ui_core::{app, kit, shell};

pub mod hooks;
pub mod terminal;
