//! The live host prompt queue and its decision cards. A journal marker identifies
//! the owner for dispatch; only the live card registration can authorize a reply.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use omgui_bus::SessionWriter;
use omgui_contracts_harness::{Answer, HarnessSession};
use omgui_core::{DecisionKind, DecisionStatus, DomWriter, Draft, ElementKind, Node, NodeId, PatchSink, Value, answer, attr};
use omgui_remote::{Action, Approval, Audit, HostKeyChange, LocalApproval, Prompt, PromptQueue, PromptView, RemoteService, RemoteServiceConfig, host_name};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::{Application, TIMEOUT_BY};

const REQUEST_PREFIX: &str = "remote:";
const UNAVAILABLE: &str = "This host question is no longer waiting";
pub const TRUST: &str = "Trust";
pub const REJECT: &str = "Reject";
const APPROVAL_OPTIONS: &[&str] = &[answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY];
const LOCAL_APPROVAL_OPTIONS: &[&str] = &[answer::ALLOW_ONCE, answer::DENY];

#[derive(Default)]
pub(crate) struct HostPrompts {
    queue: Arc<PromptQueue>,
    service: OnceLock<Arc<RemoteService>>,
    cards: Mutex<HashMap<u64, Card>>,
    task: OnceLock<AbortHandle>,
}

type Target = (String, Arc<dyn HarnessSession>, Arc<SessionWriter>, NodeId);

impl HostPrompts {
    fn target(&self, prompt: u64) -> Option<Target> {
        let cards = self.cards.locked();
        let card = cards.get(&prompt)?;
        Some((card.session.clone(), card.binding.upgrade()?, card.writer.upgrade()?, card.decision))
    }
}

impl Drop for HostPrompts {
    fn drop(&mut self) {
        if let Some(task) = self.task.get() { task.abort(); }
    }
}

struct Card {
    session: String,
    binding: Weak<dyn HarnessSession>,
    writer: Weak<SessionWriter>,
    decision: NodeId,
    local_only: bool,
}

impl Card {
    fn matches(&self, session: &str, writer: &Arc<SessionWriter>, decision: NodeId) -> bool {
        self.session == session && self.decision == decision && self.writer.as_ptr() == Arc::as_ptr(writer)
    }

    fn cancel(&self) {
        if let Some(writer) = self.writer.upgrade()
            && let Err(error) = cancel(&writer, self.decision)
        {
            tracing::warn!(session = self.session, decision = self.decision.0, %error, "could not cancel host decision");
        }
    }
}

impl Application {
    /// Opt in to SSH tools. Populate the returned service's host registry with
    /// configured host limits, then contribute `omgui_remote::tools` to the
    /// desired sessions. This does not expose a new endpoint or enable tools
    /// for sessions automatically; all contributed tools share one prompt queue.
    pub fn configure_ssh(&self, audit: Audit, config: RemoteServiceConfig, netd: Option<(omgui_p2p::NetdSlot, omgui_trust::NodeIdentity)>) -> Arc<RemoteService> {
        let prompts = &self.0.host_prompts;
        prompts.service.get_or_init(|| Arc::new(match netd {
            Some((slot, identity)) => RemoteService::with_netd(audit, prompts.queue.clone(), config, slot, Some(identity)),
            None => RemoteService::new(audit, prompts.queue.clone(), config),
        })).clone()
    }

    /// Use a native decision card for a single operation only the local operator can authorize.
    pub async fn confirm_local_operation(&self, session_id: String, title: String, detail: String) -> bool {
        self.start_host_prompts();
        self.0.host_prompts.queue.confirm_local(LocalApproval { session_id, title, detail }).await
    }

    pub fn pending_host_prompts(&self) -> Vec<PromptView> { self.0.host_prompts.queue.pending() }

    pub fn subscribe_host_prompts(&self) -> watch::Receiver<u64> { self.0.host_prompts.queue.subscribe() }

    /// Start routing host approvals. Binding a native session also starts the observer.
    pub fn start_host_prompts(&self) {
        self.0.host_prompts.task.get_or_init(|| {
            let weak = Arc::downgrade(&self.0);
            let mut changes = self.subscribe_host_prompts();
            tokio::spawn(async move {
                loop {
                    let Some(inner) = weak.upgrade() else { return };
                    Application(inner).sync_host_prompts();
                    if changes.changed().await.is_err() { return; }
                }
            }).abort_handle()
        });
    }

    /// Operator action for a live queue entry. A host-key prompt is connection-
    /// scoped, not session-scoped, so only an explicit operator reply can trust it.
    pub async fn answer_host_prompt(&self, prompt: u64, value: &str) -> Result<()> {
        let prompts = &self.0.host_prompts;
        match value {
            TRUST | REJECT if prompts.queue.answer(prompt, value == TRUST) => return Ok(()),
            _ => {}
        }
        let (session, binding, writer, decision) = prompts.target(prompt).or_else(|| {
            // The operator may have observed the queue before its journal card.
            self.sync_host_prompts();
            prompts.target(prompt)
        }).ok_or_else(unavailable)?;
        self.answer_for(&session, Some(&binding), Some(&writer), decision,
            Answer { values: vec![value.to_owned()], by: self.node().to_owned(), reason: None }).await
    }

    fn sync_host_prompts(&self) {
        let prompts = &self.0.host_prompts;
        let mut cards = prompts.cards.locked();
        let pending = prompts.queue.pending();
        cards.retain(|id, card| {
            let live = pending.binary_search_by_key(id, |entry| entry.id).is_ok();
            if !live { card.cancel(); }
            live
        });
        for entry in pending {
            let Some(session) = entry.prompt.approval_session() else { continue };
            if cards.contains_key(&entry.id) { continue; }
            if let Some((binding, writer)) = self.host_prompt_origin(session) {
                match raise(&writer, &entry) {
                    Ok(decision) => {
                        let local_only = matches!(entry.prompt, Prompt::LocalApproval(_));
                        cards.insert(entry.id, Card { session: session.to_owned(), binding: Arc::downgrade(&binding), writer: Arc::downgrade(&writer), decision, local_only });
                        continue;
                    }
                    Err(error) => tracing::warn!(session, %error, "could not raise a host decision"),
                }
            }
            prompts.queue.answer(entry.id, Approval::Deny { reason: Some("the requesting session is not available for approval".into()) });
        }
    }

    pub(crate) fn answer_host_card(&self, session: &str, binding: &Arc<dyn HarnessSession>, writer: &Arc<SessionWriter>, decision: NodeId, reply: &Answer) -> Option<Result<()>> {
        let prompts = &self.0.host_prompts;
        let mut cards = prompts.cards.locked();
        let card = cards.iter().find(|(_, card)| card.matches(session, writer, decision));
        let expected = card.map(|(id, _)| format!("{REQUEST_PREFIX}{id}"));
        let (marked, matching_marker) = writer.with_dom(|dom| {
            let Some(node) = dom.get(decision).filter(|node| node.is_waiting_decision() && is_host_card(node)) else {
                return (false, false);
            };
            (true, node.str_attr(attr::REQUEST_ID) == expected.as_deref())
        });
        let Some((&id, card)) = card else {
            return marked.then(|| cancel(writer, decision).and(Err(unavailable())));
        };
        if !matching_marker || !card.binding.upgrade().is_some_and(|registered| Arc::ptr_eq(&registered, binding)) {
            return Some(Err(unavailable()));
        }
        if card.local_only && !local_approval_answer(self.node(), reply) {
            return Some(Err(Error::new(Errc::PermissionDenied, "Only the local operator can answer this question, once")));
        }
        // Never grant remote execution or mutation merely because nobody replied.
        let approval = match (reply.by.as_str(), reply.values.as_slice()) {
            (by, [value]) if by != TIMEOUT_BY => Approval::from_answer(value, reply.reason.clone()),
            _ => None,
        }.unwrap_or_else(|| Approval::Deny { reason: reply.reason.clone() });
        let value = match &approval {
            Approval::AllowOnce => answer::ALLOW_ONCE,
            Approval::AllowSession => answer::ALLOW_SESSION,
            Approval::Deny { .. } => answer::DENY,
        };
        cards.remove(&id);
        Some(if prompts.queue.answer(id, approval) {
            DomWriter::new(writer.as_ref()).answer(decision, vec![value.to_owned()], &reply.by, reply.reason.as_deref())
        } else {
            cancel(writer, decision).and(Err(unavailable()))
        })
    }

    pub(crate) fn forget_host_prompts(&self, session: &str) {
        let prompts = &self.0.host_prompts;
        let mut cards = prompts.cards.locked();
        prompts.queue.deny_session(session);
        cards.retain(|_, card| {
            if card.session != session { return true; }
            card.cancel();
            false
        });
        if let Some(service) = prompts.service.get() { service.end_session(session); }
    }

    pub(crate) fn cancel_stale_host_prompts(&self, session: &str, writer: &Arc<SessionWriter>) -> Result<()> {
        let cards = self.0.host_prompts.cards.locked();
        let stale = writer.with_dom(|dom| dom.iter().filter(|node| is_host_card(node) && node.is_waiting_decision())
            .filter_map(|node| (!cards.values().any(|card| card.matches(session, writer, node.id))).then_some(node.id)).collect::<Vec<_>>());
        for decision in stale { cancel(writer, decision)?; }
        Ok(())
    }
}

pub(crate) fn is_host_card(node: &Node) -> bool {
    node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID).is_some_and(|id| id.starts_with(REQUEST_PREFIX))
}

fn unavailable() -> Error { Error::new(Errc::Rejected, UNAVAILABLE) }

fn local_approval_answer(node: &str, reply: &Answer) -> bool {
    // Let the existing timeout route deny, but never let it grant.
    reply.by == TIMEOUT_BY || (reply.by == node
        && matches!(reply.values.as_slice(), [value] if LOCAL_APPROVAL_OPTIONS.contains(&value.as_str())))
}

fn raise(writer: &SessionWriter, prompt: &PromptView) -> Result<NodeId> {
    let parent = writer.with_dom(|dom| dom.root().map(|root| dom.children_of_kind(root.id, ElementKind::Turn).last().map_or(root.id, |turn| turn.id)))
        .ok_or_else(unavailable)?;
    let attrs = vec![
        (attr::KIND, DecisionKind::Approval.into()),
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::TITLE, title(&prompt.prompt).into()),
        (attr::OPTIONS, Value::List(options(&prompt.prompt).iter().map(|option| (*option).into()).collect())),
        (attr::REQUEST_ID, format!("{REQUEST_PREFIX}{}", prompt.id).into()),
        (attr::CREATED, Value::Int(omgui_util::time::now_ms())),
    ];
    writer.commit(Draft::insert(parent, ElementKind::Decision, attrs, body(&prompt.prompt))).map(|patch| patch.node)
}

fn cancel(writer: &SessionWriter, decision: NodeId) -> Result<()> {
    if writer.with_dom(|dom| dom.get(decision).is_some_and(Node::is_waiting_decision)) {
        DomWriter::new(writer).close(decision, DecisionStatus::Cancelled)?;
    }
    Ok(())
}

pub fn options(prompt: &Prompt) -> &'static [&'static str] {
    match prompt {
        Prompt::HostKey(_) => &[TRUST, REJECT],
        Prompt::Approval(_) => APPROVAL_OPTIONS,
        Prompt::LocalApproval(_) => LOCAL_APPROVAL_OPTIONS,
    }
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
        Prompt::LocalApproval(r) => r.title.clone(),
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
        Prompt::LocalApproval(r) => r.detail.clone(),
    }
}

#[cfg(test)]
mod local_approval_tests {
    use super::*;

    #[test]
    fn docker_confirmation_never_grants_a_peer_or_an_allow_session_answer() {
        let reply = |by: &str, value: &str| Answer { values: vec![value.into()], by: by.into(), reason: None };
        assert!(!local_approval_answer("owner", &reply("peer", answer::ALLOW_ONCE)));
        assert!(!local_approval_answer("owner", &reply("owner", answer::ALLOW_SESSION)));
        assert!(local_approval_answer("owner", &reply("owner", answer::ALLOW_ONCE)));
        assert!(local_approval_answer("owner", &reply("owner", answer::DENY)));
    }
}
