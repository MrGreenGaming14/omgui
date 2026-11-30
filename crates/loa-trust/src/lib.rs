//! Node identity (one ed25519 key) and the Biscuit grants bound to it.

mod key;
mod scope;
mod store;
mod token;

#[cfg(test)]
mod tests;

pub use key::{Challenge, KeySource, NodeIdentity, Proof, PublicKey, load_app_identity, prove};
pub use scope::{Action, Request, Resource, Scope, SessionFacts, Target, turn_of};
pub use store::{GrantSpec, GrantStore, IssuedGrant, IssuedRecord, Narrowing, ReceivedGrant};
pub use token::{GrantId, Link, VerifiedGrant};

/// Name of the app's MCP server for SSH tools.
pub const REMOTE_SERVER: &str = "remote";

/// Default lifetime of a token. Grants renew well before this runs out.
pub const DEFAULT_TTL_MS: i64 = 10 * 60_000;

/// Maps a foreign error (SQLite, Biscuit, keys, random source) to a coded `loa_util` error, keeping its text.
trait OrCode<T> {
    fn or_code(self, code: loa_util::error::Errc) -> loa_util::error::Result<T>;
}

impl<T, E: std::fmt::Display> OrCode<T> for Result<T, E> {
    fn or_code(self, code: loa_util::error::Errc) -> loa_util::error::Result<T> {
        self.map_err(|e| loa_util::error::Error::new(code, e.to_string()))
    }
}
