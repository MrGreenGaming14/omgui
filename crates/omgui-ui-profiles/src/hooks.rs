//! What the root app plugs into the profiles feature: registered in the [`App`] state map by the root.

use omgui_ui_core::app::App;

pub struct Hooks {
    /// Drops the button editor's drafts after the profile's buttons changed.
    pub reset_buttons: fn(&mut App),
    /// Drops the appearance editor's drafts after the profile's appearance changed.
    pub reset_appearance: fn(&mut App),
    /// Drops the appearance editor's unsaved color drafts after the theme changed.
    pub clear_appearance_drafts: fn(&mut App),
}

fn hooks(app: &App) -> &Hooks { app.state::<Hooks>() }

pub fn reset_buttons(app: &mut App) { let reset = hooks(app).reset_buttons; reset(app) }

pub fn reset_appearance(app: &mut App) { let reset = hooks(app).reset_appearance; reset(app) }

pub fn clear_appearance_drafts(app: &mut App) { let clear = hooks(app).clear_appearance_drafts; clear(app) }
