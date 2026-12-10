//! The jam boards and runs a session's root owns.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use iced::Task;
use omgui_jam::graph::{ConfigInfo, Graph, Loaded, LoadError};
use omgui_jam::run::{Control, Run, Status};

use omgui_ui_core::app::{App, Message};

/// A saved config loaded for display, and the file it came from.
pub type JamPreview = (Loaded, PathBuf);

pub struct Jam {
    /// The jam root a session belongs to.
    pub root: fn(&App, &str) -> Option<String>,
    pub control: fn(&mut App, &str, &str, Control) -> Task<Message>,
    pub graph_apply: fn(&mut App, &str, Option<&str>, &str, bool, Option<&[String]>) -> Result<Task<Message>, String>,
    pub approve: fn(&mut App, &str, &str, &str, bool, Option<&str>) -> Task<Message>,
    pub permissions: fn(&mut App, &str, &str) -> Task<Message>,
    pub chip: super::Chip,
    pub start_config: fn(&mut App, &str, &str, BTreeMap<String, String>, bool) -> Result<Task<Message>, String>,
    pub start_source: fn(&mut App, &str, &str, Option<&Path>, BTreeMap<String, String>, bool, bool) -> Result<Task<Message>, String>,
    pub configs: fn(&App, &str) -> Result<Vec<ConfigInfo>, String>,
    /// Saved configs a session (not necessarily in a jam) can open.
    pub list: fn(&App, &str) -> Result<Vec<ConfigInfo>, String>,
    /// Attach a jam board to a session's root without a prompt; returns the root.
    pub open: fn(&mut App, &str) -> Result<String, String>,
    /// A saved config loaded for display (root, name), with the file it came from.
    pub preview: fn(&App, &str, &str) -> Result<JamPreview, String>,
    pub save_config: fn(&App, &str, &str, &Graph, bool) -> Result<(), String>,
    /// Unpack a zipped jam folder into the root's project jams; returns its name.
    pub import: fn(&App, &str, &Path) -> Result<String, String>,
    pub graph_validate: fn(&App, &str, &Run, &str) -> Vec<LoadError>,
    /// A running program node's latest status line: root, run, node path.
    pub program_status: for<'a> fn(&'a App, &str, &str, &str) -> Option<&'a Status>,
}

pub fn jam(app: &App) -> &'static Jam { super::capability(app) }
