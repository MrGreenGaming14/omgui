use crate::docker::{self, Approve, Authorize};
use crate::hub::mcp_surface::SurfaceMeta;
use crate::hub::{SurfaceHub, tools};
use base64::Engine;
use omgui_contracts_account::McpServerSpec;
use omgui_contracts_base::surface::{SurfaceInfo, SurfaceMode, SurfaceUri};
use omgui_contracts_base::tools::CallCtx;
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
use omgui_util::LockExt;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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
    approval: Option<Approve>,
    authorize: Option<Authorize>,
}

impl Scoped {
    async fn check_access(&self, owner: Option<&str>, tool: &str) -> Result<(), ErrorData> {
        if let Some(authorize) = &self.authorize {
            let denied = |e: Error| ErrorData::invalid_request(e.msg, None);
            self.hub.check_docker_owner(owner).map_err(denied)?;
            authorize(owner.unwrap_or_default().to_owned(), tool.to_owned()).await.map_err(denied)?;
        }
        Ok(())
    }
}

impl ServerHandler for Scoped {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
    }

    async fn list_tools(&self, r: Option<PaginatedRequestParams>, c: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        self.tools.list_tools(r, c).await
    }

    async fn call_tool(&self, r: CallToolRequestParams, c: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        self.check_access(owner_of(&c), &r.name).await?;
        self.tools.call_tool(r, c).await
    }

    async fn list_resources(&self, _: Option<PaginatedRequestParams>, c: RequestContext<RoleServer>) -> Result<ListResourcesResult, ErrorData> {
        let owner = owner_of(&c);
        if self.scope == docker::SERVER_NAME {
            self.check_access(owner, "surface_list").await?;
            self.hub.refresh_docker().await;
        }
        let listed = self.hub.list().await;
        let ours = listed.iter().filter(|l| l.info.uri.server() == self.scope && super::visible_to(l.owner.as_deref(), owner));
        let resources = ours.filter_map(|l| serde_json::from_value::<Resource>(resource(&l.info)).ok());
        Ok(ListResourcesResult::with_all_items(resources.collect()))
    }

    async fn read_resource(&self, request: ReadResourceRequestParams, c: RequestContext<RoleServer>) -> Result<ReadResourceResponse, ErrorData> {
        let not_found = || ErrorData::resource_not_found(request.uri.clone(), None);
        let uri: SurfaceUri = request.uri.parse().map_err(|_| not_found())?;
        if uri.server() != self.scope {
            return Err(not_found());
        }
        let owner = owner_of(&c);
        if self.scope == docker::SERVER_NAME {
            self.check_access(owner, "surface_screenshot").await?;
            self.hub.docker.approve_read(self.approval.as_ref(), owner.unwrap_or_default(), &uri).await
                .map_err(|e| match e.code {
                    omgui_util::error::Errc::NotFound => not_found(),
                    _ => ErrorData::invalid_request(e.msg, None),
                })?;
            self.hub.check_docker_owner(owner).map_err(|_| not_found())?;
        }
        let opened = self.hub.open(&uri, owner.map(str::to_owned)).await.map_err(|_| not_found())?;
        if !super::visible_to(opened.owner.as_deref(), owner) {
            return Err(not_found());
        }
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

fn owner_of(c: &RequestContext<RoleServer>) -> Option<&str> {
    omgui_mcp::request_ctx(c).map(|ctx| ctx.session_id.as_str()).filter(|s| !s.is_empty())
}
pub struct McpEndpoint {
    host: HttpHost,
    token: String,
    tokens: Mutex<HashMap<String, String>>,
    docker_only: bool,
}

impl McpEndpoint {
    pub async fn start(hub: Arc<SurfaceHub>) -> Result<Self> {
        let routes = SERVERS.iter().map(|&scope| {
            let tools = ToolServer::new(tools::scoped(&hub, Some(scope)), &format!("{SERVER_PREFIX}{scope}"));
            (scope.to_owned(), Scoped { tools, hub: hub.clone(), scope, approval: None, authorize: None })
        });
        let host = HttpHost::start(routes.collect()).await?;
        let token = host.token(CallCtx::default());
        Ok(Self { host, token, tokens: Mutex::default(), docker_only: false })
    }

    pub async fn start_docker(hub: Arc<SurfaceHub>, approval: Approve, authorize: Authorize) -> Result<Option<Self>> {
        hub.refresh_docker().await;
        let weak = Arc::downgrade(&hub);
        let guarded: Approve = Arc::new(move |owner, title, detail| {
            let weak = weak.clone();
            let approval = approval.clone();
            Box::pin(async move {
                let hub = weak.upgrade().ok_or_else(docker::not_approved)?;
                hub.check_docker_owner(Some(&owner))?;
                approval(owner.clone(), title, detail).await?;
                hub.check_docker_owner(Some(&owner))
            })
        });
        let Some(specs) = hub.docker_tools(guarded.clone()) else { return Ok(None) };
        let handler = Scoped {
            tools: ToolServer::new(specs, docker::MCP_NAME), hub,
            scope: docker::SERVER_NAME, approval: Some(guarded), authorize: Some(authorize),
        };
        let host = HttpHost::start(vec![(docker::SERVER_NAME.to_owned(), handler)]).await?;
        Ok(Some(Self { host, token: String::new(), tokens: Mutex::default(), docker_only: true }))
    }

    pub fn forget(&self, owner: &str) {
        let mut tokens = self.tokens.locked();
        tokens.remove(owner);
        self.host.forget(owner);
    }

    pub fn url(&self, server: &str) -> String {
        self.host.url(server)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn specs(&self, owner: Option<&str>) -> Vec<McpServerSpec> {
        if self.docker_only && owner.is_none_or(str::is_empty) {
            return Vec::new();
        }
        let token = match owner.filter(|s| !s.is_empty()) {
            None => self.token.clone(),
            Some(owner) => self
                .tokens
                .locked()
                .entry(owner.to_owned())
                .or_insert_with(|| self.host.token(CallCtx { session_id: owner.to_owned(), ..Default::default() }))
                .clone(),
        };
        if self.docker_only {
            return vec![self.host.spec(docker::MCP_NAME, docker::SERVER_NAME, &token)];
        }
        SERVERS.iter().map(|server| self.host.spec(&format!("{SERVER_PREFIX}{server}"), server, &token)).collect()
    }
}
