//! Plain values exchanged with a tile. Shapes here are part of every released
//! API version: change them only by adding a new version.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A view node: `#{ type, id, props, children }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub props: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
}

/// An input to `update`: `#{ kind, id, value }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub value: Value,
}

/// A request returned from `update`; the app performs it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum Effect {
    Command { id: String },
    Prompt { text: String },
    Insert { text: String },
    Shell { cmd: String },
    Open { tile: String },
    Close { tile: String },
    Focus { tile: String },
    Theme { name: String },
    Profile { name: String },
    Set { key: String, value: String },
    Notify { text: String },
    Copy { text: String },
    Persist { value: Value },
    Task { req: String, cmd: String },
    ReadFile { req: String, path: String },
}

/// A data source a tile wants; the app diffs the list between calls.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "sub", rename_all = "snake_case")]
pub enum Sub {
    Timer { id: String, ms: u64 },
    SessionEvents { id: String },
    Watch { id: String, path: String },
    Stream { id: String, cmd: String },
}

/// A permission a tile definition requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Capability {
    #[serde(rename = "shell")]
    Shell,
    #[serde(rename = "prompt")]
    Prompt,
    #[serde(rename = "fs.read")]
    FsRead,
    #[serde(rename = "session.read")]
    SessionRead,
    #[serde(rename = "timer")]
    Timer,
    #[serde(rename = "app")]
    App,
}

/// The read-only snapshot passed to `view`, `update` and `subscriptions`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ctx {
    pub session: Option<String>,
    pub busy: bool,
    pub project: Option<String>,
    pub cwd: String,
    pub profile: String,
    pub theme: String,
    pub tiles: Vec<String>,
    pub draft: String,
    pub instance: String,
    pub size: Size,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

/// What `update` produced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Update {
    pub state: Value,
    pub effects: Vec<Effect>,
}

/// Fixed limits of one API version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Limits {
    pub operations: u64,
    pub call_levels: usize,
    pub expr_depth: usize,
    pub fn_expr_depth: usize,
    pub string_bytes: usize,
    pub collection_items: usize,
    pub nodes: usize,
    pub state_bytes: usize,
    pub effects: usize,
    pub subscriptions: usize,
    pub timer_min_ms: u64,
}
