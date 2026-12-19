mod authority;
mod platform;
mod key;
mod scope;
mod store;
mod token;

#[cfg(test)]
mod tests;

pub use key::{NodeIdentity, load_app_identity, prove};
pub use omgui_bus_api::trust::{Action, Challenge, DEFAULT_TTL_MS, GrantId, GrantSpec, KeySource, Proof, Request, Resource, Scope, SessionFacts, Target};
pub use omgui_id::PublicKey;
pub use store::{GrantStore, Narrowing};
pub use token::{Link, VerifiedGrant};

pub type IssuedGrant = omgui_bus_api::trust::IssuedGrant<PublicKey>;
pub type IssuedRecord = omgui_bus_api::trust::IssuedRecord<PublicKey>;
pub type ReceivedGrant = omgui_bus_api::trust::ReceivedGrant<PublicKey>;

pub(crate) fn denied<T>(msg: impl Into<String>) -> omgui_util_api::error::Result<T> { omgui_util_api::error::fail(omgui_util_api::error::Errc::PermissionDenied, msg) }
