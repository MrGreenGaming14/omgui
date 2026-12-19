use crate::transport::Stream;
use crate::wire::{self, Body, Challenge as WireChallenge, Frame, Present, PresentedGrant};
use crate::{NodeId, protocol, refused};
use omgui_bus::{Authorize, SessionId};
use omgui_bus_api::NodeKey;
use omgui_core::schema::is_host_only_field;
use omgui_core_api::{Dom, Draft, ElementKind};
use omgui_core_api::NodeId as DomNodeId;
use omgui_trust::{Action, Challenge, GrantId, GrantStore, NodeIdentity, Proof, PublicKey, Request, Resource, Scope, SessionFacts, VerifiedGrant, prove};
use omgui_util::LockExt;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn turn_of(dom: &Dom, node: DomNodeId) -> Option<DomNodeId> {
    if dom.get(node)?.kind == ElementKind::Turn {
        return Some(node);
    }
    dom.ancestors(node).find(|n| n.kind == ElementKind::Turn).map(|n| n.id)
}

const SESSION_ACTIONS: [Action; 4] = [Action::View, Action::Fork, Action::Suggest, Action::Drive];
pub(crate) const DEFAULT_MAX_INACTIVE_PEERS: usize = 64;
pub(crate) const MAX_PRESENTED_GRANTS: usize = 128;

#[derive(Clone)]
pub(crate) struct Clock(Arc<dyn Fn() -> i64 + Send + Sync>);

impl Clock {
    pub fn system() -> Self { Self(Arc::new(omgui_util::time::now_ms)) }
    #[cfg(test)]
    pub fn custom(now: impl Fn() -> i64 + Send + Sync + 'static) -> Self { Self(Arc::new(now)) }
    pub fn now_ms(&self) -> i64 { (self.0)() }
}

struct CachedPeerGrants {
    grants: Vec<VerifiedGrant>,
    active: usize,
    last_used: u64,
}

struct PeerGrantCache {
    entries: HashMap<NodeKey, CachedPeerGrants>,
    next_seq: u64,
    max_inactive: usize,
}

impl PeerGrantCache {
    fn new(max_inactive: usize) -> Self {
        Self { entries: HashMap::new(), next_seq: 1, max_inactive }
    }

    fn next_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        seq
    }

    fn evict_inactive(&mut self, now: i64) {
        self.entries.retain(|_, entry| {
            if entry.active > 0 {
                return true;
            }
            entry.grants.retain(|grant| grant.expires_ms() > now);
            !entry.grants.is_empty()
        });
        let mut inactive = self.entries.values().filter(|entry| entry.active == 0).count();
        while inactive > self.max_inactive {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.active == 0)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(peer, _)| *peer)
            else {
                break;
            };
            self.entries.remove(&oldest);
            inactive -= 1;
        }
    }
}

pub(crate) struct GrantAccess {
    store: Arc<GrantStore>,
    held: Mutex<PeerGrantCache>,
    clock: Clock,
}

pub(crate) struct GrantLease {
    access: Arc<GrantAccess>,
    peer: NodeKey,
}

impl Drop for GrantLease {
    fn drop(&mut self) {
        self.access.release_lease(&self.peer);
    }
}

impl GrantAccess {
    pub fn now_ms(&self) -> i64 { self.clock.now_ms() }

    fn is_live(&self, grant: &VerifiedGrant, now: i64) -> bool {
        grant.expires_ms() > now && !grant.chain().iter().any(|link| self.store.is_revoked(&link.grant))
    }

    fn record(&self, peer: NodeKey, grants: Vec<VerifiedGrant>, lease: bool, now: i64) {
        let mut cache = self.held.locked();
        let seq = cache.next_seq();
        let active = cache.entries.get(&peer).map_or(0, |entry| entry.active) + usize::from(lease);
        if active == 0 && grants.is_empty() {
            cache.entries.remove(&peer);
        } else {
            cache.entries.insert(peer, CachedPeerGrants { grants, active, last_used: seq });
        }
        cache.evict_inactive(now);
    }

    fn release_lease(&self, peer: &NodeKey) {
        let now = self.now_ms();
        let mut cache = self.held.locked();
        let seq = cache.next_seq();
        if let Some(entry) = cache.entries.get_mut(peer) {
            entry.active = entry.active.saturating_sub(1);
            if entry.active == 0 {
                entry.last_used = seq;
            }
        }
        cache.evict_inactive(now);
    }

    #[cfg(test)]
    pub(crate) fn cache_counts(&self) -> (usize, usize) {
        let cache = self.held.locked();
        let active = cache.entries.values().filter(|entry| entry.active > 0).count();
        let inactive = cache.entries.len().saturating_sub(active);
        (active, inactive)
    }

    pub fn live_grants(&self, peer: &NodeKey, now: i64) -> Vec<VerifiedGrant> {
        let mut cache = self.held.locked();
        let seq = cache.next_seq();
        let Some(entry) = cache.entries.get(peer) else { return Vec::new() };
        let active = entry.active;
        let live: Vec<VerifiedGrant> = entry.grants.iter().filter(|g| self.is_live(g, now)).cloned().collect();
        if live.is_empty() {
            if active == 0 {
                cache.entries.remove(peer);
            }
        } else if let Some(entry) = cache.entries.get_mut(peer) {
            entry.last_used = seq;
        }
        live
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
        let Some(facts) = crate::sessions::session_facts(dom) else { return false };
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
    use omgui_contracts_harness::session::is_opencode_record;
    use omgui_core_api::{attr, schema::TEXT};

    match draft {
        Draft::Insert { kind, attrs, .. } => is_opencode_record(*kind, attrs),
        Draft::Set { node, name, value } => {
            let Some(n) = dom.get(*node) else { return false };
            let private = is_opencode_record(n.kind, &n.attrs);
            match name.as_str() {
                attr::HARNESS | attr::TYPE if private => true,
                attr::HARNESS | attr::TYPE if n.kind == omgui_core_api::ElementKind::Ext => {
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
    pub undelivered: Mutex<HashMap<GrantId, NodeId>>,
}

impl GrantService {
    #[cfg(test)]
    pub(crate) fn with_clock(store: Arc<GrantStore>, identity: NodeIdentity, renew_margin_ms: i64, clock: Clock) -> Self {
        Self::with_limits(store, identity, renew_margin_ms, clock, DEFAULT_MAX_INACTIVE_PEERS)
    }

    pub(crate) fn with_limits(store: Arc<GrantStore>, identity: NodeIdentity, renew_margin_ms: i64, clock: Clock, max_inactive_peers: usize) -> Self {
        let access = Arc::new(GrantAccess { store: Arc::clone(&store), held: Mutex::new(PeerGrantCache::new(max_inactive_peers)), clock });
        Self { access, store, identity, renew_margin_ms, undelivered: Mutex::default() }
    }

    pub fn key(&self) -> PublicKey { self.identity.public_key() }

    pub async fn challenge(&self, peer: NodeId, stream: &mut Stream) -> Result<Vec<VerifiedGrant>> {
        let (proven, _) = self.challenge_inner(peer, stream, false).await?;
        Ok(proven)
    }

    pub async fn challenge_leased(&self, peer: NodeId, stream: &mut Stream) -> Result<GrantLease> {
        let (_, lease) = self.challenge_inner(peer, stream, true).await?;
        Ok(lease.expect("leased challenge returns a GrantLease"))
    }

    async fn challenge_inner(&self, peer: NodeId, stream: &mut Stream, lease: bool) -> Result<(Vec<VerifiedGrant>, Option<GrantLease>)> {
        let challenge = Challenge::random()?;
        let reply: Frame = wire::call(stream, &Frame::from(Body::Challenge(WireChallenge { nonce: challenge.0.to_vec() }))).await?;
        let Some(Body::Present(present)) = reply.body else { return Err(protocol("expected the requester's grants")) };
        if present.grants.len() > MAX_PRESENTED_GRANTS {
            return Err(protocol(format!("presented {} grants, max is {MAX_PRESENTED_GRANTS}", present.grants.len())));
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
        self.access.record(requester.into(), proven.clone(), lease, now);
        let guard = lease.then(|| GrantLease { access: Arc::clone(&self.access), peer: requester.into() });
        Ok((proven, guard))
    }

    pub async fn present(&self, peer: NodeId, stream: &mut Stream) -> Result<()> {
        let Some(Body::Challenge(challenge)) = wire::expect::<Frame>(&mut stream.recv).await?.body else {
            return Err(protocol("expected a challenge"));
        };
        let challenge = Challenge(challenge.nonce.as_slice().try_into().map_err(|_| protocol("challenge is not 32 bytes"))?);
        let (root, now) = (peer, self.access.now_ms());
        let grants = self
            .store
            .received_all()?
            .into_iter()
            .filter(|g| g.root == root && g.live(now) && !self.store.is_revoked(&g.id));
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
        let issued = self.store.issued().unwrap_or_default().into_iter().map(|r| {
            let (scopes, ended) = (r.scopes.unwrap_or_default(), r.revoked_ms.is_some());
            let peer = r.holder;
            GrantInfo { id: r.id, peer, direction: GrantDirection::Given, scopes, until_ms: r.until_ms, expires_ms: None, renews_at_ms: None, reshare: r.reshare, ended }
        });
        let received = self.store.received_all().unwrap_or_default().into_iter().map(|r| {
            let (peer, scopes, ended) = (r.issuer, r.scopes().unwrap_or_default(), r.refused_ms.is_some());
            let renews_at_ms = (!ended).then(|| r.expires_ms - self.renew_margin_ms);
            GrantInfo { id: r.id, peer, direction: GrantDirection::Received, scopes, until_ms: None, expires_ms: Some(r.expires_ms), renews_at_ms, reshare: r.reshare, ended }
        });
        issued.chain(received).collect()
    }

    pub fn holds_from(&self, peer: &NodeId) -> bool {
        let root = *peer;
        self.store
            .received_all()
            .unwrap_or_default()
            .iter()
            .any(|g| g.root == root && g.refused_ms.is_none() && !self.store.is_revoked(&g.id))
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
mod tests {
    use super::*;
    use omgui_trust::GrantSpec;
    use std::sync::atomic::{AtomicI64, Ordering};

    fn duplex_pair() -> (Stream, Stream) {
        let (a_rx, b_tx) = tokio::io::duplex(64 * 1024);
        let (b_rx, a_tx) = tokio::io::duplex(64 * 1024);
        (
            Stream { send: Box::new(a_tx), recv: Box::new(a_rx) },
            Stream { send: Box::new(b_tx), recv: Box::new(b_rx) },
        )
    }

    #[tokio::test]
    async fn inactive_grant_cache_is_bounded_and_fails_closed_while_active_leases_survive() {
        let dir = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicI64::new(1_000));
        let clock = {
            let now = Arc::clone(&now);
            Clock::custom(move || now.load(Ordering::Acquire))
        };
        let owner_id = NodeIdentity::generate().unwrap();
        let owner_store = Arc::new(GrantStore::open(&dir.path().join("owner.db")).unwrap());
        let owner = GrantService::with_limits(Arc::clone(&owner_store), owner_id.clone(), 60_000, clock.clone(), 2);

        let mut guests = Vec::new();
        for i in 0..4 {
            let id = NodeIdentity::generate().unwrap();
            let store = Arc::new(GrantStore::open(&dir.path().join(format!("guest-{i}.db"))).unwrap());
            let svc = GrantService::with_clock(store, id.clone(), 60_000, clock.clone());
            let scope = Scope::new(Resource::Sandbox, [Action::Exec]).unwrap();
            let issued = owner_store
                .issue(&owner_id, id.public_key(), GrantSpec { scopes: vec![scope], ttl_ms: 10_000, reshare: false, until_ms: Some(11_000) }, 1_000)
                .unwrap();
            svc.receive(owner_id.public_key(), &issued.token, &[]).unwrap();
            guests.push((id, svc));
        }
        let stranger_id = NodeIdentity::generate().unwrap();
        let stranger_store = Arc::new(GrantStore::open(&dir.path().join("stranger.db")).unwrap());
        let stranger = GrantService::with_clock(stranger_store, stranger_id.clone(), 60_000, clock.clone());

        let (mut s0, mut c0) = duplex_pair();
        let (lease0, _) = tokio::try_join!(
            owner.challenge_leased(guests[0].0.public_key(), &mut s0),
            guests[0].1.present(owner.key(), &mut c0),
        )
        .unwrap();
        assert_eq!(owner.access.cache_counts(), (1, 0));

        let (mut ss, mut cs) = duplex_pair();
        let (proven, _) = tokio::try_join!(
            owner.challenge(stranger_id.public_key(), &mut ss),
            stranger.present(owner.key(), &mut cs),
        )
        .unwrap();
        assert!(proven.is_empty());
        assert_eq!(owner.access.cache_counts(), (1, 0));
        assert!(!owner.covers(stranger_id.public_key(), &Resource::Sandbox, Action::Exec));

        for (id, svc) in &guests[1..4] {
            let (mut s, mut c) = duplex_pair();
            let _ = tokio::try_join!(
                owner.challenge(id.public_key(), &mut s),
                svc.present(owner.key(), &mut c),
            )
            .unwrap();
        }
        assert_eq!(owner.access.cache_counts(), (1, 2));
        assert!(owner.covers(guests[0].0.public_key(), &Resource::Sandbox, Action::Exec), "active lease must never be evicted");
        assert!(!owner.covers(guests[1].0.public_key(), &Resource::Sandbox, Action::Exec), "evicted inactive peer must fail closed");
        assert!(owner.covers(guests[2].0.public_key(), &Resource::Sandbox, Action::Exec));
        assert!(owner.covers(guests[3].0.public_key(), &Resource::Sandbox, Action::Exec));

        drop(lease0);
        assert_eq!(owner.access.cache_counts(), (0, 2));
        assert!(owner.covers(guests[0].0.public_key(), &Resource::Sandbox, Action::Exec));

        now.store(12_000, Ordering::Release);
        assert!(!owner.covers(guests[0].0.public_key(), &Resource::Sandbox, Action::Exec));
        assert!(!owner.covers(guests[3].0.public_key(), &Resource::Sandbox, Action::Exec));
        assert_eq!(owner.access.cache_counts(), (0, 0));
    }

    #[test]
    fn holds_from_requires_matching_root_and_nonrevoked_nonrefused_grant() {
        let dir = tempfile::tempdir().unwrap();
        let owner = NodeIdentity::generate().unwrap();
        let guest = NodeIdentity::generate().unwrap();
        let other = NodeIdentity::generate().unwrap().public_key();
        let owner_key = owner.public_key();
        let owner_store = GrantStore::open(&dir.path().join("owner.db")).unwrap();
        let guest_store = Arc::new(GrantStore::open(&dir.path().join("guest.db")).unwrap());
        let grants = GrantService::with_clock(Arc::clone(&guest_store), guest.clone(), 60_000, Clock::custom(|| 1_000));
        let spec = GrantSpec {
            scopes: vec![Scope::new(Resource::Sandbox, [Action::Exec]).unwrap()],
            ttl_ms: 10_000,
            reshare: false,
            until_ms: None,
        };

        let refused = owner_store.issue(&owner, guest.public_key(), spec.clone(), 1_000).unwrap();
        grants.receive(owner_key, &refused.token, &[]).unwrap();
        assert!(grants.holds_from(&owner_key));
        assert!(!grants.holds_from(&other));
        guest_store.mark_refused(&refused.id, 1_000).unwrap();
        assert!(!grants.holds_from(&owner_key));

        let revoked = owner_store.issue(&owner, guest.public_key(), spec, 1_000).unwrap();
        grants.receive(owner_key, &revoked.token, &[]).unwrap();
        assert!(grants.holds_from(&owner_key));
        guest_store.record_revocation(&revoked.id, &owner_key, 1_000).unwrap();
        assert!(!grants.holds_from(&owner_key));
    }

    #[tokio::test]
    async fn oversized_presented_grant_list_is_rejected_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Clock::custom(|| 1_000);
        let owner_id = NodeIdentity::generate().unwrap();
        let owner_store = Arc::new(GrantStore::open(&dir.path().join("owner.db")).unwrap());
        let owner = GrantService::with_limits(Arc::clone(&owner_store), owner_id.clone(), 60_000, clock, 4);
        let guest = NodeIdentity::generate().unwrap();

        let (mut srv, mut cli) = duplex_pair();
        let server_task = tokio::spawn({
            let peer = guest.public_key();
            async move { owner.challenge(peer, &mut srv).await }
        });
        let Some(Body::Challenge(_)) = wire::expect::<Frame>(&mut cli.recv).await.unwrap().body else {
            panic!("expected challenge");
        };
        let too_many = vec![PresentedGrant { token: vec![1], proof: vec![2; 64] }; MAX_PRESENTED_GRANTS + 1];
        wire::send(&mut cli.send, &Frame::from(Body::Present(Present { grants: too_many }))).await.unwrap();
        let err = server_task.await.unwrap().unwrap_err();
        assert_eq!(err.code, Errc::Protocol);
    }
}
