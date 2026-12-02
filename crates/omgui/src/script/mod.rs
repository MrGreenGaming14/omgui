//! Compilation, action collection and execution for scriptable buttons.

pub use api::{Action, Context, Program, compile};
pub use runtime::{Msg, State, context_changed, is_shell_running, run, update};
pub(crate) use runtime::{current_session_attempt, in_transition, session_cancelled, session_started, session_starting, transition_failed};

mod api;
mod process;
mod runtime;
mod steps;

#[cfg(test)]
mod tests;
