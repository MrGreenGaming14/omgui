mod launch;
#[cfg(test)]
mod native_workers_tests;
#[cfg(not(test))]
mod node_send;
mod session_activity;
mod session_controls;
mod sidebar_sessions;
mod voice;

#[cfg(test)]
mod session_tests;

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::sync::Arc;
use omgui_session::library::Library;

use napi::bindgen_prelude::Buffer;
use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_session::workspace::PromptDelivery;
use omgui_harness_api::workspace::{PromptMode, QueuedDelivery};
use omgui_harness_api::{DeliveryError, Prompt};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::SessionMode;
use omgui_harness_runtime::registry::HarnessEnv;
use omgui_projects::FileSettingsStore;
use omgui_settings::app::ConfigStore;
use crate::runtime::Lease;
use crate::configuration::{notes, sidebar_projects::{configured_folder, is_local_absolute, registered_folder_available}};
use omgui_node_sessions::{QUEUED_ROW_PREFIX, decisions, not_running, queued_row_id, sent_files, sent_images};
use omgui_napi::{blocking, operation_error, validate_session_id};

fn archived_jam(app: &omgui_app::Application, session: &str) -> Result<Option<(String, omgui_jam::board::Boards, omgui_jam::run::RunStore)>> {
    static JAM: std::sync::LazyLock<omgui_ext_api::Manifest> = std::sync::LazyLock::new(omgui_jam::extension::manifest);
    let config = app.config().load().map_err(|error| operation_error("Read Jam settings", error))?;
    if !config.extensions.get(&JAM.id).and_then(|entry| entry.enabled).unwrap_or(JAM.enabled_by_default) {
        return Err(Error::from_reason("unknown or disabled extension tile"));
    }
    let root = match app.delegation_ancestors(session) {
        Ok(mut ancestors) => ancestors.pop(),
        Err("parent_not_active") => None,
        Err(error) => return Err(operation_error("Read Jam session", error)),
    };
    let Some(root) = root else { return Ok(None) };
    let boards = app.extension_history_dir(&JAM, "boards").map_err(|error| operation_error("Find Jam boards", error))?;
    let runs = app.extension_history_dir(&JAM, "runs").map_err(|error| operation_error("Find Jam runs", error))?;
    Ok(Some((root,
        omgui_jam::board::Boards::open(boards).map_err(|error| operation_error("Read Jam boards", error))?,
        omgui_jam::run::RunStore::open(runs).map_err(|error| operation_error("Read Jam runs", error))?,
    )))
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
    let mut changes = if !wait.is_zero() && known.is_some() {
        lease.application().map(|app| app.extension_changes("jam")).transpose()
            .map_err(|error| operation_error("Watch Jam", error))?
    } else { None };
    let read = move |lease: &Lease| {
        let Some(app) = lease.application() else {
            let source = lease.application_history()?.map(|app| archived_jam(&app, &session_id)).transpose()?.flatten();
            return omgui_jam::extension::Jam::history(source, known.as_deref(), detail.as_deref(), reviews_only)
                .map_err(|error| operation_error("Read Jam", error));
        };
        let action = if reviews_only { "reviews" } else { "snapshot" };
        let value = app.extension_action("jam", "jam".into(), action.into(),
            serde_json::json!({"session":session_id,"known":known,"detail":detail}), false)
            .map_err(|error| operation_error("Read Jam", error))?;
        Ok::<_, Error>(match value {
            serde_json::Value::Null => None,
            serde_json::Value::String(text) => Some(text),
            snapshot => Some(snapshot.to_string()),
        })
    };
    let (snapshot, read) = blocking(move || Ok((read(&lease)?, read))).await?;
    if let Some(snapshot) = snapshot {
        return Ok(snapshot);
    }
    if wait.is_zero() {
        return Ok("null".into());
    }
    if let Some(changes) = changes.as_mut() {
        let _ = tokio::time::timeout(wait, async {
            while let Ok(path) = changes.recv().await {
                if !reviews_only || path == "runs" { break; }
            }
        }).await;
    } else {
        tokio::time::sleep(wait).await;
    }
    let lease = Lease::acquire(data_dir).await?;
    let snapshot = blocking(move || read(&lease)).await?;
    Ok(snapshot.unwrap_or_else(|| "null".into()))
}

#[napi]
async fn jam_library(data_dir: String, session_id: String, request: String) -> Result<String> {
    validate_session_id(&session_id)?;
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?;
    blocking(move || {
        let request: serde_json::Value = serde_json::from_str(&request).map_err(|error| operation_error("Saved jams", error))?;
        lease.application().expect("the workspace application is loaded")
            .extension_action("jam", "jam".into(), "jamLibrary".into(), serde_json::json!({"session":session_id,"request":request}), true)
            .map(|result| result.to_string()).map_err(|error| operation_error("Saved jams", error))
    }).await
}

#[napi]
async fn jam_action(data_dir: String, session_id: String, action: String) -> Result<()> {
    validate_session_id(&session_id)?;
    let action = serde_json::from_str::<serde_json::Value>(&action)
        .map_err(|error| Error::new(Status::InvalidArg, format!("Invalid Jam action: {error}")))?;
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?;
    blocking(move || {
        lease.application().expect("the workspace application is loaded")
            .extension_action("jam", "jam".into(), if action["kind"] == "review" { "jamReview" } else { "action" }.into(),
                serde_json::json!({"session":session_id,"action":action}), action["kind"] == "review").map(drop).map_err(|error| operation_error("Update Jam", error))
    }).await
}

#[napi]
async fn session_project_root(
    data_dir: String,
    id: String,
    protect_data: Option<bool>,
    project: Option<String>,
) -> Result<String> {
    use omgui_core_api::attr;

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
        let registered = root.str_attr(attr::PROJECT).filter(|p| !p.is_empty()).ok_or_else(unavailable)?;
        if project.as_deref().is_some_and(|selected| selected != registered) {
            return Err(Error::from_reason("This chat no longer belongs to the selected project"));
        }
        let folder = FileSettingsStore::in_data_dir(lease.data_dir()).load(registered)
            .map_err(|_| unavailable())?.folder.ok_or_else(unavailable)?;
        if !registered_folder_available(&folder) {
            return Err(unavailable());
        }
        if root.str_attr(attr::CWD).map(Path::new) != Some(folder.as_path()) {
            return Err(Error::from_reason("This chat's working folder no longer matches its registered project folder"));
        }
        if protect_data == Some(true) {
            let data = omgui_exec::paths::canonicalize(lease.data_dir()).map_err(|_| unavailable())?;
            if data.starts_with(&folder) || folder.starts_with(&data) {
                return Err(unavailable());
            }
        }
        folder.into_os_string().into_string().map_err(|_| unavailable())
    }).await
}

#[napi]
async fn harnesses(data_dir: String, target: Option<String>) -> Result<String> {
    let target = target.as_deref();
    if target.is_some_and(|target| target != "omp2") {
        return Err(Error::new(Status::InvalidArg, "Unknown harness target"));
    }
    let only_omp2 = target == Some("omp2");
    let lease = Lease::acquire(data_dir).await?;
    let (default, adapters) = blocking(move || {
        let (default, mut adapters): (_, Vec<_>) = if let Some(app) = lease.app() {
            let default = app.refresh_harnesses().map_err(|error| operation_error("Load harness settings", error))?;
            (default, omgui_app::HARNESSES.entries.iter()
                .filter(|entry| !only_omp2 || entry.id == "omp2")
                .filter_map(|entry| app.adapter(entry.id))
                .collect())
        } else {
            let settings = ConfigStore::in_dir(lease.data_dir()).load()
                .map_err(|error| operation_error("Load harness settings", error))?.harness;
            let env = HarnessEnv::default();
            (settings.default, omgui_app::HARNESSES.entries.iter()
                .filter(|entry| !only_omp2 || entry.id == "omp2")
                .map(|entry| {
                    (entry.build)(&env, settings.executables.get(entry.id).cloned())
                }).collect())
        };
        if !only_omp2
            && let Some(index) = adapters.iter().position(|adapter| adapter.harness() == default)
        {
            adapters[..=index].rotate_right(1);
        }
        Ok((default, adapters))
    }).await?;
    let defer_omp2 = target.is_none() && default != "omp2";
    let choices = futures::future::join_all(adapters.into_iter().map(|adapter| {
        let deferred = defer_omp2 && adapter.harness() == "omp2";
        async move {
            if deferred {
                return serde_json::json!({ "id": "omp2", "deferred": true, "unavailableReason": null });
            }
            let availability = adapter.picker_availability().await;
            let reason = if availability.is_ready() { None } else {
                Some(availability.detail.unwrap_or_else(|| "Unavailable".into()))
            };
            serde_json::json!({ "id": adapter.harness(), "unavailableReason": reason })
        }
    })).await;
    serde_json::to_string(&choices).map_err(|error| operation_error("Serialize harnesses", error))
}

fn infer_workspace_project(projects: &FileSettingsStore, cwd: &Path) -> omgui_util_api::error::Result<Option<String>> {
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
    if omgui_app::HARNESSES.find(&harness).is_none() {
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
            let cwd = omgui_exec::paths::canonicalize(&cwd).map_err(|error| operation_error("Open workspace folder", error))?;
            if !cwd.is_dir() {
                return Err(Error::new(Status::InvalidArg, "The workspace folder must be a directory"));
            }
            let project = infer_workspace_project(&projects, &cwd).unwrap_or_else(|error| {
                eprintln!("Starting without project context: {error}");
                None
            });
            (cwd, project)
        };
        Ok((lease, cwd, project))
    }).await?;
    let id = omgui_id::unique("omgui");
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
    launch::start(&lease, &harness, config).await?;
    Ok(id)
}

#[napi]
async fn reconnect_session(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let _projects = lease.lock_projects().await;
    launch::resume(&lease, &id, SessionConfig::default()).await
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

enum SendResult {
    Settled(DeliveryOutcome),
    Queued { sequence: u64, task: tokio::task::JoinHandle<DeliveryOutcome> },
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
                    root.str_attr(omgui_core_api::attr::ID) == Some(check_id.as_str())
                        && root.str_attr(omgui_core_api::attr::NODE) == Some(check_app.node())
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
            if let Err(error) = launch::resume(&lease, &id, SessionConfig::default()).await {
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
                root.str_attr(omgui_core_api::attr::ID) == Some(check_id.as_str())
                    && root.str_attr(omgui_core_api::attr::NODE) == Some(check_app.node())
                    && root.str_attr(omgui_core_api::attr::HARNESS) == Some("omp")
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
    let delivery = match app.send_with_mode(&id, prompt, mode.or(Some(PromptMode::Queue))).await {
        Ok(PromptDelivery::Queued { sequence, receipt }) => {
            let staged = staged.map(|staged| (staged, app.library().clone()));
            let staged_files = staged_files.map(|batch| (batch, app.library().clone()));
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
                if let Some((staged, library)) = staged {
                    finish_sent_images(library, id.clone(), staged, delivery.state == "rejected").await;
                }
                if let Some((batch, library)) = staged_files {
                    finish_sent_files(library, id, batch, delivery.state == "rejected").await;
                }
                delivery
            });
            return Ok(SendResult::Queued { sequence, task });
        }
        Ok(PromptDelivery::Sent) => DeliveryOutcome::from(Ok(())),
        Err(error) => DeliveryOutcome::from(Err(error)),
    };
    if let Some(staged) = staged {
        finish_sent_images(app.library().clone(), id.clone(), staged, delivery.state == "rejected").await;
    }
    if let Some(batch) = staged_files {
        finish_sent_files(app.library().clone(), id, batch, delivery.state == "rejected").await;
    }
    Ok(SendResult::Settled(delivery))
}

async fn finish_sent_images(library: Arc<Library>, id: String, staged: tempfile::TempDir, rejected: bool) {
    if rejected {
        blocking(move || {
            if sent_images::recorded(&library, &id, &sent_images::first_key(&staged)) == Some(false) {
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

async fn finish_sent_files(library: Arc<Library>, id: String, staged: tempfile::TempDir, rejected: bool) {
    if rejected {
        blocking(move || {
            if sent_files::recorded(&library, &id, sent_files::batch_dir_name(&staged)) == Some(false) {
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
        if !app.is_some_and(|app| sent_images::recorded(app.library(), &id, &key) == Some(true)) {
            return Ok(None);
        }
        Ok(sent_images::read(&data_dir, &id, &key).ok().map(Buffer::from))
    }).await
}

#[napi]
async fn answer(data_dir: String, id: String, decision: String, values: Vec<String>, reason: Option<String>) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    decisions::answer(app, &id, &decision, values, reason.unwrap_or_default()).await
}
