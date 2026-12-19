use crate::{Challenge, GrantId, GrantSpec, GrantStore, IssuedGrant, IssuedRecord, NodeIdentity, Proof, PublicKey, ReceivedGrant, Request, Scope, VerifiedGrant, prove};
use omgui_bus_api::NodeKey;
use omgui_bus_api::trust::{self, Authority, Authorization, Pending, Renew, Renewals, TlsVerifySigner};
use omgui_util_api::error::{Errc, OrCode, Result};
use std::sync::Arc;

impl TlsVerifySigner for NodeIdentity {
    fn public_key(&self) -> NodeKey { self.public_key().into() }
    fn sign_tls13_verify(&self, transcript: &[u8]) -> Result<[u8; 64]> { self.sign_tls13_verify(transcript) }
}

struct Issuer {
    store: Arc<GrantStore>,
    identity: NodeIdentity,
}

impl GrantStore {
    pub fn authority(self: &Arc<Self>, identity: &NodeIdentity) -> Arc<dyn Authority<PublicKey>> {
        Arc::new(Issuer { store: Arc::clone(self), identity: identity.clone() })
    }
}

#[derive(Debug)]
struct CheckedGrant {
    store: Arc<GrantStore>,
    grant: VerifiedGrant,
}

impl Authorization for CheckedGrant {
    fn expires_ms(&self) -> i64 { self.grant.expires_ms() }
    fn revoked(&self) -> bool { self.grant.chain().iter().any(|link| self.store.is_revoked(&link.grant)) }
    fn authorize(&self, request: &Request<'_>, now_ms: i64) -> Result<()> { self.grant.authorize(request, now_ms) }
}

impl TlsVerifySigner for Issuer {
    fn public_key(&self) -> NodeKey { self.identity.public_key().into() }
    fn sign_tls13_verify(&self, transcript: &[u8]) -> Result<[u8; 64]> { self.identity.sign_tls13_verify(transcript) }
}

impl Authority<PublicKey> for Issuer {
    fn self_signed_tls_cert_der(&self) -> Vec<u8> { self.identity.self_signed_tls_cert_der() }

    fn challenge(&self) -> Result<Challenge> {
        let mut nonce = [0u8; 32];
        getrandom::fill(&mut nonce).or_code(Errc::Io)?;
        Ok(Challenge(nonce))
    }

    fn prove(&self, challenge: &Challenge, token: &[u8]) -> Proof { prove(&self.identity, challenge, token) }

    fn verify(&self, token: &[u8], proof: &Proof, requester: &PublicKey, challenge: &Challenge, now: i64) -> Result<trust::VerifiedGrant> {
        let grant = self.store.verify(&self.identity.public_key(), token, proof, requester, challenge, now)?;
        Ok(Arc::new(CheckedGrant { store: Arc::clone(&self.store), grant }))
    }

    fn issue(&self, holder: PublicKey, spec: GrantSpec, now: i64) -> Result<IssuedGrant> { self.store.issue(&self.identity, holder, spec, now) }
    fn renew(&self, id: &GrantId, requester: &PublicKey, now: i64) -> Result<IssuedGrant> { self.store.renew(&self.identity, id, requester, now) }
    fn extend(&self, id: &GrantId, until: Option<i64>, now: i64) -> Result<IssuedGrant> { self.store.extend(&self.identity, id, until, now) }
    fn revoke(&self, id: &GrantId, now: i64) -> Result<()> { self.store.revoke(&self.identity.public_key(), id, now) }
    fn record_revocation(&self, id: &GrantId, issuer: &PublicKey, now: i64) -> Result<()> { self.store.record_revocation(id, issuer, now) }
    fn is_revoked(&self, id: &GrantId) -> bool { self.store.is_revoked(id) }
    fn issued(&self) -> Result<Vec<IssuedRecord>> { self.store.issued() }
    fn receive(&self, root: &PublicKey, token: &[u8]) -> Result<ReceivedGrant> { self.store.receive(&self.identity.public_key(), root, token) }
    fn mark_refused(&self, id: &GrantId, now: i64) -> Result<()> { self.store.mark_refused(id, now) }
    fn received(&self, id: &GrantId) -> Result<Option<ReceivedGrant>> { self.store.received(id) }
    fn received_all(&self) -> Result<Vec<ReceivedGrant>> { self.store.received_all() }
    fn scopes(&self, grant: &ReceivedGrant) -> Result<Vec<Scope>> { crate::token::token_scopes(&grant.token, &grant.root) }

    fn renew_due<'a>(&'a self, margin: i64, now: i64, renew: Renew<'a, PublicKey>) -> Pending<'a, Renewals> {
        Box::pin(async move { self.store.renew_due(&self.identity.public_key(), margin, now, renew).await })
    }
}
