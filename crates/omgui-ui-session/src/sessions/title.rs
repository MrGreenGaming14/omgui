use std::sync::{Arc, Weak};

use omgui_bus::SessionWriter;
use omgui_contracts::harness::HarnessSession;
use omgui_core::Value;

/// A rename in flight: the harness it was sent to and the offline-title marker it settles.
#[derive(Clone)]
pub struct Operation {
    pub binding: Weak<dyn HarnessSession>,
    pub pending: Option<(Arc<SessionWriter>, Value)>,
}
