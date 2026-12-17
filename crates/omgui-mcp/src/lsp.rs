use futures::future::BoxFuture;
use omgui_util_api::error::Result;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tokio::sync::mpsc;

mod bridge;
mod frame;
mod router;
pub(crate) use bridge::bridge;
pub use frame::{read_frame, write_frame};
mod omp;
pub use omp::OmpLspMux;

#[derive(Eq, PartialEq, Hash)]
pub struct Launch {
    pub root: PathBuf,
    pub executable: PathBuf,
    pub revision: Vec<(PathBuf, u64, Option<SystemTime>)>,
    pub env: BTreeMap<String, String>,
    pub args: Vec<String>,
    pub init: Value,
}

pub trait LspMuxStrategy: Send + Sync {
    fn harness(&self) -> &'static str;
    fn launch_variable(&self, name: &str) -> bool;
    fn launch(&self, root: &Path, env: &BTreeMap<String, String>, init: Value) -> Result<Launch>;
    fn acquire<'a>(&'a self, launch: &'a Launch) -> BoxFuture<'a, Result<Box<dyn LspConnection>>>;
}

pub trait LspConnection: Send + Sync {
    fn healthy(&self) -> bool;
    fn serve(&self, init_id: Value, incoming: mpsc::Receiver<Value>, outgoing: mpsc::Sender<Value>) -> BoxFuture<'_, Result<()>>;
}
