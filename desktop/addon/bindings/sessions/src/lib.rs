mod platform;
mod session_changes;
mod transcript_stream;
mod workloads;
pub mod decisions;
pub mod sent_files;
pub mod sent_images;
pub mod session_usage;
pub mod transcript;

use std::sync::{Arc, OnceLock};
use napi::{Error, Result};
use napi_derive::napi;
use omgui_napi::{self as workspace, blocking, operation_error, validate_session_id};
use serde_json::Value;
use session_changes::Changes;

pub type SessionHandle = Arc<dyn omgui_session::services::Sessions>;
type OpenHistory = fn(&workspace::Lease) -> Result<Option<SessionHandle>>;
static OPEN_HISTORY: OnceLock<OpenHistory> = OnceLock::new();

pub fn install(open: OpenHistory) {
    OPEN_HISTORY.set(open).expect("session history already installed");
}

pub struct Lease {
    workspace: workspace::Lease,
    changes: Arc<Changes>,
}

impl std::ops::Deref for Lease {
    type Target = workspace::Lease;

    fn deref(&self) -> &Self::Target { &self.workspace }
}

impl Lease {
    pub async fn acquire(data_dir: String) -> Result<Self> {
        let workspace = workspace::Lease::acquire(data_dir).await?;
        let changes = workspace.state().resource();
        Ok(Self { workspace, changes })
    }

    pub fn app(&self) -> Option<&SessionHandle> {
        self.changes.sessions.get()
    }

    async fn history<T: Send + 'static>(
        self,
        read: impl FnOnce(Option<&SessionHandle>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let open = OPEN_HISTORY.get().expect("addon must install session history");
        blocking(move || read(open(&self.workspace)?.as_ref())).await
    }
}

pub fn attach(state: &workspace::State, app: SessionHandle) {
    let changes = state.resource::<Changes>();
    let app = changes.sessions.get_or_init(|| app);
    changes.attach(app);
}

pub fn loaded(state: &workspace::State) -> Option<SessionHandle> {
    state.resource::<Changes>().sessions.get().cloned()
}

async fn with_loaded_app<T: Send + 'static>(
    data_dir: String,
    read: impl FnOnce(&SessionHandle) -> Result<T> + Send + 'static,
) -> Result<Option<T>> {
    let Some(workspace) = workspace::existing(data_dir).await? else { return Ok(None) };
    let Some(app) = loaded(workspace.state()) else { return Ok(None); };
    blocking(move || {
        let _lease = workspace;
        read(&app).map(Some)
    }).await
}

pub fn not_running(id: &str) -> Error {
    Error::from_reason(format!("Session {id} isn't running"))
}

pub const QUEUED_ROW_PREFIX: &str = "queue:";

pub fn queued_row_id(sequence: u64) -> String {
    format!("{QUEUED_ROW_PREFIX}{sequence}")
}

#[napi]
pub async fn transcript(data_dir: String, id: String) -> Result<String> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let changes = lease.changes.clone();
    lease.history(move |app| {
        let app = app.ok_or_else(|| Error::from_reason(format!("Session {id} doesn't exist")))?;
        let binding = app.binding(&id);
        let (dom, stream) = changes.snapshot(app, &id, binding.is_some())?;
        let mut projected = transcript::project_local_chat(&dom);
        if let Some(model) = dom.root().and_then(|root| root.str_attr(omgui_core_api::attr::MODEL)) {
            projected["model"] = Value::String(model.to_owned());
        }
        if let Some(token) = stream { projected["stream"] = Value::String(token); }
        if let Some(commands) = transcript::project_commands(&dom, binding.as_deref().map(|binding| binding.harness())) {
            projected["commands"] = commands;
        }
        if binding.as_ref().is_some_and(|binding| binding.state() == omgui_harness_api::SessionState::Running)
            && let Some(turn) = dom.root().and_then(|root| dom.children_of_kind(root.id, omgui_core_api::ElementKind::Turn).last())
                .filter(|turn| turn.str_attr(omgui_core_api::attr::STATUS) == Some(omgui_core_api::TurnStatus::Running.as_str()))
        {
            projected["activeTurn"] = Value::String(turn.id.0.to_string());
        }
        if binding.is_none() {
            projected["working"] = Value::Bool(false);
            if let Some(decisions) = projected["decisions"].as_array_mut() {
                decisions.retain(|card| card["status"] == "cancelled");
            }
            projected.as_object_mut().expect("a transcript is an object").remove("composerActivity");
            if let Some(reason) = app.session_disconnect(&id) {
                projected["disconnect"] = Value::String(reason);
            }
        } else {
            let rows = projected["messages"].as_array_mut().expect("transcript message list");
            app.visit_queued_prompts(&id, &mut |sequence, prompt| {
                let text = prompt.text.as_str();
                let images = prompt.sent_images.len();
                let files = prompt.context.as_deref().map(sent_files::parse_manifest_files).unwrap_or_default();
                let preview = if text.trim().is_empty() && (images > 0 || !files.is_empty()) {
                    match (images, files.len()) {
                        (i, 0) => format!("{i} image attachment{}", if i == 1 { "" } else { "s" }),
                        (0, f) => format!("{f} file attachment{}", if f == 1 { "" } else { "s" }),
                        (i, f) => format!("{i} image{}, {f} file attachment{}", if i == 1 { "" } else { "s" }, if f == 1 { "" } else { "s" }),
                    }
                } else { text.to_owned() };
                let mut row = serde_json::json!({"id": queued_row_id(sequence), "role": "queued", "text": preview});
                if !files.is_empty() {
                    row["files"] = serde_json::to_value(&files).unwrap_or_else(|_| Value::Array(Vec::new()));
                }
                rows.push(row);
            });
        }
        Ok(projected.to_string())
    }).await
}

#[napi]
pub async fn interrupt(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    app.interrupt(&id).await.map_err(|error| operation_error("Interrupt session", error))
}

#[napi]
pub fn init_workload() -> Option<String> {
    match omgui_workload::init() {
        omgui_workload::Protection::Unavailable(reason) if platform::workload::REPORT_UNAVAILABLE => Some(reason),
        _ => None,
    }
}

#[napi]
pub fn shutdown_workload() {
    omgui_workload::shutdown();
}

pub fn workload_usage() -> (u64, u64) {
    let total = omgui_workload::snapshot().total;
    (total.tasks, total.memory)
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn desktop_startup_without_a_workload_manager() {
        const CHILD: &str = "OMGUI_TEST_NO_MANAGER";
        if cfg!(any(windows, target_os = "linux")) && std::env::var_os(CHILD).is_none() {
            let empty = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("PATH", empty.path()).env(CHILD, "1").output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        let warning = init_workload();
        if cfg!(target_os = "linux") {
            assert!(warning.unwrap().contains("Linux cgroup protection unavailable"));
        } else if cfg!(windows) {
            assert_eq!(warning, None, "Windows should initialize Job Objects without PATH");
            #[cfg(windows)]
            tokio::runtime::Runtime::new().unwrap().block_on(omgui_napi::test_host::with_workspace(check_windows_stop));
        } else {
            assert_eq!(warning, None, "unsupported platforms should not show a startup warning");
        }
        shutdown_workload();
    }

    #[cfg(windows)]
    async fn check_windows_stop(dir: &str) {
        use crate::workloads::*;
        use omgui_napi::test_host::response;
        use omgui_workload::{Owner, track};
        let mut command = std::process::Command::new("cmd.exe");
        command.args(["/d", "/q"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null());
        let mut child = track(&mut command, Owner::Terminal { id: 1, label: "shell".into() }).unwrap().spawn().unwrap();
        let sample = response(process_manager_snapshot(dir.into()).await);
        let row = &sample["groups"][0];
        assert_eq!(row["owner"]["kind"], "terminal");
        assert_eq!(row["canPause"], false);
        assert_eq!(row["canResume"], false);
        assert_eq!(row["canStop"], true);
        let id = row["id"].as_str().unwrap();
        let prompt = response(process_manager_request_stop(dir.into(), id.into()).await);
        assert!(child.try_wait().unwrap().is_none());
        process_manager_confirm_stop(dir.into(), id.into(), prompt["ticket"].as_str().unwrap().into()).await.unwrap();
        assert!(!child.wait().unwrap().success());
    }
}
