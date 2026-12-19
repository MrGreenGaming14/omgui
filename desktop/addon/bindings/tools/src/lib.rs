pub mod sandbox;
pub mod session_tools;
pub mod tools;

use omgui_node_runtime::Lease;
use std::sync::Arc;

pub trait Tools {
    fn tools(&self) -> Arc<tools::Runtime>;
}

impl Tools for Lease {
    fn tools(&self) -> Arc<tools::Runtime> {
        self.state().resource()
    }
}

#[async_trait::async_trait]
impl omgui_node_workspace::Resource for tools::Runtime {
    fn order() -> omgui_node_workspace::Shutdown { omgui_node_workspace::Shutdown::Tools }

    async fn shutdown(&self) -> napi::Result<()> {
        self.close().await;
        Ok(())
    }
}

#[cfg(test)]
use omgui_app_node as _;
