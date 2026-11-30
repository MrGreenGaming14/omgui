//! Desktop application wiring: the components own presentation state while the
//! adapters own execution and the session DOM, persisted in its journal,
//! remains the source of truth.

pub mod adapters;
pub mod app;
pub mod area;
pub mod areas;
pub mod kit;
pub mod panel;
pub mod projection;
pub mod runtime;
pub mod services;
pub mod session;
pub mod settings;
pub mod shell;
pub mod surface;
pub mod terminal;
pub mod view;
pub mod watch;

#[cfg(test)]
mod testing;
