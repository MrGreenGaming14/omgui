use std::sync::Arc;

use omgui_contracts_base::tools::ToolSpec;
use omgui_remote::{Audit, AuditRecord, RemoteHttp, RemoteService, RemoteServiceConfig};
use omgui_ui_core::app::App;

const AUDIT_ROWS: usize = 200;

pub struct Remote {
    pub service: Arc<RemoteService>,
    pub tools: Vec<ToolSpec>,
    pub http: Option<Result<Arc<RemoteHttp>, String>>,
}

impl Remote {
    pub fn new(app: &App) -> (Self, Option<String>) {
        let services = &app.services;
        let path = services.dirs.data.join("remote-audit.db");
        let (audit, warning) = match Audit::open(&path) {
            Ok(audit) => (audit, None),
            Err(error) => (Audit::memory(), Some(format!("Can't open the remote audit log {} ({error}); this run logs in memory", path.display()))),
        };
        let service = services.application.configure_ssh(audit, RemoteServiceConfig::from_home(&services.home),
            Some((services.netd.clone(), services.node.identity.clone())));
        let tools = omgui_remote::tools(Arc::clone(&service));
        (Self { service, tools, http: None }, warning)
    }

    pub fn forget(&self, session: &str) {
        if let Some(Ok(http)) = &self.http { http.forget(session); }
    }

    pub fn audit(&self, host: String) -> impl Future<Output = Result<Vec<AuditRecord>, String>> + Send + use<> {
        let audit = Arc::clone(self.service.audit());
        async move { tokio::task::spawn_blocking(move || audit.query(Some(&host), AUDIT_ROWS)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string()) }
    }
}

pub fn utc(at_ms: i64) -> String {
    let iso = omgui_util::time::format_iso_ms(at_ms);
    format!("{} UTC", iso.get(..19).unwrap_or_default().replace('T', " "))
}
