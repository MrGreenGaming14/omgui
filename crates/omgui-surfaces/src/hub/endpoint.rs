use crate::hub::{SurfaceHub, tools, visible_to};
use crate::not_found;
use bytes::Bytes;
use omgui_account_api::McpServerSpec;
use omgui_base_api::surface::{SurfaceInfo, SurfaceUri};
use omgui_core_api::SurfaceMode;
use omgui_tools_api::CallCtx;
use omgui_tools_api::mcp::{McpHost, McpServer, Reply, Route, SurfaceResources};
use omgui_util_api::LockExt;
use omgui_util_api::error::Result;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub const SERVER_PREFIX: &str = "surface-";

const SERVERS: [&str; 3] = [crate::browser::SERVER_NAME, crate::docs::SERVER_NAME, crate::vnc::SERVER_NAME];

struct Scoped {
    hub: Arc<SurfaceHub>,
    scope: &'static str,
}

impl SurfaceResources for Scoped {
    fn list<'a>(&'a self, owner: Option<&'a str>) -> Reply<'a, Vec<SurfaceInfo>> {
        Box::pin(async move {
            self.hub.list().await.into_iter()
                .filter(|l| l.info.uri.server() == self.scope && visible_to(l.owner.as_deref(), owner))
                .map(|l| l.info)
                .collect()
        })
    }

    fn read<'a>(&'a self, uri: SurfaceUri, owner: Option<&'a str>) -> Reply<'a, Result<(String, Bytes)>> {
        Box::pin(async move {
            if uri.server() != self.scope {
                return Err(not_found(&uri));
            }
            let opened = self.hub.open(&uri, owner.map(str::to_owned)).await.map_err(|_| not_found(&uri))?;
            if !visible_to(opened.owner.as_deref(), owner) {
                return Err(not_found(&uri));
            }
            match opened.info.mode {
                SurfaceMode::Document => {
                    let document = opened.surface.document().await?;
                    Ok((document.mime, document.data))
                }
                SurfaceMode::Pixel => Ok(("image/png".to_owned(), opened.surface.screenshot().await?)),
            }
        })
    }
}

pub struct McpEndpoint {
    host: Box<dyn McpHost>,
    token: String,
    tokens: Mutex<HashMap<String, String>>,
}

impl McpEndpoint {
    pub async fn start(hub: Arc<SurfaceHub>, server: impl McpServer) -> Result<Self> {
        let routes = SERVERS.into_iter().map(|scope| Route {
            path: scope,
            name: format!("{SERVER_PREFIX}{scope}"),
            instructions: None,
            tools: tools::scoped(&hub, Some(scope)),
            resources: Some(Arc::new(Scoped { hub: hub.clone(), scope })),
        });
        let host = server.start(routes.collect()).await?;
        let token = host.token(CallCtx::default());
        Ok(Self { host, token, tokens: Mutex::default() })
    }

    pub fn url(&self, server: &str) -> String {
        self.host.url(server)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn specs(&self, owner: Option<&str>) -> Vec<McpServerSpec> {
        let token = match owner.filter(|s| !s.is_empty()) {
            None => self.token.clone(),
            Some(owner) => self
                .tokens
                .locked()
                .entry(owner.to_owned())
                .or_insert_with(|| self.host.token(CallCtx { session_id: owner.to_owned(), ..Default::default() }))
                .clone(),
        };
        SERVERS.iter().map(|server| self.host.spec(&format!("{SERVER_PREFIX}{server}"), server, &token)).collect()
    }
}
