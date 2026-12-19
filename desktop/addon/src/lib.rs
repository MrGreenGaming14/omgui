use omgui_node_accounts as _;
use omgui_node_files as _;
use omgui_node_mermaid as _;
use omgui_node_peers as _;
use omgui_node_profiles as _;
use omgui_node_runtime::{Factory, Services};
use omgui_app::Application;
use std::sync::Arc;
use omgui_node_sessions as _;
use omgui_node_settings as _;
use omgui_node_surfaces as _;
use omgui_node_theme as _;
use omgui_node_tools as _;
use omgui_node_transcript as _;
use omgui_node_updates as _;
use omgui_node_workspace as _;

fn services(app: Application) -> Services {
    let app = Arc::new(app);
    Services { sessions: app.clone(), peers: app.clone(), hosts: app }
}

// Like the N-API registrations above, only register function pointers at load time.
// Workspace I/O and harness construction stay lazy and scoped to each lease.
ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn install_services() {
        omgui_node_runtime::install(Factory {
            load: |path| Application::load(path).map(services),
            local: |path, key, node| Application::open_local(path, key, node).map(services),
            sessions: |library, path, node| Arc::new(Application::new(library, path, node)),
            saved_rust_status: Application::saved_rust_sharing_status,
            empty_jam: || serde_json::to_string(&omgui_app::jam::JamSnapshot::default()),
        });
    }
}
