use std::collections::{HashMap, VecDeque};

use omgui_bus::SessionId;
use omgui_ext_api::{HostCall, RpcResult};
use omgui_harness_api::Prompt;
use serde_json::{Value, json};
use crate::{USER, run::{Control, FaultKind, Incident, Resolve, Run}};
use super::{Effects, Runtime, runner::{self, Key}};

pub(crate) const REQUEST_PREFIX: &str = "jam-incident:";
const RETRY: &str = "Retry";
const SKIP_PREFIX: &str = "Skip as ";
const FAIL: &str = "Fail node";
const CANCEL: &str = "Cancel run";

#[derive(Default)]
pub(super) struct Wakes(HashMap<SessionId, Inbox>);

#[derive(Default)]
struct Inbox {
    queue: VecDeque<Wake>,
    steering: bool,
}

struct Wake { key: Key, id: u32, urgent: bool }

impl Wake {
    fn incident<'a>(&self, app: &'a Runtime) -> Option<&'a Incident> {
        runner::run(app, &self.key).and_then(|run| open(run, self.id))
    }

    fn prompt(&self, app: &Runtime) -> Prompt {
        let incident = self.incident(app).expect("open incident wake");
        Prompt {
            by: "jam".into(),
            text: format!("Jam incident {}#{}: {} {}: {}. Its branch is on hold until resolved. Call jam_incident with action retry, skip (with an outcome) or fail, or ask the user.",
                self.key.1, self.id, incident.path, kind(incident.kind), incident.detail),
            ..Default::default()
        }
    }
}

pub(super) fn options(run: &Run, id: u32) -> Vec<String> {
    let mut options = vec![RETRY.into()];
    options.extend(run.incident_outcomes(id).into_iter().flatten().filter(|o| o.as_str() != "failed")
        .map(|o| format!("{SKIP_PREFIX}{o}")));
    options.extend([FAIL.into(), CANCEL.into()]);
    options
}

fn kind(kind: FaultKind) -> &'static str {
    match kind {
        FaultKind::Exited => "worker exited",
        FaultKind::NoOutcome => "worker did not report an outcome",
        FaultKind::LaunchRefused => "worker launch was refused",
        FaultKind::LaunchFailed => "worker launch failed",
        FaultKind::Disconnected => "worker disconnected",
        FaultKind::ProgramDidNotStart => "program did not start",
    }
}

fn open(run: &Run, id: u32) -> Option<&Incident> {
    run.incidents.iter().find(|incident| incident.id == id && incident.resolution.is_none())
}

fn request(run: &str, id: u32) -> String { format!("{REQUEST_PREFIX}{run}:{id}") }

fn raise_card(app: &mut Runtime, key: &Key, id: u32) {
    let Some(run) = runner::run(app, key) else { return };
    let Some(incident) = open(run, id) else { return };
    let body = format!("Fault: {}\n\n{}\n\nRun: {}\nNode: {}\nVisit: {}\nWorker session: {}",
        kind(incident.kind), incident.detail, key.1, incident.path, incident.visit, incident.session.as_deref().unwrap_or("none"));
    let card = json!({"title":format!("Jam node {} needs attention",incident.path),"options":options(run,id),"body":body});
    let result = app.call(HostCall::Card { session: key.0.clone(), request: request(&key.1, id), card });
    let Some(card) = app.report("Can't raise Jam incident card", result).and_then(|v| v.as_u64()) else { return; };
    if incident.card != Some(card) {
        let run = runner::run_mut(app, key).unwrap();
        run.incidents.iter_mut().find(|i| i.id == id).unwrap().card = Some(card);
        runner::report_step(app, key);
    }
}

pub(super) fn raise(app: &mut Runtime, key: &Key, id: u32) -> Effects {
    let Some(incident) = runner::run(app, key).and_then(|run| open(run, id)) else { return Effects::none() };
    app.notify(format!("Jam incident {}#{id}: {} — {}: {}", key.1, incident.path, kind(incident.kind), incident.detail.lines().next().unwrap_or_default()));
    raise_card(app, key, id);
    let root = SessionId::from(key.0.as_str());
    enqueue_notice(app, &root, key, id);
    release(app, &root)
}

pub(super) fn raise_cards(app: &mut Runtime, root: &str) {
    for key in runner::keys(app, root) {
        let count = runner::run(app, &key).expect("active incident run").incidents.len();
        for index in 0..count {
            let incident = &runner::run(app, &key).expect("active incident run").incidents[index];
            if incident.resolution.is_none() {
                let id = incident.id;
                raise_card(app, &key, id);
            }
        }
    }
}

pub(super) fn close_cards(app: &Runtime, key: &Key) {
    let Some(run) = runner::run(app, key) else { return };
    for incident in run.incidents.iter().filter(|i| i.resolution.is_some() && i.card.is_some()) {
        app.report("Close Jam incident", app.call(HostCall::Card { session: key.0.clone(), request: request(&key.1, incident.id), card: Value::Null }));
    }
}

pub(super) fn answer_card(app: &mut Runtime, root: &str, data: Value) -> RpcResult {
    let request = data["request"].as_str().ok_or("missing request")?;
    let (run, id) = request.strip_prefix(REQUEST_PREFIX).and_then(|s| s.rsplit_once(':')).ok_or("invalid incident")?;
    let id = id.parse::<u32>().map_err(|e| e.to_string())?;
    let key = (root.to_owned(), run.to_owned());
    let run = runner::run(app, &key).ok_or("This Jam incident is no longer waiting")?;
    if !open(run, id).is_some_and(|i| i.card == data["decision"].as_u64()) { return Err("stale incident".into()); }
    let invalid = "Choose one of the incident options";
    let option = data["values"].as_array().filter(|v| v.len() == 1).and_then(|v| v[0].as_str()).ok_or(invalid)?;
    if !options(run, id).iter().any(|s| s == option) { return Err(invalid.into()); }
    let by = data["by"].as_str().filter(|s| !s.is_empty()).unwrap_or(USER);
    let mut card = Ok(Value::Null);
    let after_save = |app: &Runtime| { card = app.call(HostCall::Card { session: root.into(), request: request.into(), card: data.clone() }); };
        let effects = match option {
            CANCEL => runner::user_control_by(app, &key.0, &key.1, Control::Cancel, by, after_save),
            option => {
                let action = match option {
                    RETRY => Resolve::Retry,
                    FAIL => Resolve::Fail,
                    skip => Resolve::Skip { outcome: skip[SKIP_PREFIX.len()..].into() },
                };
                runner::resolve_incident_with(app, &key.0, &key.1, id, action, by, after_save)
            }
        }?;
        app.launch(effects);
    card.map_err(|error| format!("Jam incident resolved, but the card answer could not be saved: {error}"))
}

fn enqueue_notice(app: &mut Runtime, root: &SessionId, key: &Key, id: u32) {
    app.state.incidents.0.entry(root.clone()).or_default().queue.push_back(Wake { key: key.clone(), id, urgent: true });
}

pub(super) fn wake_open(app: &mut Runtime, root: &str) -> Effects {
    let root_id = SessionId::from(root);
    for key in runner::keys(app, root) {
        let count = runner::run(app, &key).expect("active incident run").incidents.len();
        for index in 0..count {
            let incident = &runner::run(app, &key).expect("active incident run").incidents[index];
            if incident.resolution.is_none() {
                let id = incident.id;
                enqueue_notice(app, &root_id, &key, id);
            }
        }
    }
    release(app, &root_id)
}

pub(crate) fn release(app: &mut Runtime, root: &SessionId) -> Effects {
    loop {
        let Some(inbox) = app.state.incidents.0.get(root) else { return Effects::none() };
        if inbox.steering { return Effects::none(); }
        let Some(wake) = inbox.queue.front() else {
            app.state.incidents.0.remove(root);
            return Effects::none();
        };
        if wake.incident(app).is_none() {
            app.state.incidents.0.get_mut(root).expect("incident inbox").queue.pop_front();
            continue;
        }
        let prompt = wake.prompt(app);
        if app.notice(root.as_str(), prompt, Some("incident"), wake.urgent) {
            app.state.incidents.0.get_mut(root).unwrap().steering = true;
        }
        return Effects::none();
    }
}

pub(super) fn delivered(app: &mut Runtime, root: &SessionId, rejected: bool) -> Effects {
    if let Some(inbox) = app.state.incidents.0.get_mut(root) {
        inbox.steering = false;
        if rejected {
            if let Some(wake) = inbox.queue.front_mut() { wake.urgent = false; }
        } else { inbox.queue.pop_front(); }
    }
    release(app, root)
}
