//! The app-hosted `remote` server: the SSH service every session reaches (over loopback HTTP or as host tools),
//! its host key and approval questions as decision cards, and the audit log.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use loa_bus::SessionId;
use loa_contracts::harness::Answer;
use loa_contracts::tools::ToolSpec;
use loa_core::{DecisionKind, DecisionStatus, Draft, ElementKind, NodeId, PatchSink, Value, answer, attr, now_ms};
use loa_remote::{Action, Approval, Audit, AuditRecord, HostKeyChange, Prompt, PromptQueue, PromptView, RemoteHttp, RemoteService, RemoteServiceConfig, host_name};

use crate::area::Ctx;
use crate::runtime::session::{Session, dom_turns};

/// Prefix of the `request_id` of the cards this module raises.
pub(super) const REQUEST_PREFIX: &str = "remote:";
/// Options of a host key card.
pub(super) const TRUST: &str = "Trust";
pub(super) const REJECT: &str = "Reject";
/// Audit rows a host's log view shows.
const AUDIT_ROWS: usize = 200;

pub(crate) struct Remote {
    pub(crate) service: Arc<RemoteService>,
    pub(crate) queue: Arc<PromptQueue>,
    /// `remote_bash` and `remote_file` over the service, as host tools and over HTTP.
    pub(crate) tools: Vec<ToolSpec>,
    /// The loopback HTTP server harnesses with MCP support connect to, or why it isn't serving.
    pub(crate) http: Option<Result<Arc<RemoteHttp>, String>>,
    /// Cards raised in sessions by question id: session and decision.
    cards: HashMap<u64, (SessionId, NodeId)>,
    /// Questions already seen, to tell new ones.
    seen: BTreeSet<u64>,
}

impl Remote {
    /// The service over `config`, with its audit log at `<data>/remote-audit.db` (in memory, with a warning, when
    /// that can't open).
    pub(crate) fn new(data: &Path, config: RemoteServiceConfig) -> (Self, Option<String>) {
        let path = data.join("remote-audit.db");
        let (audit, warning) = match Audit::open(&path) {
            Ok(audit) => (audit, None),
            Err(error) => (Audit::memory(), Some(format!("Can't open the remote audit log {} ({error}); this run logs in memory", path.display()))),
        };
        let queue = Arc::new(PromptQueue::new());
        let service = Arc::new(RemoteService::new(audit, Arc::clone(&queue), config));
        let tools = loa_remote::tools(Arc::clone(&service));
        (Self { service, queue, tools, http: None, cards: HashMap::new(), seen: BTreeSet::new() }, warning)
    }

    /// A session ended: its waiting approvals are denied, its HTTP token revoked and its "allow for session"
    /// answers forgotten.
    pub(crate) fn forget(&self, session: &str) {
        self.queue.deny_session(session);
        self.service.end_session(session);
        if let Some(Ok(http)) = &self.http {
            http.forget(session);
        }
    }

    /// Brings the cards in line with the waiting questions: raises a card for each new one, cancels the cards of
    /// questions that went away. Returns the waiting questions and whether one is new.
    pub(crate) fn sync(&mut self, ctx: &Ctx) -> (Vec<PromptView>, bool) {
        let pending = self.queue.pending();
        let ids: BTreeSet<u64> = pending.iter().map(|prompt| prompt.id).collect();
        self.cards.retain(|id, card| ids.contains(id) || {
            finish(ctx, card, DecisionStatus::Cancelled, None);
            false
        });
        let mut new = false;
        for prompt in &pending {
            if self.seen.insert(prompt.id) {
                new = true;
                if let Some(card) = raise(prompt, ctx) {
                    self.cards.insert(prompt.id, card);
                }
            }
        }
        self.seen.retain(|id| ids.contains(id));
        (pending, new)
    }

    /// Answers question `id` with the card option `value` (`Trust`, `Reject` or an approval answer); its card
    /// records the answer. `false` when it is no longer waiting.
    pub(crate) fn answer(&mut self, id: u64, value: &str, ctx: &Ctx) -> bool {
        let answer = Answer { values: vec![value.to_owned()], reason: None, by: ctx.services.node.key.clone() };
        let taken = self.take(id, &answer);
        if let Some(card) = self.cards.remove(&id) {
            finish(ctx, &card, if taken { DecisionStatus::Answered } else { DecisionStatus::Cancelled }, taken.then_some(&answer));
        }
        taken
    }

    /// Answers the question behind card `decision` of `session`.
    pub(crate) fn answer_card(&mut self, session: &SessionId, decision: NodeId, answer: &Answer, ctx: &Ctx) -> Result<(), String> {
        let card = (session.clone(), decision);
        let id = self.cards.iter().find(|(_, c)| **c == card).map(|(id, _)| *id);
        let taken = id.is_some_and(|id| {
            self.cards.remove(&id);
            self.take(id, answer)
        });
        if !taken {
            finish(ctx, &card, DecisionStatus::Cancelled, None);
            return Err("This remote host question is no longer waiting".to_owned());
        }
        finish(ctx, &card, DecisionStatus::Answered, Some(answer));
        Ok(())
    }

    /// Hands `answer` to question `id` as its kind takes it.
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

    /// Cancels waiting remote cards of `session` this run didn't raise: leftovers of an earlier run.
    pub(crate) fn cancel_stale(&self, session: &SessionId, ctx: &Ctx) {
        let Some(open) = ctx.runtime.sessions().get(session.as_str()) else { return };
        let stale: Vec<NodeId> = open.writer().with_dom(|dom| {
            dom.iter()
                .filter(|node| node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID).is_some_and(|id| id.starts_with(REQUEST_PREFIX)))
                .filter(|node| node.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str()))
                .map(|node| node.id)
                .filter(|id| !self.cards.values().any(|card| &card.0 == session && card.1 == *id))
                .collect()
        });
        for decision in stale {
            finish(ctx, &(session.clone(), decision), DecisionStatus::Cancelled, None);
        }
    }

    /// The audit log of `host`, newest first.
    pub(crate) fn audit(&self, host: String) -> impl Future<Output = Result<Vec<AuditRecord>, String>> + Send + use<> {
        let audit = Arc::clone(self.service.audit());
        async move {
            let rows = tokio::task::spawn_blocking(move || audit.query(Some(&host), AUDIT_ROWS)).await.map_err(|e| e.to_string())?;
            rows.map_err(|e| e.to_string())
        }
    }
}

/// Writes a waiting card for `prompt` into its session (an approval's own; for a host key, the active session's,
/// else any session's running turn), under its latest turn.
fn raise(prompt: &PromptView, ctx: &Ctx) -> Option<(SessionId, NodeId)> {
    let sessions = ctx.runtime.sessions();
    let session: &Session = match &prompt.prompt {
        Prompt::Approval(request) => sessions.get(&request.session_id)?,
        Prompt::HostKey(_) => sessions.active().filter(|s| s.is_busy()).or_else(|| sessions.iter().find(|s| s.is_busy()))?,
    };
    let parent = session.writer().with_dom(|dom| dom_turns(dom).last().map(|turn| turn.id).or_else(|| dom.root().map(|root| root.id)))?;
    let (kind, options) = decision_options(&prompt.prompt);
    let attrs: Vec<(&str, Value)> = vec![
        (attr::KIND, kind.into()),
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::TITLE, title(&prompt.prompt).into()),
        (attr::OPTIONS, Value::List(options.iter().map(|o| (*o).into()).collect())),
        (attr::REQUEST_ID, format!("{REQUEST_PREFIX}{}", prompt.id).into()),
        (attr::CREATED, Value::Int(now_ms())),
    ];
    let committed = session.writer().commit(Draft::insert(parent, ElementKind::Decision, attrs, body(&prompt.prompt))).ok()?;
    Some((session.id().clone(), committed.node))
}

/// Decision kind and options for a remote host prompt.
pub(super) fn decision_options(prompt: &Prompt) -> (DecisionKind, &'static [&'static str]) {
    match prompt {
        Prompt::HostKey(_) => (DecisionKind::Question, &[TRUST, REJECT]),
        Prompt::Approval(_) => (DecisionKind::Approval, &[answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY]),
    }
}

/// Closes a waiting card: answered with `answer`, or cancelled.
fn finish(ctx: &Ctx, (session, decision): &(SessionId, NodeId), status: DecisionStatus, answer: Option<&Answer>) {
    let Some(session) = ctx.runtime.sessions().get(session.as_str()) else { return };
    let writer = session.writer();
    if !writer.with_dom(|dom| dom.get(*decision).is_some_and(|node| node.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str()))) {
        return;
    }
    let mut drafts = Vec::new();
    if let Some(answer) = answer {
        drafts.push(Draft::set(*decision, attr::ANSWER, Value::List(answer.values.iter().map(|value| value.as_str().into()).collect())));
        drafts.push(Draft::set(*decision, attr::BY, answer.by.as_str()));
        drafts.extend(answer.reason.as_deref().map(|reason| Draft::set(*decision, attr::REASON, reason)));
    }
    drafts.push(Draft::set(*decision, attr::ENDED, Value::Int(now_ms())));
    drafts.push(Draft::set(*decision, attr::STATUS, status));
    for draft in drafts {
        if writer.commit(draft).is_err() { return }
    }
}

/// One line for the card header.
pub(super) fn title(prompt: &Prompt) -> String {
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

/// The card body: the fingerprint and keys on file, or the target and its detail.
pub(super) fn body(prompt: &Prompt) -> String {
    match prompt {
        Prompt::HostKey(p) => {
            let mut body = format!("{} presented {} key\n{}", host_name(&p.hostname, p.port), p.key_type, p.fingerprint);
            match &p.change {
                HostKeyChange::New => body.push_str("\nNo key is on file for it yet."),
                HostKeyChange::Changed { previous } => {
                    body.push_str("\nThis may be a man in the middle. Keys on file:");
                    for key in previous {
                        body.push_str(&format!("\n{} {} ({}:{})", key.key_type, key.fingerprint, key.file.display(), key.line));
                    }
                }
            }
            body
        }
        Prompt::Approval(r) if r.detail.is_empty() => r.target.clone(),
        Prompt::Approval(r) => format!("{}\n{}", r.target, r.detail),
    }
}

/// `YYYY-MM-DD HH:MM:SS` in UTC.
pub(super) fn utc(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", rest / 3_600, rest / 60 % 60, rest % 60)
}
