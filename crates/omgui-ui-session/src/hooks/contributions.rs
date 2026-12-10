//! What features add to a starting session and to an outgoing prompt, in the order they run.

use omgui_bus::SessionId;
use omgui_contracts_base::tools::ToolSpec;
use omgui_contracts_harness::{Prompt, SessionConfig};

use omgui_ui_core::app::App;
use crate::sessions::Target;

pub struct Contributions {
    /// One-shot workspace or composer selections, applied before persisted defaults.
    pub selection: &'static [fn(&App, &mut SessionConfig, &Target<'_>)],
    /// Adds a feature's settings to a starting session's config.
    pub config: &'static [fn(&App, &mut SessionConfig, &Target<'_>)],
    /// A feature's host tools for a starting session, given the config before them.
    pub host_tools: &'static [fn(&App, &SessionConfig, &Target<'_>) -> Vec<ToolSpec>],
    /// Adjusts an outgoing prompt before the session's own adjustments.
    pub before_send: &'static [fn(&mut App, &SessionId, &mut Prompt)],
}

pub fn contributions(app: &App) -> &'static Contributions { super::capability(app) }
