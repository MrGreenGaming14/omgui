//! Live sessions ([`Bus`], [`SessionWriter`]), their journals ([`Store`], [`Journal`]) and wire format ([`proto`]).

mod bus;
mod journal;
pub mod proto;

pub use bus::{Appends, Authorize, Bus, Event, Persist, Policy, SessionWriter, Subscription, WriterConfig};
pub use journal::{Journal, JournalOptions, Listing, Parent, Patches, SessionInfo, Store};

use std::fmt;
use std::sync::Arc;

/// Id of a session, the `id` attribute of its `<session>`. Cheap to clone.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(Arc<str>);

impl SessionId {
    pub fn new(id: impl Into<Arc<str>>) -> Self { Self(id.into()) }

    pub fn as_str(&self) -> &str { &self.0 }
}

impl From<&str> for SessionId {
    fn from(id: &str) -> Self { Self::new(id) }
}

impl From<String> for SessionId {
    fn from(id: String) -> Self { Self::new(id) }
}

impl std::borrow::Borrow<str> for SessionId {
    fn borrow(&self) -> &str { &self.0 }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
}

/// A node's ed25519 public key: its address and the identity writes are authorized against.
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeKey(pub [u8; 32]);

impl fmt::Debug for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, ..] = self.0;
        write!(f, "NodeKey({a:02x}{b:02x}{c:02x}{d:02x}…)")
    }
}
