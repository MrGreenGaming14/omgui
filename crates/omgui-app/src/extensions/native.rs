use super::*;
use omgui_harness_api::{NativeWorkerConfig, NativeWorkerState, NativeWorkerStatus};
use omgui_harness_runtime::HarnessSession;
use omgui_util_api::error::Errc;
use serde_json::json;
use std::time::Duration;
use tokio::sync::oneshot;

fn tools(app: &Application, entry: &Installed, session: &str, member: &str, attempt: &str, owner: &Arc<dyn HarnessSession>, allowed: &Value) -> Vec<ToolSpec> {
    entry.manifest.contributes.tools.iter().filter(|tool| allowed.as_array().is_some_and(|names| names.iter().any(|n| n == &tool.name))).map(|tool| {
        let app = Arc::downgrade(&app.0);
        let harness = Arc::downgrade(owner);
        let (session, member, attempt) = (session.to_owned(), member.to_owned(), attempt.to_owned());
        let (id, name) = (entry.manifest.id.clone(), tool.name.clone());
        ToolSpec {
            name: name.clone(), description: tool.description.clone(), input_schema: tool.input_schema.clone(),
            read_only: tool.read_only, destructive: tool.destructive,
            run: Arc::new(move |_, args| {
                let result = (|| {
                    let app = Application(app.upgrade().ok_or("worker owner closed")?);
                    app.try_orchestration(|runtime| {
                        let entry = runtime.state.interop.extensions.lookup(&id)?;
                        let live = runtime.sessions().get(&session).and_then(|s| s.live_harness()).ok_or("worker owner closed")?;
                        if !harness.ptr_eq(&Arc::downgrade(&live)) || !entry.workers.locked().contains_key(&attempt) { return Err("stale worker".to_owned()); }
                        let call = ToolCall { name: name.clone(), args, ctx: ToolContext { session: member.clone(), caller: None, parent: Some(session.clone()) } };
                        Ok(super::tool(runtime, &id, &member, call).0)
                    })?
                })();
                Box::pin(std::future::ready(Ok(result.unwrap_or_else(ToolOutput::error))))
            }),
        }
    }).collect()
}

pub(super) fn call(app: &Runtime, entry: &Installed, session: &str, op: &str, mut args: Value) -> RpcResult {
    let id = entry.manifest.id.clone();
    let attempt = args["attempt"].as_str().unwrap_or_default().to_owned();
    if op == "cancel" {
        entry.workers.locked().remove(&attempt);
        return Ok(Value::Null);
    }
    let (owner, launch) = if op == "recover" {
        let owner = app.sessions().get(session).and_then(|s| s.live_harness()).ok_or("native_worker_owner_lost")?;
        (owner, None)
    } else {
        let config = app.services.config.load().map_err(|e| e.to_string())?;
        let delegate = serde_json::from_value::<delegation::Delegate>(args["delegate"].take()).map_err(|e| e.to_string())?;
        if delegate.harness != "omp" || !matches!(delegate.isolation, delegation::Isolation::Shared) || delegate.cwd.is_some() { return Err("native_worker_workspace_unsupported".into()); }
        let Some((owner, access)) = delegation::native_run_owner(app, session, &delegate, &config)? else { return Err("native_worker_owner_unavailable".into()); };
        if access > app.state.interop.extensions.access(&id, session)? { return Err("access_escalation_denied".into()); }
        if owner.native_worker_access().is_empty() { return Err("native_worker_runtime_unsupported".into()); }
        if !owner.native_worker_access().contains(&access) { return Err("native_worker_access_unsupported".into()); }
        delegation::native_run_capacity(app, session, &config.interop)?;
        if op == "probe" { return Ok(Value::Null); }
        if op != "start" { return Err("invalid native operation".into()); }
        let tools = tools(app.handle, entry, session, args["member"].as_str().ok_or("missing member")?, &attempt, &owner, &args["tools"]);
        let config = NativeWorkerConfig { attempt_id: attempt.clone(), prompt: delegate.task, model: delegate.model, effort: delegate.effort, access };
        (owner, Some((config, tools)))
    };
    let (lease, mut closed) = oneshot::channel();
    if attempt.is_empty() || entry.workers.locked().contains_key(&attempt) { return Err("invalid attempt".into()); }
    entry.workers.locked().insert(attempt.clone(), lease);
    let session = session.to_owned();
    let worker = args["worker"].as_str().map(str::to_owned);
    app.launch(Effects::job(move |app| async move {
        if !matches!(closed.try_recv(), Err(oneshot::error::TryRecvError::Empty)) { return; }
        let initial = if let Some((config, tools)) = launch { owner.start_native_worker(config, tools).await.ok() } else { None };
        observe(app, (id, session, attempt), owner, closed, initial, worker).await;
    }));
    Ok(Value::Null)
}

enum End { Completed, Failed(&'static str) }

async fn observe(
    app: Application, (id, session, attempt): (String, String, String), owner: Arc<dyn HarnessSession>,
    mut closed: oneshot::Receiver<()>, mut initial: Option<NativeWorkerStatus>,
    mut worker_id: Option<String>,
) {
    let mut errors = 0;
    let (end, cancel) = loop {
        if !matches!(closed.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            break (End::Failed("native_worker_cancelled"), true);
        }
        let status = match initial.take() {
            Some(status) => Ok(status),
            None => owner.native_worker_status(&attempt).await,
        };
        match status {
            Ok(status) => {
                errors = 0;
                if let Some(id) = &worker_id {
                    if id != &status.worker_id { break (End::Failed("native_worker_identity_changed"), true); }
                } else {
                    let accepted = app.try_orchestration(|runtime| {
                        let entry = runtime.state.interop.extensions.lookup(&id).ok()?;
                        if !entry.workers.locked().contains_key(&attempt) { return None; }
                        entry.hook(runtime, &session, "worker", json!({"attempt":attempt,"worker":status.worker_id})).ok()?.as_bool()
                    }).ok().flatten().unwrap_or(false);
                    if !accepted { break (End::Failed("native_worker_identity_unavailable"), true); }
                    worker_id = Some(status.worker_id);
                }
                match status.state {
                    NativeWorkerState::Running => (),
                    NativeWorkerState::Completed => break (End::Completed, false),
                    NativeWorkerState::Failed => break (End::Failed("native_worker_failed"), false),
                    NativeWorkerState::Cancelled => break (End::Failed("native_worker_cancelled"), false),
                }
            }
            Err(error) => {
                errors += 1;
                if errors >= 3 {
                    tracing::warn!(%error, %attempt, "native extension worker status unavailable");
                    let reason = if error.code == Errc::NotFound { "native_worker_attempt_lost" } else { "native_worker_status_unavailable" };
                    break (End::Failed(reason), true);
                }
            }
        }
        tokio::select! {
            _ = &mut closed => break (End::Failed("native_worker_cancelled"), true),
            _ = tokio::time::sleep(Duration::from_millis(500)) => (),
        }
    };
    app.with_orchestration(|app| {
        let Ok(entry) = app.state.interop.extensions.lookup(&id) else { return; };
        if entry.workers.locked().remove(&attempt).is_none() { return; }
        let error = match end { End::Completed => None, End::Failed(reason) => Some(reason) };
        owner_event(app, &id, &session, EventKind::NativeWorker { attempt: attempt.clone(), status: json!({"error":error}) });
    });
    if cancel && let Err(error) = owner.cancel_native_worker(&attempt).await {
        tracing::debug!(%error, %attempt, "native extension worker cancellation could not be confirmed");
    }
}
