use omgui_core_api::Dom;
use std::sync::Arc;

pub trait SharedSessions<Store, Writer>: Send + Sync {
    fn store(&self) -> &Store;
    fn live_writer(&self, id: &str) -> Option<Arc<Writer>>;
    fn open_writer(&self, id: &str) -> Option<Arc<Writer>>;
    fn load(&self, id: &str) -> Option<Arc<Dom>>;
}
