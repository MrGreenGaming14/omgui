use omgui_contracts_account::McpServerSpec;
use omgui_contracts_base::tools::{CallCtx, ToolSpec};
use omgui_mcp::{HttpHost, ToolServer};
use omgui_util_api::error::Result;

use crate::service::SERVER_NAME;

const INSTRUCTIONS: &str = "Work on SSH hosts that do not run the app. Host names come from the user's Remote hosts list.";

#[derive(Debug)]
pub struct RemoteHttp {
    host: HttpHost,
}

impl RemoteHttp {
    pub async fn start(tools: Vec<ToolSpec>) -> Result<Self> {
        let server = ToolServer::new(tools, SERVER_NAME).with_instructions(INSTRUCTIONS);
        Ok(Self { host: HttpHost::start(vec![("mcp".to_owned(), server)]).await? })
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
