pub mod mcp;

use bytes::Bytes;
use std::pin::Pin;
use omgui_util_api::error::Result;
use serde_json::Value as Json;
use std::sync::Arc;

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

    pub fn joined_text(&self) -> String {
        let texts = self.blocks.iter().filter_map(|b| if let OutputBlock::Text(t) = b { Some(t.as_str()) } else { None });
        texts.collect::<Vec<_>>().join("\n")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallCtx {
    pub session_id: String,
    pub harness: Option<String>,
    pub approval_mode: Option<String>,
    pub parent: Option<String>,
    pub mcp: bool,
}

pub type ToolRun = Arc<dyn Fn(CallCtx, Json) -> Pin<Box<dyn Future<Output = Result<ToolOutput>> + Send>> + Send + Sync>;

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
    pub fn read_only(self) -> Self { Self { read_only: true, ..self } }

    pub fn destructive(self) -> Self { Self { destructive: true, ..self } }
}
