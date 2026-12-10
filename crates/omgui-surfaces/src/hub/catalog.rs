use super::{Listed, Origin};
use crate::vnc::RfbServer;
use async_trait::async_trait;
use omgui_contracts_base::surface::{Surface, SurfaceInfo};
use omgui_util::error::Result;
use std::sync::Arc;

/// Backends whose surfaces can be discovered before they are opened.
#[async_trait]
pub(super) trait Catalog: Sync {
    fn list(&self, into: &mut Vec<Listed>);
    async fn open(&self, server: &str, info: SurfaceInfo) -> Result<Arc<dyn Surface>>;
}

#[async_trait]
impl Catalog for RfbServer {
    fn list(&self, into: &mut Vec<Listed>) {
        into.extend(self.list().into_iter().map(|info| Listed { info, origin: Origin::Vm, open: false, owner: None }));
    }

    async fn open(&self, _server: &str, info: SurfaceInfo) -> Result<Arc<dyn Surface>> {
        Ok(self.open(&info.uri).await?)
    }
}
