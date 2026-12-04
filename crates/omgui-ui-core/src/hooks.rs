//! What the root app plugs into the core: registered in the [`App`] state map right after [`App::new`].

use crate::app::App;
use crate::commands::Command;

pub struct Hooks {
    /// Re-reads the settings file after an outside edit and pushes it into every feature.
    pub sync_config: fn(&mut App),
    /// Every module's command table; the first is the root's own.
    pub commands: &'static [&'static [Command]],
}
