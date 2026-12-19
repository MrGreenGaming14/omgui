pub mod sandbox;
pub mod session_tools;
pub mod tools;

use crate::runtime::Lease;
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
impl omgui_napi::Resource for tools::Runtime {
    fn order() -> omgui_napi::Shutdown { omgui_napi::Shutdown::Tools }

    async fn shutdown(&self) -> napi::Result<()> {
        self.close().await;
        Ok(())
    }
}
