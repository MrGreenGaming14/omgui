use std::{sync::Arc, time::Duration};

use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{HarnessSession, NativeWorkerConfig, NativeWorkerState, NativeWorkerStatus};
use omgui_settings::app::Config;
use omgui_util::error::Errc;
use tokio::sync::oneshot;

use super::{Delegate, Effects, Isolation, Key, Runtime, Start, advance, drive, enroll, interop, opening_prompt, refuse, run, save};
use crate::{Application, delegation::admission::Attempt};

pub(super) struct Binding {
    pub(super) key: Key,
    pub(super) path: String,
    pub(super) main: String,
    attempt_id: String,
    owner_session: String,
    owner: Arc<dyn HarnessSession>,
    // Dropping the binding revokes tools and wakes the observer to cancel the attempt.
    _lease: oneshot::Sender<()>,
}

pub(crate) fn native_live_count(app: &Runtime) -> usize { app.state.jam.runs.native.len() }

pub(crate) fn native_root(app: &Runtime, member: &str) -> Option<String> {
    let binding = app.state.jam.runs.native.get(member)?;
    let owner = app.sessions().get(&binding.owner_session)?.live_harness()?;
    if !Arc::ptr_eq(&owner, &binding.owner) { return None; }
    if !run(app, &binding.key)?.native_attempt_live(&binding.path, &binding.attempt_id) { return None; }
    Some(binding.key.0.clone())
}

pub(super) fn is_member(member: &str) -> bool { member.starts_with("jam:") }

pub(super) enum Route {
    Start(Arc<dyn HarnessSession>, AccessLevel),
    Session(&'static str),
}

pub(super) fn route(app: &Runtime, key: &Key, start: &Start, args: &Delegate, config: &Config) -> Result<Route, &'static str> {
    if start.independent { return Ok(Route::Session("native_worker_requires_live_owner")); }
    if args.harness != "omp" { return Ok(Route::Session("native_worker_harness_unsupported")); }
    if !matches!(args.isolation, Isolation::Shared) || args.cwd.is_some() {
        return Ok(Route::Session("native_worker_workspace_unsupported"));
    }
    let Some((owner, access)) = interop::native_run_owner(app, &key.0, args, config)? else {
        return Ok(Route::Session("native_worker_owner_unavailable"));
    };
    let supported = owner.native_worker_access();
    if supported.is_empty() { return Ok(Route::Session("native_worker_runtime_unsupported")); }
    if !supported.contains(&access) { return Ok(Route::Session("native_worker_access_unsupported")); }
    interop::native_run_capacity(app, &key.0, &config.interop)?;
    Ok(Route::Start(owner, access))
}

pub(super) fn launch(app: &mut Runtime, key: Key, start: Start, args: Delegate, owner: Arc<dyn HarnessSession>, access: AccessLevel) -> Attempt {
    let member = run(app, &key).unwrap().member_id(&start.path);
    let attempt_id = omgui_util::text::unique("jam-worker");
    if let Err(error) = enroll(app, &key, &member, &start) {
        app.notify(error);
        return refuse(app, &key, &start.path, "board_membership_unavailable");
    }
    let active = app.state.jam.runs.active.get_mut(&key).unwrap();
    active.run.set_clock(super::now_ms());
    if !active.run.native_intent(&start.path, &key.0, &attempt_id) { return Attempt::done(Effects::none()); }
    let saved = save(app, &key.0, &app.state.jam.runs.active[&key].run);
    if app.report("Can't save native jam worker intent", saved).is_none() {
        return Attempt::done(advance(app, &key, |run| run.native_failed(&start.path, "run_record_unavailable")));
    }
    let mut prompt = args.task;
    interop::append_jam_prompt(&mut prompt, opening_prompt(app, &key.0, &member));
    let tools = crate::jam::native_board::tools(app.handle, &member);
    let (lease, mut closed) = oneshot::channel();
    app.state.jam.runs.native.insert(member.clone(), Binding {
        path: start.path, main: start.main, owner_session: key.0.clone(), key,
        attempt_id: attempt_id.clone(), owner: owner.clone(), _lease: lease,
    });
    let config = NativeWorkerConfig { attempt_id: attempt_id.clone(), prompt, model: args.model, effort: args.effort, access };
    Attempt::launched(Effects::job(move |app| async move {
        if !matches!(closed.try_recv(), Err(oneshot::error::TryRecvError::Empty)) { return; }
        let settings = (config.model.clone(), config.effort.clone());
        let started = owner.start_native_worker(config, tools).await;
        let initial = match started {
            Ok(status) => Some(status),
            Err(error) => {
                // The launch could already have reached OMP. Only query this attempt;
                // never issue a new launch or fall back after a possibly accepted write.
                tracing::warn!(%error, %attempt_id, "native Jam worker launch acknowledgement unavailable");
                None
            }
        };
        observe(app, member, attempt_id, owner, closed, initial, None, Some(settings)).await;
    }))
}

pub(super) fn recover(app: &mut Runtime, key: &Key, path: String, owner_session: String, attempt_id: String, worker_id: Option<String>, main: String) -> Effects {
    let Some(run) = run(app, key) else { return Effects::none(); };
    if !run.native_attempt_live(&path, &attempt_id) { return Effects::none(); }
    let member = run.member_id(&path);
    if app.state.jam.runs.native.contains_key(&member) { return Effects::none(); }
    let Some(owner) = app.sessions().get(&owner_session).and_then(|session| session.live_harness()) else {
        return advance(app, key, |run| run.native_failed(&path, "native_worker_owner_lost"));
    };
    let (lease, closed) = oneshot::channel();
    app.state.jam.runs.native.insert(member.clone(), Binding {
        key: key.clone(), path, main, attempt_id: attempt_id.clone(), owner_session,
        owner: owner.clone(), _lease: lease,
    });
    Effects::job(move |app| observe(app, member, attempt_id, owner, closed, None, worker_id, None))
}

pub(super) fn stop(app: &mut Runtime, key: &Key, owner_session: String, attempt_id: String) -> Effects {
    if let Some(member) = run(app, key).and_then(|run| run.native_member_id(&attempt_id))
        && app.state.jam.runs.native.get(&member).is_some_and(|binding| binding.attempt_id == attempt_id)
    {
        app.state.jam.runs.native.remove(&member);
        return Effects::none();
    }
    // A saved run can be cancelled before an observer has been attached.
    let Some(owner) = app.sessions().get(&owner_session).and_then(|session| session.live_harness()) else { return Effects::none(); };
    Effects::job(move |_| async move { let _ = owner.cancel_native_worker(&attempt_id).await; })
}

pub(super) fn owner_closed(app: &mut Runtime, owner: &str) -> Effects {
    let attempts: Vec<_> = app.state.jam.runs.native.iter().filter(|(_, binding)| binding.owner_session == owner)
        .map(|(member, binding)| (member.clone(), binding.attempt_id.clone())).collect();
    Effects::batch(attempts.into_iter().map(|(member, attempt)| settle(app, &member, &attempt, End::Failed("native_worker_owner_lost"))))
}

enum End { Completed, Failed(&'static str) }

fn settle(app: &mut Runtime, member: &str, attempt: &str, end: End) -> Effects {
    let bindings = &mut app.state.jam.runs.native;
    if !bindings.get(member).is_some_and(|binding| binding.attempt_id == attempt) { return Effects::none(); }
    let binding = bindings.remove(member).unwrap();
    advance(app, &binding.key, |run| {
        if !run.native_attempt_live(&binding.path, attempt) { return Vec::new(); }
        match end {
            End::Completed => run.ended(&binding.path),
            End::Failed(reason) => run.native_failed(&binding.path, reason),
        }
    })
}

fn started(app: &mut Runtime, member: &str, attempt: &str, worker: &str, settings: Option<(Option<String>, Option<String>)>) -> bool {
    let Some(binding) = app.state.jam.runs.native.get(member).filter(|binding| binding.attempt_id == attempt) else { return false; };
    let run = &mut app.state.jam.runs.active.get_mut(&binding.key).unwrap().run;
    let (model, effort) = settings.unwrap_or_else(|| {
        run.nodes.iter().find(|node| node.path == binding.path)
            .map(|node| (node.model.clone(), node.effort.clone())).unwrap_or_default()
    });
    run.set_clock(super::now_ms());
    if !run.native_started(&binding.path, attempt, worker, model, effort) { return false; }
    let saved = save(app, &binding.key.0, &app.state.jam.runs.active[&binding.key].run);
    app.report("Can't save native jam worker identity", saved).is_some()
}

// One observer owns both reconciliation and cancellation. In particular a stop received
// during start is sent to the runtime only after the start RPC has finished.
async fn observe(
    app: Application, member: String, attempt: String, owner: Arc<dyn HarnessSession>,
    mut closed: oneshot::Receiver<()>, mut initial: Option<NativeWorkerStatus>,
    mut worker_id: Option<String>, mut settings: Option<(Option<String>, Option<String>)>,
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
                    let accepted = app.try_orchestration(|app| started(app, &member, &attempt, &status.worker_id, settings.take())).unwrap_or(false);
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
                // Give a timed-out opening RPC a chance to register its attempt before
                // treating 'not found' as lost. Never replay the opening request.
                if errors >= 3 {
                    tracing::warn!(%error, %attempt, "native Jam worker status unavailable");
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
        let effect = settle(app, &member, &attempt, end);
        let next = drive(app);
        app.launch(Effects::batch([effect, next]));
    });
    if cancel && let Err(error) = owner.cancel_native_worker(&attempt).await {
        tracing::debug!(%error, %attempt, "native Jam worker cancellation could not be confirmed");
    }
}
