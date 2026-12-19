use crate::NodeKey;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use omgui_core_api::NodeId;
use omgui_util_api::error::{Errc, Result, fail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

omgui_util_api::str_enum! {
    pub Action {
        View => "view",
        Suggest => "suggest",
        Drive => "drive",
        Fork => "fork",
        Read => "read",
        Write => "write",
        Exec => "exec",
    }
}

impl Action {
    const fn implied(self) -> &'static [Action] {
        match self {
            Action::Drive => &[Action::Suggest, Action::View],
            Action::Suggest | Action::Fork => &[Action::View],
            Action::Write => &[Action::Read],
            Action::View | Action::Read | Action::Exec => &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Resource {
    Session { id: String },
    Prompt { session: String, turn: NodeId },
    Project { id: String },
    FutureSessions { after_ms: i64 },
    Ssh { host: String },
    Surface { uri: String },
    Sandbox,
    Folder { path: String },
}

impl Resource {
    fn permissions(&self) -> (&'static str, &'static [Action]) {
        use Action::*;
        const SESSION: &[Action] = &[View, Suggest, Drive, Fork];
        match self {
            Self::Session { .. } => ("session", SESSION),
            Self::Prompt { .. } => ("prompt", SESSION),
            Self::Project { .. } => ("project", SESSION),
            Self::FutureSessions { .. } => ("future sessions", SESSION),
            Self::Ssh { .. } => ("ssh", &[Read, Write, Exec]),
            Self::Surface { .. } => ("surface", &[View, Drive]),
            Self::Sandbox => ("sandbox", &[Exec]),
            Self::Folder { .. } => ("folder", &[Read, Write]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub resource: Resource,
    pub actions: BTreeSet<Action>,
}

impl Scope {
    pub fn new(resource: Resource, actions: impl IntoIterator<Item = Action>) -> Result<Self> {
        let takes = resource.permissions().1;
        let mut set = BTreeSet::new();
        for action in actions {
            set.insert(action);
            set.extend(action.implied().iter().filter(|implied| takes.contains(implied)));
        }
        let scope = Self { resource, actions: set };
        scope.validate()?;
        Ok(scope)
    }

    pub fn validate(&self) -> Result<()> {
        let (name, actions) = self.resource.permissions();
        if self.actions.is_empty() {
            return fail(Errc::InvalidArgument, "a scope needs at least one action");
        }
        if let Some(action) = self.actions.iter().find(|a| !actions.contains(a)) {
            return fail(Errc::InvalidArgument, format!("{name} grants don't support `{action}`"));
        }
        match &self.resource {
            Resource::Prompt { turn, .. } if i64::try_from(turn.0).is_err() => fail(Errc::InvalidArgument, format!("node id {turn} doesn't fit a grant")),
            Resource::Folder { path } if !folder_ancestors(path).is_some_and(|a| a.last() == Some(path)) => {
                fail(Errc::InvalidArgument, format!("a folder grant needs a normalized absolute path, got {path:?}"))
            }
            _ => Ok(()),
        }
    }
}

pub fn folder_ancestors(path: &str) -> Option<Vec<String>> {
    use std::path::{Component, Path, PathBuf};
    if path.split(std::path::is_separator).any(|part| part == ".") {
        return None;
    }
    let path = Path::new(path);
    let mut out = Vec::new();
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            Component::RootDir | Component::Normal(_) => {
                current.push(component.as_os_str());
                out.push(current.to_string_lossy().into_owned());
            }
            Component::CurDir | Component::ParentDir => return None,
        }
    }
    path.is_absolute().then_some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionFacts {
    pub id: String,
    pub created_ms: i64,
    pub project: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target<'a> {
    Session { session: &'a SessionFacts, turn: Option<NodeId> },
    Ssh { host: &'a str },
    Surface { uri: &'a str },
    Sandbox,
    Folder { path: &'a str },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub action: Action,
    pub target: Target<'a>,
}

impl<'a> Request<'a> {
    pub fn session(action: Action, session: &'a SessionFacts) -> Self { Self { action, target: Target::Session { session, turn: None } } }
    pub fn turn(action: Action, session: &'a SessionFacts, turn: NodeId) -> Self {
        Self { action, target: Target::Session { session, turn: Some(turn) } }
    }
    pub fn ssh(action: Action, host: &'a str) -> Self { Self { action, target: Target::Ssh { host } } }
    pub fn surface(action: Action, uri: &'a str) -> Self { Self { action, target: Target::Surface { uri } } }
    pub fn sandbox(action: Action) -> Self { Self { action, target: Target::Sandbox } }
    pub fn folder(action: Action, path: &'a str) -> Self { Self { action, target: Target::Folder { path } } }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Keychain,
    File { path: PathBuf, keychain_error: String },
    Memory { reason: String },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Challenge(pub [u8; 32]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof(pub [u8; 64]);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GrantId(pub String);

impl GrantId {
    pub fn as_str(&self) -> &str { &self.0 }
}

impl std::fmt::Display for GrantId { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) } }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantSpec {
    pub scopes: Vec<Scope>,
    pub ttl_ms: i64,
    pub reshare: bool,
    #[serde(default)]
    pub until_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuedGrant<K> {
    pub id: GrantId,
    pub holder: K,
    pub token: Vec<u8>,
    pub expires_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedGrant<K> {
    pub id: GrantId,
    pub issuer: K,
    pub root: K,
    pub token: Vec<u8>,
    pub expires_ms: i64,
    pub reshare: bool,
    pub refused_ms: Option<i64>,
}

impl<K> ReceivedGrant<K> {
    pub fn live(&self, now_ms: i64) -> bool { self.refused_ms.is_none() && self.expires_ms > now_ms }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuedRecord<K> {
    pub id: GrantId,
    pub holder: K,
    pub scopes: Option<Vec<Scope>>,
    pub ttl_ms: i64,
    pub reshare: bool,
    pub until_ms: Option<i64>,
    pub parent: Option<GrantId>,
    pub created_ms: i64,
    pub revoked_ms: Option<i64>,
}

pub const DEFAULT_TTL_MS: i64 = 10 * 60_000;

pub trait TlsVerifySigner: Send + Sync + 'static {
    fn public_key(&self) -> NodeKey;
    fn sign_tls13_verify(&self, transcript: &[u8]) -> Result<[u8; 64]>;
}

pub trait Authorization: Send + Sync + std::fmt::Debug {
    fn expires_ms(&self) -> i64;
    fn revoked(&self) -> bool;
    fn authorize(&self, request: &Request<'_>, now_ms: i64) -> Result<()>;
}

pub type VerifiedGrant = Arc<dyn Authorization>;
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
pub type Renew<'a, K> = Box<dyn Fn(K, GrantId) -> Pending<'static, Vec<u8>> + Send + Sync + 'a>;
pub type Renewals = Vec<(GrantId, Result<i64>)>;

/// A grant store bound to a single signing identity. Key material never leaves the issuer.
pub trait Authority<K>: TlsVerifySigner {
    fn self_signed_tls_cert_der(&self) -> Vec<u8>;
    fn challenge(&self) -> Result<Challenge>;
    fn prove(&self, challenge: &Challenge, token: &[u8]) -> Proof;
    fn verify(&self, token: &[u8], proof: &Proof, requester: &K, challenge: &Challenge, now: i64) -> Result<VerifiedGrant>;
    fn issue(&self, holder: K, spec: GrantSpec, now: i64) -> Result<IssuedGrant<K>>;
    fn renew(&self, id: &GrantId, requester: &K, now: i64) -> Result<IssuedGrant<K>>;
    fn extend(&self, id: &GrantId, until: Option<i64>, now: i64) -> Result<IssuedGrant<K>>;
    fn revoke(&self, id: &GrantId, now: i64) -> Result<()>;
    fn record_revocation(&self, id: &GrantId, issuer: &K, now: i64) -> Result<()>;
    fn is_revoked(&self, id: &GrantId) -> bool;
    fn issued(&self) -> Result<Vec<IssuedRecord<K>>>;
    fn receive(&self, root: &K, token: &[u8]) -> Result<ReceivedGrant<K>>;
    fn mark_refused(&self, id: &GrantId, now: i64) -> Result<()>;
    fn received(&self, id: &GrantId) -> Result<Option<ReceivedGrant<K>>>;
    fn received_all(&self) -> Result<Vec<ReceivedGrant<K>>>;
    fn scopes(&self, grant: &ReceivedGrant<K>) -> Result<Vec<Scope>>;
    fn renew_due<'a>(&'a self, margin: i64, now: i64, renew: Renew<'a, K>) -> Pending<'a, Renewals>;
}
