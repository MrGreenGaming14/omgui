use super::catalog::Catalog;
use super::mcp_surface::McpSurface;
use super::{Listed, Origin};
use crate::stream::Surface;
use omgui_base_api::surface::SurfaceInfo;
use omgui_tools_api::mcp::McpClient;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(super) struct McpBackend {
    declared: Mutex<BTreeMap<String, Vec<SurfaceInfo>>>,
    manager: Mutex<Option<Arc<dyn McpClient>>>,
}

impl McpBackend {
    pub(super) async fn refresh_declared(&self, manager: Arc<dyn McpClient>) -> Vec<(String, String)> {
        *self.manager.locked() = Some(manager.clone());
        let (mut declared, mut failed) = (BTreeMap::new(), Vec::new());
        for name in manager.running_servers() {
            match manager.declared(&name).await {
                Ok(infos) => {
                    if !infos.is_empty() {
                        declared.insert(name, infos);
                    }
                }
                Err(error) => failed.push((name, error.to_string())),
            }
        }
        *self.declared.locked() = declared;
        failed
    }
}

#[async_trait::async_trait]
impl Catalog for McpBackend {
    fn list(&self, into: &mut Vec<Listed>) {
        let declared = self.declared.locked();
        for (server, infos) in declared.iter() {
            into.extend(infos.iter().map(|info| Listed {
                info: info.clone(),
                origin: Origin::Mcp(server.clone()),
                open: false,
                owner: None,
            }));
        }
    }

    async fn open(&self, server: &str, info: SurfaceInfo) -> Result<Arc<dyn Surface>> {
        let manager = self.manager.locked().clone();
        let manager = manager.ok_or_else(|| omgui_util_api::error::err(Errc::Closed, "the MCP servers aren't connected"))?;
        Ok(Arc::new(McpSurface::new(manager, server.to_owned(), info)))
    }
}
