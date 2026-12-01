pub mod engine;
pub mod jsonrpc;
pub mod ledger;
pub mod native;
pub mod proc;
pub mod residual;
pub mod rpc;

pub use engine::{Cmd, Dialect, Engine, EngineAdapter, Frame, Fut, Out, Probe, Reply, Start};
pub use jsonrpc::JsonRpc2;
pub use ledger::{EndEvent, OpenTurn, TurnLedger, insert_root};
pub use native::{NativeCodec, NativeSession};
pub use rpc::{Framing, Inbound, Incoming, RpcError, StdioRpc};

#[cfg(any(feature = "omp", feature = "claude", feature = "omp2"))]
pub async fn image_base64(a: &omgui_contracts::harness::Attachment) -> omgui_util::error::Result<Option<(&str, String)>> {
    use base64::Engine as _;
    let Some(mime) = a.image_mime() else { return Ok(None) };
    Ok(Some((mime, base64::engine::general_purpose::STANDARD.encode(tokio::fs::read(&a.path).await?))))
}
