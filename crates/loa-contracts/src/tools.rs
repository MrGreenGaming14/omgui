//! Agent tools: one [`ToolSpec`] value per tool, served as host tools or over MCP.

use bytes::Bytes;
use futures::future::{BoxFuture, FutureExt};
use loa_util::error::{Errc, Error, Result, fail};
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use std::sync::Arc;

/// One block of a tool result; image `data` is raw bytes, not base64.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputBlock {
    Text(String),
    Image { mime: String, data: Bytes },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolOutput {
    pub blocks: Vec<OutputBlock>,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn text(text: impl Into<String>) -> Self {
        Self { blocks: vec![OutputBlock::Text(text.into())], is_error: false }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self { is_error: true, ..Self::text(text) }
    }

    /// The text blocks joined by newlines.
    pub fn joined_text(&self) -> String {
        let texts = self.blocks.iter().filter_map(|b| if let OutputBlock::Text(t) = b { Some(t.as_str()) } else { None });
        texts.collect::<Vec<_>>().join("\n")
    }
}

/// Who is calling.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallCtx {
    pub session_id: String,
}

/// Runs a tool on JSON arguments.
pub type ToolRun = Arc<dyn Fn(CallCtx, Json) -> BoxFuture<'static, Result<ToolOutput>> + Send + Sync>;

/// A tool: what the model sees (`name`, `description`, JSON Schema `input_schema`, hints) plus `run`.
#[derive(Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Json,
    pub read_only: bool,
    pub destructive: bool,
    pub run: ToolRun,
}

impl std::fmt::Debug for ToolSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolSpec").field("name", &self.name).finish_non_exhaustive()
    }
}

impl ToolSpec {
    /// Schema from `A`; JSON arguments parse into `A`, failures are `Errc::InvalidArgument`.
    pub fn typed<A, F, Fut>(name: impl Into<String>, description: impl Into<String>, run: F) -> Self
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
                    let err = Error::new(Errc::InvalidArgument, format!("invalid arguments for `{tool}`: {e}"));
                    futures::future::ready(Err(err)).boxed()
                }
            }
        });
        let input_schema = schemars::schema_for!(A).to_value();
        Self { name, description: description.into(), input_schema, read_only: false, destructive: false, run: parse_and_run }
    }

    pub fn read_only(self) -> Self { Self { read_only: true, ..self } }

    pub fn destructive(self) -> Self { Self { destructive: true, ..self } }
}

/// Runs tool `name` from `tools`; unknown names are `Errc::NotFound`, null or blank `args` mean `{}`.
pub async fn call(tools: &[ToolSpec], ctx: CallCtx, name: &str, args: Json) -> Result<ToolOutput> {
    let Some(tool) = tools.iter().find(|t| t.name == name) else { return fail(Errc::NotFound, format!("unknown tool `{name}`")) };
    let args = match args {
        Json::Null => Json::Object(Default::default()),
        Json::String(s) if s.trim().is_empty() => Json::Object(Default::default()),
        args => args,
    };
    (tool.run)(ctx, args).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct Args {
        word: String,
    }

    #[tokio::test]
    async fn typed_tools_expose_schemas_and_dispatch_calls() {
        let shout = ToolSpec::typed("shout", "uppercases", |ctx: CallCtx, args: Args| async move {
            Ok(match args.word.as_str() {
                "" => ToolOutput::error("empty"),
                w => ToolOutput::text(format!("{}:{}", ctx.session_id, w.to_uppercase())),
            })
        })
        .read_only();
        assert_eq!((shout.read_only, shout.destructive), (true, false));
        assert!(shout.input_schema["properties"]["word"].is_object(), "{}", shout.input_schema);
        let tools = [shout];
        let missing = "invalid arguments for `shout`: missing field `word`";
        for (tool, args, want) in [
            ("shout", serde_json::json!({"word": "hi"}), Ok(ToolOutput::text("s:HI"))),
            ("shout", serde_json::json!({"word": ""}), Ok(ToolOutput::error("empty"))),
            ("shout", Json::Null, Err(Error::new(Errc::InvalidArgument, missing))),
            ("shout", Json::String(" ".into()), Err(Error::new(Errc::InvalidArgument, missing))),
            ("nope", Json::Null, Err(Error::new(Errc::NotFound, "unknown tool `nope`"))),
        ] {
            assert_eq!(call(&tools, CallCtx { session_id: "s".into() }, tool, args).await, want);
        }
    }
}
