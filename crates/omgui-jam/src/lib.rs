//! Jams (#781): a shared board per root session, saved agent graphs, and the pure scheduler that runs them.
//! No UI or harness access here; `omgui-app` drives the runtime.

pub mod board;
pub mod folder;
pub mod graph;
pub mod run;

/// Member id of the human user on every board.
pub const USER: &str = "user";
/// The channel every jam has, open to all members.
pub const MAIN: &str = "#main";
