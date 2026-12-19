use std::sync::{Arc, Weak};
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts_harness::{Answer, Prompt};
use omgui_core_api::Dom;
use omgui_core_api::NodeId;
use omgui_trust::Action;
use omgui_util_api::error::{Errc, Error, Result};
use tokio::sync::watch;
use crate::{NodeConfig, NodeId as PeerId, NodeSlot, RemoteSession, RemoteView};
use std::path::Path;
use omgui_trust::{GrantStore, KeySource, NodeIdentity};

#[async_trait::async_trait]
pub trait Peers: Send + Sync {
    fn peer_slot(&self) -> &NodeSlot;
    async fn start_peer_node(&self, config: NodeConfig, identity: &NodeIdentity, source: KeySource, grants: Arc<GrantStore>) -> Result<()>;
    async fn stop_peer_node(&self);
    fn cached_remote_sessions(&self) -> Vec<RemoteSession>;
    async fn open_remote_session(&self, peer: &str, session: &str) -> Result<RemoteBinding>;
    fn close_remote_session(&self, binding: &RemoteBinding) -> bool;
    async fn fork_remote_session(&self, peer: &str, session: &str) -> Result<String>;
    fn rust_sharing_status(&self) -> serde_json::Value;
    fn trust_rust_analyzer(&self, workspace: &Path, executable: &Path, sha256: &str) -> Result<()>;
    fn revoke_rust_analyzer(&self, workspace: &Path) -> Result<()>;
}

const PREFIX: &str = "peer:";

pub fn is_remote(id: &str) -> bool { id.starts_with(PREFIX) }
pub fn key(peer: &str, session: &str) -> SessionId { SessionId::from(format!("{PREFIX}{peer}:{session}")) }
pub fn split(id: &str) -> Option<(&str, &str)> { id.strip_prefix(PREFIX)?.split_once(':') }

#[derive(Clone, Debug)]
pub struct RemoteBinding {
    id: SessionId,
    peer: PeerId,
    view: Weak<RemoteView>,
    closed: watch::Receiver<()>,
}

pub fn closed() -> Error { omgui_util_api::error::err(Errc::Closed, "the remote session is closed") }

async fn until_closed<T>(mut lifetime: watch::Receiver<()>, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        biased;
        _ = lifetime.changed() => Err(closed()),
        result = work => result,
    }
}

impl RemoteBinding {
    pub fn new(id: SessionId, view: &Arc<RemoteView>, closed: watch::Receiver<()>) -> Self {
        Self { id, peer: view.peer(), view: Arc::downgrade(view), closed }
    }

    pub fn id(&self) -> &SessionId { &self.id }
    pub fn peer(&self) -> PeerId { self.peer }
    pub fn session(&self) -> &str { split(self.id.as_str()).expect("a remote binding has a peer and session").1 }
    pub fn same_binding(&self, other: &Self) -> bool { self.view.ptr_eq(&other.view) }

    fn view(&self) -> Result<Arc<RemoteView>> {
        self.closed.has_changed().map_err(|_| closed())?;
        self.view.upgrade().ok_or_else(closed)
    }

    pub fn is_bound(&self) -> bool { self.closed.has_changed().is_ok() }

    pub fn snapshot(&self) -> Result<Dom> { Ok(self.view()?.writer().with_dom(Dom::clone)) }

    pub fn journal(&self) -> Result<Arc<SessionWriter>> { Ok(Arc::clone(self.view()?.writer())) }

    pub fn ended(&self) -> Option<String> {
        match self.view() {
            Ok(view) => view.ended(),
            Err(error) => Some(error.message),
        }
    }

    pub fn with_actions<T>(&self, read: impl FnOnce(&[Action]) -> T) -> T {
        match self.view() {
            Ok(view) => read(view.actions()),
            Err(_) => read(&[]),
        }
    }

    pub fn can(&self, action: Action) -> bool {
        self.view().is_ok_and(|view| view.can(action) && view.ended().is_none())
    }

    pub async fn send(&self, prompt: Prompt) -> Result<()> {
        let view = self.view()?;
        until_closed(self.closed.clone(), view.prompt(&prompt.text)).await
    }

    pub async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        let view = self.view()?;
        until_closed(self.closed.clone(), view.answer(decision, answer.values, answer.reason)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_ids_keep_equal_session_names_from_different_peers_separate() {
        let id = key("owner-a", "team:session");
        assert_ne!(id, key("owner-b", "team:session"));
        assert_eq!(split(id.as_str()), Some(("owner-a", "team:session")));
    }

    #[tokio::test]
    async fn closing_a_binding_cancels_a_pending_request() {
        let (close, lifetime) = watch::channel(());
        let request = until_closed(lifetime, std::future::pending::<Result<()>>());
        tokio::pin!(request);
        assert!(futures::poll!(&mut request).is_pending());
        drop(close);
        assert_eq!(request.await.unwrap_err().code, Errc::Closed);
    }
}
