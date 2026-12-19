use super::{Listed, Origin};
use crate::vnc::RfbServer;
use async_trait::async_trait;
use omgui_surface_stream::Surface;
use omgui_base_api::surface::SurfaceInfo;
use omgui_util_api::error::Result;
use std::sync::Arc;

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
