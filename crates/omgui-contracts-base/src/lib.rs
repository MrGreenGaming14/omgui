pub mod agent_run;
pub mod delegation;
pub mod session;
pub mod surface;
pub mod tools;

use futures::future::BoxFuture;
use std::sync::Arc;

pub type Summarize = Arc<dyn Fn(String, String) -> BoxFuture<'static, omgui_util::error::Result<String>> + Send + Sync>;
