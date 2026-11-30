//! The desktop app: one struct per feature owning its state, over the libraries; the session DOM,
//! persisted in its journal, stays the source of truth.

pub mod adapters;
pub mod app;
pub mod area;
pub mod areas;
pub mod kit;
pub mod panel;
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
