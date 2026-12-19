use std::sync::{Arc, Weak};

use omgui_tools_api::{ToolOutput, ToolSpec};

use super::{Op, board, board_specs, runner};
use crate::{Application, Inner};

pub(super) fn tools(app: &Application, member: &str) -> Vec<ToolSpec> {
    board_specs().iter().filter(|spec| !matches!(spec.tool.name.as_str(), "jam_graph_write" | "jam_incident")).map(|spec| {
        let app = Arc::downgrade(&app.0);
        let member = member.to_owned();
        let tool = &spec.tool;
        ToolSpec {
            name: tool.name.clone(), description: tool.description.clone(), input_schema: tool.input_schema.clone(),
            read_only: tool.read_only, destructive: tool.destructive,
            run: Arc::new(move |_, args| {
                let result = (spec.parse)(args).map_err(|error| error.to_string())
                    .and_then(|op| dispatch(app.clone(), &member, op));
                Box::pin(std::future::ready(Ok(result.map_or_else(ToolOutput::error, ToolOutput::text))))
            }),
        }
    }).collect()
}

pub(super) fn dispatch(app: Weak<Inner>, member: &str, op: Op) -> Result<String, String> {
    let app = Application(app.upgrade().ok_or("Jam owner closed")?);
    app.try_orchestration(|runtime| {
        let root =
            runner::native_root(runtime, member).ok_or("Native Jam attempt is no longer active")?;
        match op {
            Op::Done(args) => runner::done(runtime, member, args),
            Op::GraphWrite(_) => Err("Only the jam lead can change the graph".into()),
            Op::Incident(_) => Err("Only the jam lead can resolve incidents.".into()),
            op => board::handle(runtime, &root, member, op),
        }
    })?
}
