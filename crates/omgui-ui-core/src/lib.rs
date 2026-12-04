//! The GUI core: the app shell state, message routing, services, commands and the hooks features plug into.
//! Nothing here names a feature module.

pub use omgui_ui_kit as kit;

pub mod app;
pub mod commands;
pub mod hooks;
pub mod services;
pub mod shell;
pub mod watch;
