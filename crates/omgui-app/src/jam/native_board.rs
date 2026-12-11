use std::sync::{Arc, Weak};

use omgui_contracts_base::tools::ToolSpec;

use super::{BoardCaller, Op, board, board_specs, runner};
use crate::{Application, Inner};

/// The RPC adapter installs these callbacks on one attempt, never on the owner's tool registry.
/// No tool arguments (or caller-supplied session identifiers) participate in choosing the member.
pub(super) fn tools(app: &Application, member: &str) -> Vec<ToolSpec> {
    let mut tools = board_specs(&BoardCaller::Native {
        app: Arc::downgrade(&app.0),
        member: member.into(),
    });
    tools.retain(|tool| tool.name != "jam_graph_write");
    tools
}

pub(super) fn dispatch(app: Weak<Inner>, member: &str, op: Op) -> Result<String, String> {
    let app = Application(app.upgrade().ok_or("Jam owner closed")?);
    app.try_orchestration(|runtime| {
        let root =
            runner::native_root(runtime, member).ok_or("Native Jam attempt is no longer active")?;
        match op {
            Op::Done(args) => runner::done(runtime, member, args),
            Op::GraphWrite(_) => Err("Only the jam lead can change the graph".into()),
            op => board::handle(runtime, &root, member, op),
        }
    })?
}
