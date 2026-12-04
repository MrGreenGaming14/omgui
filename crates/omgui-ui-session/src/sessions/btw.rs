//! Whether a side question (`/btw`) can go to the active session.

use omgui_bus::SessionId;
use omgui_contracts::harness::Feature;

use omgui_ui_core::app::App;
use crate::sessions::StateAccess as _;

pub fn available(app: &App) -> bool {
    app.sessions().active().is_some_and(|session| {
        session.is_local() && session.events.is_some() && session.harness.as_ref().is_some_and(|harness| app.services.harnesses.has(harness.harness(), Feature::SessionExtras))
    })
}

pub fn blocked_start(app: &mut App, session: Option<&SessionId>, text: &str) -> bool {
    let Some(rest) = text.trim().strip_prefix("/btw") else { return false };
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) { return false }
    let Some(session) = session.and_then(|id| app.sessions().get(id.as_str())) else { return false };
    let dormant = session.harness.is_none() && session.is_local() && session.harness_id().is_some_and(|harness| app.services.harnesses.has(harness, Feature::SessionExtras));
    if !dormant { return false }
    app.notify("Send a message first to start this session");
    true
}
