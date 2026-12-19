use omgui_account_api::McpServerSpec;
use omgui_tools_api::{CallCtx, ToolSpec};
use omgui_tools_api::mcp::{McpHost, McpServer, Route};
use omgui_util_api::error::Result;

use crate::service::SERVER_NAME;

const INSTRUCTIONS: &str = "Work on SSH hosts that do not run the app. Host names come from the user's Remote hosts list.";

#[derive(Debug)]
pub struct RemoteHttp {
    host: Box<dyn McpHost>,
}

impl RemoteHttp {
    pub async fn start(tools: Vec<ToolSpec>, server: impl McpServer) -> Result<Self> {
        let route = Route { path: "mcp", name: SERVER_NAME.to_owned(), instructions: Some(INSTRUCTIONS), tools, resources: None };
        Ok(Self { host: server.start(vec![route]).await? })
    }

    pub fn url(&self) -> String {
        self.host.url("mcp")
    }

    pub fn session_spec(&self, session_id: &str) -> McpServerSpec {
        self.host.spec(SERVER_NAME, "mcp", &self.host.token(CallCtx { session_id: session_id.to_owned(), ..Default::default() }))
    }

    pub fn forget(&self, session_id: &str) {
        self.host.forget(session_id);
    }
}
