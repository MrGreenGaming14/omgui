//! Profile button steps and Rhai scripts: compilation, action collection and the
//! local shell runner.
//!
//! This crate has no UI dependency so the Iced app and the Electron host compile
//! and evaluate a button with exactly the same code.

mod api;
mod process;
mod steps;

pub use api::{Action, Context, MAX_ACTIONS, Program, UNARY_ACTIONS, compile, tile_digest};
pub use process::{TIMEOUT, run, run_cancellable, shell};
pub use steps::{is_nested_button, parse_step, resolve_script_file};

#[cfg(test)]
mod tests;
