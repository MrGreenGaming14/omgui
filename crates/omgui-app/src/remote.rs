//! Follow sessions shared by another P2P node. This is independent of remote shells
//! and of the local harness binding registry. The peer protocol owns authorization.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use futures::StreamExt;
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts_harness::{Answer, Prompt, SessionConfig};
use omgui_core::{Dom, NodeId};
use omgui_p2p::{Node, NodeConfig, NodeEvent, NodeId as PeerId, NodeSlot, RemoteView};
use omgui_trust::{Action, GrantStore, KeySource, NodeIdentity};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::{AppEvent, Application, Inner};

pub use omgui_p2p::RemoteSession;

const PREFIX: &str = "peer:";

pub fn is_remote(id: &str) -> bool { id.starts_with(PREFIX) }
pub fn key(peer: &str, session: &str) -> SessionId { SessionId::from(format!("{PREFIX}{peer}:{session}")) }
pub fn split(id: &str) -> Option<(&str, &str)> { id.strip_prefix(PREFIX)?.split_once(':') }

#[derive(Default)]
pub(crate) struct RemoteSessions {
    peer: NodeSlot,
    bindings: Mutex<Bindings>,
}

impl RemoteSessions {
    pub(crate) fn new(peer: NodeSlot) -> Self { Self { peer, bindings: Mutex::default() } }
}

#[derive(Default)]
struct Bindings {
    generation: u64,
    open: HashMap<SessionId, OpenRemote>,
    events: Option<PeerEvents>,
}

struct PeerEvents(JoinHandle<()>);

impl Drop for PeerEvents {
    fn drop(&mut self) { self.0.abort(); }
}

struct OpenRemote {
    binding: RemoteBinding,
    view: Arc<RemoteView>,
    // Dropping the registration wakes outstanding operations, even if they have the view.
    _close: watch::Sender<()>,
}

impl OpenRemote {
    fn new(id: SessionId, view: RemoteView) -> Self {
        let (close, closed) = watch::channel(());
        let peer = view.peer();
        let view = Arc::new(view);
        let binding = RemoteBinding { id, peer, view: Arc::downgrade(&view), closed };
        Self { binding, view, _close: close }
    }
}

impl Drop for OpenRemote {
    fn drop(&mut self) { self.view.writer().close(); }
}

/// An application-owned subscription to one peer's session. Cloning this handle does
/// not keep the connection open, and reopening never redirects an old handle.
#[derive(Clone, Debug)]
pub struct RemoteBinding {
    id: SessionId,
    peer: PeerId,
    view: Weak<RemoteView>,
    closed: watch::Receiver<()>,
}

fn closed() -> Error { Error::new(Errc::Closed, "the remote session is closed") }
fn no_peer() -> Error { Error::new(Errc::Closed, "the peer node isn't running") }

async fn until_closed<T>(mut lifetime: watch::Receiver<()>, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        biased;
        _ = lifetime.changed() => Err(closed()),
        result = work => result,
    }
}

impl RemoteBinding {
    pub fn id(&self) -> &SessionId { &self.id }
    pub fn peer(&self) -> PeerId { self.peer }
    pub fn session(&self) -> &str { split(self.id.as_str()).expect("a remote binding has a peer and session").1 }
    pub fn same_binding(&self, other: &Self) -> bool { self.view.ptr_eq(&other.view) }

    fn view(&self) -> Result<Arc<RemoteView>> {
        self.closed.has_changed().map_err(|_| closed())?;
        self.view.upgrade().ok_or_else(closed)
    }

    /// Whether this handle still has a registration, even if the peer ended the stream.
    pub fn is_bound(&self) -> bool { self.closed.has_changed().is_ok() }

    /// Last replicated state, including after the owner ends the stream but before local close.
    pub fn snapshot(&self) -> Result<Dom> { Ok(self.view()?.writer().with_dom(Dom::clone)) }

    /// Read and subscribe to the local replica. Its subscription ends on local or peer close.
    pub fn journal(&self) -> Result<Arc<SessionWriter>> { Ok(Arc::clone(self.view()?.writer())) }

    pub fn ended(&self) -> Option<String> {
        match self.view() {
            Ok(view) => view.ended(),
            Err(error) => Some(error.msg),
        }
    }

    /// Capabilities reported in the subscription seed. The owner still authorizes each action.
    pub fn with_actions<T>(&self, read: impl FnOnce(&[Action]) -> T) -> T {
        match self.view() {
            Ok(view) => read(view.actions()),
            Err(_) => read(&[]),
        }
    }

    pub fn can(&self, action: Action) -> bool {
        self.view().is_ok_and(|view| view.can(action) && view.ended().is_none())
    }

    /// The P2P prompt protocol carries text only; the owner identifies the sender by its key.
    pub async fn send(&self, prompt: Prompt) -> Result<()> {
        let view = self.view()?;
        until_closed(self.closed.clone(), view.prompt(&prompt.text)).await
    }

    /// Use the decision ID from this binding's projected snapshot, not the owner's journal ID.
    pub async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        let view = self.view()?;
        until_closed(self.closed.clone(), view.answer(decision, answer.values, answer.reason)).await
    }
}

impl Application {
    /// Shared with peer protocol registration and the local library's authorizer.
    /// Use `start_peer_node` and `detach_peer_node` to manage its endpoint.
    pub fn peer_slot(&self) -> &NodeSlot { &self.0.remote.peer }

    /// Open a P2P node with this application's library and install its owner-side
    /// consumer before accepting requests. Authenticated peer inputs need no frontend.
    pub async fn start_peer_node(&self, config: NodeConfig, identity: &NodeIdentity, key_source: KeySource, grants: Arc<GrantStore>) -> Result<()> {
        let node = Node::open(config, identity, key_source, Arc::clone(self.library()), grants)?;
        let generation = {
            let mut bindings = self.0.remote.bindings.locked();
            if bindings.events.is_some() {
                return Err(Error::new(Errc::AlreadyExists, "a peer node is already attached"));
            }
            let events = node.events();
            bindings.events = Some(PeerEvents(tokio::spawn(accept_peer_requests(Arc::downgrade(&self.0), events))));
            self.peer_slot().set(Some(node.clone()));
            bindings.generation += 1;
            bindings.generation
        };
        let started = node.start().await;
        let attached = self.0.remote.bindings.locked().generation == generation;
        if !attached {
            node.stop().await;
            return Err(no_peer());
        }
        started
    }

    /// Invalidate outstanding opens, close all bindings, and take the old endpoint.
    /// The caller must stop the returned node; `stop_peer_node` does both.
    pub fn detach_peer_node(&self) -> Option<Node> {
        let (node, events, retired) = {
            let mut bindings = self.0.remote.bindings.locked();
            bindings.generation += 1;
            let node = self.peer_slot().get();
            self.peer_slot().set(None);
            (node, bindings.events.take(), std::mem::take(&mut bindings.open))
        };
        drop(events);
        drop(retired);
        node
    }

    pub async fn stop_peer_node(&self) {
        if let Some(node) = self.detach_peer_node() { node.stop().await; }
    }

    /// Ask one peer for the sessions it allows this node to see, refreshing that peer's cache.
    pub async fn list_remote_sessions(&self, peer: &str) -> Result<Vec<RemoteSession>> {
        self.peer_slot().get().ok_or_else(no_peer)?.list_remote(peer).await
    }

    pub fn cached_remote_sessions(&self) -> Vec<RemoteSession> {
        self.peer_slot().get().map_or_else(Vec::new, |node| node.remote_sessions())
    }

    /// Open an authorized subscription, or reuse the active binding for this peer and session.
    pub async fn open_remote_session(&self, peer: &str, session: &str) -> Result<RemoteBinding> {
        let peer = Node::parse_key(peer)?.to_string();
        let id = key(&peer, session);
        let (node, generation) = {
            let bindings = self.0.remote.bindings.locked();
            if let Some(open) = bindings.open.get(&id).filter(|open| open.view.ended().is_none()) {
                return Ok(open.binding.clone());
            }
            (self.peer_slot().get().ok_or_else(no_peer)?, bindings.generation)
        };
        let view = node.open_remote(&peer, session).await?;
        let (binding, retired) = {
            let mut bindings = self.0.remote.bindings.locked();
            if bindings.generation != generation { return Err(closed()); }
            if let Some(open) = bindings.open.get(&id).filter(|open| open.view.ended().is_none()) {
                return Ok(open.binding.clone());
            }
            let open = OpenRemote::new(id.clone(), view);
            (open.binding.clone(), bindings.open.insert(id, open))
        };
        drop(retired);
        Ok(binding)
    }

    /// Close precisely this registration. Pending calls stop waiting; a request already received
    /// by the owner is not undone. Closing a retired handle cannot close its replacement.
    pub fn close_remote_session(&self, binding: &RemoteBinding) -> bool {
        let retired = {
            let mut bindings = self.0.remote.bindings.locked();
            if !bindings.open.get(binding.id()).is_some_and(|open| open.binding.same_binding(binding)) {
                return false;
            }
            bindings.open.remove(binding.id())
        };
        drop(retired);
        true
    }

    /// Fork into the local library using a fresh grant-checked projection. No open binding is required.
    pub async fn fork_remote_session(&self, peer: &str, session: &str) -> Result<String> {
        self.peer_slot().get().ok_or_else(no_peer)?.fork_remote(peer, session).await
    }

    async fn apply_peer_request(&self, event: NodeEvent) {
        let (peer, session, action, result) = match event {
            NodeEvent::PromptRequested { peer, session, origin, text } => {
                let prompt = Prompt { text, by: peer.to_string(), ..Default::default() };
                let result = match origin.upgrade() {
                    Some(writer) => self.send_peer_prompt(&session, &writer, prompt).await,
                    None => Err(expired_origin()),
                };
                (peer, session, "prompt", result)
            }
            NodeEvent::AnswerRequested { peer, session, origin, decision, values, reason } => {
                let result = match origin.upgrade() {
                    Some(writer) => self.answer_in(&session, &writer, decision, Answer { values, reason, by: peer.to_string() }).await,
                    None => Err(expired_origin()),
                };
                (peer, session, "answer", result)
            }
            NodeEvent::Changed | NodeEvent::TailscaleChanged => return,
        };
        if let Err(error) = result {
            self.publish(AppEvent::Problem { session, message: format!("The {action} from {peer} wasn't taken: {error}") });
        }
    }

    async fn send_peer_prompt(&self, session: &str, writer: &Arc<SessionWriter>, prompt: Prompt) -> Result<()> {
        if let Err(error) = self.resume_in(session, writer, SessionConfig::default()).await
            && !(error.code == Errc::AlreadyExists && self.binding(session).is_some())
        {
            return Err(error);
        }
        self.send_in(session, writer, prompt).await
    }
}

fn expired_origin() -> Error { Error::new(Errc::Conflict, "the peer's target journal was replaced or closed") }

async fn accept_peer_requests(app: Weak<Inner>, events: broadcast::Receiver<NodeEvent>) {
    // Peer acks acknowledge admission at the protocol boundary, not harness completion.
    // Backpressure is bounded by the node's existing event channel.
    let app = &app;
    futures::stream::unfold(events, |mut events| async {
        loop {
            match events.recv().await {
                Ok(NodeEvent::Changed | NodeEvent::TailscaleChanged) => {}
                Ok(event) => return Some((event, events)),
                Err(broadcast::error::RecvError::Lagged(skipped)) => tracing::warn!(skipped, "missed peer events"),
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .for_each_concurrent(16, move |event| async move {
        if let Some(app) = app.upgrade() { Application(app).apply_peer_request(event).await; }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_bus::NodeKey;
    use omgui_core::{DecisionStatus, attr};
    use omgui_harness::testing::ScriptedAdapter;

    fn owner(directory: &std::path::Path) -> Application {
        let app = Application::open_local(directory.to_owned(), NodeKey([1; 32]), "owner".to_owned()).unwrap();
        app.register_adapter(Arc::new(ScriptedAdapter::new("omp").with_question()), &[]);
        app
    }

    async fn start(app: &Application, session: &str) {
        app.start("omp", SessionConfig {
            session_id: session.to_owned(), cwd: app.data_dir().to_owned(), ..Default::default()
        }).await.unwrap();
    }

    async fn deliver(app: &Application, event: NodeEvent) {
        let (node, inbox) = broadcast::channel(1);
        node.send(event).unwrap();
        drop(node);
        accept_peer_requests(Arc::downgrade(&app.0), inbox).await;
    }

    #[tokio::test]
    async fn an_owner_without_a_frontend_resumes_and_records_the_peers_identity() {
        let dir = tempfile::tempdir().unwrap();
        let app = owner(dir.path());
        let session = "shared";
        start(&app, session).await;
        app.close(session, false).await.unwrap();
        let writer = app.library().open(session).unwrap().writer;
        let origin = Arc::downgrade(&writer);

        let peer = omgui_trust::PublicKey([2; 32]);
        let author = peer.to_string();
        deliver(&app, NodeEvent::PromptRequested { peer, session: session.to_owned(), origin: origin.clone(), text: "Choose a color".to_owned() }).await;
        let dom = app.snapshot(session).unwrap();
        let prompt = dom.iter().find(|node| node.is_user_message()).unwrap();
        assert_eq!(prompt.str_attr(attr::BY), Some(author.as_str()));
        let decision = dom.iter().find(|node| node.is_waiting_decision()).unwrap().id;

        deliver(&app, NodeEvent::AnswerRequested {
            peer, session: session.to_owned(), origin, decision, values: vec!["Blue".to_owned()], reason: Some("Peer preference".to_owned())
        }).await;
        let dom = app.snapshot(session).unwrap();
        let answer = dom.get(decision).unwrap();
        assert_eq!(answer.str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str()));
        assert_eq!(answer.str_attr(attr::BY), Some(author.as_str()));
        assert_eq!(answer.str_attr(attr::REASON), Some("Peer preference"));
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn queued_peer_requests_cannot_target_a_replacement_journal() {
        let dir = tempfile::tempdir().unwrap();
        let app = owner(dir.path());
        let session = "shared";
        let prompt = || Prompt { text: "Choose a color".to_owned(), ..Default::default() };
        start(&app, session).await;
        app.send(session, prompt()).await.unwrap();
        // Keep the old writer alive just as an existing subscription can.
        let old_writer = app.library().live(session).unwrap().writer;
        let decision = old_writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_decision()).unwrap().id);
        app.close(session, true).await.unwrap();
        start(&app, session).await;
        app.send(session, prompt()).await.unwrap();
        assert!(app.snapshot(session).unwrap().get(decision).unwrap().is_waiting_decision());

        let peer = omgui_trust::PublicKey([2; 32]);
        let origin = Arc::downgrade(&old_writer);
        deliver(&app, NodeEvent::PromptRequested {
            peer, session: session.to_owned(), origin: origin.clone(), text: "Not for this journal".to_owned()
        }).await;
        deliver(&app, NodeEvent::AnswerRequested {
            peer, session: session.to_owned(), origin, decision, values: vec!["Blue".to_owned()], reason: None
        }).await;

        let dom = app.snapshot(session).unwrap();
        assert_eq!(dom.iter().filter(|node| node.is_user_message()).count(), 1);
        assert!(dom.get(decision).unwrap().is_waiting_decision());
        app.shutdown().await.unwrap();
    }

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
