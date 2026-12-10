//! The workbench around a session: its panels and the files, apps and folders it opens.

use std::path::PathBuf;

use iced::Task;
use omgui_bus::SessionId;
use omgui_contracts_harness::Prompt;
use omgui_core::NodeId;

use omgui_ui_core::app::{App, Message};
use super::FileRef;

pub struct Workbench {
    pub btw_ask: fn(&mut App, &str) -> Task<Message>,
    pub files_paths: fn(&App) -> Vec<String>,
    pub files_refresh: fn(&mut App) -> Task<Message>,
    pub diff_refresh: fn(&mut App) -> Task<Message>,
    pub tree_refresh: fn(&mut App) -> Task<Message>,
    pub tree_turns_read: fn(&mut App) -> Task<Message>,
    pub subagents_send: fn(&mut App, &SessionId, Prompt) -> Task<Message>,
    pub subagents_can_send: fn(&App, &SessionId) -> Result<(), String>,
    pub open_mcp_app: fn(&mut App, SessionId, NodeId) -> Task<Message>,
    pub open_ref: fn(&mut App, FileRef, bool) -> Task<Message>,
    pub follow: fn(&mut App, PathBuf) -> Task<Message>,
}

pub fn workbench(app: &App) -> &'static Workbench { super::capability(app) }
