#[cfg(windows)]
mod chrome;
mod decisions;
mod full_output;
mod local_image;
mod mermaid;
#[cfg(windows)]
mod windows_image_file;
mod runtime;
mod sent_files;
mod sent_images;
mod transcript;
mod transcript_stream;
mod user_tile_store;
mod user_tiles;
mod session_controls;
mod session_activity;
mod session_changes;
mod session_usage;
mod voice;
mod accounts;
mod preferences;
mod profiles;
mod domain_screens;
mod usage;
mod updates;
mod notes;
mod project_files;
mod project_diff;
mod sidebar_sessions;
mod sidebar_projects;
mod surfaces;
mod theme;
mod tools;
mod session_tools;
mod sandbox;
mod workloads;
mod peers;
mod remote_shell;

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::time::Duration;

use napi::bindgen_prelude::{Array, AsyncBlock, AsyncBlockBuilder, Buffer, BufferSlice};
use napi::{Env, Error, Result, Status};
use napi_derive::napi;
use omgui_app::{Application, PromptDelivery, PromptMode, QueuedDelivery};
use omgui_contracts_harness::{DeliveryError, Prompt, SessionConfig};
use omgui_core::SessionMode;
use omgui_harness::registry::{HARNESSES, HarnessEnv, find};
use omgui_projects::FileSettingsStore;
use omgui_settings::app::ConfigStore;
use serde_json::Value;

use runtime::{Lease, blocking};
use sidebar_projects::{configured_folder, is_local_absolute, registered_folder_available};

pub(crate) fn operation_error(operation: &str, error: impl Display) -> Error {
    Error::from_reason(format!("{operation}: {error}"))
}

fn validate_session_id(id: &str) -> Result<()> {
    // Match the journal's id alphabet; never pass a path from the renderer.
    if (1..=128).contains(&id.len())
        && !id.starts_with('.')
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !(cfg!(windows) && id.ends_with('.'))
    {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, "Invalid local session id"))
    }
}

fn not_running(id: &str) -> Error {
    Error::from_reason(format!("Session {id} isn't running"))
}

#[napi]
async fn list_sessions(data_dir: String) -> Result<String> {
    Lease::acquire(data_dir).await?.history(|app| {
        let Some(app) = app else { return Ok("[]".into()); };
        let rows = app.list().map_err(|error| operation_error("List sessions", error))?;
        serde_json::to_string(&rows).map_err(|error| operation_error("Serialize sessions", error))
    }).await
}

#[napi]
async fn jam_snapshot(
    data_dir: String,
    session_id: String,
    known: Option<String>,
    detail: Option<String>,
    wait_ms: Option<u32>,
    reviews_only: Option<bool>,
) -> Result<String> {
    validate_session_id(&session_id)?;
    if let Some(detail) = &detail {
        validate_session_id(detail)?;
    }

    let wait = Duration::from_millis(u64::from(wait_ms.unwrap_or(0).min(30_000)));
    let reviews_only = reviews_only.unwrap_or_default();
    let lease = Lease::acquire(data_dir.clone()).await?;
    let changes = if !wait.is_zero() && known.is_some() {
        lease.app().map(Application::jam_changes).transpose()
            .map_err(|error| operation_error("Watch Jam", error))?
    } else {
        None
    };

    let read = move |app: Option<&Application>| {
        if reviews_only {
            return match app {
                Some(app) => app.session_jam_reviews_since(&session_id, known.as_deref())
                    .map_err(|error| operation_error("Read Jam programs", error)),
                None => Ok((known.as_deref() != Some("")).then(|| r#"{"revision":"","programs":[]}"#.to_owned())),
            };
        }
        let snapshot = match app {
            Some(app) => app.session_jam_snapshot_since(&session_id, known.as_deref(), detail.as_deref())
                .map_err(|error| operation_error("Read Jam", error))?,
            None => (known.as_deref() != Some("")).then(omgui_app::jam::JamSnapshot::default),
        };
        snapshot.map(|snapshot| serde_json::to_string(&snapshot)
            .map_err(|error| operation_error("Serialize Jam", error))).transpose()
    };
    // The first history read consumes the lease. Only the receivers and request
    // arguments survive into the wait, so workspace shutdown cannot be blocked.
    let (snapshot, read) = lease.history(move |app| Ok((read(app)?, read))).await?;
    if let Some(snapshot) = snapshot {
        return Ok(snapshot);
    }
    if wait.is_zero() {
        return Ok("null".into());
    }
    let Some((mut board, mut runs)) = changes else {
        tokio::time::sleep(wait).await;
        return Ok("null".into());
    };
    let _ = tokio::time::timeout(wait, async {
        tokio::select! {
            _ = board.changed(), if !reviews_only => {},
            _ = runs.changed() => {},
        }
    }).await;
    let snapshot = Lease::acquire(data_dir).await?.history(read).await?;
    Ok(snapshot.unwrap_or_else(|| "null".into()))
}

#[napi]
async fn jam_library(data_dir: String, session_id: String, request: String) -> Result<String> {
    validate_session_id(&session_id)?;
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?;
    blocking(move || {
        lease.app().expect("the workspace application is loaded")
            .session_jam_library(&session_id, &request).map_err(|error| operation_error("Saved jams", error))
    }).await
}

#[napi]
async fn jam_action(data_dir: String, session_id: String, action: String) -> Result<()> {
    validate_session_id(&session_id)?;
    let action = serde_json::from_str::<omgui_app::jam::JamAction>(&action)
        .map_err(|error| Error::new(Status::InvalidArg, format!("Invalid Jam action: {error}")))?;
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?;
    blocking(move || {
        lease.app().expect("the workspace application is loaded")
            .session_jam_action(&session_id, action).map_err(|error| operation_error("Update Jam", error))
    }).await
}

/// Only the registered local folder can grant access. The recorded cwd must
/// agree with it, but neither a journal path nor renderer input grants access.
#[napi]
async fn session_project_root(data_dir: String, id: String, protect_data: Option<bool>) -> Result<String> {
    use omgui_core::attr;

    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    blocking(move || {
        let unavailable = || Error::from_reason("The local project folder is unavailable");
        let dom = app.snapshot(&id).map_err(|_| unavailable())?;
        let root = dom.root().ok_or_else(unavailable)?;
        if root.str_attr(attr::ID) != Some(id.as_str()) || root.str_attr(attr::NODE) != Some(app.node()) {
            return Err(unavailable());
        }
        let project = root.str_attr(attr::PROJECT).filter(|p| !p.is_empty()).ok_or_else(unavailable)?;
        let folder = FileSettingsStore::in_data_dir(lease.data_dir()).load(project)
            .map_err(|_| unavailable())?.folder.ok_or_else(unavailable)?;
        if !registered_folder_available(&folder) {
            return Err(unavailable());
        }
        if root.str_attr(attr::CWD).map(Path::new) != Some(folder.as_path()) {
            return Err(Error::from_reason("This chat's working folder no longer matches its registered project folder"));
        }
        if protect_data == Some(true) {
            // A user can register a broad root like their home folder. Do not let a
            // recursive search enumerate the application's own workspace data.
            let data = omgui_util::fs::canonicalize(lease.data_dir()).map_err(|_| unavailable())?;
            if data.starts_with(&folder) || folder.starts_with(&data) {
                return Err(unavailable());
            }
        }
        folder.into_os_string().into_string().map_err(|_| unavailable())
    }).await
}

#[napi]
async fn transcript(data_dir: String, id: String) -> Result<String> {
    validate_session_id(&id)?;
    Lease::acquire(data_dir).await?.history(move |app| {
        let app = app.ok_or_else(|| Error::from_reason(format!("Session {id} doesn't exist")))?;
        let binding = app.binding(&id);
        let (dom, stream) = session_changes::snapshot(app, &id, binding.is_some())?;
        let mut projected = transcript::project(&dom);
        if let Some(model) = dom.root().and_then(|root| root.str_attr(omgui_core::attr::MODEL)) {
            projected["model"] = Value::String(model.to_owned());
        }
        if let Some(token) = stream { projected["stream"] = Value::String(token); }
        if let Some(commands) = transcript::project_commands(&dom, binding.as_deref().map(|binding| binding.harness())) {
            projected["commands"] = commands;
        }
        if binding.as_ref().is_some_and(|binding| binding.state() == omgui_contracts_harness::SessionState::Running)
            && let Some(turn) = dom.root().and_then(|root| dom.children_of_kind(root.id, omgui_core::ElementKind::Turn).last())
                .filter(|turn| turn.str_attr(omgui_core::attr::STATUS) == Some(omgui_core::TurnStatus::Running.as_str()))
        {
            projected["activeTurn"] = Value::String(turn.id.0.to_string());
        }
        if binding.is_none() {
            // Abandoned or externally owned turns are history, not controls for this runtime. A
            // settled card still explains why its harness stopped; a waiting one must not look answerable.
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
            app.visit_queued_prompts_summary(&id, |sequence, text, images, context| {
                let files = context.map(sent_files::parse_manifest_files).unwrap_or_default();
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
async fn harnesses(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let adapters = blocking(move || {
        let (default, mut adapters): (_, Vec<_>) = if let Some(app) = lease.app() {
            let default = app.refresh_harnesses().map_err(|error| operation_error("Load harness settings", error))?;
            (default, HARNESSES.iter().filter_map(|entry| app.adapter(entry.id)).collect())
        } else {
            let settings = ConfigStore::in_dir(lease.data_dir()).load()
                .map_err(|error| operation_error("Load harness settings", error))?.harness;
            let env = HarnessEnv::default();
            (settings.default, HARNESSES.iter().map(|entry| {
                (entry.build)(&env, settings.executables.get(entry.id).cloned())
            }).collect())
        };
        if let Some(index) = adapters.iter().position(|adapter| adapter.harness() == default) {
            adapters[..=index].rotate_right(1);
        }
        Ok(adapters)
    }).await?;
    let choices = futures::future::join_all(adapters.into_iter().map(|adapter| async move {
        let availability = adapter.availability().await;
        let reason = if availability.is_ready() { None } else {
            Some(availability.detail.unwrap_or_else(|| "Unavailable".into()))
        };
        serde_json::json!({ "id": adapter.harness(), "unavailableReason": reason })
    })).await;
    serde_json::to_string(&choices).map_err(|error| operation_error("Serialize harnesses", error))
}

fn infer_workspace_project(projects: &FileSettingsStore, cwd: &Path) -> omgui_util::error::Result<Option<String>> {
    if !is_local_absolute(cwd) {
        return Ok(None);
    }
    let mut found = None;
    for name in projects.note_projects()?.into_iter().filter(|name| notes::valid_project(name)) {
        if projects.load(&name)?.folder.as_deref() == Some(cwd) {
            if found.is_some() {
                return Ok(None);
            }
            found = Some(name);
        }
    }
    Ok(found)
}

#[napi]
async fn start_session(data_dir: String, harness: String, cwd: String, choices: Option<String>, project: Option<String>) -> Result<String> {
    if find(&harness).is_none() {
        return Err(Error::new(Status::InvalidArg, format!("Unknown harness {harness:?}")));
    }
    if project.as_deref().is_some_and(|name| !notes::valid_project(name)) {
        return Err(Error::new(Status::InvalidArg, "Invalid project name"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let _projects = lease.lock_projects().await;
    let cwd = PathBuf::from(cwd);
    let (lease, cwd, project) = blocking(move || {
        let projects = FileSettingsStore::in_data_dir(lease.data_dir());
        let (cwd, project) = if let Some(name) = project {
            let folder = configured_folder(&lease, &projects, &name)?
                .ok_or_else(|| Error::from_reason(format!("Project {name:?} has no working folder")))?;
            if !registered_folder_available(&folder) {
                return Err(Error::from_reason(format!("Project {name:?} folder {} is unavailable. Restore or replace it and try again.", folder.display())));
            }
            if cwd != folder {
                return Err(Error::from_reason(format!("Project {name:?} uses {}. Review its working folder and try again.", folder.display())));
            }
            (folder, Some(name))
        } else {
            if !cwd.is_absolute() {
                return Err(Error::new(Status::InvalidArg, "Choose an absolute workspace folder"));
            }
            let cwd = omgui_util::fs::canonicalize(&cwd).map_err(|error| operation_error("Open workspace folder", error))?;
            if !cwd.is_dir() {
                return Err(Error::new(Status::InvalidArg, "The workspace folder must be a directory"));
            }
            // Broken project metadata does not authorize project context, but
            // it does not prevent a chat in the folder the user chose.
            let project = infer_workspace_project(&projects, &cwd).unwrap_or_else(|error| {
                eprintln!("Starting without project context: {error}");
                None
            });
            (cwd, project)
        };
        Ok((lease, cwd, project))
    }).await?;
    let id = omgui_util::text::unique("omgui");
    let app = lease.load().await?;
    blocking({
        let app = app.clone();
        move || app.refresh_harnesses().map_err(|error| operation_error("Load harness settings", error))
    }).await?;
    let config = session_controls::launch_config(app, &harness, choices, SessionConfig {
        session_id: id.clone(),
        cwd,
        project,
        ..SessionConfig::default()
    }).await?;
    updates::start(&lease, &harness, config).await?;
    Ok(id)
}

#[napi]
async fn reconnect_session(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let _projects = lease.lock_projects().await;
    updates::resume(&lease, &id, SessionConfig::default()).await
}

#[napi(object)]
struct DeliveryOutcome {
    pub state: String,
    pub message: Option<String>,
}

impl DeliveryOutcome {
    fn rejected(message: String) -> Self {
        Self { state: "rejected".into(), message: Some(message) }
    }

    fn unconfirmed(message: String) -> Self {
        Self { state: "unconfirmed".into(), message: Some(message) }
    }
}

impl From<std::result::Result<(), DeliveryError>> for DeliveryOutcome {
    fn from(delivery: std::result::Result<(), DeliveryError>) -> Self {
        match delivery {
            Ok(()) => Self { state: "accepted".into(), message: None },
            Err(DeliveryError::Rejected(error)) => Self::rejected(error.to_string()),
            Err(DeliveryError::Uncertain(error)) => Self::unconfirmed(error.to_string()),
        }
    }
}

#[napi(object, object_from_js = false)]
struct SendOutcome {
    pub state: String,
    pub message: Option<String>,
    pub row_id: Option<String>,
    pub delivery: Option<AsyncBlock<DeliveryOutcome>>,
}

enum SendResult {
    Settled(DeliveryOutcome),
    Queued { sequence: u64, task: tokio::task::JoinHandle<DeliveryOutcome> },
}

#[napi(object)]
struct PromptFileInput {
    pub name: String,
    pub bytes: Buffer,
}

#[napi]
fn send(env: Env, data_dir: String, id: String, text: String, images: Option<Array<'_>>, mode: Option<String>,
    files: Option<Array<'_>>, turn: Option<String>) -> Result<AsyncBlock<SendOutcome>>
{
    let input = validate_session_id(&id).and_then(|()| {
        let mode = match mode.as_deref() {
            None => None,
            Some("steer") => {
                let turn = turn.as_deref().map(str::parse::<u64>).transpose()
                    .map_err(|_| Error::new(Status::InvalidArg, "The steering turn must be a journal node ID"))?;
                Some(PromptMode::Steer { turn: turn.map(omgui_core::NodeId) })
            }
            Some("queue") => Some(PromptMode::Queue),
            Some(_) => return Err(Error::new(Status::InvalidArg, "Message delivery must be 'steer' or 'queue'")),
        };
        let images = prompt_images(images)?;
        let files = prompt_files(files)?;
        if images.is_empty() && files.is_empty() && text.trim().is_empty() {
            return Err(Error::new(Status::InvalidArg, "Enter a message to send"));
        }
        Ok((images, files, mode))
    });
    AsyncBlockBuilder::build_with_map(&env, async move {
        let (images, files, mode) = input?;
        send_prompt(data_dir, id, text, images, files, mode).await
    }, |env, result| {
        Ok(match result {
            SendResult::Settled(DeliveryOutcome { state, message }) => SendOutcome { state, message, row_id: None, delivery: None },
            SendResult::Queued { sequence, task } => {
                let delivery = AsyncBlockBuilder::new(async move {
                    Ok(task.await.unwrap_or_else(|_| DeliveryOutcome::unconfirmed("The delivery receipt was lost.".into())))
                }).build(&env)?;
                SendOutcome { state: "queued".into(), message: None, row_id: Some(queued_row_id(sequence)), delivery: Some(delivery) }
            }
        })
    })
}

const QUEUED_ROW_PREFIX: &str = "queue:";

fn queued_row_id(sequence: u64) -> String {
    format!("{QUEUED_ROW_PREFIX}{sequence}")
}

#[napi]
async fn withdraw_queued_message(data_dir: String, id: String, row_id: String) -> Result<()> {
    validate_session_id(&id)?;
    let sequence = row_id.strip_prefix(QUEUED_ROW_PREFIX).and_then(|value| value.parse().ok())
        .ok_or_else(|| Error::new(Status::InvalidArg, "Invalid queued message ID"))?;
    let lease = Lease::acquire(data_dir).await?;
    if lease.app().is_some_and(|app| app.withdraw_queued_message(&id, sequence)) {
        Ok(())
    } else {
        Err(Error::from_reason("Queued message can no longer be withdrawn"))
    }
}

fn prompt_images(images: Option<Array<'_>>) -> Result<Vec<Vec<u8>>> {
    let mut owned = Vec::new();
    if let Some(images) = images {
        if images.len() > sent_images::MAX_IMAGES {
            return Err(Error::new(Status::InvalidArg, "Send at most 8 images at a time"));
        }
        let mut remaining = sent_images::MAX_BYTES;
        owned.reserve_exact(images.len() as usize);
        for index in 0..images.len() {
            let bytes = images.get::<BufferSlice<'_>>(index)?
                .ok_or_else(|| Error::new(Status::InvalidArg, "Images must be buffers"))?;
            remaining = remaining.checked_sub(bytes.len())
                .ok_or_else(|| Error::new(Status::InvalidArg, "Images must total at most 16 MiB"))?;
            if !bytes.starts_with(sent_images::PNG_SIGNATURE) {
                return Err(Error::new(Status::InvalidArg, "Images must be PNG"));
            }
            // Copy on the JS thread; a Buffer can be changed once its caller gets control back.
            owned.push(bytes.to_vec());
        }
    }
    Ok(owned)
}

fn prompt_files(files: Option<Array<'_>>) -> Result<Vec<sent_files::RawPromptFile>> {
    let mut owned = Vec::new();
    if let Some(files) = files {
        if files.len() > sent_files::MAX_FILES {
            return Err(Error::new(Status::InvalidArg, "Send at most 16 files at a time"));
        }
        let mut remaining = sent_files::MAX_BYTES;
        owned.reserve_exact(files.len() as usize);
        for index in 0..files.len() {
            let item = files.get::<PromptFileInput>(index)?
                .ok_or_else(|| Error::new(Status::InvalidArg, "Attached files must be { name, bytes } objects"))?;
            sent_files::validate_file_name(&item.name)
                .map_err(|reason| Error::new(Status::InvalidArg, reason))?;
            if item.bytes.starts_with(sent_images::PNG_SIGNATURE) {
                return Err(Error::new(Status::InvalidArg, "Send PNG attachments as images"));
            }
            remaining = remaining.checked_sub(item.bytes.len())
                .ok_or_else(|| Error::new(Status::InvalidArg, "Attached files must total at most 32 MiB"))?;
            owned.push(sent_files::RawPromptFile {
                name: item.name,
                bytes: item.bytes.to_vec(),
            });
        }
    }
    Ok(owned)
}

/// The app's own mode commands for a local omp session. The renderer and slash list need no
/// extra binding: an exact command changes the enforced mode before anything is forwarded.
fn mode_command(text: &str) -> Option<(SessionMode, Option<&str>)> {
    let text = text.trim();
    if text == "/plan" { return Some((SessionMode::Plan, None)); }
    if text == "/normal" { return Some((SessionMode::Normal, None)); }
    text.strip_prefix("/plan ").map(|rest| (SessionMode::Plan, Some(rest.trim())))
}

async fn send_prompt(data_dir: String, id: String, mut text: String, images: Vec<Vec<u8>>, files: Vec<sent_files::RawPromptFile>, mode: Option<PromptMode>) -> Result<SendResult> {
    let lease = Lease::acquire(data_dir).await?;
    let app = {
        let _projects = lease.lock_projects().await;
        let app = lease.load().await?;
        if !files.is_empty() {
            let check_app = app.clone();
            let check_id = id.clone();
            let is_local = blocking(move || {
                let dom = check_app.snapshot(&check_id)
                    .map_err(|error| operation_error("Inspect session", error))?;
                Ok(dom.root().is_some_and(|root| {
                    root.str_attr(omgui_core::attr::ID) == Some(check_id.as_str())
                        && root.str_attr(omgui_core::attr::NODE) == Some(check_app.node())
                }))
            }).await;
            match is_local {
                Ok(true) => {}
                Ok(false) => {
                    return Ok(SendResult::Settled(DeliveryOutcome::rejected(
                        "File attachments are only supported in local sessions.".into(),
                    )));
                }
                Err(error) => return Ok(SendResult::Settled(DeliveryOutcome::rejected(error.reason))),
            }
        }
        if app.binding(&id).is_none() {
            if let Some(reason) = app.session_disconnect(&id) {
                return Ok(SendResult::Settled(DeliveryOutcome::rejected(format!("Reconnect this session before sending. {reason}"))));
            }
            if matches!(mode, Some(PromptMode::Steer { .. })) {
                return Ok(SendResult::Settled(DeliveryOutcome::rejected("There is no active turn to steer. Use Send or Queue instead.".into())));
            }
            if let Err(error) = updates::resume(&lease, &id, SessionConfig::default()).await {
                return Ok(SendResult::Settled(DeliveryOutcome::rejected(error.reason)));
            }
        }
        app
    };
    if !files.is_empty() && sent_files::is_rename_command(&text)
        && app.binding(&id).is_some_and(|binding| binding.harness() == "claude-code") {
        return Ok(SendResult::Settled(DeliveryOutcome::rejected(
            "Remove the attached files before using Claude’s /rename command.".into(),
        )));
    }
    if let Some((target, remainder)) = mode_command(&text) {
        let check_app = app.clone();
        let check_id = id.clone();
        let local_omp = blocking(move || {
            Ok(check_app.snapshot(&check_id).ok().is_some_and(|dom| dom.root().is_some_and(|root| {
                root.str_attr(omgui_core::attr::ID) == Some(check_id.as_str())
                    && root.str_attr(omgui_core::attr::NODE) == Some(check_app.node())
                    && root.str_attr(omgui_core::attr::HARNESS) == Some("omp")
            })))
        }).await.unwrap_or(false);
        if local_omp {
            if !images.is_empty() || !files.is_empty() {
                return Ok(SendResult::Settled(DeliveryOutcome::rejected(
                    "A mode command can't carry attachments.".into(),
                )));
            }
            if let Err(error) = app.set_mode(&id, target).await {
                return Ok(SendResult::Settled(DeliveryOutcome::rejected(error.to_string())));
            }
            match remainder.filter(|rest| !rest.is_empty()) {
                Some(rest) => text = rest.to_owned(),
                None => return Ok(SendResult::Settled(DeliveryOutcome::from(Ok(())))),
            }
        }
    }
    let mut prompt = Prompt { text, ..Prompt::default() };
    let staged = if images.is_empty() {
        None
    } else {
        let dir = sent_images::session_dir(lease.data_dir(), &id);
        let (staged, attachments, keys) = match blocking(move || {
            sent_images::persist(&dir, images).map_err(|error| operation_error("Store sent images", error))
        }).await {
            Ok(persisted) => persisted,
            Err(error) => return Ok(SendResult::Settled(DeliveryOutcome::rejected(error.reason))),
        };
        (prompt.attachments, prompt.sent_images) = (attachments, keys);
        Some(staged)
    };
    let staged_files = if files.is_empty() {
        None
    } else {
        let dir = sent_images::session_dir(lease.data_dir(), &id);
        let (batch, manifest) = match blocking(move || {
            sent_files::persist(&dir, files).map_err(|error| operation_error("Store attached files", error))
        }).await {
            Ok(persisted) => persisted,
            Err(error) => return Ok(SendResult::Settled(DeliveryOutcome::rejected(error.reason))),
        };
        prompt.context = Some(match prompt.context {
            Some(existing) if !existing.is_empty() => format!("{existing}\n\n{manifest}"),
            _ => manifest,
        });
        Some(batch)
    };
    // A regular composer Send must still respect a busy turn or existing queue
    // if the live session has changed since the renderer chose its mode.
    let delivery = match app.send_with_mode(&id, prompt, mode.or(Some(PromptMode::Queue))).await {
        Ok(PromptDelivery::Queued { sequence, receipt }) => {
            let staged = staged.map(|staged| (staged, app.clone()));
            let staged_files = staged_files.map(|batch| (batch, app.clone()));
            // Settle the attachments even if the JS caller disappears. Losing the
            // sender after dispatch starts is not proof of a rejection.
            let task = tokio::spawn(async move {
                let delivery = match receipt.await {
                    Ok(Ok(QueuedDelivery::Withdrawn)) => {
                        if let Some((staged, _)) = staged {
                            blocking(move || staged.close().map_err(|error| operation_error("Remove withdrawn prompt images", error)))
                                .await.unwrap_or_else(|error| eprintln!("{error}"));
                        }
                        if let Some((batch, _)) = staged_files {
                            blocking(move || batch.close().map_err(|error| operation_error("Remove withdrawn prompt files", error)))
                                .await.unwrap_or_else(|error| eprintln!("{error}"));
                        }
                        return DeliveryOutcome { state: "withdrawn".into(), message: None };
                    }
                    Ok(result) => DeliveryOutcome::from(result.map(|_| ())),
                    Err(_) => DeliveryOutcome::unconfirmed("The delivery receipt was lost.".into()),
                };
                if let Some((staged, app)) = staged {
                    finish_sent_images(app.clone(), id.clone(), staged, delivery.state == "rejected").await;
                }
                if let Some((batch, app)) = staged_files {
                    finish_sent_files(app, id, batch, delivery.state == "rejected").await;
                }
                delivery
            });
            return Ok(SendResult::Queued { sequence, task });
        }
        Ok(PromptDelivery::Sent) => DeliveryOutcome::from(Ok(())),
        Err(error) => DeliveryOutcome::from(Err(error)),
    };
    if let Some(staged) = staged {
        finish_sent_images(app.clone(), id.clone(), staged, delivery.state == "rejected").await;
    }
    if let Some(batch) = staged_files {
        finish_sent_files(app.clone(), id, batch, delivery.state == "rejected").await;
    }
    Ok(SendResult::Settled(delivery))
}

async fn finish_sent_images(app: Application, id: String, staged: tempfile::TempDir, rejected: bool) {
    // Keep originals if a send may have queued them or a journal already owns them.
    if rejected {
        blocking(move || {
            if sent_images::recorded(&app, &id, &sent_images::first_key(&staged)) == Some(false) {
                if let Err(error) = staged.close() {
                    eprintln!("Remove rejected prompt images: {error}");
                }
            } else {
                let _ = staged.keep();
            }
            Ok(())
        }).await.unwrap_or_else(|error| eprintln!("Finish sent prompt images: {error}"));
    } else {
        let _ = staged.keep();
    }
}

async fn finish_sent_files(app: Application, id: String, staged: tempfile::TempDir, rejected: bool) {
    if rejected {
        blocking(move || {
            if sent_files::recorded(&app, &id, sent_files::batch_dir_name(&staged)) == Some(false) {
                if let Err(error) = staged.close() {
                    eprintln!("Remove rejected prompt files: {error}");
                }
            } else {
                let _ = staged.keep();
            }
            Ok(())
        }).await.unwrap_or_else(|error| eprintln!("Finish sent prompt files: {error}"));
    } else {
        let _ = staged.keep();
    }
}

#[napi]
async fn sent_image(data_dir: String, id: String, key: String) -> Result<Option<Buffer>> {
    validate_session_id(&id)?;
    if sent_images::split_key(&key).is_none() {
        return Err(Error::new(Status::InvalidArg, "Invalid sent image key"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let data_dir = lease.data_dir().to_owned();
    lease.history(move |app| {
        if !app.is_some_and(|app| sent_images::recorded(app, &id, &key) == Some(true)) {
            return Ok(None);
        }
        Ok(sent_images::read(&data_dir, &id, &key).ok().map(Buffer::from))
    }).await
}

#[napi]
async fn interrupt(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    app.interrupt(&id).await.map_err(|error| operation_error("Interrupt session", error))
}

#[napi]
async fn answer(data_dir: String, id: String, decision: String, values: Vec<String>, reason: Option<String>) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    decisions::answer(app, &id, &decision, values, reason.unwrap_or_default()).await
}

#[napi]
async fn user_tiles(data_dir: String, known: Option<String>) -> Result<Option<String>> {
    user_tiles::list(data_dir, known).await
}

#[napi]
async fn save_user_tile(data_dir: String, input: String) -> Result<()> {
    user_tiles::save(data_dir, input).await
}

#[napi]
async fn user_tile_preview(source: String, session_read: bool) -> Result<String> {
    user_tiles::preview(source, session_read).await
}

#[napi]
async fn render_mermaid_preview(source: String) -> mermaid::MermaidPreview {
    mermaid::preview(source).await
}

// Native host only: bind the confirmation dialog to the exact reviewed profile and source.
#[napi]
async fn review_user_tile(data_dir: String, id: String) -> Result<String> {
    user_tiles::review(data_dir, id).await
}

#[napi]
async fn grant_user_tile(data_dir: String, id: String, allow: bool, reviewed: Option<String>) -> Result<()> {
    user_tiles::grant(data_dir, id, allow, reviewed).await
}

#[napi]
async fn run_user_tile(data_dir: String, instance: String, session: Option<String>, event: Option<String>,
    expected: Option<String>) -> Result<String> {
    user_tiles::run(data_dir, instance, session, event, expected).await
}

#[napi]
async fn migrate_legacy_data(data_dir: String) -> Result<()> {
    blocking(move || {
        let data = std::path::Path::new(&data_dir);
        let base = data.parent().filter(|_| data.file_name().is_some_and(|name| name == "omgui"))
            .ok_or_else(|| Error::new(Status::InvalidArg, "Expected the Oh My GUI data directory"))?;
        match omgui_util::fs::migrate_data_dir(base, "loa", "omgui") {
            Ok(_) => Ok(()),
            // Another launcher may have completed the move already.
            Err(_) if data.is_dir() => Ok(()),
            Err(error) => Err(operation_error("Move the legacy loa data directory to omgui", error)),
        }
    }).await
}

#[napi]
fn init_workload() -> Option<String> {
    match omgui_util::workload::init() {
        omgui_util::workload::Protection::Unavailable(reason) if cfg!(target_os = "linux") => Some(reason),
        _ => None,
    }
}

#[napi]
fn shutdown_workload() {
    omgui_util::workload::shutdown();
}

// Native host only: quitting must release live harnesses and journal writers.
#[napi]
async fn shutdown(data_dir: String) -> Result<()> {
    runtime::shutdown(data_dir).await
}
