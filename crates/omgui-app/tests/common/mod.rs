#![allow(dead_code)]

use std::{path::Path, sync::Arc, time::Duration};

use omgui_app::Application;
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_harness::{Capabilities, SessionConfig};
use omgui_core::{Dom, Draft};
use omgui_harness::testing::ScriptedAdapter;
use omgui_session::library::Library;
use omgui_settings::app::SessionHook;
use omgui_util::error::{Errc, Result, fail};

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

pub fn application(directory: &Path) -> Application {
    let store = Store::new(directory.join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
    let app = Application::new(library, directory.to_owned(), "test-node".into());
    // A scripted lead's advisor would still launch the real `omp` on PATH after each turn.
    app.config().edit(|config| {
        for harness in ["omp", "claude"] {
            config.set_session_hook(harness, SessionHook::Advisor, false);
        }
    }).unwrap();
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    app.register_adapter(Arc::new(parent), &["always-ask"]);
    app
}

pub async fn start(app: &Application, cwd: &Path, id: &str) {
    app.start("omp", SessionConfig { session_id: id.into(), cwd: cwd.into(), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
}

pub async fn until<T>(mut condition: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Some(value) = condition() { return value; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("the orchestrated action settles")
}
