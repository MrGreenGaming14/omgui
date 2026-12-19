use crate::{CallCtx, ToolOutput, ToolSpec};
use bytes::Bytes;
use omgui_account_api::McpServerSpec;
use omgui_base_api::surface::{SurfaceInfo, SurfaceUri};
use omgui_util_api::error::Result;
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;

pub type Reply<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub struct Route {
    pub path: &'static str,
    pub name: String,
    pub instructions: Option<&'static str>,
    pub tools: Vec<ToolSpec>,
    pub resources: Option<Arc<dyn SurfaceResources>>,
}

pub trait SurfaceResources: Send + Sync {
    fn list<'a>(&'a self, owner: Option<&'a str>) -> Reply<'a, Vec<SurfaceInfo>>;
    fn read<'a>(&'a self, uri: SurfaceUri, owner: Option<&'a str>) -> Reply<'a, Result<(String, Bytes)>>;
}

pub trait McpServer {
    fn start(self, routes: Vec<Route>) -> impl Future<Output = Result<Box<dyn McpHost>>> + Send;
}

pub trait McpHost: std::fmt::Debug + Send + Sync {
    fn url(&self, path: &str) -> String;
    fn token(&self, ctx: CallCtx) -> String;
    fn spec(&self, name: &str, path: &str, token: &str) -> McpServerSpec;
    fn forget(&self, session_id: &str);
}

pub trait McpClient: Send + Sync {
    fn running_servers(&self) -> Vec<String>;
    fn declared<'a>(&'a self, server: &'a str) -> Reply<'a, Result<Vec<SurfaceInfo>>>;
    fn document<'a>(&'a self, server: &'a str, uri: &'a SurfaceUri) -> Reply<'a, Result<(Option<String>, Bytes)>>;
    fn call<'a>(&'a self, server: &'a str, tool: &'a str, arguments: Value) -> Reply<'a, Result<ToolOutput>>;
}
