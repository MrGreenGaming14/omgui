//! What every harness shares: the [`engine`] and its dialect contract, stdio RPC framing, process handling,
//! turn bookkeeping, native codecs and residual round-trip helpers.

pub mod engine;
pub mod jsonrpc;
pub mod ledger;
pub mod mapper;
pub mod native;
pub mod proc;
pub mod residual;
pub mod rpc;

pub use engine::{Cmd, Dialect, Engine, EngineAdapter, Fut};
pub use jsonrpc::JsonRpc2;
pub use ledger::{EndEvent, OpenTurn, TurnLedger, insert_root};
pub use mapper::EventMapper;
pub use native::{NativeCodec, NativeSession};
pub use rpc::{Framing, Inbound, Incoming, RpcError, StdioRpc};
