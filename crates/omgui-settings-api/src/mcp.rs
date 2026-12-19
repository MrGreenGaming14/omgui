use omgui_account_api::McpTransport;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub trait McpStore: Send + Sync {
    fn load_servers(&self) -> omgui_util_api::error::Result<BTreeMap<String, McpServer>>;
    fn save_servers(&self, servers: BTreeMap<String, McpServer>) -> omgui_util_api::error::Result<()>;
}

fn yes() -> bool { true }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "McpServerRepr", into = "McpServerRepr")]
pub struct McpServer {
    pub transport: McpTransport,
    pub enabled: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct McpServerRepr {
    #[serde(default = "yes")] enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")] command: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")] args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")] env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")] url: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")] headers: BTreeMap<String, String>,
}

impl TryFrom<McpServerRepr> for McpServer {
    type Error = &'static str;

    fn try_from(r: McpServerRepr) -> Result<Self, Self::Error> {
        let transport = match (r.command, r.url) {
            (Some(command), None) if r.headers.is_empty() => McpTransport::Stdio { command, args: r.args, env: r.env },
            (None, Some(url)) if r.args.is_empty() && r.env.is_empty() => McpTransport::Http { url, headers: r.headers },
            (Some(_), Some(_)) => return Err("set `command` or `url`, not both"),
            (None, None) => return Err("set `command` (stdio) or `url` (HTTP)"),
            _ => return Err("`args` and `env` only apply to `command` servers, `headers` only to `url` ones"),
        };
        Ok(Self { transport, enabled: r.enabled })
    }
}

impl From<McpServer> for McpServerRepr {
    fn from(s: McpServer) -> Self {
        let enabled = s.enabled;
        match s.transport {
            McpTransport::Stdio { command, args, env } => Self { enabled, command: Some(command), args, env, ..Self::default() },
            McpTransport::Http { url, headers } => Self { enabled, url: Some(url), headers, ..Self::default() },
        }
    }
}
