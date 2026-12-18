mod fixture;

pub use fixture::{application, until};
use omgui_app::Application;
use omgui_contracts_harness::SessionConfig;
use std::path::Path;

pub async fn start(app: &Application, cwd: &Path, id: &str) {
    app.start("omp", SessionConfig { session_id: id.into(), cwd: cwd.into(), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
}
