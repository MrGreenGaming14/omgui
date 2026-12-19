mod protocol;
mod transport;

pub use protocol::*;
pub use transport::*;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub manifest: u32,
    pub id: String,
    pub version: String,
    pub title: String,
    pub trust: Trust,
    pub enabled_by_default: bool,
    pub permissions: Vec<Capability>,
    pub contributes: Contributions,
    pub entry: Entry,
}

pub fn valid_id(id: &str) -> bool {
    (2..=32).contains(&id.len()) && id.as_bytes()[0].is_ascii_lowercase()
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Trust { Bundled, Trusted, Local, Imported }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum Capability {
    #[serde(rename = "ui")] Ui,
    #[serde(rename = "sessions.read")] SessionsRead,
    #[serde(rename = "sessions.spawn")] SessionsSpawn,
    #[serde(rename = "sessions.send")] SessionsSend,
    #[serde(rename = "sessions.notice")] SessionsNotice,
    #[serde(rename = "tools.register")] ToolsRegister,
    #[serde(rename = "commands.register")] CommandsRegister,
    #[serde(rename = "storage.extension")] StorageExtension,
    #[serde(rename = "exec.gated")] ExecGated,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Contributions {
    #[serde(skip_serializing_if = "Vec::is_empty")] pub tiles: Vec<Tile>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub slots: Vec<Slot>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub notices: Vec<Notice>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub commands: Vec<Command>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub tools: Vec<Tool>,
    #[serde(skip_serializing_if = "Option::is_none")] pub settings: Option<Settings>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub gated_actions: Vec<GatedAction>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tile {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")] pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub lifecycle: Option<String>,
    pub view: View,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct View { pub kind: ViewKind, pub entry: String }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViewKind { Builtin, Tree, Frame }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Slot { pub slot: SlotPoint, pub id: String }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SlotPoint {
    #[serde(rename = "chat.reviewBanner")] ChatReviewBanner,
    #[serde(rename = "transcript.notice")] TranscriptNotice,
    #[serde(rename = "composer.accessory")] ComposerAccessory,
    #[serde(rename = "decisions.accessory")] DecisionsAccessory,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notice { pub role: String, pub label: String }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    #[serde(default)] pub aliases: Vec<String>,
    pub r#match: CommandMatch,
    pub description: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandMatch { Slash, LeadingKeyword }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings { pub schema: Value, pub scopes: Vec<Scope> }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope { User, Session }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GatedAction { pub action: String, pub tiles: Vec<String>, pub surfaces: Vec<String> }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry { pub runtime: Runtime, pub main: String }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Runtime { Native, Js }
