//! Shapes the app and its services talk through: harnesses, surfaces, tools, summaries.

pub mod harness;
pub mod session;
pub mod surface;
pub mod tools;

use futures::future::BoxFuture;
use std::sync::Arc;

/// Turns `input` (2nd) into a short text following `instructions` (1st): digests, changelogs, titles.
pub type Summarize = Arc<dyn Fn(String, String) -> BoxFuture<'static, loa_util::error::Result<String>> + Send + Sync>;
