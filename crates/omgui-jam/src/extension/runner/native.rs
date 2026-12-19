use super::{Effects, Key, Runtime, Start, advance, drive, enroll, opening_prompt, append_prompt, refuse, run, save, Attempt, Value, json, HostCall};

pub(super) struct Binding {
    pub(super) key: Key,
    pub(super) path: String,
    pub(super) main: String,
    attempt_id: String,
    owner_session: String,
    settings: Option<(Option<String>, Option<String>)>,
}

pub(in crate::extension) fn native_root(app: &Runtime, member: &str) -> Option<String> {
    let binding = app.state.runs.native.get(member)?;
    if !run(app, &binding.key)?.native_attempt_live(&binding.path, &binding.attempt_id) { return None; }
    Some(binding.key.0.clone())
}

pub(super) fn is_member(member: &str) -> bool { member.starts_with("jam:") }

pub(super) enum Route { Start, Session(&'static str) }

pub(super) fn route(app: &Runtime, key: &Key, start: &Start, args: &Value) -> Result<Route, &'static str> {
    if start.independent { return Ok(Route::Session("native_worker_requires_live_owner")); }
    if start.harness != "omp" { return Ok(Route::Session("native_worker_harness_unsupported")); }
    if start.isolation != "shared" || start.cwd.is_some() { return Ok(Route::Session("native_worker_workspace_unsupported")); }
    match app.call(HostCall::Native { session: key.0.clone(), operation: "probe".into(), args: json!({"delegate":args}) }) {
        Ok(_) => Ok(Route::Start),
        Err(error) => match error.as_str() {
            "native_worker_runtime_unsupported" => Ok(Route::Session("native_worker_runtime_unsupported")),
            "native_worker_access_unsupported" => Ok(Route::Session("native_worker_access_unsupported")),
            "native_worker_owner_unavailable" => Ok(Route::Session("native_worker_owner_unavailable")),
            "too_many_children" => Err("too_many_children"),
            "target_disabled" => Err("target_disabled"),
            _ => Err("access_escalation_denied"),
        }
    }
}

pub(super) fn launch(app: &mut Runtime, key: &Key, path: &str, mut args: Value) -> Attempt {
    let member = run(app, key).unwrap().member_id(path);
    let attempt_id = match app.unique() { Ok(id) => id, Err(e) => return refuse(app, key, path, &e) };
    if let Err(reason) = enroll(app, key, path, &member, &args) { return refuse(app, key, path, reason); }
    let active = app.state.runs.active.get_mut(key).unwrap();
    let main = active.run.pending_agent(path).unwrap().0.main.clone();
    active.run.set_clock(super::now_ms());
    if !active.run.native_intent(path, &key.0, &attempt_id) { return Attempt::Done(Effects::none()); }
    let saved = save(app, &key.0, &app.state.runs.active[key].run);
    if app.report("Can't save native jam worker intent", saved).is_none() {
        return Attempt::Done(advance(app, key, |run| run.native_failed(path, "run_record_unavailable")));
    }
    append_prompt(&mut args, opening_prompt(app, &key.0, &member, None));
    let tools: Vec<_> = super::super::board_specs().iter().map(|spec| spec.tool.name.as_str())
        .filter(|name| !matches!(*name, "jam_graph_write" | "jam_incident")).collect();
    let call = HostCall::Native { session: key.0.clone(), operation: "start".into(), args: json!({"delegate":args,"attempt":attempt_id,"member":member,"tools":tools}) };
    if let Err(error) = app.call(call) { return Attempt::Done(advance(app, key, |run| run.native_failed(path, &error))); }
    let settings = Some((args["model"].as_str().map(str::to_owned), args["effort"].as_str().map(str::to_owned)));
    app.state.runs.native.insert(member, Binding { key: key.clone(), path: path.into(), main, attempt_id, owner_session: key.0.clone(), settings });
    Attempt::Launched(Effects::none())
}

pub(super) fn recover(app: &mut Runtime, key: &Key, path: String, owner_session: String, attempt_id: String, worker_id: Option<String>, main: String) -> Effects {
    let Some(run) = run(app, key) else { return Effects::none(); };
    if !run.native_attempt_live(&path, &attempt_id) { return Effects::none(); }
    let member = run.member_id(&path);
    if app.state.runs.native.contains_key(&member) { return Effects::none(); }
    let call = HostCall::Native { session: owner_session.clone(), operation: "recover".into(), args: json!({"attempt":attempt_id,"worker":worker_id}) };
    if let Err(error) = app.call(call) { return advance(app, key, |run| run.native_failed(&path, &error)); }
    app.state.runs.native.insert(member, Binding { key: key.clone(), path, main, attempt_id, owner_session, settings: None });
    Effects::none()
}

pub(super) fn stop(app: &mut Runtime, _key: &Key, owner_session: String, attempt_id: String) -> Effects {
    app.state.runs.native.retain(|_, binding| binding.attempt_id != attempt_id);
    app.report("Cancel native worker", app.call(HostCall::Native { session: owner_session, operation: "cancel".into(), args: json!({"attempt":attempt_id}) }));
    Effects::none()
}

pub(super) fn owner_closed(app: &mut Runtime, owner: &str) -> Effects {
    let attempts: Vec<_> = app.state.runs.native.iter().filter(|(_, binding)| binding.owner_session == owner)
        .map(|(member, binding)| (member.clone(), binding.attempt_id.clone())).collect();
    Effects::batch(attempts.into_iter().map(|(member, attempt)| settle(app, &member, &attempt, End::Failed("native_worker_owner_lost"))))
}

enum End<'a> { Completed, Failed(&'a str) }

fn settle(app: &mut Runtime, member: &str, attempt: &str, end: End) -> Effects {
    let bindings = &mut app.state.runs.native;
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
    let Some(binding) = app.state.runs.native.get(member).filter(|binding| binding.attempt_id == attempt) else { return false; };
    let run = &mut app.state.runs.active.get_mut(&binding.key).unwrap().run;
    let (model, effort) = settings.unwrap_or_else(|| {
        run.nodes.iter().find(|node| node.path == binding.path)
            .map(|node| (node.model.clone(), node.effort.clone())).unwrap_or_default()
    });
    run.set_clock(super::now_ms());
    if !run.native_started(&binding.path, attempt, worker, model, effort) { return false; }
    let saved = save(app, &binding.key.0, &app.state.runs.active[&binding.key].run);
    app.report("Can't save native jam worker identity", saved).is_some()
}

pub(in crate::extension) fn worker_started(app: &mut Runtime, data: Value) -> omgui_ext_api::RpcResult {
    let attempt = data["attempt"].as_str().ok_or("missing attempt")?;
    let worker = data["worker"].as_str().ok_or("missing worker")?;
    let Some((member, binding)) = app.state.runs.native.iter_mut().find(|(_,b)| b.attempt_id == attempt) else { return Ok(json!(false)); };
    let member = member.clone();
    let settings = binding.settings.take();
    Ok(json!(started(app, &member, attempt, worker, settings)))
}

pub(in crate::extension) fn worker_end(app: &mut Runtime, attempt: &str, error: Option<&str>) -> Effects {
    let Some(member) = app.state.runs.native.iter().find(|(_,b)| b.attempt_id == attempt).map(|(member, _)| member.clone()) else { return Effects::none(); };
    let effect = settle(app, &member, attempt, error.map_or(End::Completed, End::Failed));
    Effects::batch([effect, drive(app)])
}
