use super::{CaptureMode, HubConfig, VirtualDisplaySetup, normalize_url};
use crate::browser::{BrowserServer, Tab};
use crate::not_found;
use omgui_contracts_base::surface::SurfaceUri;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result};
use std::sync::{Arc, Mutex};

pub(super) struct BrowserBackend {
    capture: Mutex<CaptureMode>,
    server: tokio::sync::Mutex<Option<Arc<BrowserServer>>>,
}

impl BrowserBackend {
    pub(super) fn new(mode: CaptureMode) -> Self {
        Self { capture: Mutex::new(mode), server: tokio::sync::Mutex::new(None) }
    }

    pub(super) fn capture(&self) -> CaptureMode {
        *self.capture.locked()
    }

    pub(super) fn set_capture(&self, mode: CaptureMode, config: &HubConfig) -> Result<()> {
        if mode == CaptureMode::VirtualDisplay {
            display(config)?;
        }
        *self.capture.locked() = mode;
        Ok(())
    }

    pub(super) async fn capture_pending(&self) -> bool {
        let server = self.server.lock().await.clone();
        server.is_some_and(|s| mode_of(&s) != self.capture() && !s.tabs().is_empty())
    }

    pub(super) async fn open_tab(&self, url: &str, config: &HubConfig) -> Result<Arc<Tab>> {
        self.server(config).await?.open_tab(&normalize_url(url)).await
    }

    pub(super) async fn tab(&self, uri: &SurfaceUri) -> Result<Arc<Tab>> {
        let server = self.server.lock().await.clone().ok_or_else(|| not_found(uri))?;
        server.tab(uri)
    }

    async fn server(&self, config: &HubConfig) -> Result<Arc<BrowserServer>> {
        let mut slot = self.server.lock().await;
        let mode = self.capture();
        if let Some(server) = &*slot {
            if mode_of(server) == mode || !server.tabs().is_empty() {
                return Ok(server.clone());
            }
            if let Err(error) = server.shutdown().await {
                tracing::warn!(%error, "stopping the browser to switch its capture");
            }
            *slot = None;
        }
        let no_browser = "no Chrome or Chromium is installed (looked on PATH, in the usual install locations and in ~/.cache/ms-playwright)";
        let mut browser = config.browser.clone().ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, no_browser))?;
        if mode == CaptureMode::VirtualDisplay {
            let setup = display(config)?;
            (browser.executable, browser.xvfb) = (setup.chrome, Some(setup.xvfb));
        }
        let server = Arc::new(BrowserServer::launch(browser).await?);
        *slot = Some(server.clone());
        Ok(server)
    }

    pub(super) async fn close(&self, uri: &SurfaceUri) -> Result<()> {
        let server = self.server.lock().await.clone();
        if let Some(server) = server {
            server.close_tab(uri).await?;
        }
        Ok(())
    }
}

fn display(config: &HubConfig) -> Result<VirtualDisplaySetup> {
    let unavailable = |e| omgui_util_api::error::err(Errc::Unsupported, format!("the virtual display can't run here: {e}"));
    config.virtual_display.clone().map_err(unavailable)
}

fn mode_of(server: &BrowserServer) -> CaptureMode {
    if server.config().xvfb.is_some() { CaptureMode::VirtualDisplay } else { CaptureMode::Screencast }
}
