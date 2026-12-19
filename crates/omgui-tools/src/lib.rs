use futures::future::{BoxFuture, FutureExt};
use omgui_tools_api::{CallCtx, ToolOutput, ToolRun, ToolSpec};
use omgui_util_api::error::{Errc, Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use std::sync::Arc;

pub fn interop_tool(name: &str) -> Option<&str> {
    let Some(rest) = name.strip_prefix("mcp__") else { return Some(name) };
    if let Some(tool) = rest.strip_prefix("loa__").or_else(|| rest.strip_prefix("loa_")) { return Some(tool); }
    let (plugin, tool) = rest.strip_prefix("omgui_")?.split_once("_loa_")?;
    (plugin.len() == 8 && plugin.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).then_some(tool)
}

pub fn supports_session_subagent(harness: &str) -> bool {
    !matches!(harness, "" | "omp" | "omp2")
}

pub fn typed<A, F, Fut>(name: impl Into<String>, description: impl Into<String>, run: F) -> ToolSpec
where
    A: DeserializeOwned + schemars::JsonSchema + Send + 'static,
    F: Fn(CallCtx, A) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ToolOutput>> + Send + 'static,
{
    let name = name.into();
    let tool = name.clone();
    let parse_and_run: ToolRun = Arc::new(move |ctx: CallCtx, args: Json| -> BoxFuture<'static, Result<ToolOutput>> {
        match serde_json::from_value::<A>(args) {
            Ok(args) => run(ctx, args).boxed(),
            Err(e) => {
                let err = Error { code: Errc::InvalidArgument, message: format!("invalid arguments for `{tool}`: {e}") };
                futures::future::ready(Err(err)).boxed()
            }
        }
    });
    let input_schema = schemars::schema_for!(A).to_value();
    ToolSpec { name, description: description.into(), input_schema, read_only: false, destructive: false, run: parse_and_run }
}

pub async fn call(tools: &[ToolSpec], ctx: CallCtx, name: &str, args: Json) -> Result<ToolOutput> {
    let Some(tool) = tools.iter().find(|t| t.name == name) else { return Err(Error { code: Errc::NotFound, message: format!("unknown tool `{name}`") }) };
    let args = match args {
        Json::Null => Json::Object(Default::default()),
        Json::String(s) if s.trim().is_empty() => Json::Object(Default::default()),
        args => args,
    };
    (tool.run)(ctx, args).await
}

#[cfg(test)]
mod tests;
