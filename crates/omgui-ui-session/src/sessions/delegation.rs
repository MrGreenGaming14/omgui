//! A delegated child's result delivery, shared between a send to the child and the tools feature that tracks it.

use std::sync::{Arc, Mutex};

use omgui_ui_core::app::App;

/// Whether a delegated child's finished result still has to wake its parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery { Waiting, Wake, Acknowledged }

/// A send to a delegated child; it holds the delivery of the turn it opens, if any.
#[derive(Clone, Debug)]
pub struct DelegatedSend(pub Option<Arc<Mutex<Delivery>>>);

impl DelegatedSend {
    /// The send to a live delegated child `id`; `None` when `id` isn't one.
    pub fn begin(app: &mut App, id: &str) -> Option<Self> { (crate::hooks::delegation(app).begin_send)(app, id) }

    /// Whether this send opened the child's current turn.
    pub fn opens_current_turn(&self, app: &App, id: &str) -> bool { (crate::hooks::delegation(app).opens_current_turn)(self, app, id) }
}
