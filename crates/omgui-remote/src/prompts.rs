use omgui_util::LockExt;
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Mutex;

use tokio::sync::{oneshot, watch};

use crate::audit::Action;
use crate::netd::KnownKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyChange {
    New,
    Changed { previous: Vec<KnownKey> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyPrompt {
    pub host: String,
    pub hostname: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    pub change: HostKeyChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub session_id: String,
    pub host: String,
    pub action: Action,
    pub target: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalApproval {
    pub session_id: String,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    AllowOnce,
    AllowSession,
    Deny { reason: Option<String> },
}

impl Approval {
    pub fn from_answer(answer: &str, reason: Option<String>) -> Option<Self> {
        match answer {
            omgui_core::answer::ALLOW_ONCE => Some(Approval::AllowOnce),
            omgui_core::answer::ALLOW_SESSION => Some(Approval::AllowSession),
            omgui_core::answer::DENY => Some(Approval::Deny { reason }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    HostKey(HostKeyPrompt),
    Approval(ApprovalRequest),
    LocalApproval(LocalApproval),
}

impl Prompt {
    pub fn approval_session(&self) -> Option<&str> {
        match self {
            Self::HostKey(_) => None,
            Self::Approval(request) => Some(&request.session_id),
            Self::LocalApproval(request) => Some(&request.session_id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptView {
    pub id: u64,
    pub prompt: Prompt,
}

#[derive(Default)]
struct Queue {
    next: u64,
    pending: BTreeMap<u64, (Prompt, Box<dyn Any + Send>)>,
}

#[derive(Default)]
pub struct PromptQueue {
    queue: Mutex<Queue>,
    changed: watch::Sender<u64>,
}

struct Parked<'a>(&'a PromptQueue, u64);

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        if self.0.queue.locked().pending.remove(&self.1).is_some() {
            self.0.bump();
        }
    }
}

impl PromptQueue {
    pub fn new() -> Self {
        Self::default()
    }

    fn bump(&self) {
        self.changed.send_modify(|generation| *generation += 1);
    }

    async fn ask<R: Send + 'static>(&self, prompt: Prompt) -> Option<R> {
        let (tx, rx) = oneshot::channel::<R>();
        let id = {
            let mut queue = self.queue.locked();
            queue.next += 1;
            let id = queue.next;
            queue.pending.insert(id, (prompt, Box::new(tx)));
            id
        };
        self.bump();
        let _parked = Parked(self, id);
        rx.await.ok()
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn pending(&self) -> Vec<PromptView> {
        self.queue.locked().pending.iter().map(|(id, (prompt, _))| PromptView { id: *id, prompt: prompt.clone() }).collect()
    }

    pub fn answer<R: Send + 'static>(&self, id: u64, reply: R) -> bool {
        let mut queue = self.queue.locked();
        if !queue.pending.get(&id).is_some_and(|(_, tx)| tx.is::<oneshot::Sender<R>>()) {
            return false;
        }
        let tx = queue.pending.remove(&id).and_then(|(_, tx)| tx.downcast::<oneshot::Sender<R>>().ok());
        drop(queue);
        self.bump();
        tx.is_some_and(|tx| tx.send(reply).is_ok())
    }

    pub fn deny_session(&self, session_id: &str) {
        for view in self.pending().into_iter().filter(|v| v.prompt.approval_session() == Some(session_id)) {
            self.answer(view.id, Approval::Deny { reason: Some("the session ended".into()) });
        }
    }

    pub(crate) async fn decide(&self, prompt: HostKeyPrompt) -> bool {
        self.ask(Prompt::HostKey(prompt)).await.unwrap_or(false)
    }

    pub(crate) async fn approve(&self, request: ApprovalRequest) -> Approval {
        self.ask(Prompt::Approval(request)).await.unwrap_or(Approval::Deny { reason: Some("no answer".into()) })
    }

    pub async fn confirm_local(&self, request: LocalApproval) -> bool {
        matches!(self.ask(Prompt::LocalApproval(request)).await, Some(Approval::AllowOnce))
    }
}
