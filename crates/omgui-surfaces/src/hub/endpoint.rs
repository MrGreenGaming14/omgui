use crate::hub::mcp_surface::SurfaceMeta;
use crate::hub::{SurfaceHub, tools};
use base64::Engine;
use omgui_contracts::harness::McpServerSpec;
use omgui_contracts::surface::{SurfaceInfo, SurfaceMode, SurfaceUri};
use omgui_contracts::tools::CallCtx;
use omgui_mcp::{HttpHost, ToolServer};
use omgui_util::error::{Error, Result};
use rmcp::RoleServer;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ErrorData, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use serde_json::{Value, json};
use std::sync::Arc;

pub const SERVER_PREFIX: &str = "surface-";

const SERVERS: [&str; 3] = [crate::browser::SERVER_NAME, crate::docs::SERVER_NAME, crate::vnc::SERVER_NAME];

fn resource(info: &SurfaceInfo) -> Value {
    let meta = SurfaceMeta { width: info.width, height: info.height, mode: info.mode.as_str().to_owned() };
    let mut resource = json!({ "uri": info.uri.as_str(), "name": info.name, "_meta": { crate::hub::mcp_surface::META_KEY: meta } });
    if let Some(mime) = &info.mime {
        resource["mimeType"] = json!(mime);
    }
    resource
}

#[derive(Clone)]
struct Scoped {
    tools: ToolServer,
    hub: Arc<SurfaceHub>,
    scope: &'static str,
}

impl ServerHandler for Scoped {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
    }

    async fn list_tools(&self, r: Option<PaginatedRequestParams>, c: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        self.tools.list_tools(r, c).await
    }

    async fn call_tool(&self, r: CallToolRequestParams, c: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        self.tools.call_tool(r, c).await
    }

    async fn list_resources(&self, _: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>) -> Result<ListResourcesResult, ErrorData> {
        let listed = self.hub.list().await;
        let ours = listed.iter().filter(|l| l.info.uri.server() == self.scope);
        let resources = ours.filter_map(|l| serde_json::from_value::<Resource>(resource(&l.info)).ok());
        Ok(ListResourcesResult::with_all_items(resources.collect()))
    }

    async fn read_resource(&self, request: ReadResourceRequestParams, _: RequestContext<RoleServer>) -> Result<ReadResourceResponse, ErrorData> {
        let not_found = || ErrorData::resource_not_found(request.uri.clone(), None);
        let uri: SurfaceUri = request.uri.parse().map_err(|_| not_found())?;
        if uri.server() != self.scope {
            return Err(not_found());
        }
        let opened = self.hub.open(&uri).await.map_err(|_| not_found())?;
        let failed = |e: Error| ErrorData::internal_error(e.msg, None);
        let (mime, data) = match opened.info.mode {
            SurfaceMode::Document => {
                let document = opened.surface.document().await.map_err(failed)?;
                (document.mime, document.data)
            }
            SurfaceMode::Pixel => ("image/png".to_owned(), opened.surface.screenshot().await.map_err(failed)?),
        };
        let blob = base64::engine::general_purpose::STANDARD.encode(&data);
        let contents = ResourceContents::BlobResourceContents { uri: request.uri, mime_type: Some(mime), blob, meta: None };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}

pub struct McpEndpoint {
    host: HttpHost,
    token: String,
}

impl McpEndpoint {
    pub async fn start(hub: Arc<SurfaceHub>) -> Result<Self> {
        let routes = SERVERS.iter().map(|&scope| {
            let tools = ToolServer::new(tools::scoped(&hub, Some(scope)), &format!("{SERVER_PREFIX}{scope}"));
            (scope.to_owned(), Scoped { tools, hub: hub.clone(), scope })
        });
        let host = HttpHost::start(routes.collect()).await?;
        let token = host.token(CallCtx::default());
        Ok(Self { host, token })
    }

    pub fn url(&self, server: &str) -> String {
        self.host.url(server)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn specs(&self) -> Vec<McpServerSpec> {
        SERVERS.iter().map(|server| self.host.spec(&format!("{SERVER_PREFIX}{server}"), server, &self.token)).collect()
    }
}
