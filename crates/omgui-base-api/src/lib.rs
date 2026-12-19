pub mod delegation;
pub mod surface;

use std::sync::Arc;

type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;

pub type Summarize = Arc<dyn Fn(String, String) -> BoxFuture<omgui_util_api::error::Result<String>> + Send + Sync>;
