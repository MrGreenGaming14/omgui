use omgui_core_api::Dom;
use std::sync::Arc;

/// Access to the local journals that may be shared with peers.
pub trait SharedSessions<Store, Writer>: Send + Sync {
    fn store(&self) -> &Store;
    fn live_writer(&self, id: &str) -> Option<Arc<Writer>>;
    fn open_writer(&self, id: &str) -> Option<Arc<Writer>>;
    fn load(&self, id: &str) -> Option<Arc<Dom>>;
}
