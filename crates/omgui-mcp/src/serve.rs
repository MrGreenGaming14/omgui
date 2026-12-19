use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::FutureExt;
use omgui_account_api::{McpServerSpec, McpTransport};
use omgui_tools_api::{CallCtx, OutputBlock, ToolOutput, ToolSpec};
use omgui_tools_api::mcp::{McpHost, McpServer, Route, SurfaceResources};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result, fail};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListToolsResult, PaginatedRequestParams,
    ListResourcesResult, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    ResourceContents, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::sync::CancellationToken;

use crate::{Filter, Manager, Status};

pub fn image(data: &str, mime: &str) -> Option<OutputBlock> {
    Some(OutputBlock::Image { mime: mime.to_owned(), data: STANDARD.decode(data).ok()?.into() })
}

pub fn to_output(result: CallToolResult) -> ToolOutput {
    let mut blocks: Vec<OutputBlock> = result
        .content
        .iter()
        .map(|block| match block {
            ContentBlock::Text(text) => OutputBlock::Text(text.text.clone()),
            ContentBlock::Image(i) => image(&i.data, &i.mime_type).unwrap_or_else(|| OutputBlock::Text(format!("[undecodable {} image]", i.mime_type))),
            ContentBlock::Resource(embedded) => OutputBlock::Text(match &embedded.resource {
                ResourceContents::TextResourceContents { text, .. } => text.clone(),
                ResourceContents::BlobResourceContents { uri, .. } => format!("[binary resource {uri}]"),
                _ => "[resource]".to_owned(),
            }),
            ContentBlock::ResourceLink(link) => OutputBlock::Text(format!("[resource {}]", link.uri)),
            ContentBlock::Audio(audio) => OutputBlock::Text(format!("[{} audio]", audio.mime_type)),
            _ => OutputBlock::Text("[unsupported content]".to_owned()),
        })
        .collect();
    if let (true, Some(value)) = (blocks.is_empty(), &result.structured_content) {
        blocks.push(OutputBlock::Text(value.to_string()));
    }
    ToolOutput { blocks, is_error: result.is_error == Some(true) }
}

fn to_result(output: ToolOutput) -> CallToolResult {
    let content = output.blocks.into_iter().map(|block| match block {
        OutputBlock::Text(text) => ContentBlock::text(text),
        OutputBlock::Image { mime, data } => ContentBlock::image(STANDARD.encode(data), mime),
    });
    if output.is_error { CallToolResult::error(content.collect()) } else { CallToolResult::success(content.collect()) }
}

type ToolFilter = dyn Fn(&str, Option<&CallCtx>) -> bool + Send + Sync;

#[derive(Clone)]
pub struct ToolServer {
    tools: Arc<[ToolSpec]>,
    info: Implementation,
    instructions: Option<String>,
    filter: Option<Arc<ToolFilter>>,
    resources: Option<Arc<dyn SurfaceResources>>,
}

impl ToolServer {
    pub fn new(tools: Vec<ToolSpec>, name: &str) -> Self {
        Self { tools: tools.into(), info: Implementation::new(name, env!("CARGO_PKG_VERSION")), instructions: None, filter: None, resources: None }
    }

    pub fn with_instructions(mut self, text: &str) -> Self {
        self.instructions = Some(text.to_owned());
        self
    }

    pub fn with_tool_filter(mut self, filter: impl Fn(&str, Option<&CallCtx>) -> bool + Send + Sync + 'static) -> Self {
        self.filter = Some(Arc::new(filter));
        self
    }

    fn allows(&self, name: &str, ctx: Option<&CallCtx>) -> bool {
        self.filter.as_ref().is_none_or(|filter| filter(name, ctx))
    }

    pub async fn serve<R, W>(self, reader: R, writer: W) -> Result<()>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let failed = |e: &dyn std::fmt::Display| omgui_util_api::error::err(Errc::Protocol, format!("MCP transport error: {e}"));
        let running = ServiceExt::serve(self, (reader, writer)).await.map_err(|e| failed(&e))?;
        running.waiting().await.map(drop).map_err(|e| failed(&e))
    }

    pub async fn serve_stdio(self) -> Result<()> {
        let (stdin, stdout) = rmcp::transport::stdio();
        self.serve(stdin, stdout).await
    }
}

impl ServerHandler for ToolServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools();
        let capabilities = if self.resources.is_some() { capabilities.enable_resources().build() } else { capabilities.build() };
        let config = ServerConfig::new(capabilities).with_server_info(self.info.clone());
        match &self.instructions {
            Some(text) => config.with_instructions(text.clone()),
            None => config,
        }
    }

    async fn list_resources(&self, _: Option<PaginatedRequestParams>, context: RequestContext<RoleServer>) -> Result<ListResourcesResult, ErrorData> {
        let Some(resources) = &self.resources else { return Ok(ListResourcesResult::with_all_items(Vec::new())) };
        let infos = resources.list(owner_of(&context)).await;
        Ok(ListResourcesResult::with_all_items(infos.into_iter().filter_map(crate::surfaces::resource).collect()))
    }

    async fn read_resource(&self, request: ReadResourceRequestParams, context: RequestContext<RoleServer>) -> Result<ReadResourceResponse, ErrorData> {
        let not_found = || ErrorData::resource_not_found(request.uri.clone(), None);
        let resources = self.resources.as_ref().ok_or_else(not_found)?;
        let uri = request.uri.parse().map_err(|_| not_found())?;
        let (mime, data) = resources.read(uri, owner_of(&context)).await.map_err(|error| {
            if error.code == Errc::NotFound { not_found() } else { ErrorData::internal_error(error.message, None) }
        })?;
        let contents = ResourceContents::BlobResourceContents { uri: request.uri, mime_type: Some(mime), blob: STANDARD.encode(data), meta: None };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }

    async fn list_tools(&self, _: Option<PaginatedRequestParams>, context: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        let ctx = request_ctx(&context);
        let tools = self.tools.iter().filter(|spec| self.allows(&spec.name, ctx)).map(|spec| {
            let schema = spec.input_schema.as_object().cloned().unwrap_or_default();
            let tool = Tool::new(spec.name.clone(), spec.description.clone(), schema);
            if spec.read_only || spec.destructive {
                tool.with_annotations(ToolAnnotations::new().read_only(spec.read_only).destructive(spec.destructive))
            } else {
                tool
            }
        });
        Ok(ListToolsResult::with_all_items(tools.collect()))
    }

    async fn call_tool(&self, request: CallToolRequestParams, context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        let ctx = request_ctx(&context);
        let Some(tool) = self.tools.iter().find(|tool| tool.name == *request.name && self.allows(&tool.name, ctx)) else {
            return Err(ErrorData::invalid_params(format!("unknown tool: {}", request.name), None));
        };
        let args = Value::Object(request.arguments.unwrap_or_default());
        let ctx = ctx.cloned().unwrap_or_default();
        let output = tokio::select! {
            output = (tool.run)(ctx, args) => output.unwrap_or_else(|e| ToolOutput::error(e.message)),
            () = context.ct.cancelled() => ToolOutput::error("tool call cancelled"),
        };
        Ok(to_result(output).into())
    }
}

fn host_tool_name(server: &str, tool: &str) -> String {
    format!("{server}__{tool}").chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

pub fn host_tools(manager: &Manager, filter: Arc<Filter>) -> Vec<ToolSpec> {
    let mut specs: Vec<ToolSpec> = Vec::new();
    for server in manager.view(&*filter).into_iter().filter(|server| server.status == Status::Running) {
        for tool in server.tools.into_iter().filter(|view| view.allowed).map(|view| view.tool) {
            let name = host_tool_name(&server.spec.name, &tool.name);
            if specs.iter().any(|spec| spec.name == name) {
                tracing::warn!(tool = name, "two MCP tools map to the same host tool name; keeping the first");
                continue;
            }
            let description = match tool.description.as_deref() {
                Some(text) if !text.is_empty() => format!("[{}] {text}", server.spec.name),
                _ => format!("Tool `{}` of the MCP server `{}`", tool.name, server.spec.name),
            };
            let hint = |pick: fn(&ToolAnnotations) -> Option<bool>| tool.annotations.as_ref().and_then(pick) == Some(true);
            let (manager, filter, target, called) = (manager.clone(), filter.clone(), server.spec.name.clone(), tool.name.to_string());
            specs.push(ToolSpec {
                name,
                description,
                input_schema: Value::Object((*tool.input_schema).clone()),
                read_only: hint(|a| a.read_only_hint),
                destructive: hint(|a| a.destructive_hint),
                run: Arc::new(move |_: CallCtx, args: Value| {
                    let (manager, filter, target, called) = (manager.clone(), filter.clone(), target.clone(), called.clone());
                    async move {
                        let arguments = match args {
                            Value::Object(map) => Some(map),
                            Value::Null => None,
                            other => return fail(Errc::InvalidArgument, format!("arguments must be a JSON object, got {other}")),
                        };
                        Ok(to_output(manager.call_tool(&target, &called, arguments, &*filter).await?))
                    }
                    .boxed()
                }),
            });
        }
    }
    specs
}

type Tokens = Arc<Mutex<HashMap<String, CallCtx>>>;

pub struct HttpHost {
    base: String,
    tokens: Tokens,
    stop: CancellationToken,
}

impl std::fmt::Debug for HttpHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpHost").field("base", &self.base).finish()
    }
}

async fn authenticate(State(tokens): State<Tokens>, mut request: Request, next: Next) -> Response {
    if request.headers().contains_key(http::header::ORIGIN) {
        return http::StatusCode::FORBIDDEN.into_response();
    }
    let bearer = request.headers().get(http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    match bearer.and_then(|token| tokens.locked().get(token).cloned()) {
        Some(ctx) => {
            request.extensions_mut().insert(ctx);
            next.run(request).await
        }
        None => http::StatusCode::UNAUTHORIZED.into_response(),
    }
}

impl HttpHost {
    pub async fn start<H: ServerHandler + Clone + Send + Sync + 'static>(routes: Vec<(String, H)>) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let base = format!("http://{}", listener.local_addr()?);
        let (stop, tokens) = (CancellationToken::new(), Tokens::default());
        let mut router = axum::Router::new();
        for (path, handler) in routes {
            let mut config = StreamableHttpServerConfig::default();
            config.cancellation_token = stop.child_token();
            let service = StreamableHttpService::new(move || Ok(handler.clone()), Arc::new(LocalSessionManager::default()), config);
            router = router.nest_service(&format!("/{path}"), service);
        }
        let router = router.layer(axum::middleware::from_fn_with_state(tokens.clone(), authenticate));
        let shutdown = stop.clone();
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, router).with_graceful_shutdown(shutdown.cancelled_owned()).await {
                tracing::warn!("MCP HTTP server stopped: {e}");
            }
        });
        Ok(Self { base, tokens, stop })
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }

    pub fn token(&self, ctx: CallCtx) -> String {
        let token = omgui_id::random_hex(32);
        self.tokens.locked().insert(token.clone(), ctx);
        token
    }

    pub fn spec(&self, name: &str, path: &str, token: &str) -> McpServerSpec {
        let headers = BTreeMap::from([("Authorization".to_owned(), format!("Bearer {token}"))]);
        McpServerSpec { name: name.to_owned(), transport: McpTransport::Http { url: self.url(path), headers } }
    }

    pub fn forget(&self, session_id: &str) {
        self.tokens.locked().retain(|_, ctx| ctx.session_id != session_id);
    }
}

impl Drop for HttpHost {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn owner_of(context: &RequestContext<RoleServer>) -> Option<&str> {
    request_ctx(context).map(|ctx| ctx.session_id.as_str()).filter(|s| !s.is_empty())
}

fn request_ctx(context: &RequestContext<RoleServer>) -> Option<&CallCtx> {
    context.extensions.get::<http::request::Parts>().and_then(|parts| parts.extensions.get::<CallCtx>())
}

pub struct HttpServer;

impl McpServer for HttpServer {
    async fn start(self, routes: Vec<Route>) -> Result<Box<dyn McpHost>> {
        let routes = routes.into_iter().map(|route| {
            let mut server = ToolServer::new(route.tools, &route.name);
            server.instructions = route.instructions.map(str::to_owned);
            server.resources = route.resources;
            (route.path.to_owned(), server)
        });
        Ok(Box::new(HttpHost::start(routes.collect()).await?))
    }
}

impl McpHost for HttpHost {
    fn url(&self, path: &str) -> String { self.url(path) }
    fn token(&self, ctx: CallCtx) -> String { self.token(ctx) }
    fn spec(&self, name: &str, path: &str, token: &str) -> McpServerSpec { self.spec(name, path, token) }
    fn forget(&self, session_id: &str) { self.forget(session_id) }
}

#[cfg(test)]
mod http_tests;
