//! The stable session layer: state, types, queries, harness settings, decision data and hooks wrappers.
//! Frequently edited session behaviour lives in the lifecycle leaf; nothing here names a feature crate.

pub mod harness;
pub mod decision;
pub mod hooks;
pub mod sessions;
pub mod tool_info;
