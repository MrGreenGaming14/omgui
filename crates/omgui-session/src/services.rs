use std::path::{Path, PathBuf};
use futures::future::{BoxFuture, Shared};
use omgui_bus::SessionWriter;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use crate::workspace::{Activity, Delivery, Jam};
use omgui_harness_api::workspace::{AppEvent, CloseHook, Controls, LaunchAdmissionStatus, LaunchChoices, Selection};
use omgui_core_api::Dom;
use omgui_settings_api::{ProjectTools, SandboxSettings};
use omgui_settings_api::OmpFiles;
use tokio::sync::broadcast;
use std::sync::Arc;
use omgui_util_api::error::Result;
use crate::library::{Library, SessionRow};

pub type Retirement = Shared<BoxFuture<'static, Result<()>>>;
pub type CloseGuard = Box<dyn Send + Sync>;

pub trait History: Send + Sync {
    fn library(&self) -> &Arc<Library>;
    fn tool_settings(&self, project: &str) -> Result<(ProjectTools, SandboxSettings)>;
    fn node(&self) -> &str;
    fn data_dir(&self) -> &Path;
    fn list(&self) -> Result<Vec<SessionRow>>;
    fn snapshot(&self, id: &str) -> Result<Arc<Dom>>;
    fn bindings(&self) -> Vec<String>;
    fn binding(&self, id: &str) -> Option<Arc<dyn HarnessSession>>;
    fn binding_and_writer(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, Arc<SessionWriter>)>;
    fn session_disconnect(&self, id: &str) -> Option<String>;
    fn subscribe(&self) -> broadcast::Receiver<AppEvent>;
}

#[async_trait::async_trait]
pub trait Sessions: History + Delivery {
    fn on_close(&self, id: &str, hook: CloseHook) -> CloseGuard;
    fn request_delete(&self, id: &str) -> Result<BoxFuture<'static, Result<()>>>;
    fn retire(&self, id: &str, running: &Arc<dyn HarnessSession>) -> Option<Retirement>;
    async fn shutdown(&self) -> Result<()>;
    async fn close(&self, id: &str, delete: bool) -> Result<()>;
    fn bind(&self, id: &str, running: Arc<dyn HarnessSession>) -> Result<()>;
    fn register_adapter(&self, adapter: Arc<dyn Adapter>, modes: &'static [&'static str]);
    fn adapter(&self, id: &str) -> Option<Arc<dyn Adapter>>;
    fn refresh_harnesses(&self) -> Result<String>;
    fn session_config(&self, harness: &str, config: SessionConfig, dom: Option<&Dom>) -> SessionConfig;
    async fn start(&self, harness: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>>;
    async fn resume(&self, id: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>>;
    async fn configure_session_launch(&self, harness: &str, config: &mut SessionConfig, choices: LaunchChoices) -> Result<()>;
    async fn session_controls(&self, session: Option<&str>, harness: Option<&str>, catalog: bool, cwd: Option<PathBuf>, files: Option<OmpFiles>) -> Result<Controls>;
    async fn set_session_control(&self, id: &str, selection: Selection) -> Result<Option<String>>;
    fn launch_admission_status(&self) -> LaunchAdmissionStatus;
    fn activity(&self) -> &dyn Activity;
    fn jam(&self) -> &dyn Jam;
}
