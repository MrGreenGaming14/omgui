use omgui_core_api::NodeId;
use omgui_settings_api::JamOverrides;
use omgui_util::fs::Snapshot;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSettings {
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub pinned: Vec<PinnedFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    #[serde(default, rename = "ideas_in_context", skip_serializing_if = "std::ops::Not::not")]
    pub notes_in_context: bool,
    #[serde(default, skip_serializing_if = "omgui_settings::app::jam_overrides_empty")]
    pub jam: JamOverrides,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileNote {
    pub path: String,
    #[serde(default)]
    pub note: String,
}

impl FileNote {
    pub fn parse(text: &str) -> Self {
        let (path, note) = text.split_once(": ").unwrap_or((text, ""));
        Self { path: path.to_owned(), note: note.to_owned() }
    }

    pub fn encode(&self) -> String {
        if self.note.is_empty() { self.path.clone() } else { format!("{}: {}", self.path, self.note) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DigestContent {
    pub summary: String,
    pub decisions: Vec<String>,
    pub files: Vec<FileNote>,
    pub open_items: Vec<String>,
    pub pointers: Vec<NodeId>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DigestState { Missing, Fresh, Stale }

#[derive(Clone, Debug, PartialEq)]
pub struct SessionRow {
    pub id: String,
    pub title: Option<String>,
    pub harness: Option<String>,
    pub created: i64,
    pub last_active: i64,
    pub turns: usize,
    pub excluded: bool,
    pub digest_state: DigestState,
    pub digest: Option<DigestContent>,
    pub digest_model: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Notes { pub text: String, pub file: Snapshot }

#[derive(Clone, Debug)]
pub struct ProjectOverview {
    pub name: String,
    pub cwd: Option<String>,
    pub settings: ProjectSettings,
    pub sessions: Vec<SessionRow>,
}
