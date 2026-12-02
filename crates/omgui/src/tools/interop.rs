use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use omgui_contracts::harness::SessionConfig;
use omgui_contracts::tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_mcp::{HttpHost, ToolServer};
use omgui_util::LockExt;
use serde_json::json;

use crate::sessions::Target;

#[derive(Default)]
pub(super) struct Interop {
    pub host: Option<Arc<HttpHost>>,
    callers: Arc<Mutex<HashMap<String, CallCtx>>>,
}

impl Interop {
    pub fn server(&self) -> ToolServer {
        ToolServer::new(vec![self.tool()], "loa")
    }

    pub fn tool(&self) -> ToolSpec {
        let callers = Arc::clone(&self.callers);
        ToolSpec {
            name: "session_info".into(),
            description: "Read the calling session's identity, harness, approval mode and parent.".into(),
            input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
            read_only: true,
            destructive: false,
            run: Arc::new(move |caller, _| {
                let output = match callers.locked().get(&caller.session_id) {
                    Some(ctx) => ToolOutput::text(json!({
                        "session": ctx.session_id, "harness": ctx.harness,
                        "approval_mode": ctx.approval_mode, "parent": ctx.parent,
                    }).to_string()),
                    None => ToolOutput::error("parent_not_active"),
                };
                Box::pin(async move { Ok(output) })
            }),
        }
    }

    pub fn register(&self, config: &mut SessionConfig, target: &Target<'_>, parent: Option<String>) {
        let ctx = CallCtx {
            session_id: config.session_id.clone(),
            harness: Some(target.harness.to_owned()),
            approval_mode: config.approval_mode.clone(),
            parent,
        };
        self.callers.locked().insert(ctx.session_id.clone(), ctx.clone());
        if target.capabilities.mcp_servers && let Some(host) = &self.host {
            host.forget(&ctx.session_id);
            config.mcp_servers.push(host.spec("loa", "loa", &host.token(ctx)));
        }
    }

    pub fn forget(&self, session: &str) {
        self.callers.locked().remove(session);
        if let Some(host) = &self.host { host.forget(session); }
    }
}
