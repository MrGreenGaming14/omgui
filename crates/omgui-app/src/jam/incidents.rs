use std::collections::{HashMap, VecDeque};

use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts_harness::{Answer, Prompt};
use omgui_core::{DecisionKind, DecisionStatus, DomWriter, Draft, ElementKind, Node, NodeId, PatchSink, Value, attr};
use omgui_jam::{USER, run::{Control, FaultKind, Incident, Resolve, Run}};
use omgui_util::time::now_ms;

use crate::delegation::sessions;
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

fn waiting(node: &Node, request: &str) -> bool {
    node.is_waiting_decision() && node.str_attr(attr::REQUEST_ID) == Some(request)
}

fn raise_card(app: &mut Runtime, writer: &SessionWriter, key: &Key, id: u32) {
    let Some(run) = runner::run(app, key) else { return };
    let Some(incident) = open(run, id) else { return };
    let request = request(&key.1, id);
    let (card, root) = writer.with_dom(|dom| {
        let card = incident.card.map(NodeId).filter(|&id| dom.get(id).is_some_and(|node| waiting(node, &request)))
            .or_else(|| dom.iter().find(|node| waiting(node, &request)).map(|node| node.id));
        (card, dom.root().map(|root| root.id))
    });
    let card = match card {
        Some(card) => card,
        None => {
            let Some(root) = root else { return };
            let attrs = [
                (attr::KIND, Value::from(DecisionKind::Question)),
                (attr::STATUS, DecisionStatus::Waiting.into()),
                (attr::REQUEST_ID, request.into()),
                (attr::TITLE, format!("Jam node {} needs attention", incident.path).into()),
                (attr::OPTIONS, options(run, id).into()),
                (attr::CREATED, now_ms().into()),
            ];
            let body = format!("Fault: {}\n\n{}\n\nRun: {}\nNode: {}\nVisit: {}\nWorker session: {}",
                kind(incident.kind), incident.detail, key.1, incident.path, incident.visit, incident.session.as_deref().unwrap_or("none"));
            let Some(patch) = app.report("Can't raise Jam incident card", writer.commit(Draft::insert(root, ElementKind::Decision, attrs, body))) else { return };
            patch.node
        }
    };
    if incident.card != Some(card.0) {
        let run = runner::run_mut(app, key).expect("active incident run");
        run.incidents.iter_mut().find(|incident| incident.id == id).expect("open incident").card = Some(card.0);
        runner::report_step(app, key);
    }
}

pub(super) fn raise(app: &mut Runtime, key: &Key, id: u32) -> Effects {
    let Some(incident) = runner::run(app, key).and_then(|run| open(run, id)) else { return Effects::none() };
    app.notify(format!("Jam incident {}#{id}: {} — {}: {}", key.1, incident.path, kind(incident.kind), incident.detail.lines().next().unwrap_or_default()));
    if let Some(writer) = app.sessions().get(&key.0).and_then(|session| session.writer) {
        raise_card(app, &writer, key, id);
    }
    let root = SessionId::from(key.0.as_str());
    enqueue_notice(app, &root, key, id);
    release(app, &root)
}

pub(super) fn raise_cards(app: &mut Runtime, root: &str) {
    let Some(writer) = app.sessions().get(root).and_then(|session| session.writer) else { return };
    for key in runner::keys(app, root) {
        let count = runner::run(app, &key).expect("active incident run").incidents.len();
        for index in 0..count {
            let incident = &runner::run(app, &key).expect("active incident run").incidents[index];
            if incident.resolution.is_none() {
                let id = incident.id;
                raise_card(app, &writer, &key, id);
            }
        }
    }
}

pub(super) fn close_cards(app: &Runtime, key: &Key) {
    let Some(run) = runner::run(app, key) else { return };
    let Some(writer) = app.sessions().get(&key.0).and_then(|session| session.writer) else { return };
    for incident in run.incidents.iter().filter(|incident| incident.resolution.is_some()) {
        let Some(card) = incident.card.map(NodeId) else { continue };
        let request = request(&key.1, incident.id);
        if writer.with_dom(|dom| dom.get(card).is_some_and(|node| waiting(node, &request))) {
            app.report("Can't close Jam incident card", DomWriter::new(writer.as_ref()).close(card, DecisionStatus::Cancelled));
        }
    }
}

pub(crate) fn answer_card(app: &mut Runtime, root: &SessionId, decision: NodeId, answer: &Answer) -> Option<Result<(), String>> {
    let writer = app.sessions().get(root.as_str())?.writer?;
    let (run, id, waiting) = writer.with_dom(|dom| {
        let node = dom.get(decision).filter(|node| node.kind == ElementKind::Decision)?;
        let (run, id) = node.str_attr(attr::REQUEST_ID)?.strip_prefix(REQUEST_PREFIX)?.rsplit_once(':')?;
        Some((run.to_owned(), id.parse::<u32>().ok()?, node.is_waiting_decision()))
    })?;
    let key = (root.to_string(), run);
    let archived;
    let run = if let Some(run) = runner::run(app, &key) { run } else {
        archived = app.services.run_store.load(&key.0, &key.1).ok()?;
        &archived
    };
    // Looking up the run under the answering session makes the card lead-only.
    let incident = run.incidents.iter().find(|incident| incident.id == id)?;
    if !waiting || incident.resolution.is_some() { return Some(Err("This Jam incident is no longer waiting".into())); }
    let [option] = answer.values.as_slice() else { return Some(Err("Choose one of the incident options".into())) };
    if !options(run, id).contains(option) { return Some(Err("Choose one of the incident options".into())); }
    let by = if answer.by.is_empty() { USER } else { &answer.by };
    Some((|| {
        let mut card = Ok(());
        // The scheduler saves its resolution first, then gives this card precedence over cancellation.
        let after_save = |_: &Runtime| { card = DomWriter::new(writer.as_ref()).answer(decision, answer.values.clone(), by, answer.reason.as_deref()); };
        let effects = match option.as_str() {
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
    })())
}

fn enqueue_notice(app: &mut Runtime, root: &SessionId, key: &Key, id: u32) {
    app.state.jam.incidents.0.entry(root.clone()).or_default().queue.push_back(Wake { key: key.clone(), id, urgent: true });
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
        let Some(inbox) = app.state.jam.incidents.0.get(root) else { return Effects::none() };
        if inbox.steering { return Effects::none(); }
        let Some(wake) = inbox.queue.front() else {
            app.state.jam.incidents.0.remove(root);
            return Effects::none();
        };
        if wake.incident(app).is_none() {
            app.state.jam.incidents.0.get_mut(root).expect("incident inbox").queue.pop_front();
            continue;
        }
        let Some(session) = app.sessions().get(root.as_str()) else { return Effects::none() };
        if session.live_harness().is_none() { return Effects::none(); }
        let busy = session.busy() || session.with_journal(sessions::dom_busy);
        let sender = if busy {
            if !wake.urgent || !sessions::steerable(app, Some(root)) || sessions::notice_blocked(app, root) {
                return Effects::none();
            }
            None
        } else {
            match sessions::reserve_notice(app, root) {
                Ok(sender) => Some(sender),
                Err(wait) => return wait,
            }
        };
        let inbox = app.state.jam.incidents.0.get_mut(root).expect("incident inbox");
        let mut wake = inbox.queue.pop_front().expect("pending incident wake");
        if let Some(sender) = sender {
            if inbox.queue.is_empty() { app.state.jam.incidents.0.remove(root); }
            let prompt = wake.prompt(app);
            return sessions::send_notice(app, root.clone(), prompt, sender);
        }
        // Hold newer wakes until the in-flight steer has accepted or returned custody.
        inbox.steering = true;
        let prompt = wake.prompt(app);
        return sessions::steer_notice(root.clone(), prompt, move |app, root, rejected| {
            if let Some(inbox) = app.state.jam.incidents.0.get_mut(root) {
                inbox.steering = false;
                if rejected {
                    wake.urgent = false;
                    inbox.queue.push_front(wake);
                }
            }
            release(app, root)
        });
    }
}
