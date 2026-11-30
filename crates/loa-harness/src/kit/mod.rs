//! What every harness shares: the [`engine`] and its dialect contract, turn bookkeeping ([`ledger`]), native
//! codecs ([`native`]), and what the dialects not yet on the engine use: [`rpc`]'s `StdioRpc`/`Inbound` (claude,
//! codex, omp; also the engine's stdio link), [`jsonrpc`] (acp, codex), [`proc`] (rpc, acp terminals) and
//! [`residual`] (claude and codex native files).

pub mod engine;
#[cfg(feature = "http")]
mod http;
pub mod jsonrpc;
pub mod ledger;
pub mod native;
pub mod proc;
pub mod residual;
pub mod rpc;

pub use engine::{Cmd, Dialect, Engine, EngineAdapter, Frame, Fut, Out, Probe, Reply, Start, Wire};
pub use jsonrpc::JsonRpc2;
pub use ledger::{EndEvent, OpenTurn, TurnLedger, insert_root};
pub use native::{NativeCodec, NativeSession};
pub use rpc::{Framing, Inbound, Incoming, RpcError, StdioRpc};
