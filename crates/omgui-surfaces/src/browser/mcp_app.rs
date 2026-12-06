//! Local-only MCP Apps over an opaque sandbox iframe in a fresh browser profile.
use super::{BrowserConfig, BrowserServer, Tab, cdp};
use base64::{Engine, engine::general_purpose::STANDARD};
use omgui_contracts_harness::McpApp;
use omgui_contracts_base::surface::Surface;
use omgui_util::error::{Errc, Error, OrCode, Result, fail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

const SHELL: &str = include_str!("mcp_app.html");
const POLICY: &str = concat!(
    "<!DOCTYPE html><meta http-equiv=\"Content-Security-Policy\" content=\"",
    "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; ",
    "img-src data: blob:; font-src data:; media-src data: blob:; base-uri 'none'; form-action 'none'\">",
);

#[derive(Clone, Deserialize)]
pub struct ToolRequest {
    pub id: Value,
    pub name: String,
    pub arguments: Value,
}

pub struct BrowserApp {
    browser: Arc<BrowserServer>,
    tab: Arc<Tab>,
}

impl BrowserApp {
    pub async fn open(config: BrowserConfig, app: &McpApp, dark: bool) -> Result<Self> {
        let browser = Arc::new(BrowserServer::launch_app(config).await?);
        // A concrete parent document lets Chromium assign the opaque child a site instance.
        // Only the static host shell goes in the URL. The app and its data arrive after going offline.
        let shell = format!("data:text/html;base64,{}", STANDARD.encode(SHELL));
        let tab = match browser.open_tab(&shell).await {
            Ok(tab) => tab,
            Err(error) => {
                let _ = browser.shutdown().await;
                return Err(error);
            }
        };
        let this = Self { browser, tab };
        this.mount(app, dark).await?;
        Ok(this)
    }

    async fn mount(&self, app: &McpApp, dark: bool) -> Result<()> {
        #[allow(deprecated)]
        use chromiumoxide::cdp::browser_protocol::network::EmulateNetworkConditionsParams;
        #[allow(deprecated)]
        let offline = EmulateNetworkConditionsParams::new(true, 0.0, -1.0, -1.0);
        self.tab.page.execute(offline).await.map_err(cdp)?;
        let theme = if dark { "dark" } else { "light" };
        let payload = json!({"html": format!("{POLICY}{}", app.html), "input": app.input, "output": app.output, "tool": app.tool, "serverTools": app.server_tools, "theme": theme});
        self.send("mount", &payload).await?;
        *self.tab.label.lock().map_err(|_| Error::new(Errc::Closed, "MCP app view closed"))? = format!("{} · {}", app.server, app.tool);
        Ok(())
    }

    async fn eval(&self, code: &str) -> Result<chromiumoxide::js::EvaluationResult> {
        self.tab.page.evaluate_expression(code).await.map_err(|_| Error::new(Errc::Protocol, "The MCP app browser bridge failed"))
    }

    pub fn surface(&self) -> Arc<dyn Surface> { self.tab.clone() }

    pub async fn poll(&self) -> Result<Option<ToolRequest>> {
        let value: Value = self.eval("window.omgui.poll()").await?.into_value().or_code(Errc::Protocol)?;
        if value == false { Ok(None) } else { serde_json::from_value(value).or_code(Errc::Protocol) }
    }

    pub async fn reply(&self, id: &Value, result: std::result::Result<Value, String>) -> Result<()> {
        let response = match result {
            Ok(result) => json!({"id": id, "result": result}),
            Err(message) => json!({"id": id, "error": {"code": -32000, "message": message}}),
        };
        self.send("reply", &response).await
    }

    async fn send(&self, action: &str, value: &Value) -> Result<()> {
        let encoded = Value::String(value.to_string());
        if self.eval(&format!("window.omgui.{action}(JSON.parse({encoded}))")).await?.value() == Some(&Value::Bool(true)) {
            Ok(())
        } else {
            fail(Errc::Protocol, "The MCP app browser bridge rejected the message")
        }
    }
}

impl Drop for BrowserApp {
    fn drop(&mut self) {
        let browser = self.browser.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { let _ = browser.shutdown().await; });
        }
    }
}
