use std::collections::BTreeMap;

use omgui_contracts_account::McpTransport;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};

use crate::{Manager, ServerSpec, Status, ToolServer, allow_all, host_tools};

pub async fn run_loa_bridge() -> Result<()> {
    let read = |name| std::env::var(name).map_err(|_| omgui_util::error::err(Errc::InvalidArgument, format!("missing {name}")));
    let url = read("OMGUI_LOA_URL")?;
    let endpoint = url::Url::parse(&url).map_err(|_| omgui_util::error::err(Errc::InvalidArgument, "invalid loa endpoint"))?;
    if endpoint.scheme() != "http" || endpoint.host_str() != Some("127.0.0.1") || endpoint.port().is_none()
        || endpoint.path() != "/loa" || endpoint.query().is_some() || endpoint.fragment().is_some()
        || !endpoint.username().is_empty() || endpoint.password().is_some() {
        return fail(Errc::InvalidArgument, "expected the local loa endpoint");
    }
    let headers = BTreeMap::from([("Authorization".into(), read("OMGUI_LOA_AUTH")?)]);
    let client = reqwest::Client::builder().tls_backend_preconfigured(omgui_util::tls::client_config()?).no_proxy().redirect(reqwest::redirect::Policy::none())
        .build().map_err(|error| omgui_util::error::err(Errc::Internal, error.to_string()))?;
    let manager = Manager::with_http(Default::default(), client);
    manager.add(ServerSpec::new("loa", McpTransport::Http { url, headers })?)?;
    let mut status = manager.watch("loa").ok_or_else(|| omgui_util::error::err(Errc::NotFound, "loa server missing"))?;
    loop {
        let current = status.borrow_and_update().clone();
        match current {
            Status::Running => break,
            Status::Error(error) => return fail(Errc::Protocol, error),
            _ => status.changed().await.map_err(|_| omgui_util::error::err(Errc::Io, "loa connection closed"))?,
        }
    }
    let mut tools = host_tools(&manager, std::sync::Arc::new(allow_all));
    for tool in &mut tools {
        if let Some(name) = tool.name.strip_prefix("loa__") { tool.name = name.to_owned(); }
    }
    let result = ToolServer::new(tools, "loa").serve_stdio().await;
    manager.shutdown().await;
    result
}
