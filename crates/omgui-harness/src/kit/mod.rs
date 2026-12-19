#[cfg(any(feature = "omp", feature = "claude", feature = "omp2"))]
pub(crate) mod attachment;
pub mod engine;
pub mod jsonrpc;
pub mod ledger;
pub mod native;
pub(crate) mod probe;
pub mod proc;
pub mod residual;
pub mod rpc;
#[cfg(feature = "acp")]
pub(crate) mod usage;

pub use engine::{Cmd, Dialect, Engine, EngineAdapter, Frame, Fut, LaunchGuard, Out, Probe, Reply, Start};
pub use jsonrpc::JsonRpc2;
pub use ledger::{EndEvent, OpenTurn, TurnLedger, insert_root};
pub use native::{NativeCodec, NativeSession};
pub use rpc::{Framing, Inbound, Incoming, RpcError, StdioRpc};
