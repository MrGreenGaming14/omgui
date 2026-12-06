use omgui_ui_session::sessions::StateAccess as _;
use crate::tools::StateAccess as _;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use omgui_bus::SessionId;
use omgui_contracts_harness::Answer;
use omgui_contracts_base::tools::ToolSpec;
use omgui_core::{DecisionKind, DecisionStatus, DomWriter, Draft, ElementKind, NodeId, Value, answer, attr};
use omgui_util::time::now_ms;
use omgui_remote::{Action, Approval, Audit, AuditRecord, HostKeyChange, Prompt, PromptQueue, PromptView, RemoteHttp, RemoteService, RemoteServiceConfig, host_name};

use omgui_ui_core::app::App;
use omgui_ui_session::sessions;

const REQUEST_PREFIX: &str = "remote:";
pub const TRUST: &str = "Trust";
pub const REJECT: &str = "Reject";
const AUDIT_ROWS: usize = 200;

pub struct Remote {
    pub service: Arc<RemoteService>,
    pub queue: Arc<PromptQueue>,
    pub tools: Vec<ToolSpec>,
    pub http: Option<Result<Arc<RemoteHttp>, String>>,
    cards: HashMap<u64, (SessionId, NodeId)>,
    seen: BTreeSet<u64>,
}

impl Remote {
    pub fn new(data: Option<&Path>, home: &Path, netd: Option<(omgui_p2p::NetdSlot, omgui_trust::NodeIdentity)>) -> (Self, Option<String>) {
        let (audit, warning) = match data.map(|data| data.join("remote-audit.db")) {
            None => (Audit::memory(), None),
            Some(path) => match Audit::open(&path) {
                Ok(audit) => (audit, None),
                Err(error) => (Audit::memory(), Some(format!("Can't open the remote audit log {} ({error}); this run logs in memory", path.display()))),
            },
        };
        let queue = Arc::new(PromptQueue::new());
        let config = RemoteServiceConfig::from_home(home);
        let service = Arc::new(match netd {
            Some((slot, identity)) => RemoteService::with_netd(audit, Arc::clone(&queue), config, slot, Some(identity)),
            None => RemoteService::new(audit, Arc::clone(&queue), config),
        });
        let tools = omgui_remote::tools(Arc::clone(&service));
        (Self { service, queue, tools, http: None, cards: HashMap::new(), seen: BTreeSet::new() }, warning)
    }

    pub fn forget(&self, session: &str) {
        self.queue.deny_session(session);
        self.service.end_session(session);
        if let Some(Ok(http)) = &self.http { http.forget(session); }
    }

    fn take(&self, id: u64, answer: &Answer) -> bool {
        let value = answer.values.first().map(String::as_str).unwrap_or_default();
        match self.queue.pending().into_iter().find(|prompt| prompt.id == id).map(|prompt| prompt.prompt) {
            Some(Prompt::HostKey(_)) => self.queue.answer(id, value == TRUST),
            Some(Prompt::Approval(_)) => {
                let deny = || Approval::Deny { reason: answer.reason.clone() };
                self.queue.answer(id, Approval::from_answer(value, answer.reason.clone()).unwrap_or_else(deny))
            }
            None => false,
        }
    }

    pub fn audit(&self, host: String) -> impl Future<Output = Result<Vec<AuditRecord>, String>> + Send + use<> {
        let audit = Arc::clone(self.service.audit());
        async move { tokio::task::spawn_blocking(move || audit.query(Some(&host), AUDIT_ROWS)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string()) }
    }
}

pub fn sync(app: &mut App) -> (Vec<PromptView>, bool) {
    let pending = app.tools().remote.queue.pending();
    let ids: BTreeSet<u64> = pending.iter().map(|prompt| prompt.id).collect();
    let gone: Vec<u64> = app.tools().remote.cards.keys().filter(|id| !ids.contains(id)).copied().collect();
    for id in gone { if let Some(card) = app.tools_mut().remote.cards.remove(&id) { finish(app, &card, DecisionStatus::Cancelled, None); } }
    let mut new = false;
    for prompt in &pending {
        if app.tools_mut().remote.seen.insert(prompt.id) {
            new = true;
            if let Some(card) = raise(prompt, app) { app.tools_mut().remote.cards.insert(prompt.id, card); }
        }
    }
    app.tools_mut().remote.seen.retain(|id| ids.contains(id));
    (pending, new)
}

pub fn answer(app: &mut App, id: u64, value: &str) -> bool {
    let answer = Answer { values: vec![value.to_owned()], reason: None, by: app.services.node.key.clone() };
    match app.tools().remote.cards.get(&id).cloned() {
        Some((session, decision)) => answer_card(app, &session, decision, &answer).is_ok(),
        None => app.tools().remote.take(id, &answer),
    }
}

pub fn answer_card(app: &mut App, session: &SessionId, decision: NodeId, answer: &Answer) -> Result<(), String> {
    let card = (session.clone(), decision);
    let remote = &mut app.tools_mut().remote;
    let id = remote.cards.iter().find(|(_, c)| **c == card).map(|(id, _)| *id);
    let taken = id.is_some_and(|id| {
        remote.cards.remove(&id);
        remote.take(id, answer)
    });
    finish(app, &card, if taken { DecisionStatus::Answered } else { DecisionStatus::Cancelled }, taken.then_some(answer));
    taken.then_some(()).ok_or_else(|| "This remote host question is no longer waiting".to_owned())
}

pub fn cancel_stale(app: &mut App, session: &SessionId) {
    let Some(open) = app.sessions().get(session.as_str()) else { return };
    let cards = &app.tools().remote.cards;
    let stale: Vec<NodeId> = open.dom.iter().filter(|node| is_card(node) && node.is_waiting_decision()).map(|node| node.id)
        .filter(|id| !cards.values().any(|card| &card.0 == session && card.1 == *id)).collect();
    for decision in stale { finish(app, &(session.clone(), decision), DecisionStatus::Cancelled, None); }
}

pub fn is_card(node: &omgui_core::Node) -> bool { node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID).is_some_and(|id| id.starts_with(REQUEST_PREFIX)) }
fn raise(prompt: &PromptView, app: &App) -> Option<(SessionId, NodeId)> {
    let live = &app.sessions();
    let (id, session) = match &prompt.prompt {
        Prompt::Approval(request) => live.open.get_key_value(request.session_id.as_str())?,
        Prompt::HostKey(_) => {
            let active = live.active.as_ref().and_then(|id| live.open.get_key_value(id.as_str())).filter(|(_, s)| s.busy());
            active.or_else(|| live.open.iter().find(|(_, s)| s.busy()))?
        }
    };
    let parent = sessions::turns(&session.dom).last().map(|turn| turn.id).or_else(|| session.dom.root().map(|root| root.id))?;
    let (kind, options) = decision_options(&prompt.prompt);
    let attrs: Vec<(&str, Value)> = vec![
        (attr::KIND, kind.into()),
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::TITLE, title(&prompt.prompt).into()),
        (attr::OPTIONS, Value::List(options.iter().map(|o| (*o).into()).collect())),
        (attr::REQUEST_ID, format!("{REQUEST_PREFIX}{}", prompt.id).into()),
        (attr::CREATED, Value::Int(now_ms())),
    ];
    let committed = session.commit(Draft::insert(parent, ElementKind::Decision, attrs, body(&prompt.prompt))).ok()?;
    Some((id.clone(), committed.node))
}

pub fn decision_options(prompt: &Prompt) -> (DecisionKind, &'static [&'static str]) {
    match prompt {
        Prompt::HostKey(_) => (DecisionKind::Question, &[TRUST, REJECT]),
        Prompt::Approval(_) => (DecisionKind::Approval, &[answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY]),
    }
}

fn finish(app: &App, (session, decision): &(SessionId, NodeId), status: DecisionStatus, answer: Option<&Answer>) {
    let Some(session) = app.sessions().get(session.as_str()) else { return };
    if !session.with_journal(|dom| dom.get(*decision).is_some_and(|node| node.is_waiting_decision())) { return; }
    let Some(sink) = session.writer.as_deref() else { return };
    let w = DomWriter::new(sink);
    let _ = match answer {
        Some(a) => w.answer(*decision, a.values.clone(), &a.by, a.reason.as_deref()),
        None => w.close(*decision, status),
    };
}

pub fn title(prompt: &Prompt) -> String {
    match prompt {
        Prompt::HostKey(p) if matches!(p.change, HostKeyChange::New) => format!("Trust the host key of {}?", p.host),
        Prompt::HostKey(p) => format!("The host key of {} CHANGED", p.host),
        Prompt::Approval(r) => match r.action {
            Action::Command => format!("Run a command on {}?", r.host),
            Action::Write => format!("Write a file on {}?", r.host),
            Action::Edit => format!("Edit a file on {}?", r.host),
            other => format!("Allow {other} on {}?", r.host),
        },
    }
}

pub fn body(prompt: &Prompt) -> String {
    match prompt {
        Prompt::HostKey(p) => {
            let mut body = format!("{} presented {} key\n{}", host_name(&p.hostname, p.port), p.key_type, p.fingerprint);
            match &p.change {
                HostKeyChange::New => body.push_str("\nNo key is on file for it yet."),
                HostKeyChange::Changed { previous } => {
                    body.push_str("\nThis may be a man in the middle. Keys on file:");
                    for key in previous { body.push_str(&format!("\n{} {} ({}:{})", key.key_type, key.fingerprint, key.file.display(), key.line)); }
                }
            }
            body
        }
        Prompt::Approval(r) if r.detail.is_empty() => r.target.clone(),
        Prompt::Approval(r) => format!("{}\n{}", r.target, r.detail),
    }
}

pub fn utc(at_ms: i64) -> String {
    let iso = omgui_util::time::format_iso_ms(at_ms);
    format!("{} UTC", iso.get(..19).unwrap_or_default().replace('T', " "))
}
