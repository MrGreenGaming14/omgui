use serde::{Deserialize, Deserializer};
use serde_json::Value as Json;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct Handle(pub u64);

pub const ROOT: Handle = Handle(1);
pub const BODY: Handle = Handle(3);

const KNOWN_TAGS: [&str; 26] = [
    "session", "meta", "body", "queues", "todo", "item", "jobs", "job", "directors", "director", "con", "var", "compaction",
    "turn", "user", "assistant", "developer", "notice", "steering", "prompts", "prompt", "subagent", "input", "result", "diag", "usage",
];

#[derive(Clone, Debug, Deserialize)]
#[serde(from = "String")]
pub struct Tag {
    pub name: String,
    pub custom: bool,
}

impl From<String> for Tag {
    fn from(wire: String) -> Self {
        match wire.strip_prefix("tool:") {
            Some(name) => Tag { name: name.to_owned(), custom: true },
            None => Tag { custom: !KNOWN_TAGS.contains(&wire.as_str()), name: wire },
        }
    }
}

impl Tag {
    pub fn is(&self, name: &str) -> bool {
        !self.custom && self.name == name
    }
}

#[derive(Debug, Deserialize)]
#[serde(from = "String")]
pub struct Prop(pub String);

impl From<String> for Prop {
    fn from(wire: String) -> Self {
        Prop(wire.strip_prefix("custom:").map_or_else(|| wire.clone(), str::to_owned))
    }
}

#[derive(Debug, Deserialize)]
pub struct NodeSpec {
    pub tag: Tag,
    #[serde(default)]
    pub props: Vec<(Prop, Json)>,
    #[serde(default)]
    pub kids: Vec<Handle>,
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Debug)]
pub struct Code<const C: usize>;

impl<'de, const C: usize> Deserialize<'de> for Code<C> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let code = String::deserialize(d)?;
        if code == ["ins", "rm", "set", "mv"][C] { Ok(Code) } else { Err(serde::de::Error::custom(format!("not `{code}`"))) }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Op {
    Ins(Code<0>, Handle, Option<Handle>, NodeSpec),
    Rm(Code<1>, Handle),
    Set(Code<2>, Handle, Prop, Json),
    Mv(Code<3>, Handle, Handle, Option<Handle>),
}

#[derive(Debug, Deserialize)]
pub struct Patch {
    pub ops: Vec<Op>,
}

#[derive(Copy, Clone, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamOp { Open, Append, Close }

#[derive(Debug, Deserialize)]
pub struct SnapshotNode {
    pub handle: Handle,
    pub parent: Option<Handle>,
    pub node: NodeSpec,
}

#[derive(Debug, Deserialize)]
pub struct SnapshotStream {
    pub sid: u32,
    pub node: Handle,
    pub prop: Prop,
    pub text: String,
}

#[derive(Debug, Deserialize)]
pub struct Snapshot {
    pub high_water: u64,
    #[serde(default)]
    pub nodes: Vec<SnapshotNode>,
    #[serde(default)]
    pub streams: Vec<SnapshotStream>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
pub enum DomEvent {
    #[serde(rename = "patch@1")]
    Patch { data: Patch },
    #[serde(rename = "stream@1")]
    Stream { sid: u32, op: StreamOp, node: Option<Handle>, prop: Option<Prop>, text: Option<String> },
    #[serde(rename = "snapshot@1")]
    Snapshot { data: Snapshot },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Frame {
    AgentEnd {
        #[serde(default)]
        cancelled: bool,
        error: Option<String>,
    },
    ToolApprovalRequest {
        prompt_id: String,
        tool_call_id: Option<String>,
        title: Option<String>,
        body: Option<String>,
        #[serde(default)]
        scopes: Option<Vec<String>>,
        timeout_ms: Option<i64>,
    },
    ExtensionUiRequest {
        id: Json,
        method: String,
        title: Option<String>,
        #[serde(default)]
        options: Vec<String>,
        #[serde(default)]
        multi: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Input {
    Dom(DomEvent),
    Frame(Frame),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Reply {
    Approve {
        prompt_id: String,
        approved: bool,
        scope: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    ExtensionUiResponse {
        id: Json,
        values: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        custom_input: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub reasoning: bool,
}
