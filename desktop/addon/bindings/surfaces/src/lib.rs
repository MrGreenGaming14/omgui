pub mod surfaces;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use futures::future::BoxFuture;
use napi::Result;
use omgui_napi::Lease;
use omgui_surfaces::{CaptureMode, McpEndpoint, SurfaceHub};
use tokio::sync::watch;
use tokio::task::AbortHandle;

type SessionFile<T> = fn(String, String, String) -> BoxFuture<'static, Result<Option<T>>>;
type Observe = for<'a> fn(&'a Lease, Arc<SurfaceHub>, watch::Sender<u64>) -> BoxFuture<'a, Option<AbortHandle>>;
type Endpoint = fn(Arc<SurfaceHub>) -> BoxFuture<'static, omgui_util_api::error::Result<McpEndpoint>>;

pub struct SurfaceHost {
    pub session_path: SessionFile<PathBuf>,
    pub session_document: SessionFile<(PathBuf, Vec<u8>)>,
    pub capture: fn(&Path) -> CaptureMode,
    pub save_capture: fn(&Path, CaptureMode) -> Result<()>,
    pub observe: Observe,
    pub endpoint: Endpoint,
}

static HOST: OnceLock<SurfaceHost> = OnceLock::new();

pub fn install(host: SurfaceHost) {
    assert!(HOST.set(host).is_ok(), "surface host already installed");
}

fn host() -> &'static SurfaceHost {
    #[cfg(test)]
    return HOST.get_or_init(|| {
        let host = omgui_app_node::surface_host();
        SurfaceHost {
            session_path: host.session_path, session_document: host.session_document,
            capture: host.capture, save_capture: host.save_capture,
            observe: host.observe, endpoint: host.endpoint,
        }
    });
    #[cfg(not(test))]
    HOST.get().expect("addon must install surface host")
}
