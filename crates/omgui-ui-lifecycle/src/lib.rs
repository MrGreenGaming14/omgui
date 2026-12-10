//! The session lifecycle: the frequently edited session behaviour on top of the stable session layer.
//! A leaf: only the root depends on it and registers [`sessions::LIFECYCLE`] as the session's lifecycle.

pub mod harness;
pub mod sessions;
