//! The local Docker Engine MCP server and its pixel surfaces. The desktop and
//! MCP endpoint use the same Engine selection and the same open surface.
mod engine;
mod tools;
mod view;

use crate::docs::Fonts;
use crate::hub::{Listed, Origin};
use engine::{ContainerId, Engine};
use omgui_contracts_base::surface::{SurfaceInfo, SurfaceMode, SurfaceUri};
use omgui_contracts_base::tools::ToolSpec;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use view::ViewKind;

pub use view::PendingInput;
pub const PEER_SERVER_NAME: &str = "peer-docker";
pub(crate) use view::View;

pub const SERVER_NAME: &str = "docker";
pub const MCP_NAME: &str = "docker";
pub type Approve = Arc<dyn Fn(String, String, String) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync>;
pub type Authorize = Arc<dyn Fn(String, String) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync>;

pub fn not_approved() -> Error {
    Error::new(Errc::PermissionDenied, "The local operator did not approve the Docker operation")
}

pub(crate) async fn approve_read(approval: Option<&Approve>, owner: &str, uri: &SurfaceUri) -> Result<()> {
    if uri.server() == SERVER_NAME && uri.name() != "containers" {
        let approve = approval.ok_or_else(not_approved)?;
        approve(owner.to_owned(), "View Docker output?".into(), uri.to_string()).await?;
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Docker {
    engine: tokio::sync::OnceCell<Engine>,
    next_probe: tokio::sync::Mutex<Option<Instant>>,
    offers: Mutex<Vec<SurfaceInfo>>,
}

impl Docker {
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn use_test_socket(&self, path: std::path::PathBuf) {
        assert!(self.engine.set(engine::tests::test_engine(path)).is_ok());
    }
    pub(crate) async fn refresh(&self) -> bool {
        let mut next = self.next_probe.lock().await;
        if next.is_some_and(|at| at > Instant::now()) {
            return false;
        }
        let mut offers = Vec::new();
        if let Ok(engine) = self.engine.get_or_try_init(Engine::discover).await
            && let Ok(rows) = engine.containers().await
        {
            offers.push(info("containers", "Docker containers".into()));
            for row in rows {
                let label: String = row.names.first().map_or_else(|| row.id.to_string(), |name| {
                    name.trim_start_matches('/').chars().filter(|c| !c.is_control()).take(100).collect()
                });
                offers.push(info(&format!("logs/{}", row.id), format!("Docker logs · {label}")));
                if row.state == "running" {
                    offers.push(info(&format!("exec/{}", row.id), format!("Docker exec · {label}")));
                }
            }
            offers[1..].sort_unstable_by(|a, b| a.name.cmp(&b.name).then_with(|| a.uri.as_str().cmp(b.uri.as_str())));
        }
        *next = Some(Instant::now() + Duration::from_secs(3));
        let mut existing = self.offers.locked();
        if *existing == offers {
            return false;
        }
        *existing = offers;
        true
    }

    pub(crate) fn list(&self, listed: &mut Vec<Listed>) {
        listed.extend(self.offers.locked().iter().map(|info| Listed {
            info: info.clone(), origin: Origin::Mcp(MCP_NAME.to_owned()), open: false, owner: None,
        }));
    }

    pub(crate) fn tools(&self, approval: Approve) -> Option<Vec<ToolSpec>> {
        Some(tools::specs(self.engine.get()?.clone(), Some(approval)))
    }

    pub(crate) async fn open(&self, uri: &SurfaceUri, fonts: Fonts) -> Result<Arc<View>> {
        self.refresh().await;
        let info = self.offers.locked().iter().find(|info| &info.uri == uri).cloned().ok_or_else(|| crate::not_found(uri))?;
        let kind = match uri.name().split_once('/') {
            None if uri.name() == "containers" => ViewKind::Containers,
            Some(("logs", id)) => ViewKind::Logs(id.parse::<ContainerId>()?),
            Some(("exec", id)) => ViewKind::Shell(id.parse::<ContainerId>()?),
            _ => return Err(crate::not_found(uri)),
        };
        let engine = self.engine.get().ok_or_else(|| crate::not_found(uri))?;
        Ok(View::new(info, kind, engine.clone(), fonts))
    }
}

fn info(name: &str, title: String) -> SurfaceInfo {
    SurfaceInfo {
        uri: SurfaceUri::new(SERVER_NAME, name).expect("Docker resource URI"), name: title,
        width: view::WIDTH, height: view::HEIGHT, mode: SurfaceMode::Pixel, mime: Some("image/png".into()),
    }
}
