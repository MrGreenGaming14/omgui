//! The built-in surface servers as streamable HTTP MCP servers on loopback (`http://127.0.0.1:<port>/<server>`)
//! for harnesses that connect to MCP servers themselves; requests must carry the bearer token.

use crate::hub::{SurfaceHub, tools};
use base64::Engine;
use loa_contracts::harness::{McpServerSpec, McpTransport};
use loa_contracts::surface::{SurfaceInfo, SurfaceMode, SurfaceUri};
use loa_mcp::ToolServer;
use loa_util::error::{Error, Result};
use rmcp::RoleServer;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ErrorData, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::transport::StreamableHttpService;
use rmcp::transport::streamable_http_server::StreamableHttpServerConfig;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use serde_json::{Value, json};
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use loa_util::LockExt;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

/// MCP server names are `surface-<server>`, e.g. `surface-browser`.
pub const SERVER_PREFIX: &str = "surface-";

const SERVERS: [&str; 3] = [crate::browser::SERVER_NAME, crate::docs::SERVER_NAME, crate::vnc::SERVER_NAME];

/// The MCP resource that declares `info`: `_meta["omp/surface"]` carries the size and mode.
fn resource(info: &SurfaceInfo) -> Value {
    let meta = json!({ "width": info.width, "height": info.height, "mode": info.mode.as_str() });
    let mut resource = json!({ "uri": info.uri.as_str(), "name": info.name, "_meta": { crate::hub::mcp_surface::META_KEY: meta } });
    if let Some(mime) = &info.mime {
        resource["mimeType"] = json!(mime);
    }
    resource
}

/// One built-in surface server: its scoped tools plus its surfaces as resources.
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

    async fn list_resources(&self, _: Option<PaginatedRequestParams>, c: RequestContext<RoleServer>) -> Result<ListResourcesResult, ErrorData> {
        let owner = owner_of(&c);
        let listed = self.hub.list().await;
        let ours = listed.iter().filter(|l| l.info.uri.server() == self.scope && super::visible_to(l.owner.as_deref(), owner));
        let resources = ours.filter_map(|l| serde_json::from_value::<Resource>(resource(&l.info)).ok());
        Ok(ListResourcesResult::with_all_items(resources.collect()))
    }

    /// A document surface's file, or a pixel surface's current picture as PNG.
    async fn read_resource(&self, request: ReadResourceRequestParams, c: RequestContext<RoleServer>) -> Result<ReadResourceResponse, ErrorData> {
        let not_found = || ErrorData::resource_not_found(request.uri.clone(), None);
        let uri: SurfaceUri = request.uri.parse().map_err(|_| not_found())?;
        if uri.server() != self.scope {
            return Err(not_found());
        }
        let owner = owner_of(&c);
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
    c.extensions
        .get::<axum::http::request::Parts>()
        .and_then(|p| p.extensions.get::<loa_contracts::tools::CallCtx>())
        .map(|ctx| ctx.session_id.as_str())
        .filter(|s| !s.is_empty())
}

type Tokens = Arc<Mutex<HashMap<String, Option<String>>>>;

async fn authenticate(State(tokens): State<Tokens>, mut request: Request, next: Next) -> Response {
    let bearer = request.headers().get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    match bearer.and_then(|token| tokens.locked().get(token).cloned()) {
        Some(owner) => {
            if let Some(session_id) = owner {
                request.extensions_mut().insert(loa_contracts::tools::CallCtx { session_id });
            }
            next.run(request).await
        }
        None => axum::http::StatusCode::UNAUTHORIZED.into_response(),
    }
}

/// The running loopback MCP endpoint. Dropping it stops the server.
pub struct McpEndpoint {
    base: String,
    token: String,
    tokens: Tokens,
    task: JoinHandle<()>,
}

impl Drop for McpEndpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl McpEndpoint {
    /// Serves the tools and surfaces of `hub` on `127.0.0.1` at a free port.
    pub async fn start(hub: Arc<SurfaceHub>) -> Result<Self> {
        let token = loa_util::text::random_hex(24);
        let mut router = axum::Router::new();
        for scope in SERVERS {
            let tools = ToolServer::new(tools::scoped(&hub, Some(scope)), &format!("{SERVER_PREFIX}{scope}"));
            let handler = Scoped { tools, hub: hub.clone(), scope };
            let service: StreamableHttpService<Scoped, LocalSessionManager> = StreamableHttpService::new(
                move || Ok(handler.clone()),
                Arc::new(LocalSessionManager::default()),
                StreamableHttpServerConfig::default(),
            );
            router = router.nest_service(&format!("/{scope}"), service);
        }
        let tokens = Arc::new(Mutex::new(HashMap::from([(token.clone(), None)])));
        let router = router.layer(axum::middleware::from_fn_with_state(tokens.clone(), authenticate));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let task = tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, router).await {
                tracing::warn!(%error, "surface MCP endpoint stopped");
            }
        });
        Ok(Self { base, token, tokens, task })
    }

    /// `http://127.0.0.1:<port>/<server>` of a built-in server.
    pub fn url(&self, server: &str) -> String {
        format!("{}/{server}", self.base)
    }

    /// The bearer token every request must carry.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The built-in servers as MCP servers for a session config.
    pub fn specs(&self, owner: Option<&str>) -> Vec<McpServerSpec> {
        let token = match owner.filter(|s| !s.is_empty()) {
            None => self.token.clone(),
            Some(owner) => {
                let mut tokens = self.tokens.locked();
                tokens.iter().find_map(|(t, o)| (o.as_deref() == Some(owner)).then(|| t.clone())).unwrap_or_else(|| {
                    let t = loa_util::text::random_hex(24);
                    tokens.insert(t.clone(), Some(owner.to_owned()));
                    t
                })
            }
        };
        let headers = BTreeMap::from([("Authorization".to_owned(), format!("Bearer {token}"))]);
        let spec = |server: &&str| McpServerSpec {
            name: format!("{SERVER_PREFIX}{server}"),
            transport: McpTransport::Http { url: self.url(server), headers: headers.clone() },
        };
        SERVERS.iter().map(spec).collect()
    }
}
