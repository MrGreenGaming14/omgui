//! Compilation, action collection and execution for scriptable buttons.

pub use omgui_button_script::{Action, Context, Program, compile, tile_digest};
pub use runtime::{Msg, State, close_overlay, context_changed, is_shell_running, run, update};
pub use runtime::{
    cancel_pending, current_session_attempt, in_transition, pending, program_replaced,
    session_cancelled, session_started, session_starting, transition_failed,
};
pub(crate) use omgui_button_script::{is_nested_button, resolve_script_file};
pub(crate) use runtime::{approved, check_command, context, dispatch};

mod runtime;

/// The shell runner lives in the shared, Iced-free crate but the feature
/// keeps its existing local path.
pub(crate) mod process {
    pub(crate) use omgui_button_script::{run, shell};
}
