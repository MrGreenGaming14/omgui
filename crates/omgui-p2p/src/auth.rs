use crate::transport::Stream;
use crate::wire::{self, Body, Challenge as WireChallenge, Frame, Present, PresentedGrant};
use crate::{NodeId, protocol, refused};
use omgui_bus::{Authorize, NodeKey, SessionId};
use omgui_core::{Dom, Draft, NodeId as DomNodeId, schema::is_host_only_field};
use omgui_trust::{Action, Challenge, GrantId, GrantStore, NodeIdentity, Proof, PublicKey, Request, Resource, Scope, SessionFacts, VerifiedGrant, prove, turn_of};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Result, fail};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

const SESSION_ACTIONS: [Action; 4] = [Action::View, Action::Fork, Action::Suggest, Action::Drive];
const MAX_HELD_GRANTS_PER_PEER: usize = 128;
const MAX_HELD_PEERS: usize = 1024;

#[derive(Clone)]
pub(crate) struct Clock(Arc<dyn Fn() -> i64 + Send + Sync>);

impl Clock {
    pub fn system() -> Self { Self(Arc::new(omgui_util::time::now_ms)) }
    #[cfg(test)]
    pub fn custom(now: impl Fn() -> i64 + Send + Sync + 'static) -> Self { Self(Arc::new(now)) }
    pub fn now_ms(&self) -> i64 { (self.0)() }
}

pub(crate) struct GrantAccess {
    store: Arc<GrantStore>,
    held: Mutex<HashMap<NodeKey, Vec<VerifiedGrant>>>,
    clock: Clock,
}

impl GrantAccess {
    pub fn now_ms(&self) -> i64 { self.clock.now_ms() }

    fn is_live(&self, grant: &VerifiedGrant, now: i64) -> bool {
        grant.expires_ms() > now && !grant.chain().iter().any(|link| self.store.is_revoked(&link.grant))
    }

    pub fn live_grants(&self, peer: &NodeKey, now: i64) -> Vec<VerifiedGrant> {
        let mut held = self.held.locked();
        let live = {
            let Some(grants) = held.get_mut(peer) else { return Vec::new() };
            grants.retain(|grant| self.is_live(grant, now));
            (!grants.is_empty()).then(|| grants.clone())
        };
        match live {
            Some(grants) => grants,
            None => {
                held.remove(peer);
                Vec::new()
            }
        }
    }

    fn prune_locked(&self, held: &mut HashMap<NodeKey, Vec<VerifiedGrant>>, now: i64) {
        held.retain(|_, grants| {
            grants.retain(|grant| self.is_live(grant, now));
            !grants.is_empty()
        });
    }

    pub(crate) fn record(&self, peer: NodeKey, grants: &[VerifiedGrant], now: i64) -> Result<()> {
        if grants.len() > MAX_HELD_GRANTS_PER_PEER {
            return fail(Errc::Busy, format!("at most {MAX_HELD_GRANTS_PER_PEER} grants may be held for a peer"));
        }
        let mut held = self.held.locked();
        self.prune_locked(&mut held, now);
        let live: Vec<VerifiedGrant> = grants.iter().filter(|grant| self.is_live(grant, now)).cloned().collect();
        if live.is_empty() {
            held.remove(&peer);
            return Ok(());
        }
        if !held.contains_key(&peer) && held.len() >= MAX_HELD_PEERS {
            return fail(Errc::Busy, "too many peers hold live grants");
        }
        held.insert(peer, live);
        Ok(())
    }

    pub(crate) fn prune(&self, now: i64) {
        let mut held = self.held.locked();
        self.prune_locked(&mut held, now);
    }

    pub(crate) fn clear(&self) {
        self.held.locked().clear();
    }

    #[cfg(test)]
    pub(crate) fn held_peers(&self) -> usize {
        self.held.locked().len()
    }

    pub fn allows(&self, peer: &NodeKey, request: &Request<'_>, now: i64) -> bool {
        self.live_grants(peer, now).iter().any(|grant| grant.authorize(request, now).is_ok())
    }

    pub fn allows_grants(&self, grants: &[VerifiedGrant], request: &Request<'_>, now: i64) -> bool {
        grants.iter().filter(|g| self.is_live(g, now)).any(|grant| grant.authorize(request, now).is_ok())
    }

    pub fn session_actions(&self, peer: &NodeKey, facts: &SessionFacts) -> Vec<Action> {
        let now = self.now_ms();
        SESSION_ACTIONS.into_iter().filter(|action| self.allows(peer, &Request::session(*action, facts), now)).collect()
    }

    pub fn turn_visible(&self, peer: &NodeKey, facts: &SessionFacts, turn: DomNodeId) -> bool {
        self.allows(peer, &Request::turn(Action::View, facts, turn), self.now_ms())
    }

    pub fn allows_in(&self, peer: &NodeKey, dom: &Dom, action: Action, node: Option<DomNodeId>) -> bool {
        let Some(facts) = SessionFacts::from_dom(dom) else { return false };
        let (now, turn) = (self.now_ms(), node.and_then(|node| turn_of(dom, node)));
        self.live_grants(peer, now).iter().any(|grant| {
            grant.authorize(&Request::session(action, &facts), now).is_ok()
                || turn.is_some_and(|turn| grant.authorize(&Request::turn(action, &facts, turn), now).is_ok())
        })
    }
}

fn target(draft: &Draft) -> DomNodeId {
    match draft {
        Draft::Insert { parent, .. } => *parent,
        Draft::Set { node, .. } | Draft::Append { node, .. } | Draft::Remove { node } => *node,
    }
}

fn writes_private_record(draft: &Draft, dom: &Dom) -> bool {
    use omgui_contracts_base::session::is_opencode_record;
    use omgui_core::{attr, schema::TEXT};

    match draft {
        Draft::Insert { kind, attrs, .. } => is_opencode_record(*kind, attrs),
        Draft::Set { node, name, value } => {
            let Some(n) = dom.get(*node) else { return false };
            let private = is_opencode_record(n.kind, &n.attrs);
            match name.as_str() {
                attr::HARNESS | attr::TYPE if private => true,
                attr::HARNESS | attr::TYPE if n.kind == omgui_core::ElementKind::Ext => {
                    let Some(value) = value else { return false };
                    let mut proposed = n.attrs.clone();
                    proposed.insert(name.clone(), value.clone());
                    is_opencode_record(n.kind, &proposed)
                }
                TEXT => private,
                _ => false,
            }
        }
        Draft::Append { node, .. } | Draft::Remove { node } => dom.get(*node).is_some_and(|n| is_opencode_record(n.kind, &n.attrs)),
    }
}

impl Authorize for GrantAccess {
    fn authorize(&self, session: &SessionId, requester: &NodeKey, draft: &Draft, dom: &Dom) -> Result<()> {
        if !crate::projection::can_link_call(dom, draft, &|dom, action, node| self.allows_in(requester, dom, action, node)) {
            return fail(Errc::PermissionDenied, "the change names a call outside the grant");
        }
        if writes_private_record(draft, dom) {
            return fail(Errc::PermissionDenied, "only the host can change native OpenCode records");
        }
        let host_only = match draft {
            Draft::Insert { kind, attrs, .. } => attrs.keys().any(|name| is_host_only_field(*kind, name)),
            Draft::Set { node, name, .. } => dom.get(*node).is_some_and(|n| is_host_only_field(n.kind, name)),
            Draft::Append { .. } | Draft::Remove { .. } => false,
        };
        if host_only { return fail(Errc::PermissionDenied, "only the host can write local session metadata"); }
        if self.allows_in(requester, dom, Action::Drive, Some(target(draft))) { Ok(()) } else { fail(Errc::PermissionDenied, format!("no drive grant on {session} for this peer")) }
    }
}

pub(crate) struct Refuse;

impl Authorize for Refuse {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "this node does not own the session") }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantDirection {
    Given,
    Received,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantInfo {
    pub id: GrantId,
    pub peer: NodeId,
    pub direction: GrantDirection,
    pub scopes: Vec<Scope>,
    pub until_ms: Option<i64>,
    pub expires_ms: Option<i64>,
    pub renews_at_ms: Option<i64>,
    pub reshare: bool,
    pub ended: bool,
}

pub(crate) struct GrantService {
    pub store: Arc<GrantStore>,
    pub access: Arc<GrantAccess>,
    pub identity: NodeIdentity,
    pub renew_margin_ms: i64,
    pub undelivered: Mutex<HashSet<GrantId>>,
}

impl GrantService {
    pub(crate) fn with_clock(store: Arc<GrantStore>, identity: NodeIdentity, renew_margin_ms: i64, clock: Clock) -> Self {
        let access = Arc::new(GrantAccess { store: Arc::clone(&store), held: Mutex::default(), clock });
        Self { access, store, identity, renew_margin_ms, undelivered: Mutex::default() }
    }

    pub fn key(&self) -> PublicKey { self.identity.public_key() }

    pub async fn challenge(&self, peer: NodeId, stream: &mut Stream) -> Result<Vec<VerifiedGrant>> {
        let challenge = Challenge::random()?;
        let reply: Frame = wire::call(stream, &Frame::from(Body::Challenge(WireChallenge { nonce: challenge.0.to_vec() }))).await?;
        let Some(Body::Present(present)) = reply.body else { return Err(protocol("expected the requester's grants")) };
        if present.grants.len() > MAX_HELD_GRANTS_PER_PEER {
            return fail(Errc::Busy, format!("at most {MAX_HELD_GRANTS_PER_PEER} grants may be presented on one stream"));
        }
        let (requester, root, now) = (peer, self.key(), self.access.now_ms());
        let proven: Vec<VerifiedGrant> = present
            .grants
            .iter()
            .filter_map(|grant| {
                let proof = Proof(grant.proof.as_slice().try_into().ok()?);
                self.store
                    .verify(&root, &grant.token, &proof, &requester, &challenge, now)
                    .inspect_err(|denied| tracing::debug!(%peer, %denied, "presented grant refused"))
                    .ok()
            })
            .collect();
        self.access.record(requester.into(), &proven, now)?;
        Ok(proven)
    }

    pub async fn present(&self, peer: NodeId, stream: &mut Stream) -> Result<()> {
        let Some(Body::Challenge(challenge)) = wire::expect::<Frame>(&mut stream.recv).await?.body else {
            return Err(protocol("expected a challenge"));
        };
        let challenge = Challenge(challenge.nonce.as_slice().try_into().map_err(|_| protocol("challenge is not 32 bytes"))?);
        let (root, now) = (peer, self.access.now_ms());
        let grants = self.store.received_all()?.into_iter().filter(|g| g.root == root && g.live(now));
        let grants = grants.map(|g| PresentedGrant { proof: prove(&self.identity, &challenge, &g.token).0.to_vec(), token: g.token }).collect();
        wire::send(&mut stream.send, &Frame::from(Body::Present(Present { grants }))).await
    }

    pub fn covers(&self, peer: NodeId, resource: &Resource, action: Action) -> bool {
        let request = match resource {
            Resource::Sandbox => Request::sandbox(action),
            Resource::Ssh { host } => Request::ssh(action, host),
            Resource::Surface { uri } => Request::surface(action, uri),
            Resource::Folder { path } => Request::folder(action, path),
            _ => return false,
        };
        self.access.allows(&peer.into(), &request, self.access.now_ms())
    }

    pub fn infos(&self) -> Vec<GrantInfo> {
        let issued = self.store.issued().unwrap_or_default().into_iter().filter_map(|r| {
            let (scopes, ended) = (r.scopes.unwrap_or_default(), r.revoked_ms.is_some());
            let peer = r.holder;
            Some(GrantInfo { id: r.id, peer, direction: GrantDirection::Given, scopes, until_ms: r.until_ms, expires_ms: None, renews_at_ms: None, reshare: r.reshare, ended })
        });
        let received = self.store.received_all().unwrap_or_default().into_iter().filter_map(|r| {
            let (peer, scopes, ended) = (r.issuer, r.scopes().unwrap_or_default(), r.refused_ms.is_some());
            let renews_at_ms = (!ended).then(|| r.expires_ms - self.renew_margin_ms);
            Some(GrantInfo { id: r.id, peer, direction: GrantDirection::Received, scopes, until_ms: None, expires_ms: Some(r.expires_ms), renews_at_ms, reshare: r.reshare, ended })
        });
        issued.chain(received).collect()
    }

    pub fn holds_from(&self, peer: &NodeId) -> bool {
        let root = *peer;
        self.store.received_all().unwrap_or_default().iter().any(|g| g.root == root && g.refused_ms.is_none())
    }

    pub fn receive(&self, sender: NodeId, token: &[u8], root: &[u8]) -> Result<()> {
        let root = match root {
            [] => sender,
            bytes => PublicKey(bytes.try_into().map_err(|_| protocol("root key is not 32 bytes"))?),
        };
        let received = self.store.receive(&self.key(), &root, token)?;
        if received.issuer != sender {
            return Err(refused("only a grant's issuer may deliver it"));
        }
        Ok(())
    }

    pub fn revoked_by(&self, sender: NodeId, id: &GrantId) -> Result<()> {
        let Some(held) = self.store.received(id)? else { return Ok(()) };
        if held.issuer != sender {
            return Err(refused("only a grant's issuer may revoke it"));
        }
        let now = self.access.now_ms();
        self.store.record_revocation(id, &held.issuer, now)?;
        self.store.mark_refused(id, now)
    }
}

 #[cfg(test)]
 mod native_write_tests;

#[cfg(test)]
mod limit_tests {
    use super::*;
    use omgui_trust::{GrantSpec, NodeIdentity};
    use std::sync::atomic::{AtomicI64, Ordering};

    fn duplex_pair(buffer: usize) -> (Stream, Stream) {
        let (a_rx, b_tx) = tokio::io::duplex(buffer);
        let (b_rx, a_tx) = tokio::io::duplex(buffer);
        (Stream { send: Box::new(a_tx), recv: Box::new(a_rx) }, Stream { send: Box::new(b_tx), recv: Box::new(b_rx) })
    }

    async fn present_with(
        service: Arc<GrantService>,
        peer: NodeId,
        make: impl FnOnce(&Challenge) -> Vec<PresentedGrant> + Send + 'static,
    ) -> Result<Vec<VerifiedGrant>> {
        let (mut client, mut server) = duplex_pair(64 * 1024);
        let task = tokio::spawn(async move { service.challenge(peer, &mut server).await });
        let Some(Body::Challenge(wire_challenge)) = wire::expect::<Frame>(&mut client.recv).await.unwrap().body else {
            panic!("expected a challenge");
        };
        let nonce: [u8; 32] = wire_challenge.nonce.try_into().unwrap();
        let challenge = Challenge(nonce);
        let grants = make(&challenge);
        wire::send(&mut client.send, &Frame::from(Body::Present(Present { grants }))).await.unwrap();
        task.await.unwrap()
    }

    #[tokio::test]
    async fn inactive_grants_are_pruned_while_live_grants_remain_available() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(GrantStore::open(&dir.path().join("grants.db")).unwrap());
        let owner = NodeIdentity::generate().unwrap();
        let guest = NodeIdentity::generate().unwrap();
        let now = Arc::new(AtomicI64::new(1_000));
        let clock_now = Arc::clone(&now);
        let clock = Clock::custom(move || clock_now.load(Ordering::Acquire));
        let service = Arc::new(GrantService::with_clock(Arc::clone(&store), owner.clone(), 60_000, clock));
        let scope = Scope::new(Resource::Sandbox, [Action::Exec]).unwrap();
        let issued = store.issue(&owner, guest.public_key(), GrantSpec { scopes: vec![scope], ttl_ms: 1_000, reshare: false, until_ms: None }, 1_000).unwrap();
        let token = issued.token.clone();
        let signer = guest.clone();
        let proven = present_with(Arc::clone(&service), guest.public_key(), move |challenge| {
            let proof = prove(&signer, challenge, &token);
            vec![PresentedGrant { token: token.clone(), proof: proof.0.to_vec() }]
        })
        .await
        .unwrap();
        assert_eq!(proven.len(), 1);
        assert_eq!(service.access.held_peers(), 1);
        service.access.prune(1_500);
        assert_eq!(service.access.held_peers(), 1);
        assert_eq!(service.access.live_grants(&guest.public_key().into(), 1_500).len(), 1);

        now.store(2_000, Ordering::Release);
        assert!(service.access.live_grants(&guest.public_key().into(), 2_000).is_empty());
        assert_eq!(service.access.held_peers(), 0);

        let removed = present_with(Arc::clone(&service), guest.public_key(), |_| Vec::new()).await.unwrap();
        assert!(removed.is_empty());
        assert_eq!(service.access.held_peers(), 0);
    }

    #[tokio::test]
    async fn oversized_or_invalid_grant_presentations_do_not_grow_auth_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(GrantStore::open(&dir.path().join("grants.db")).unwrap());
        let owner = NodeIdentity::generate().unwrap();
        let guest = NodeIdentity::generate().unwrap();
        let service = Arc::new(GrantService::with_clock(store, owner, 60_000, Clock::system()));
        fn fake(count: usize) -> Vec<PresentedGrant> {
            (0..count).map(|i| PresentedGrant { token: vec![i as u8], proof: vec![0; 64] }).collect()
        }
        let oversized = present_with(Arc::clone(&service), guest.public_key(), move |_| fake(MAX_HELD_GRANTS_PER_PEER + 1)).await;
        assert_eq!(oversized.err().unwrap().code, Errc::Busy);
        assert_eq!(service.access.held_peers(), 0);
        let invalid = present_with(Arc::clone(&service), guest.public_key(), move |_| fake(1)).await.unwrap();
        assert!(invalid.is_empty());
        assert_eq!(service.access.held_peers(), 0);
    }
}
