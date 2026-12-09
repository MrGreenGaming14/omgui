//! Desktop ground: dispatches image decodes and layers the kit ground under the app's content.

use std::hash::{Hash, Hasher};

use iced::{Element, Task};
use omgui_ui_core::app::{App, FeatureMsg, Message};
use omgui_ui_kit::ground::{Mode, Outcome, State, decode};
use omgui_ui_kit::theme::tokens;

/// Registers the ground state before the desktop is viewed or updated.
pub fn install(app: &mut App) { app.insert_state(State::default()); }

/// Reaches the ground state in [`App`].
pub trait StateAccess {
    fn ground(&self) -> &State;
    fn ground_mut(&mut self) -> &mut State;
}

impl StateAccess for App {
    fn ground(&self) -> &State { self.state() }
    fn ground_mut(&mut self) -> &mut State { self.state_mut() }
}

#[derive(Clone, Debug)]
enum Msg {
    Decoded(u64, Outcome),
}

impl FeatureMsg for Msg {
    fn update(self, app: &mut App) -> Task<Message> {
        let Msg::Decoded(ticket, outcome) = self;
        if let Some(notice) = app.ground_mut().finish(ticket, outcome) { app.add_notice(notice); }
        if let Some(notice) = app.ground_mut().analyze(&tokens()) { app.add_notice(notice); }
        Task::none()
    }
}

/// Called from the 500 ms profile tick: drains icon notices, starts a decode when the active image
/// (path or mtime) changed and refreshes the contrast verdict.
pub fn sync(app: &mut App) -> Task<Message> {
    let t = tokens();
    for notice in omgui_ui_kit::icons::icon_notices() { app.add_notice(notice); }
    let wanted = t.active_ground().and_then(|g| g.image.clone()).map(|path| {
        let stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        (path, stamp)
    });
    let task = match app.ground_mut().request(wanted) {
        Some((ticket, path)) => Task::perform(
            async move { tokio::task::spawn_blocking(move || decode(&path)).await.unwrap_or_else(|e| Err(format!("Theme: ground image decode failed: {e}"))) },
            move |outcome| Message::from(Msg::Decoded(ticket, outcome)),
        ),
        None => Task::none(),
    };
    if let Some(notice) = app.ground_mut().analyze(&t) { app.add_notice(notice); }
    task
}

/// Wraps `content` with the ground. With `attach = tile`, only `color.ground` is drawn here.
/// Returns `content` unchanged when there is no active ground.
pub fn layer<'a, M: 'a>(app: &'a App, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    app.ground().wrap(&tokens(), Mode::Root, content)
}

/// Wraps a detached tab window (one tile) with the full ground, whatever `attach` is.
pub fn detached<'a, M: 'a>(app: &'a App, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    app.ground().wrap(&tokens(), Mode::Detached, content)
}

/// Wraps one pane body with the ground for `attach = tile`; unchanged for `attach = window` or no ground.
pub fn tile<'a, M: 'a>(app: &'a App, pane: impl Hash, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pane.hash(&mut hasher);
    app.ground().wrap(&tokens(), Mode::Tile(hasher.finish()), content)
}

/// Whether [`layer`] wraps its content right now.
pub fn active(_app: &App) -> bool { tokens().active_ground().is_some() }
